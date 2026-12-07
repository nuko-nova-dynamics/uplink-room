use super::*;
use std::collections::{BTreeSet, HashMap};
#[derive(Clone)]
struct Snapshot {
    closed: bool,
    ready: bool,
    private: bool,
    needs: BTreeSet<String>,
    fingerprint: String,
    count: u64,
}
impl Snapshot {
    fn of(card: &Value, count: u64) -> Self {
        let closed = card.get("closedAt").is_some();
        let private = card["private"] == true;
        let needs = if private {
            BTreeSet::new()
        } else {
            card["needs"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|n| n["closed"] != true)
                .filter_map(|n| n["taskId"].as_str().map(str::to_owned))
                .collect()
        };
        let ready = !closed && !private && card["ready"].as_bool().unwrap_or(needs.is_empty());
        let fingerprint = json!([
            closed as u8,
            private as u8,
            ready as u8,
            card["column"],
            card["state"],
            (card["settled"] == true) as u8,
            card["title"],
            card["projectId"].as_str().unwrap_or(""),
            card["owner"]["memberId"].as_str().unwrap_or(""),
            needs
        ])
        .to_string();
        Self {
            closed,
            ready,
            private,
            needs,
            fingerprint,
            count,
        }
    }
    fn occurrence(
        &self,
        card: &Value,
        kind: &str,
        seq: u64,
        time: i64,
    ) -> Result<Value, EventError> {
        let task = card["taskId"]
            .as_str()
            .ok_or_else(|| invalid("Invalid task ID."))?;
        let seed = format!("{TASK}:{task}:{kind}:{}:{}", self.count, self.fingerprint);
        let mut data = json!({"taskId":task,"change":kind,"settled":card["settled"]==true,"ready":self.ready,"private":self.private,"openNeedIds":self.needs});
        for k in [
            "title",
            "projectId",
            "column",
            "state",
            "closedAt",
            "createdAt",
            "owner",
        ] {
            if let Some(v) = card.get(k) {
                data[k] = v.clone();
            }
        }
        Ok(
            json!({"eventId":id(&seed),"name":TASK,"timestamp":date(time)?,"data":data,"cursor":cursor(TASK,seq)}),
        )
    }
}

#[derive(Default)]
pub(super) struct TaskBoard {
    state: HashMap<String, Snapshot>,
}
impl TaskBoard {
    pub fn baseline(
        &mut self,
        f: &Filter<'_>,
        raw: &Value,
        seq: &mut u64,
    ) -> Result<Vec<Value>, EventError> {
        let mut replay = vec![];
        let since = now() as f64 - f.max_age;
        for card in raw.as_array().into_iter().flatten() {
            let Some(id) = card["taskId"].as_str() else {
                continue;
            };
            let mut snap = Snapshot::of(card, 0);
            if f.after.is_none() && f.max_age > 0.0 {
                let closed = card["closedAt"].as_i64().filter(|n| *n as f64 >= since);
                let created = card["createdAt"].as_i64().filter(|n| *n as f64 >= since);
                let kind = match (closed, created) {
                    (Some(_), _) if !f.ready_only => Some("closed"),
                    (None, Some(_)) if !f.ready_only || snap.ready => Some("created"),
                    _ => None,
                };
                if let Some(k) = kind {
                    snap.count += 1;
                    let at = card["closedAt"].as_i64().or(created).unwrap_or_default();
                    replay.push((at, k, card, snap.clone()));
                }
            }
            self.state.insert(id.to_owned(), snap);
        }
        replay.sort_by_key(|(at, ..)| *at);
        replay
            .into_iter()
            .map(|(at, k, c, s)| {
                *seq += 1;
                s.occurrence(c, k, *seq, at)
            })
            .collect()
    }
    pub fn changes(
        &mut self,
        f: &Filter<'_>,
        raw: &Value,
        seq: &mut u64,
    ) -> Result<Vec<Value>, EventError> {
        let mut present = HashMap::new();
        let mut events = vec![];
        for card in raw.as_array().into_iter().flatten() {
            let Some(id) = card["taskId"].as_str() else {
                continue;
            };
            let prev = self.state.get(id);
            let mut next = Snapshot::of(card, prev.map_or(0, |s| s.count));
            let change = match prev {
                None => Some(if next.closed { "closed" } else { "created" }),
                Some(p) if p.fingerprint == next.fingerprint => None,
                Some(p) if next.closed && !p.closed => Some("closed"),
                Some(p) if !next.closed && p.closed => Some("reopened"),
                Some(p) if next.ready && !p.ready => Some("ready"),
                _ => Some("updated"),
            };
            if let Some(kind) = change {
                next.count += 1;
                if !f.ready_only || next.ready && matches!(kind, "ready" | "created" | "reopened") {
                    *seq += 1;
                    events.push(next.occurrence(card, kind, *seq, now())?);
                }
            }
            present.insert(id.to_owned(), next);
        }
        self.state = present;
        Ok(events)
    }
}
