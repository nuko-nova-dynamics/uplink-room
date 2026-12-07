//! SEP-3415 room event descriptors, polling and live stream message shapes.
mod stream;
mod task;
use crate::room::{RoomApiError, RoomClient};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::Serialize;
use serde_json::{Map, Value};
use std::fmt;

use serde_json::json;
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};

const ADDR: &str = "room.message.addressed";
const PAIR: &str = "room.pair.message";
const RUN: &str = "room.run.changed";
const TASK: &str = "room.task.changed";
fn pref(name: &str) -> &'static str {
    match name {
        ADDR => "addr",
        PAIR => "pair",
        TASK => "task",
        _ => "run",
    }
}
#[derive(Debug, Serialize)]
pub struct EventError {
    pub code: i32,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}
impl fmt::Display for EventError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for EventError {}
impl EventError {
    pub fn new(code: i32, message: impl Into<String>, data: Option<Value>) -> Self {
        Self {
            code,
            message: message.into(),
            data,
        }
    }
}
fn err(code: i32, message: impl Into<String>, data: Option<Value>) -> EventError {
    EventError::new(code, message, data)
}
fn invalid(msg: impl Into<String>) -> EventError {
    err(-32602, msg, None)
}
fn room(e: RoomApiError) -> EventError {
    let code = if matches!(
        e.code.as_str(),
        "unauthorized" | "unauthenticated" | "forbidden" | "revoked"
    ) || matches!(e.status, 401 | 403)
    {
        -32024
    } else {
        match e.code.as_str() {
            "not_found" => -32023,
            "invalid" => -32602,
            _ => -32603,
        }
    };
    let data = (code != -32602).then(|| json!({"reason":e.message}));
    err(code, e.message, data)
}
fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}
fn date(at: i64) -> Result<String, EventError> {
    jiff::Timestamp::from_millisecond(at)
        .map(|t| format!("{t:.3}"))
        .map_err(|_| invalid("Invalid event timestamp."))
}
fn id(seed: &str) -> String {
    format!(
        "evt_{}",
        URL_SAFE_NO_PAD.encode(&Sha256::digest(seed)[..16])
    )
}
fn cursor(name: &str, n: u64) -> String {
    format!("{}:{n}", pref(name))
}
fn parse_cursor(name: &str, c: &Value) -> Result<Option<u64>, EventError> {
    if c.is_null() {
        return Ok(None);
    }
    let v = c
        .as_str()
        .ok_or_else(|| invalid("cursor must be a string or null."))?
        .trim();
    v.strip_prefix(pref(name))
        .and_then(|s| s.strip_prefix(':'))
        .filter(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()))
        .and_then(|s| s.parse().ok())
        .map(Some)
        .ok_or_else(|| {
            invalid(format!(
                "Invalid cursor for {name}: expected \"{}:<number>\".",
                pref(name)
            ))
        })
}
struct Filter<'a> {
    name: &'a str,
    base: Map<String, Value>,
    channel: Option<&'a str>,
    ready_only: bool,
    max_age: f64,
    after: Option<u64>,
    limit: usize,
}
impl<'a> Filter<'a> {
    fn parse(p: &'a Value) -> Result<Self, EventError> {
        let name = p["name"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| invalid("params.name must be a non-empty string."))?;
        if !matches!(name, ADDR | PAIR | RUN | TASK) {
            return Err(err(
                -32023,
                format!("Unknown event type: {name}"),
                Some(json!({"kind":"event"})),
            ));
        }
        let args = &p["arguments"];
        if !args.is_object() && !args.is_null() {
            return Err(invalid("arguments must be an object."));
        }
        let key = |k: &str| -> Result<Option<&'a str>, EventError> {
            if let Some(v) = args.get(k) {
                Ok(Some(
                    v.as_str().filter(|s| !s.trim().is_empty()).ok_or_else(|| {
                        invalid(format!("arguments.{k} must be a non-empty string."))
                    })?,
                ))
            } else {
                Ok(None)
            }
        };
        let mut base = Map::new();
        let mut channel = None;
        let mut ready_only = false;
        if name == PAIR {
            let pair = key("pairId")?
                .ok_or_else(|| invalid("arguments.pairId must be a non-empty string."))?;
            base.insert("pairId".into(), json!(pair.trim()));
        } else {
            if let Some(team) = key("teamId")? {
                base.insert("teamId".into(), json!(team));
            }
            if name == ADDR {
                channel = key("channelId")?
            }
            if name == TASK {
                if let Some(project) = key("projectId")? {
                    base.insert("projectId".into(), json!(project.trim()));
                }
                if let Some(v) = args.get("readyOnly") {
                    ready_only = v
                        .as_bool()
                        .ok_or_else(|| invalid("arguments.readyOnly must be a boolean."))?;
                }
                base.insert("includeClosed".into(), Value::Bool(true));
            }
            if name == RUN
                && let Some(ids) = args.get("runIds")
            {
                if !ids.as_array().is_some_and(|a| {
                    a.iter().all(|v| {
                        v.as_str().is_some_and(|s| {
                            // JavaScript trim includes BOM but not NEXT LINE. Validate here
                            // without changing the exact IDs sent to the scoped feed.
                            !s.trim_matches(|c: char| {
                                c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}')
                            })
                            .is_empty()
                        })
                    })
                }) {
                    return Err(invalid(
                        "arguments.runIds must be an array of non-empty strings.",
                    ));
                }
                base.insert("runIds".into(), ids.clone());
            }
        }
        let max_age = p
            .get("maxAgeMs")
            .map(|n| {
                n.as_f64()
                    .filter(|n| n.is_finite() && *n >= 0.0)
                    .ok_or_else(|| invalid("maxAgeMs must be a non-negative number."))
            })
            .transpose()?
            .unwrap_or(0.0);
        let limit = p
            .get("maxEvents")
            .map(|n| {
                n.as_f64()
                    .filter(|n| n.is_finite() && *n >= 1.0)
                    .ok_or_else(|| invalid("maxEvents must be a positive number."))
            })
            .transpose()?
            .unwrap_or(50.0)
            .clamp(1.0, 100.0) as usize;
        Ok(Self {
            name,
            base,
            channel,
            ready_only,
            max_age,
            after: parse_cursor(name, &p["cursor"])?,
            limit,
        })
    }
    fn function(&self) -> &'static str {
        match self.name {
            PAIR => "pairs.messages",
            ADDR => "messages.addressed",
            TASK => "tasks.board",
            _ => "runs.changes",
        }
    }
    fn occurrence(&self, row: &Value) -> Result<Value, EventError> {
        let object = |keys: &[&str]| {
            let mut o = Map::new();
            for k in keys {
                if let Some(v) = row.get(*k) {
                    o.insert((*k).into(), v.clone());
                }
            }
            Value::Object(o)
        };
        let seq = row["seq"].as_u64().unwrap_or_default();
        let at = row["at"].as_i64().unwrap_or_default();
        let message = row["messageId"].as_str().unwrap_or_default();
        let (seed, at, data, c) = match self.name {
            ADDR => (
                format!("{ADDR}:{message}:{seq}"),
                at,
                object(&[
                    "messageId",
                    "channelId",
                    "channel",
                    "author",
                    "asRun",
                    "reason",
                    "preview",
                    "replyTo",
                    "at",
                    "seq",
                ]),
                seq,
            ),
            PAIR => {
                let pair = self.base["pairId"].as_str().unwrap();
                let mut data = object(&["messageId", "seq", "body", "at", "from"]);
                data["pairId"] = json!(pair);
                if row["attachments"].as_array().is_some_and(|a| !a.is_empty()) {
                    data["attachments"] = row["attachments"].clone();
                }
                (format!("{PAIR}:{pair}:{message}:{seq}"), at, data, seq)
            }
            _ => {
                let id = row["runId"]
                    .as_str()
                    .or(row["_id"].as_str())
                    .unwrap_or("unknown");
                let at = row["stateChangedAt"].as_i64().unwrap_or_else(now);
                let mut data = row.clone();
                data["runId"] = json!(id);
                (
                    format!(
                        "{RUN}:{id}:{}:{at}",
                        row["state"].as_str().unwrap_or("undefined")
                    ),
                    at,
                    data,
                    at as u64,
                )
            }
        };
        Ok(
            json!({"eventId":id(&seed),"name":self.name,"timestamp":date(at)?,"data":data,"cursor":cursor(self.name,c)}),
        )
    }
    async fn poll(
        &self,
        client: &RoomClient,
        after: Option<u64>,
        limit: usize,
    ) -> Result<Page, EventError> {
        if self.name == TASK {
            return Err(err(
                -32026,
                "room.task.changed is a live push-only event stream; use events/stream instead of events/poll.",
                Some(json!({"feature":"deliveryMode","value":"poll"})),
            ));
        }
        let recent = after.is_none() && self.max_age > 0.0;
        let since = (now() as f64 - self.max_age).floor() as i64;
        let mut req = self.base.clone();
        let take = if self.name == ADDR {
            limit.min(50)
        } else {
            limit.min(100)
        };
        match self.name {
            RUN => {
                if let Some(a) = after {
                    req.insert("after".into(), json!(a));
                } else if recent {
                    req.insert("after".into(), json!(since.max(0)));
                }
            }
            _ => {
                if let Some(a) = after {
                    req.insert(
                        (if self.name == PAIR {
                            "afterSeq"
                        } else {
                            "after"
                        })
                        .into(),
                        json!(a),
                    );
                } else if recent && self.name == ADDR {
                    req.insert("since".into(), json!(since));
                }
                req.insert(
                    "limit".into(),
                    json!(if after.is_some() {
                        take
                    } else if recent {
                        if self.name == PAIR { 200 } else { 50 }
                    } else {
                        1
                    }),
                );
            }
        }
        let raw = client.call(self.function(), req).await.map_err(room)?;
        let rows = match self.name {
            RUN => &raw["changes"],
            PAIR => &raw["messages"],
            _ => &raw,
        }
        .as_array()
        .ok_or_else(|| err(-32603, "The event feed did not return a list.", None))?;
        let seq = |r: &Value| r["seq"].as_u64().unwrap_or_default();
        let highest = rows
            .iter()
            .map(seq)
            .max()
            .unwrap_or(0)
            .max(after.unwrap_or(0));
        let watermark = match self.name {
            RUN => raw["cursor"].as_u64(),
            PAIR => raw["seq"].as_u64(),
            _ => Some(highest),
        }
        .ok_or_else(|| err(-32603, "The event feed did not return a cursor.", None))?;
        let matching = |r: &&Value| self.channel.is_none_or(|c| r["channelId"] == c);
        let mut data = rows.iter().filter(matching).collect::<Vec<_>>();
        let truncated = recent
            && self.name == PAIR
            && rows.len() >= 200
            && rows
                .first()
                .is_some_and(|r| seq(r) > 1 && r["at"].as_i64().is_some_and(|a| a >= since));
        let (at, more, fast) = if after.is_none() && !recent {
            data.clear();
            (watermark, false, false)
        } else {
            match self.name {
                RUN => {
                    let more = raw["more"] == true;
                    let sliced = data.len() > limit;
                    data.truncate(limit);
                    (watermark, more || sliced, more)
                }
                PAIR if !recent => {
                    let more = rows.len() >= take && highest < watermark;
                    (
                        if more {
                            highest
                        } else {
                            highest.max(watermark)
                        },
                        more,
                        more,
                    )
                }
                ADDR if !recent => {
                    let more = rows.len() >= take;
                    (highest, more, more)
                }
                _ => {
                    if self.name == PAIR {
                        data.retain(|r| r["at"].as_i64().is_some_and(|t| t >= since));
                    } else {
                        data.sort_by_key(|r| seq(r));
                    }
                    let more = data.len() > limit;
                    data.truncate(limit);
                    (
                        if more {
                            seq(data.last().unwrap())
                        } else {
                            watermark
                        },
                        more,
                        more && self.name == PAIR,
                    )
                }
            }
        };
        let events = data
            .into_iter()
            .map(|r| self.occurrence(r))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Page {
            events,
            at,
            more,
            truncated,
            fast,
        })
    }
}
struct Page {
    events: Vec<Value>,
    at: u64,
    more: bool,
    truncated: bool,
    fast: bool,
}
pub use stream::{EventSink, stream};
pub fn descriptors() -> Value {
    serde_json::from_str(include_str!("events.json")).expect("event descriptors")
}
pub async fn poll(client: &RoomClient, p: &Value) -> Result<Value, EventError> {
    let f = Filter::parse(p)?;
    let page = f.poll(client, f.after, f.limit).await?;
    Ok(
        json!({"resultType":"complete","events":page.events,"cursor":cursor(f.name,page.at),"hasMore":page.more,"truncated":page.truncated,"nextPollMs":if page.fast {1000} else {5000}}),
    )
}
