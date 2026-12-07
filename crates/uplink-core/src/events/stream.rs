use super::task::TaskBoard;
use super::*;
use futures_util::future::BoxFuture;
use std::collections::{HashSet, VecDeque};
use tokio::time::{Duration, sleep};

/// The callback acknowledges a notification by completing; cursors never advance while the
/// consumer is still writing that event. Dropping the stream future cancels its live watch.
pub type EventSink<'a> =
    dyn Fn(&'static str, Value) -> BoxFuture<'a, Result<(), EventError>> + Send + Sync + 'a;

// Only a visible event changes the heartbeat cursor. A filtered snapshot, reconnect or slow
// catch-up request must not postpone heartbeats or expose undelivered cursors.
struct Reporter<'a> {
    send: &'a EventSink<'a>,
    pulse: tokio::sync::watch::Sender<Option<Value>>,
}
impl Reporter<'_> {
    async fn report(&self, kind: &'static str, params: Value) -> Result<(), EventError> {
        let cursor = params.get("cursor").cloned();
        (self.send)(kind, params).await?;
        self.pulse.send_modify(|last| {
            if let Some(cursor) = cursor {
                *last = Some(cursor)
            }
        });
        Ok(())
    }
    async fn heartbeats(&self, interval: Duration) -> Result<(), EventError> {
        let mut pulse = self.pulse.subscribe();
        loop {
            let cursor = pulse.borrow_and_update().clone();
            if let Some(cursor) = cursor {
                tokio::select! {
                    _=pulse.changed()=>{},
                    _=sleep(interval)=>(self.send)("heartbeat",json!({"cursor":cursor})).await?,
                }
            } else {
                let _ = pulse.changed().await;
            }
        }
    }
}

struct Delivery<'a, 'b> {
    report: &'a Reporter<'b>,
    name: &'a str,
    delivered: u64,
    seen: HashSet<String>,
    order: VecDeque<String>,
}
impl Delivery<'_, '_> {
    async fn send(&mut self, ev: Value) -> Result<(), EventError> {
        let Some(id) = ev["eventId"].as_str() else {
            return Err(invalid("Missing event ID."));
        };
        if self.seen.contains(id) {
            return Ok(());
        }
        let id = id.to_string();
        let next = parse_cursor(self.name, &ev["cursor"])?.unwrap_or_default();
        self.report.report("event", ev).await?;
        self.delivered = self.delivered.max(next);
        self.seen.insert(id.clone());
        self.order.push_back(id);
        if self.order.len() > 2000
            && let Some(old) = self.order.pop_front()
        {
            self.seen.remove(&old);
        }
        Ok(())
    }
}

pub async fn stream<'a>(
    client: &RoomClient,
    p: &Value,
    send: &'a EventSink<'a>,
) -> Result<(), EventError> {
    let f = Filter::parse(p)?;
    let heartbeat = match p.get("heartbeatMs") {
        None => 30000,
        Some(v) => v
            .as_f64()
            .filter(|n| n.is_finite() && *n > 0.0)
            .ok_or_else(|| invalid("heartbeatMs must be a positive number."))?
            .round()
            .clamp(1000.0, 60000.0) as u64,
    };
    let report = Reporter {
        send,
        pulse: tokio::sync::watch::channel(None).0,
    };
    tokio::select! {
        result=listen(client,f,heartbeat,&report)=>result,
        result=report.heartbeats(Duration::from_millis(heartbeat))=>result,
    }
}

