//! Files that carry an event consumer's place between runs (`--state-file`): where it got to in
//! each stream and the events it already handled, so a loop of turns never misses or repeats one.
//!
//! The formats are the TypeScript tool's, so a loop keeps its place across the switch: version 1
//! for one room stream, version 2 for several, and the remote form for `uplink events`.

use std::collections::{HashSet, VecDeque};
use std::path::Path;

use serde_json::{Map, Value, json};

use super::Failure;

/// How many handled event IDs a file remembers per stream (localEventsState.ts:16).
pub const MAX_SEEN: usize = 4096;

/// Event IDs already handled, oldest first, keeping the newest `MAX_SEEN`.
#[derive(Default, Clone)]
pub struct Seen {
    order: VecDeque<String>,
    set: HashSet<String>,
}

impl Seen {
    pub fn from_ids(ids: impl IntoIterator<Item = String>) -> Self {
        let mut seen = Self::default();
        for id in ids {
            seen.add(id);
        }
        seen
    }

    pub fn contains(&self, id: &str) -> bool {
        self.set.contains(id)
    }

    pub fn add(&mut self, id: String) {
        if id.is_empty() {
            return;
        }
        if self.set.contains(&id) {
            self.order.retain(|x| *x != id);
        } else {
            self.set.insert(id.clone());
        }
        self.order.push_back(id);
        while self.order.len() > MAX_SEEN {
            if let Some(old) = self.order.pop_front() {
                self.set.remove(&old);
            }
        }
    }

    pub fn to_json(&self) -> Value {
        json!(self.order)
    }
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

pub fn now_iso() -> String {
    format!("{:.3}", jiff::Timestamp::now())
}

/// JSON with every object's keys sorted, so equal arguments always read the same.
pub fn stable_json(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<_> = map.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .into_iter()
                .map(|k| format!("{}:{}", json!(k), stable_json(&map[k])))
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        Value::Array(items) => format!(
            "[{}]",
            items.iter().map(stable_json).collect::<Vec<_>>().join(",")
        ),
        other => other.to_string(),
    }
}

/// The file's text, or nothing when there is no file yet.
pub async fn read_optional(path: &Path) -> Result<Option<String>, Failure> {
    match tokio::fs::read_to_string(path).await {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Failure::new(
            "error",
            format!("Could not read {}: {e}", path.display()),
        )),
    }
}

/// Writes `text` so a reader sees the old file or the new one, never half of one, readable only
/// by its owner since it names the account's streams.
pub async fn write_atomic(path: &Path, text: &str) -> Result<(), Failure> {
    let fail = |e: std::io::Error| {
        Failure::new("error", format!("Could not write {}: {e}", path.display()))
    };
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        tokio::fs::create_dir_all(dir).await.map_err(fail)?;
    }
    let mut suffix = [0u8; 6];
    let _ = getrandom::fill(&mut suffix);
    let hex: String = suffix.iter().map(|b| format!("{b:02x}")).collect();
    let tmp = format!("{}.{}.{hex}.tmp", path.display(), std::process::id());
    let mut options = tokio::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let written = async {
        use tokio::io::AsyncWriteExt;
        let mut file = options.open(&tmp).await?;
        file.write_all(text.as_bytes()).await?;
        file.flush().await?;
        tokio::fs::rename(&tmp, path).await
    }
    .await;
    if let Err(e) = written {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(fail(e));
    }
    Ok(())
}

fn usage(message: String) -> Failure {
    Failure::new("usage", message)
}

fn object<'a>(path: &Path, value: &'a Value) -> Result<&'a Map<String, Value>, Failure> {
    value.as_object().ok_or_else(|| {
        usage(format!(
            "Invalid events state file \"{}\": expected a JSON object.",
            path.display()
        ))
    })
}

fn parse(path: &Path, text: &str) -> Result<Value, Failure> {
    serde_json::from_str(text).map_err(|e| {
        usage(format!(
            "Invalid JSON in events state file \"{}\": {e}",
            path.display()
        ))
    })
}

