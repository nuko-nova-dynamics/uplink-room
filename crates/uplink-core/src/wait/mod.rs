//! Run waits read deployment checkpoints, not the client clock. A failed first read is not retried:
//! without an anchor a retry might skip changes. After an anchor, only network errors are retried.
use crate::room::{RoomApiError, RoomClient};
use serde_json::{Map, Value, json};
use tokio::time::{Duration, Instant, sleep};

type Args = Map<String, Value>;
fn invalid(message: &str) -> RoomApiError {
    RoomApiError::new("invalid", message, 400)
}
fn bad(message: &str) -> RoomApiError {
    RoomApiError::new("bad_response", message, 200)
}

fn run_options(named: bool, args: &Args) -> Result<(Args, Option<Value>, Duration), RoomApiError> {
    let mut base = Map::new();
    if let Some(team) = args.get("teamId") {
        if !team.as_str().is_some_and(|s| !s.is_empty()) {
            return Err(invalid("Pass teamId as a nonempty string."));
        }
        base.insert("teamId".into(), team.clone());
    }
    if let Some(ids) = args.get("runIds") {
        if !ids.as_array().is_some_and(|ids| {
            (!named || !ids.is_empty())
                && ids.len() <= 50
                && ids
                    .iter()
                    .all(|s| s.as_str().is_some_and(|s| !s.is_empty()))
        }) {
            return Err(invalid(if named {
                "Pass 1 to 50 named run IDs."
            } else {
                "Pass runIds as a list of at most 50 nonempty run IDs."
            }));
        }
        base.insert("runIds".into(), ids.clone());
    } else if named {
        return Err(invalid("Pass 1 to 50 named run IDs."));
    }
    let cursor = args.get("after").cloned();
    if let Some(ref c) = cursor {
        if named && !c.is_string() {
            return Err(invalid("Pass the opaque named checkpoint as after."));
        }
        if !named && c.as_f64().filter(|v| v.is_finite()).is_none() {
            return Err(invalid("Pass the numeric timestamp checkpoint as after."));
        }
    }
    let ms = match args.get("waitMs") {
        Some(v) => v
            .as_f64()
            .filter(|v| v.is_finite())
            .ok_or_else(|| invalid("Pass waitMs as a number."))?,
        None => 50_000.0,
    };
    Ok((
        base,
        cursor,
        Duration::from_secs_f64(ms.clamp(1000.0, 600_000.0) / 1000.0),
    ))
}

async fn runs(client: &RoomClient, args: &Args, named: bool) -> Result<Value, RoomApiError> {
    let (base, mut cursor, limit) = run_options(named, args)?;
    let started = Instant::now();
    let deadline = started + limit;
    let page = |after: Option<Value>| {
        let mut req = base.clone();
        if let Some(ref c) = after {
            req.insert("after".into(), c.clone());
        }
        async move {
            let p = client
                .call(
                    if named {
                        "runs.changesNamed"
                    } else {
                        "runs.changes"
                    },
                    req,
                )
                .await?;
            let c = &p["cursor"];
            let more = &p["more"];
            let changes = &p["changes"];
            if !changes.is_array()
                || if named {
                    !c.as_str().is_some_and(|s| !s.is_empty())
                } else {
                    c.as_f64().filter(|n| n.is_finite()).is_none() || !more.is_boolean()
                }
            {
                return Err(bad(if named {
                    "The named run checkpoint response had an unexpected shape."
                } else {
                    "The run checkpoint response had an unexpected shape."
                }));
            }
            if !named
                && let Some(a) = after.and_then(|a| a.as_f64())
                && let Some(n) = c.as_f64()
                && (n < a || (n == a && more == true))
            {
                return Err(bad(
                    "The run checkpoint moved backward or reported more pages without advancing.",
                ));
            }
            Ok((c.clone(), changes.clone(), !named && more == true))
        }
    };
    if cursor.is_none() {
        cursor = Some(page(None).await?.0);
    }
    let mut first = true;
    let mut backlog = false;
    loop {
        if !first && Instant::now() >= deadline {
            return Ok(
                json!({"changes":[],"cursor":cursor,"more":backlog,"stopped":"timeout","waitedMs":started.elapsed().as_millis() as u64}),
            );
        }
        if !first && !backlog {
            sleep(Duration::from_secs(2).min(deadline.saturating_duration_since(Instant::now())))
                .await;
        }
        let mut delay = Duration::from_millis(500);
        let (next, changes, more) = loop {
            match page(cursor.clone()).await {
                Err(e)
                    if e.code == "network_error" && e.status == 0 && Instant::now() < deadline =>
                {
                    sleep(delay.min(deadline.saturating_duration_since(Instant::now()))).await;
                    if Instant::now() >= deadline {
                        return Err(e);
                    }
                    delay = Duration::from_secs(2);
                }
                result => break result?,
            }
        };
        if changes.as_array().is_some_and(|a| !a.is_empty()) {
            return Ok(
                json!({"changes":changes,"cursor":next,"more":more,"stopped":"changed","waitedMs":started.elapsed().as_millis() as u64}),
            );
        }
        cursor = Some(next);
        backlog = more;
        first = false;
    }
}

pub async fn wait_for_runs(client: &RoomClient, args: &Args) -> Result<Value, RoomApiError> {
    runs(client, args, false).await
}
pub async fn wait_for_named_runs(client: &RoomClient, args: &Args) -> Result<Value, RoomApiError> {
    runs(client, args, true).await
}

mod terminal;
mod text;
pub use terminal::{run_in_terminal, wait_for_terminal};