async fn listen(
    client: &RoomClient,
    f: Filter<'_>,
    heartbeat: u64,
    report: &Reporter<'_>,
) -> Result<(), EventError> {
    let mut at = f.after.unwrap_or_default();
    let mut board = TaskBoard::default();
    let mut replay = Vec::new();
    let mut truncated = false;
    let mut delivered = at;
    if f.name == TASK {
        let raw = client
            .call(f.function(), f.base.clone())
            .await
            .map_err(room)?;
        replay = board.baseline(&f, &raw, &mut at)?;
        truncated = f.after.is_some();
    } else {
        // A cursorless initial request establishes a watermark without replay. Later requests
        // fetch history only within the authorized scope.
        let mut page = f
            .poll(
                client,
                f.after,
                if f.name == PAIR && f.after.is_some() {
                    100
                } else {
                    50
                },
            )
            .await?;
        if f.after.is_none() {
            truncated = page.truncated;
            delivered = page
                .events
                .first()
                .map(|e| parse_cursor(f.name, &e["cursor"]))
                .transpose()?
                .flatten()
                .map_or(page.at, |n| n.saturating_sub(1));
        }
        // Pair history is drained in full; other explicit-cursor feeds take up to ten pages
        // before installing the watch (mcpEvents.ts:891).
        let mut pages = 0;
        loop {
            pages += 1;
            let old = at;
            at = page.at.max(at);
            replay.extend(page.events);
            if !page.more || at <= old || (f.name != PAIR && (f.after.is_none() || pages >= 10)) {
                break;
            }
            page = f
                .poll(client, Some(at), if f.name == PAIR { 100 } else { 50 })
                .await?;
        }
    }

    let mut send = Delivery {
        report,
        name: f.name,
        delivered: if replay.is_empty() { at } else { delivered },
        seen: Default::default(),
        order: Default::default(),
    };
    report.report("active",json!({"cursor":cursor(f.name,send.delivered),"truncated":truncated,"heartbeatMs":heartbeat})).await?;
    for ev in replay {
        send.send(ev).await?;
    }
    send.delivered = send.delivered.max(at);
    let mut retry_ms = 100u64;
    'watch: loop {
        let mut args = f.base.clone();
        if f.name == RUN {
            args.insert("after".into(), json!(at));
        } else if f.name != TASK {
            args.insert("limit".into(), json!(50));
        }
        let mut watch = match client.watch(f.function(), args).await {
            Ok(w) => w,
            Err(e) => {
                let fatal = terminal(&e, f.name);
                report
                    .report(
                        if fatal { "terminated" } else { "error" },
                        json!({"error":room(e)}),
                    )
                    .await?;
                if fatal {
                    return Ok(());
                }
                sleep(Duration::from_millis(retry_ms)).await;
                retry_ms = (retry_ms * 2).min(5000);
                continue;
            }
        };
        loop {
            let shot = watch.next().await;
            let raw = match shot {
                None => continue 'watch,
                Some(Err(e)) => {
                    let fatal = terminal(&e, f.name);
                    report
                        .report(
                            if fatal { "terminated" } else { "error" },
                            json!({"error":room(e)}),
                        )
                        .await?;
                    if fatal {
                        return Ok(());
                    }
                    continue;
                }
                Some(Ok(v)) => v,
            };
            if f.name == TASK {
                for ev in board.changes(&f, &raw, &mut at)? {
                    send.send(ev).await?;
                }
            } else if f.name == RUN {
                if let Some(changes) = raw["changes"].as_array() {
                    for r in changes {
                        send.send(f.occurrence(r)?).await?;
                    }
                }
                let next = raw["cursor"].as_u64().unwrap_or(at);
                if next > at {
                    at = next;
                    send.delivered = send.delivered.max(at);
                    continue 'watch;
                }
            } else {
                let rows = if f.name == PAIR {
                    &raw["messages"]
                } else {
                    &raw
                };
                let Some(rows) = rows.as_array() else {
                    continue;
                };
                let mut new = rows
                    .iter()
                    .filter(|r| r["seq"].as_u64().is_some_and(|v| v > at))
                    .collect::<Vec<_>>();
                new.sort_by_key(|r| r["seq"].as_u64());
                let Some(first) = new.first() else { continue };
                if rows.len() >= 50 && first["seq"].as_u64().unwrap() > at.saturating_add(1) {
                    let mut pages = 0;
                    loop {
                        let page = match f
                            .poll(client, Some(at), if f.name == PAIR { 100 } else { 50 })
                            .await
                        {
                            Ok(page) => {
                                retry_ms = 100;
                                page
                            }
                            Err(e) => {
                                let fatal = matches!(e.code, -32023 | -32024);
                                report
                                    .report(
                                        if fatal { "terminated" } else { "error" },
                                        json!({"error":e}),
                                    )
                                    .await?;
                                if fatal {
                                    return Ok(());
                                }
                                sleep(Duration::from_millis(retry_ms)).await;
                                retry_ms = (retry_ms * 2).min(5000);
                                continue;
                            }
                        };
                        for ev in page.events {
                            send.send(ev).await?;
                        }
                        let previous = at;
                        at = at.max(page.at);
                        send.delivered = send.delivered.max(at);
                        pages += 1;
                        if !page.more || at == previous || (f.name == ADDR && pages >= 10) {
                            break;
                        }
                    }
                } else {
                    for row in new {
                        at = row["seq"].as_u64().unwrap();
                        if f.channel.is_none_or(|c| row["channelId"] == c) {
                            send.send(f.occurrence(row)?).await?;
                        }
                        send.delivered = send.delivered.max(at);
                    }
                }
            }
        }
    }
}

fn terminal(e: &RoomApiError, name: &str) -> bool {
    matches!(
        e.code.as_str(),
        "unauthorized" | "unauthenticated" | "forbidden" | "revoked"
    ) || matches!(e.status, 401 | 403)
        || (matches!(name, PAIR | TASK) && e.code == "not_found")
}