/// A room stream file's identity: which deployment, caller, streams, targets and filters its
/// place belongs to. Another identity's place would skip or repeat events.
pub struct LocalScope {
    pub url: String,
    pub names: Vec<&'static str>,
    pub member_id: String,
    pub pair_member_id: Option<String>,
    pub team_id: Option<String>,
    pub channel_id: Option<String>,
    pub pair_id: Option<String>,
    pub run_ids: Vec<String>,
    /// Each stream's filter, as `filter_key` writes it.
    pub filter_keys: Vec<String>,
}

impl LocalScope {
    fn multi(&self) -> bool {
        self.names.len() > 1
    }

    fn to_json(&self) -> Value {
        let mut scope = Map::new();
        scope.insert("url".into(), json!(self.url));
        if self.multi() {
            let mut sorted = self.names.clone();
            sorted.sort_unstable();
            scope.insert("names".into(), json!(sorted));
        } else {
            scope.insert("name".into(), json!(self.names[0]));
        }
        scope.insert("memberId".into(), json!(self.member_id));
        let optional = [
            ("pairMemberId", &self.pair_member_id),
            ("teamId", &self.team_id),
            ("channelId", &self.channel_id),
            ("pairId", &self.pair_id),
        ];
        for (key, value) in optional {
            if let Some(value) = value {
                scope.insert(key.into(), json!(value));
            }
        }
        if !self.run_ids.is_empty() {
            let mut runs = self.run_ids.clone();
            runs.sort();
            runs.dedup();
            scope.insert("runIds".into(), json!(runs));
        }
        if self.multi() {
            let mut keys = Map::new();
            let mut pairs: Vec<_> = self.names.iter().zip(&self.filter_keys).collect();
            pairs.sort_unstable();
            for (name, key) in pairs {
                keys.insert((*name).into(), json!(key));
            }
            scope.insert("filterKeys".into(), Value::Object(keys));
        } else {
            scope.insert("filterKey".into(), json!(self.filter_keys[0]));
        }
        Value::Object(scope)
    }
}

/// How a scope reads in a mismatch message.
fn summary(scope: &Value) -> String {
    let text = |k: &str| scope[k].as_str().map(str::to_owned);
    let mut parts = vec![match scope["names"].as_array() {
        Some(names) => format!(
            "[{}] @ {}",
            strings(&json!(names)).join(","),
            text("url").unwrap_or_default()
        ),
        None => format!(
            "{} @ {}",
            text("name").unwrap_or_default(),
            text("url").unwrap_or_default()
        ),
    }];
    for (key, label) in [
        ("memberId", "member"),
        ("pairMemberId", "pairMember"),
        ("teamId", "team"),
        ("channelId", "channel"),
        ("pairId", "pair"),
    ] {
        if let Some(v) = text(key) {
            parts.push(format!("{label}={v}"));
        }
    }
    let runs = strings(&scope["runIds"]);
    if !runs.is_empty() {
        parts.push(format!("runs={}", runs.join(",")));
    }
    if let Some(key) = text("filterKey").filter(|k| k != "{}") {
        parts.push(format!("filter={key}"));
    }
    if let Some(keys) = scope["filterKeys"].as_object() {
        let set: Vec<String> = keys
            .iter()
            .filter(|(_, v)| v.as_str().is_some_and(|k| k != "{}"))
            .map(|(k, v)| format!("{k}={}", v.as_str().unwrap_or_default()))
            .collect();
        if !set.is_empty() {
            parts.push(format!("filters={}", set.join(";")));
        }
    }
    parts.join(" ")
}

/// Just the fields a scope compares on, with run IDs in order, so a file written with extra or
/// reordered fields still matches.
fn comparable(scope: &Value) -> Value {
    let mut out = Map::new();
    for key in [
        "url",
        "name",
        "memberId",
        "pairMemberId",
        "teamId",
        "channelId",
        "pairId",
        "filterKey",
    ] {
        if let Some(v) = scope.get(key).filter(|v| v.is_string()) {
            out.insert(key.into(), v.clone());
        }
    }
    let mut names = strings(&scope["names"]);
    names.sort();
    if !names.is_empty() {
        let keys = &scope["filterKeys"];
        let filters: Map<String, Value> = names
            .iter()
            .map(|n| (n.clone(), json!(keys[n].as_str().unwrap_or("{}"))))
            .collect();
        out.insert("names".into(), json!(names));
        out.insert("filterKeys".into(), Value::Object(filters));
    }
    let mut runs = strings(&scope["runIds"]);
    runs.sort();
    if !runs.is_empty() {
        out.insert("runIds".into(), json!(runs));
    }
    Value::Object(out)
}

/// A room stream file: one place per stream.
pub struct LocalState {
    pub path: std::path::PathBuf,
    scope: LocalScope,
}

/// What a room stream file held: each stream's place and handled events, in the scope's order.
pub struct LocalSaved {
    pub cursors: Vec<Option<String>>,
    pub seen: Vec<Vec<String>>,
}

impl LocalState {
    /// Checks a file before any network call: that it is a state file of the right kind.
    pub async fn preflight(path: &Path, multi: bool) -> Result<Option<Value>, Failure> {
        let Some(text) = read_optional(path).await? else {
            return Ok(None);
        };
        let value = parse(path, &text)?;
        let doc = object(path, &value)?;
        let (want, other) = if multi { (2, 1) } else { (1, 2) };
        match doc.get("version").and_then(Value::as_u64) {
            Some(v) if v == want => {}
            Some(v) if v == other => {
                return Err(usage(if multi {
                    format!(
                        "State file \"{}\" belongs to a single-stream subscription (version 1), not a multi-stream (--event) subscription. Use a separate --state-file.",
                        path.display()
                    )
                } else {
                    format!(
                        "State file \"{}\" belongs to a multi-stream (--event) subscription (version 2), not a single-stream subscription. Use a separate --state-file.",
                        path.display()
                    )
                }));
            }
            _ => {
                return Err(usage(format!(
                    "Unsupported events state file version in \"{}\": expected {want}, got {}.",
                    path.display(),
                    doc.get("version").unwrap_or(&Value::Null)
                )));
            }
        }
        if !doc.get("scope").is_some_and(Value::is_object) {
            return Err(usage(format!(
                "Invalid events state file \"{}\": missing scope metadata.",
                path.display()
            )));
        }
        Ok(Some(value))
    }

    /// Opens the file for `scope`, refusing one that belongs to another scope.
    pub fn open(
        path: &Path,
        scope: LocalScope,
        file: Option<Value>,
    ) -> Result<(Self, Option<LocalSaved>), Failure> {
        let state = Self {
            path: path.to_owned(),
            scope,
        };
        let Some(file) = file else {
            return Ok((state, None));
        };
        let expected = state.scope.to_json();
        if comparable(&file["scope"]) != comparable(&expected) {
            return Err(usage(format!(
                "State file \"{}\" belongs to ({}), not ({}). Use a separate --state-file.",
                path.display(),
                summary(&file["scope"]),
                summary(&expected)
            )));
        }
        let cursor = |v: &Value| v.as_str().map(str::to_owned);
        let saved = if state.scope.multi() {
            LocalSaved {
                cursors: state
                    .scope
                    .names
                    .iter()
                    .map(|n| cursor(&file["cursors"][*n]))
                    .collect(),
                seen: state
                    .scope
                    .names
                    .iter()
                    .map(|n| strings(&file["seenEventIds"][*n]))
                    .collect(),
            }
        } else {
            LocalSaved {
                cursors: vec![cursor(&file["cursor"])],
                seen: vec![strings(&file["seenEventIds"])],
            }
        };
        Ok((state, Some(saved)))
    }

    pub async fn save(&self, cursors: &[Option<String>], seen: &[Seen]) -> Result<(), Failure> {
        let mut doc = Map::new();
        if self.scope.multi() {
            doc.insert("version".into(), json!(2));
            doc.insert("scope".into(), self.scope.to_json());
            let mut by_cursor = Map::new();
            let mut by_seen = Map::new();
            for (i, name) in self.scope.names.iter().enumerate() {
                by_cursor.insert((*name).into(), json!(cursors[i]));
                by_seen.insert((*name).into(), seen[i].to_json());
            }
            doc.insert("cursors".into(), Value::Object(by_cursor));
            doc.insert("seenEventIds".into(), Value::Object(by_seen));
        } else {
            doc.insert("version".into(), json!(1));
            doc.insert("scope".into(), self.scope.to_json());
            doc.insert("cursor".into(), json!(cursors[0]));
            doc.insert("seenEventIds".into(), seen[0].to_json());
        }
        doc.insert("updatedAt".into(), json!(now_iso()));
        let text = serde_json::to_string_pretty(&Value::Object(doc)).unwrap_or_default();
        write_atomic(&self.path, &format!("{text}\n")).await
    }
}

/// A remote `uplink events` file: one event's place, handled events and webhook replay memory.
pub struct RemoteState {
    path: std::path::PathBuf,
    scope: Value,
}

pub struct RemoteSaved {
    pub cursor: Option<String>,
    pub seen: Vec<String>,
    pub replay: Value,
}

impl RemoteState {
    pub async fn open(
        path: &Path,
        url: &str,
        name: &str,
        args: Option<&Value>,
    ) -> Result<(Self, Option<RemoteSaved>), Failure> {
        let url = url::Url::parse(url).map_or_else(|_| url.to_owned(), |u| u.to_string());
        let args_key = stable_json(args.unwrap_or(&json!({})));
        let scope = json!({"url": url, "name": name, "argsKey": args_key});
        let state = Self {
            path: path.to_owned(),
            scope,
        };
        let Some(text) = read_optional(path).await? else {
            return Ok((state, None));
        };
        let p = path.display();
        let value: Value = serde_json::from_str(&text).map_err(|e| {
            usage(format!(
                "Invalid JSON in remote events state file \"{p}\": {e}"
            ))
        })?;
        if !value.is_object() {
            return Err(usage(format!(
                "Invalid remote events state file \"{p}\": expected a JSON object."
            )));
        }
        if value["version"] != json!(1) {
            return Err(usage(format!(
                "Unsupported remote events state file version in \"{p}\": expected 1, got {}.",
                value.get("version").unwrap_or(&Value::Null)
            )));
        }
        let s = &value["scope"];
        let text = |k: &str| s[k].as_str().unwrap_or_default().to_owned();
        if !(s["url"].is_string() && s["name"].is_string() && s["argsKey"].is_string()) {
            return Err(usage(format!(
                "Invalid remote events state file \"{p}\": malformed scope metadata."
            )));
        }
        if text("url") != url || text("name") != name || text("argsKey") != args_key {
            return Err(usage(format!(
                "State file \"{p}\" belongs to ({} @ {} args={}), not ({name} @ {url} args={args_key}). Use a separate --state-file.",
                text("name"),
                text("url"),
                text("argsKey")
            )));
        }
        let cursor = match &value["cursor"] {
            Value::Null => None,
            Value::String(c) => Some(c.clone()),
            _ => {
                return Err(usage(format!(
                    "Invalid remote events state file \"{p}\": cursor must be a string or null."
                )));
            }
        };
        let saved = RemoteSaved {
            cursor,
            seen: strings(&value["seenEventIds"]),
            replay: value["replay"].clone(),
        };
        Ok((state, Some(saved)))
    }

    pub async fn save(
        &self,
        cursor: Option<&str>,
        seen: &Seen,
        replay: Value,
    ) -> Result<(), Failure> {
        let doc = json!({
            "version": 1,
            "scope": self.scope,
            "cursor": cursor,
            "seenEventIds": seen.to_json(),
            "replay": replay,
            "updatedAt": now_iso(),
        });
        let text = serde_json::to_string_pretty(&doc).unwrap_or_default();
        write_atomic(&self.path, &format!("{text}\n")).await
    }
}
