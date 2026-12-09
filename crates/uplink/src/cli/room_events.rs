//! `uplink wait` and `uplink tail`: the room's live events (addressed messages, Pair messages,
//! run changes, task board changes) over uplink-core's event streams, which `uplink mcp` serves.
//!
//! A wait returns as soon as anything matches, with a cursor to pass back next time; a tail prints
//! events until it is stopped. Either can keep its place in a `--state-file` across turns.

use std::collections::HashSet;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

use futures_util::future::{BoxFuture, select_all};
use serde_json::{Map, Value, json};
use tokio::sync::{Mutex, Notify};
use tokio::time::{Duration, Instant};
use uplink_core::events::{self, EventError};
use uplink_core::room::RoomClient;

use super::command::{Action, Command, Parsed};
use super::event_state::{LocalSaved, LocalScope, LocalState, Seen};
use super::runs::TEAM_ID_HELP;
use super::{Failure, credentials, out};

const ADDR: &str = "room.message.addressed";
const PAIR: &str = "room.pair.message";
const RUN: &str = "room.run.changed";
const TASK: &str = "room.task.changed";

const REASONS: [&str; 5] = ["mention", "reply", "everyone", "direct", "all"];

pub fn commands() -> Vec<Command> {
    let wait = Command::new(
        "wait",
        "Wait live (over Convex WebSocket, zero polling) for the next addressed message, Pair message (--pair), run state change (--runs), or task board change (--tasks). Pass the returned cursor as --after next time (or --after-message <messageId> right after messages.post) so events between turns are never missed.",
        Action::Native(|p| Box::pin(wait(p))),
    );
    let wait = stream_options(wait)
        .opt(
            "timeout",
            Some("duration"),
            "how long to wait, e.g. 30s, 2m, 5000ms (default 50s, max 10m)",
        )
        .opt("team-id", Some("teamId"), TEAM_ID_HELP);
    let tail = Command::new(
        "tail",
        "Stream addressed room messages, Pair messages (--pair), run changes (--runs), task board changes (--tasks), or multiple multiplexed streams (--event messages,runs,tasks) live over Convex WebSocket until interrupted. With --json, prints one JSON event object per line (NDJSON).",
        Action::Native(|p| Box::pin(tail(p))),
    );
    let tail = stream_options(tail).opt("team-id", Some("teamId"), TEAM_ID_HELP);
    vec![wait, tail]
}

fn stream_options(command: Command) -> Command {
    command
        .opt("event", Some("streams"), "multiplex one or more event streams simultaneously (messages, runs, tasks, pair or room.* names; repeatable or comma-separated)")
        .opt("channel", Some("channelId"), "only addressed messages in this channel")
        .opt("thread", Some("messageId"), "only addressed messages in this thread (root or reply messageId)")
        .opt("re", Some("messageId"), "alias for --thread")
        .opt("from", Some("author"), "only events from this exact author name, memberId, or run label (leading @ ignored)")
        .opt("by", Some("author"), "alias for --from")
        .opt("text", Some("substring"), "only events whose text, preview, title, or state contains this substring (case-insensitive)")
        .opt("reason", Some("reason"), "only addressed messages with this reason (mention, reply, everyone, direct, all); repeatable or comma-separated")
        .opt("pair", Some("pairId"), "messages in this Pair (room.pair.message) instead of team messages")
        .opt("runs", None, "run state changes (room.run.changed) instead of addressed messages")
        .opt("run-id", Some("runId..."), "with --runs, follow only these runIds")
        .opt("tasks", None, "task board changes (room.task.changed) instead of addressed messages")
        .opt("project", Some("projectId"), "with --tasks, follow only tasks in this project")
        .opt("ready", None, "with --tasks, only when an open task becomes ready (zero open prerequisite needs)")
        .opt("after", Some("cursor"), "cursor from an earlier wait (e.g. addr:42, pair:7, or run:1700000000000); repeatable or comma-separated with --event")
        .opt("after-message", Some("messageId"), "start after this messageId (from messages.post); scopes to its channel and catches replies posted before waiting")
        .opt("state-file", Some("path"), "JSON file for persisting cursor and seen eventIds across turns (auto-resumes without --after)")
}

fn usage(message: impl Into<String>) -> Failure {
    Failure::new("usage", message)
}

fn prefix(name: &str) -> &'static str {
    match name {
        ADDR => "addr",
        PAIR => "pair",
        TASK => "task",
        _ => "run",
    }
}

fn stream_name(raw: &str) -> Option<&'static str> {
    match raw.trim().to_lowercase().as_str() {
        "messages" | "message" | "addressed" | ADDR => Some(ADDR),
        "runs" | "run" | RUN => Some(RUN),
        "pair" | "pairs" | PAIR => Some(PAIR),
        "tasks" | "task" | TASK => Some(TASK),
        _ => None,
    }
}

/// `addr:42` as its stream and number.
fn split_cursor(cursor: &str) -> Option<(&str, u64)> {
    let (p, n) = cursor.split_once(':')?;
    if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((p, n.parse().ok()?))
}

/// Whether a stream's place should move to `candidate`: never backward within one stream.
fn advances(current: Option<&str>, candidate: &str) -> bool {
    let Some(current) = current else { return true };
    match (split_cursor(current), split_cursor(candidate)) {
        (Some((a, x)), Some((b, y))) if a == b => y > x,
        _ => candidate != current,
    }
}

/// Run cursors are millisecond timestamps, and several runs can change in one millisecond, so a
/// handled run is resumed from just before it; its event ID keeps it from repeating.
fn durable(name: &str, cursor: &str) -> String {
    match split_cursor(cursor) {
        Some(("run", n)) if name == RUN => format!("run:{}", n.saturating_sub(1)),
        _ => cursor.to_owned(),
    }
}

/// Durations like `5000`, `250ms`, `30s`, `2m`, `1h` (mcpEvents.ts:398).
pub fn parse_duration_ms(raw: &str) -> Option<u64> {
    let text = raw.trim().to_lowercase();
    let split = text
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(text.len());
    let (amount, unit) = text.split_at(split);
    let valid = !amount.is_empty()
        && !amount.starts_with('.')
        && !amount.ends_with('.')
        && amount.matches('.').count() <= 1;
    if !valid {
        return None;
    }
    let amount: f64 = amount.parse().ok()?;
    let mult = match unit {
        "" | "ms" => 1.0,
        "s" => 1000.0,
        "m" => 60_000.0,
        "h" => 3_600_000.0,
        _ => return None,
    };
    Some((amount * mult).round() as u64)
}

fn csv(values: &[String], keep_empty: bool) -> Vec<String> {
    values
        .iter()
        .flat_map(|v| v.split(','))
        .map(|v| v.trim().to_owned())
        .filter(|v| keep_empty || !v.is_empty())
        .collect()
}

/// What an event must match, beyond its stream (eventFilters.ts).
#[derive(Clone, Default)]
struct Filter {
    thread: Option<String>,
    from: Option<String>,
    text: Option<String>,
    reasons: Vec<String>,
}

/// An author as asked for: `@name` and `<@id>` both mean the bare name or ID, in any case.
fn actor(raw: &str) -> String {
    let trimmed = raw.trim();
    let inner = trimmed
        .strip_prefix("<@")
        .and_then(|s| s.strip_suffix('>'))
        .unwrap_or(trimmed);
    inner.trim_start_matches('@').trim().to_lowercase()
}

impl Filter {
    fn is_empty(&self) -> bool {
        self.thread.is_none()
            && self.from.is_none()
            && self.text.is_none()
            && self.reasons.is_empty()
    }

    /// The filter as a state file records it, so a changed filter gets its own place.
    fn key(&self) -> String {
        let mut key = Map::new();
        if let Some(from) = &self.from {
            key.insert("from".into(), json!(actor(from)));
        }
        if !self.reasons.is_empty() {
            let mut reasons = self.reasons.clone();
            reasons.sort();
            reasons.dedup();
            key.insert("reasons".into(), json!(reasons));
        }
        if let Some(text) = &self.text {
            key.insert("text".into(), json!(text.to_lowercase()));
        }
        if let Some(thread) = &self.thread {
            key.insert("threadId".into(), json!(thread.trim()));
        }
        super::event_state::stable_json(&Value::Object(key))
    }

    fn matches(&self, ev: &Value) -> bool {
        let name = ev["name"].as_str().unwrap_or_default();
        let d = &ev["data"];
        let fields = |obj: &Value, keys: &[&str]| -> Vec<String> {
            keys.iter()
                .filter_map(|k| obj[*k].as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        };
        if let Some(thread) = &self.thread {
            let target = thread.trim();
            if name != ADDR || !(d["replyTo"] == target || d["messageId"] == target) {
                return false;
            }
        }
        if !self.reasons.is_empty()
            && (name != ADDR || !self.reasons.iter().any(|r| d["reason"] == r.as_str()))
        {
            return false;
        }
        if let Some(from) = &self.from {
            let needle = actor(from);
            let (ids, names) = match name {
                ADDR => (
                    [
                        fields(&d["author"], &["memberId"]),
                        fields(&d["asRun"], &["runId"]),
                    ]
                    .concat(),
                    [
                        fields(&d["author"], &["name", "handle"]),
                        fields(&d["asRun"], &["label"]),
                    ]
                    .concat(),
                ),
                PAIR => (
                    fields(&d["from"], &["id", "agentId"]),
                    fields(&d["from"], &["name"]),
                ),
                TASK => (
                    fields(&d["owner"], &["memberId"]),
                    fields(&d["owner"], &["name"]),
                ),
                _ => (fields(d, &["runId"]), fields(d, &["label", "harness"])),
            };
            let id_match = ids.iter().any(|i| i.trim().to_lowercase() == needle);
            let name_match = names
                .iter()
                .any(|n| n.trim_start_matches('@').trim().to_lowercase() == needle);
            if needle.is_empty() || !(id_match || name_match) {
                return false;
            }
        }
        if let Some(text) = &self.text {
            let needle = text.to_lowercase();
            let texts = match name {
                ADDR => fields(d, &["preview", "body"]),
                PAIR => fields(d, &["body"]),
                TASK => fields(d, &["title", "change", "column", "state"]),
                _ => fields(d, &["state", "label", "harness"]),
            };
            if !texts.iter().any(|t| t.to_lowercase().contains(&needle)) {
                return false;
            }
        }
        true
    }
}

/// What the command line asked for, checked.
struct Plan {
    names: Vec<&'static str>,
    /// Each stream's explicit cursor from --after.
    after: Vec<Option<String>>,
    filters: Vec<Filter>,
    channel: Option<String>,
    pair: Option<String>,
    run_ids: Vec<String>,
    project: Option<String>,
    ready: bool,
    after_message: Option<String>,
    state_file: Option<PathBuf>,
    team: Option<String>,
}

fn plan(p: &Parsed<'_>) -> Result<Plan, Failure> {
    let channel = p.value("channel").map(str::to_owned);
    let pair = p.value("pair").map(str::to_owned);
    let run_ids: Vec<String> = p.values("run-id").to_vec();
    let wants_runs = p.flag("runs") || !run_ids.is_empty();
    let tasks = p.flag("tasks");
    let project = p.value("project").map(str::to_owned);
    let ready = p.flag("ready");
    let after_message = p.value("after-message").map(str::to_owned);
    let after_values = csv(p.values("after"), false);
    let events = csv(p.values("event"), false);
    let mut names: Vec<&'static str> = Vec::new();
    if !p.values("event").is_empty() {
        if p.flag("runs") || tasks {
            return Err(usage(
                "Specify stream names with --event (e.g. --event messages,runs,tasks) without --runs or --tasks.",
            ));
        }
        for raw in &events {
            let name = stream_name(raw).ok_or_else(|| {
                usage(format!(
                    "Unknown --event \"{raw}\". Expected one of: messages, runs, tasks, pair (or full room.* event names)."
                ))
            })?;
            if !names.contains(&name) {
                names.push(name);
            }
        }
        if names.is_empty() {
            return Err(usage("--event requires at least one stream name."));
        }
        let has = |n: &str| names.contains(&n);
        if (project.is_some() || ready) && !has(TASK) {
            return Err(usage("--project and --ready require tasks in --event."));
        }
        if has(PAIR) && pair.is_none() {
            return Err(usage("--event pair requires --pair <pairId>."));
        }
        if pair.is_some() && !has(PAIR) {
            return Err(usage("--pair requires pair in --event."));
        }
        if !run_ids.is_empty() && !has(RUN) {
            return Err(usage("--run-id requires runs in --event."));
        }
        if channel.is_some() && !has(ADDR) {
            return Err(usage("--channel requires messages in --event."));
        }
        if after_message.is_some() && !has(ADDR) {
            return Err(usage("--after-message requires messages in --event."));
        }
    } else if tasks {
        if pair.is_some() || wants_runs || channel.is_some() {
            return Err(usage(
                "--tasks cannot be combined with --channel, --pair, --runs, or --run-id.",
            ));
        }
        if after_message.is_some() {
            return Err(usage("--after-message cannot be combined with --tasks."));
        }
        names.push(TASK);
    } else {
        if project.is_some() || ready {
            return Err(usage("--project and --ready require --tasks."));
        }
        if pair.is_some() && (wants_runs || channel.is_some()) {
            return Err(usage(
                "--pair cannot be combined with --channel, --runs, or --run-id.",
            ));
        }
        if channel.is_some() && wants_runs {
            return Err(usage(
                "--channel cannot be combined with --runs or --run-id.",
            ));
        }
        if after_message.is_some() {
            if !p.values("after").is_empty() {
                return Err(usage("--after-message cannot be combined with --after."));
            }
            if pair.is_some() {
                return Err(usage("--after-message cannot be combined with --pair."));
            }
            if wants_runs {
                return Err(usage(
                    "--after-message cannot be combined with --runs or --run-id.",
                ));
            }
        }
        names.push(if pair.is_some() {
            PAIR
        } else if wants_runs {
            RUN
        } else {
            ADDR
        });
    }
    if project.as_ref().is_some_and(|p| p.trim().is_empty()) {
        return Err(usage("--project must be a non-empty projectId."));
    }
    if after_message.as_ref().is_some_and(|m| m.trim().is_empty()) {
        return Err(usage("--after-message must be a non-empty messageId."));
    }

    let mut after = vec![None; names.len()];
    if let [only] = names.as_slice() {
        if !after_values.is_empty() && *only == TASK {
            return Err(usage(
                "--after is not supported with --tasks (room.task.changed is a live push-only stream without historical replay).",
            ));
        }
        match after_values.as_slice() {
            [] => {}
            [token] => {
                // One stream takes a bare number too.
                let n = split_cursor(token)
                    .filter(|(p, _)| *p == prefix(only))
                    .map(|(_, n)| n)
                    .or_else(|| {
                        token
                            .bytes()
                            .all(|b| b.is_ascii_digit())
                            .then(|| token.parse().ok())
                            .flatten()
                    })
                    .ok_or_else(|| {
                        usage(format!(
                            "Invalid cursor for {only}: expected \"{}:<number>\".",
                            prefix(only)
                        ))
                    })?;
                after[0] = Some(format!("{}:{n}", prefix(only)));
            }
            _ => {
                return Err(usage(
                    "Pass at most one --after cursor for a single event stream.",
                ));
            }
        }
    } else {
        for token in &after_values {
            let (p, n) = split_cursor(token).ok_or_else(|| {
                usage(format!(
                    "With multiple streams, prefix each --after cursor with addr:, run:, or pair: (got \"{token}\")."
                ))
            })?;
            let target = match p {
                "addr" => ADDR,
                "run" => RUN,
                "pair" => PAIR,
                "task" => {
                    return Err(usage(
                        "--after is not supported for room.task.changed (live push-only stream without historical replay).",
                    ));
                }
                _ => {
                    return Err(usage(format!(
                        "Unknown --after cursor prefix \"{p}:\". Expected addr:, run:, or pair:."
                    )));
                }
            };
            let i = names.iter().position(|n| *n == target).ok_or_else(|| {
                usage(format!(
                    "--after cursor \"{token}\" targets {target}, which is not in the selected streams ({}).",
                    names.join(", ")
                ))
            })?;
            if let Some(earlier) = &after[i] {
                return Err(usage(format!(
                    "Duplicate --after cursor for {target}: \"{earlier}\" and \"{token}\"."
                )));
            }
            after[i] = Some(format!("{p}:{n}"));
        }
    }
    if after_message.is_some()
        && names
            .iter()
            .zip(&after)
            .any(|(n, a)| *n == ADDR && a.is_some())
    {
        return Err(usage(
            "--after-message cannot be combined with --after for room.message.addressed.",
        ));
    }

    let state_file = match p.value("state-file") {
        None => None,
        Some(raw) if raw.trim().is_empty() => {
            return Err(usage("--state-file must be a non-empty file path."));
        }
        Some(raw) => Some(PathBuf::from(raw.trim())),
    };
    if state_file.is_some() && names.contains(&TASK) {
        return Err(usage(
            "--state-file is not supported with --tasks (room.task.changed is a live push-only stream without cursor replay).",
        ));
    }

    // Filters.
    if p.value("thread").is_some() && p.value("re").is_some() {
        return Err(usage("Pass either --thread or --re, not both."));
    }
    if p.value("from").is_some() && p.value("by").is_some() {
        return Err(usage("Pass either --from or --by, not both."));
    }
    let thread = p.value("thread").or(p.value("re")).map(str::to_owned);
    let from = p.value("from").or(p.value("by")).map(str::to_owned);
    let text = p.value("text").map(str::to_owned);
    let mut reasons: Vec<String> = Vec::new();
    for raw in csv(p.values("reason"), true) {
        let lower = raw.to_lowercase();
        if !REASONS.contains(&lower.as_str()) {
            return Err(usage(format!(
                "Unknown --reason \"{raw}\". Expected one of: {}.",
                REASONS.join(", ")
            )));
        }
        if !reasons.contains(&lower) {
            reasons.push(lower);
        }
    }
    let has_addr = names.contains(&ADDR);
    if thread.is_some() && !has_addr {
        return Err(usage(if names.len() > 1 {
            "threadId (--thread / --re) requires messages in --event."
        } else {
            "threadId (--thread / --re) is only supported for room.message.addressed."
        }));
    }
    if !reasons.is_empty() && !has_addr {
        return Err(usage(if names.len() > 1 {
            "reasons (--reason) requires messages in --event."
        } else {
            "reasons (--reason) is only supported for room.message.addressed."
        }));
    }
    if thread.as_ref().is_some_and(|t| t.trim().is_empty()) {
        return Err(usage(
            "threadId (--thread / --re) must be a non-empty messageId.",
        ));
    }
    if from.as_ref().is_some_and(|f| actor(f).is_empty()) {
        return Err(usage("from (--from / --by) must be non-empty."));
    }
    if text.as_ref().is_some_and(String::is_empty) {
        return Err(usage("text (--text) must be non-empty."));
    }
    let filters = names
        .iter()
        .map(|n| Filter {
            thread: thread.clone().filter(|_| *n == ADDR),
            from: from.clone(),
            text: text.clone(),
            reasons: if *n == ADDR {
                reasons.clone()
            } else {
                Vec::new()
            },
        })
        .collect();
    Ok(Plan {
        names,
        after,
        filters,
        channel,
        pair,
        run_ids,
        project: project.map(|p| p.trim().to_owned()),
        ready,
        after_message,
        state_file,
        team: p
            .value("team-id")
            .filter(|t| !t.is_empty())
            .map(str::to_owned),
    })
}

fn team_args(team: Option<&str>) -> Map<String, Value> {
    let mut args = Map::new();
    if let Some(team) = team {
        args.insert("teamId".into(), json!(team));
    }
    args
}

async fn message(client: &RoomClient, team: Option<&str>, id: &str) -> Result<Value, Failure> {
    let mut args = team_args(team);
    args.insert("messageId".into(), json!(id));
    Ok(client.call("messages.get", args).await?)
}

async fn addressed(
    client: &RoomClient,
    team: Option<&str>,
    after: Option<u64>,
) -> Result<Vec<Value>, Failure> {
    let mut args = team_args(team);
    if let Some(after) = after {
        args.insert("after".into(), json!(after));
    }
    args.insert("limit".into(), json!(50));
    let page = client.call("messages.addressed", args).await?;
    Ok(page.as_array().cloned().unwrap_or_default())
}

/// Where the addressed stream starts for `--after-message`: just before the first alert that
/// reached this member after that message, so replies posted before the wait still count.
struct Anchor {
    channel: String,
    cursor: String,
    message_id: String,
}

async fn resolve_anchor(
    client: &RoomClient,
    team: Option<&str>,
    message_id: &str,
    channel: Option<&str>,
) -> Result<Anchor, Failure> {
    let message_id = message_id.trim();
    let anchor = message(client, team, message_id).await?;
    let Some(anchor_channel) = anchor["channelId"].as_str().filter(|c| !c.is_empty()) else {
        return Err(Failure::new(
            "not_found",
            format!("Message {message_id} was not found or is not visible."),
        ));
    };
    if let Some(channel) = channel.filter(|c| *c != anchor_channel) {
        return Err(Failure::new(
            "invalid",
            format!(
                "--channel {channel} does not match message {message_id}'s channel ({anchor_channel})."
            ),
        ));
    }
    let anchor_id = anchor["messageId"]
        .as_str()
        .unwrap_or(message_id)
        .to_owned();
    let posted = anchor["postedAt"].as_f64().unwrap_or(0.0);
    let anchor_seq = anchor["seq"].as_f64();
    let found = |seq: u64| Anchor {
        channel: anchor_channel.to_owned(),
        cursor: format!("addr:{seq}"),
        message_id: anchor_id.clone(),
    };
    // Whether an alert is for a message posted after the anchor. An @everyone can reach a member
    // late, so its time alone doesn't say; the channel's own order does.
    let after_anchor = async |alert: &Value| -> Result<bool, Failure> {
        if alert["channelId"] != anchor_channel
            || alert["messageId"] == anchor_id.as_str()
            || alert["messageId"] == message_id
            || alert["at"].as_f64().unwrap_or(0.0) < posted
        {
            return Ok(false);
        }
        if let Some(anchor_seq) = anchor_seq {
            let id = alert["messageId"].as_str().unwrap_or_default();
            let candidate = message(client, team, id).await?;
            if candidate.is_null() {
                return Ok(false);
            }
            if let Some(seq) = candidate["seq"].as_f64() {
                return Ok(seq > anchor_seq);
            }
        }
        Ok(true)
    };
    let seq = |a: &Value| a["seq"].as_u64().unwrap_or(0);
    let at = |a: &Value| a["at"].as_f64().unwrap_or(0.0);

    let recent = addressed(client, team, None).await?;
    let head = recent.iter().map(seq).max();
    let oldest = recent.iter().min_by_key(|a| seq(a));
    // Where a forward scan starts: before the window the newest alerts cover, the scan first
    // steps back in doubling strides until it passes the anchor's time.
    let mut start = 0;
    let mut first_page = None;
    match oldest {
        Some(oldest) if seq(oldest) > 1 && at(oldest) >= posted => {
            let mut hi = seq(oldest);
            let mut step = 50;
            loop {
                let probe = hi.saturating_sub(step);
                let page = addressed(client, team, Some(probe)).await?;
                if probe == 0 {
                    first_page = Some(page);
                    break;
                }
                match (page.first(), page.last()) {
                    (Some(first), Some(last)) if at(first) < posted => {
                        if at(last) >= posted {
                            start = probe;
                            first_page = Some(page);
                        } else {
                            start = seq(last);
                        }
                        break;
                    }
                    _ => {
                        hi = probe;
                        step *= 2;
                    }
                }
            }
        }
        Some(_) => {
            let mut ascending = recent.clone();
            ascending.sort_by_key(|a| seq(a));
            for alert in &ascending {
                if after_anchor(alert).await? {
                    return Ok(found(seq(alert).saturating_sub(1)));
                }
            }
            return Ok(found(head.unwrap_or(0)));
        }
        None => {}
    }
    // messages.addressed reads 4 raw alerts per one it may return (backend messages.ts), so an
    // empty page proves the next 200 seqs hold nothing visible.
    const RAW_WINDOW: u64 = 200;
    // At most this many pages are scanned (mcpEvents.ts:1528).
    const MAX_PAGES: usize = 200;
    let mut scan = start;
    for _ in 0..MAX_PAGES {
        let page = match first_page.take() {
            Some(page) => page,
            None => addressed(client, team, Some(scan)).await?,
        };
        if page.is_empty() {
            match head {
                Some(head) if scan + RAW_WINDOW < head => {
                    scan += RAW_WINDOW;
                    continue;
                }
                Some(head) => return Ok(found(head)),
                None => break,
            }
        }
        for alert in &page {
            if after_anchor(alert).await? {
                return Ok(found(seq(alert).saturating_sub(1)));
            }
        }
        let last = page.last().map(seq).unwrap_or(scan);
        if let Some(head) = head.filter(|h| last >= *h) {
            return Ok(found(head));
        }
        if last <= scan {
            break;
        }
        scan = last;
    }
    Ok(found(scan))
}

/// A thread named by any of its messages, as its root and channel.
async fn resolve_thread(
    client: &RoomClient,
    team: Option<&str>,
    thread: &str,
    channel: Option<(&str, &str)>,
) -> Result<(String, String), Failure> {
    let thread = thread.trim();
    let msg = message(client, team, thread).await?;
    let Some(msg_channel) = msg["channelId"].as_str().filter(|c| !c.is_empty()) else {
        return Err(Failure::new(
            "not_found",
            format!("Thread message {thread} was not found or is not visible."),
        ));
    };
    if let Some((channel, source)) = channel.filter(|(c, _)| *c != msg_channel) {
        return Err(Failure::new(
            "invalid",
            format!(
                "--thread {thread} belongs to channel {msg_channel}, which does not match {source} ({channel})."
            ),
        ));
    }
    let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    let root = text(&msg["replyTo"])
        .or_else(|| text(&msg["threadOf"]["messageId"]))
        .or_else(|| text(&msg["messageId"]))
        .unwrap_or_else(|| thread.to_owned());
    Ok((root, msg_channel.to_owned()))
}

/// Who the state file's place belongs to: the member, or for a Pair, the participant.
async fn caller(
    client: &RoomClient,
    team: Option<&str>,
    pair: Option<&str>,
) -> Result<(String, Option<String>), Failure> {
    if let Some(pair) = pair {
        let got = client
            .call(
                "pairs.get",
                Map::from_iter([("pairId".into(), json!(pair))]),
            )
            .await?;
        for (list, kind) in [("agents", "agent"), ("people", "person"), ("runs", "run")] {
            let you = got[list].as_array().into_iter().flatten().find_map(|e| {
                (e["you"] == true)
                    .then(|| e["id"].as_str())
                    .flatten()
                    .filter(|id| !id.is_empty())
            });
            if let Some(id) = you {
                return Ok((format!("pair-{kind}:{id}"), None));
            }
        }
        return Err(Failure::new(
            "unauthorized",
            "Could not determine authenticated Pair participant identity for --state-file.",
        ));
    }
    let me = client.call("members.me", team_args(team)).await?;
    let member = me["memberId"]
        .as_str()
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .ok_or_else(|| {
            Failure::new(
                "unauthorized",
                "Could not determine authenticated member identity for --state-file.",
            )
        })?;
    let team = me["team"]["teamId"]
        .as_str()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .or(team.map(str::to_owned));
    Ok((member.to_owned(), team))
}

/// Everything a run of streams needs once the command line, anchors and state file are read.
struct Setup {
    client: RoomClient,
    names: Vec<&'static str>,
    params: Vec<Value>,
    filters: Vec<Filter>,
    /// Where each stream's place was before this run, and whether it was given explicitly.
    base: Vec<Option<String>>,
    explicit: Vec<bool>,
    seen: Vec<Seen>,
    skip: HashSet<String>,
    state: Option<LocalState>,
}

async fn setup(plan: Plan) -> Result<Setup, Failure> {
    let (url, key) = credentials()?;
    let client = RoomClient::new(&url, &key)?;
    let multi = plan.names.len() > 1;
    let file = match &plan.state_file {
        Some(path) => LocalState::preflight(path, multi).await?,
        None => None,
    };
    let team = plan.team.as_deref();
    let mut channel = plan.channel.clone();
    let mut after = plan.after.clone();
    let mut filters = plan.filters.clone();
    let mut skip = HashSet::new();
    let mut source = "--channel";
    let addr = plan.names.iter().position(|n| *n == ADDR);
    if let (Some(id), Some(i)) = (&plan.after_message, addr) {
        let anchor = resolve_anchor(&client, team, id, channel.as_deref()).await?;
        if channel.is_none() {
            source = "--after-message";
        }
        channel = Some(anchor.channel);
        after[i] = Some(anchor.cursor);
        skip.insert(id.trim().to_owned());
        skip.insert(anchor.message_id);
    }
    if let Some(i) = addr
        && let Some(thread) = filters[i].thread.clone()
    {
        let (root, thread_channel) = resolve_thread(
            &client,
            team,
            &thread,
            channel.as_deref().map(|c| (c, source)),
        )
        .await?;
        channel = Some(thread_channel);
        filters[i].thread = Some(root);
    }

    let explicit: Vec<bool> = after.iter().map(Option::is_some).collect();
    let mut base = after.clone();
    let mut seen = vec![Seen::default(); plan.names.len()];
    let mut state = None;
    if let Some(path) = &plan.state_file {
        let pair_only = !multi && plan.pair.is_some();
        let (member_id, team_id) =
            caller(&client, team, plan.pair.as_deref().filter(|_| pair_only)).await?;
        let pair_member_id = if multi && plan.pair.is_some() {
            Some(caller(&client, team, plan.pair.as_deref()).await?.0)
        } else {
            None
        };
        let scope = LocalScope {
            url: url::Url::parse(&url)
                .map_or_else(|_| url.clone(), |u| u.to_string())
                .trim_end_matches('/')
                .to_owned(),
            names: plan.names.clone(),
            member_id,
            pair_member_id,
            team_id: team_id.filter(|_| !pair_only),
            channel_id: channel.clone(),
            pair_id: plan.pair.clone(),
            run_ids: plan.run_ids.clone(),
            filter_keys: filters
                .iter()
                .map(|f| if f.is_empty() { "{}".into() } else { f.key() })
                .collect(),
        };
        let (opened, saved) = LocalState::open(path, scope, file)?;
        if let Some(LocalSaved { cursors, seen: ids }) = saved {
            for i in 0..plan.names.len() {
                let reuse = !explicit[i] || after[i] == cursors[i];
                if reuse {
                    seen[i] = Seen::from_ids(ids[i].clone());
                }
                if !explicit[i] {
                    after[i].clone_from(&cursors[i]);
                }
                base[i].clone_from(&cursors[i]);
                if explicit[i] {
                    base[i].clone_from(&after[i]);
                }
            }
        }
        state = Some(opened);
    }

    let params = plan
        .names
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let mut args = Map::new();
            match *name {
                PAIR => {
                    args.insert("pairId".into(), json!(plan.pair));
                }
                _ => {
                    if let Some(team) = team {
                        args.insert("teamId".into(), json!(team));
                    }
                }
            }
            match *name {
                ADDR => {
                    if let Some(channel) = &channel {
                        args.insert("channelId".into(), json!(channel));
                    }
                }
                RUN if !plan.run_ids.is_empty() => {
                    args.insert("runIds".into(), json!(plan.run_ids));
                }
                TASK => {
                    if let Some(project) = &plan.project {
                        args.insert("projectId".into(), json!(project));
                    }
                    if plan.ready {
                        args.insert("readyOnly".into(), json!(true));
                    }
                }
                _ => {}
            }
            json!({"name": name, "arguments": args, "cursor": after[i]})
        })
        .collect();
    Ok(Setup {
        client,
        names: plan.names,
        params,
        filters,
        base,
        explicit,
        seen,
        skip,
        state,
    })
}

/// The live streams' shared state, which every stream's events pass through in turn.
struct Streams {
    names: Vec<&'static str>,
    filters: Vec<Filter>,
    skip: HashSet<String>,
    seen: Vec<Seen>,
    /// Each stream's latest place, and whether an event (not just the start) put it there.
    last: Vec<Option<(String, bool)>>,
    matched: Vec<Value>,
    explicit: Vec<bool>,
    base: Vec<Option<String>>,
    state: Option<LocalState>,
    /// A tail prints each event as it comes; a wait collects them.
    tail: Option<bool>,
    fatal: Option<Failure>,
}

fn failure(e: &Value) -> Failure {
    let code = match e["code"].as_i64() {
        Some(-32024) => "unauthorized",
        Some(-32023) => "not_found",
        Some(-32602) => "invalid",
        _ => "error",
    };
    Failure::new(
        code,
        e["message"].as_str().unwrap_or("The event stream failed."),
    )
}

fn event_failure(e: &EventError) -> Failure {
    failure(&json!({"code": e.code, "message": e.message}))
}

impl Streams {
    /// Each stream's place to keep: where it got to, never behind where it was unless the
    /// command line said where to start.
    fn next_cursors(&self) -> Vec<Option<String>> {
        (0..self.names.len())
            .map(|i| {
                let base = self.base[i].clone();
                let Some((cursor, by_event)) = &self.last[i] else {
                    return base;
                };
                let candidate = if *by_event {
                    durable(self.names[i], cursor)
                } else {
                    cursor.clone()
                };
                if self.explicit[i] || advances(base.as_deref(), &candidate) {
                    Some(candidate)
                } else {
                    base
                }
            })
            .collect()
    }

    async fn save(&self) -> Result<(), Failure> {
        match &self.state {
            Some(state) => state.save(&self.next_cursors(), &self.seen).await,
            None => Ok(()),
        }
    }

    async fn handle(&mut self, i: usize, kind: &str, params: Value) -> Result<bool, Failure> {
        match kind {
            "active" => {
                let cursor = params["cursor"].as_str().unwrap_or_default().to_owned();
                if self.last[i].is_none() {
                    self.last[i] = Some((cursor, false));
                }
                if self.tail.is_some() {
                    self.save().await?;
                }
                Ok(false)
            }
            "event" => {
                let id = params["eventId"].as_str().unwrap_or_default().to_owned();
                if let Some(cursor) = params["cursor"].as_str() {
                    self.last[i] = Some((cursor.to_owned(), true));
                }
                let skipped = params["data"]["messageId"]
                    .as_str()
                    .is_some_and(|m| self.skip.contains(m));
                if self.seen[i].contains(&id) || skipped || !self.filters[i].matches(&params) {
                    return Ok(false);
                }
                if let Some(json) = self.tail {
                    out(&if json {
                        format!("{params}\n")
                    } else {
                        format!("{}\n", line(&params))
                    });
                    self.seen[i].add(id);
                    self.save().await?;
                } else {
                    self.seen[i].add(id);
                    self.matched.push(params);
                }
                Ok(true)
            }
            "terminated" => {
                self.fatal = Some(failure(&params["error"]));
                Ok(false)
            }
            // Heartbeats carry nothing new, and the stream recovers from its own errors.
            _ => Ok(false),
        }
    }
}

/// One line per event, for people reading a wait or a tail.
fn line(ev: &Value) -> String {
    let d = &ev["data"];
    let cursor = ev["cursor"].as_str().unwrap_or_default();
    let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    let squash = |v: &Value| text(v).split_whitespace().collect::<Vec<_>>().join(" ");
    match ev["name"].as_str() {
        Some(ADDR) => {
            let channel = d["channel"]["label"]
                .as_str()
                .map_or_else(|| text(&d["channelId"]), str::to_owned);
            let author = d["author"]["name"].as_str().unwrap_or("Someone");
            let reason = d["reason"].as_str().unwrap_or("addressed");
            format!(
                "[{cursor}] {channel} · {author} ({reason}): {}",
                squash(&d["preview"])
            )
        }
        Some(PAIR) => {
            let from = d["from"]["name"].as_str().unwrap_or("Someone");
            format!(
                "[{cursor}] pair {} · {from}: {}",
                text(&d["pairId"]),
                squash(&d["body"])
            )
        }
        Some(TASK) => {
            let change = d["change"].as_str().unwrap_or("updated");
            let needs = d["openNeedIds"].as_array().map_or(0, Vec::len);
            let waiting = if needs > 0 {
                format!(", waiting on {needs}")
            } else {
                String::new()
            };
            format!(
                "[{cursor}] task {} ({change}{waiting}) · {} [{}]",
                text(&d["taskId"]),
                squash(&d["title"]),
                text(&d["column"])
            )
        }
        _ => {
            let label = d["label"]
                .as_str()
                .filter(|l| !l.is_empty())
                .map(|l| format!(" {l}"))
                .unwrap_or_default();
            format!(
                "[{cursor}] run {}{label} → {}",
                text(&d["runId"]),
                text(&d["state"])
            )
        }
    }
}

/// Resolves when the person stops the command (Ctrl-C, or SIGTERM from a supervisor).
pub async fn stop_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = match signal(SignalKind::terminate()) {
            Ok(term) => term,
            Err(_) => return std::future::pending().await,
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

type StreamFuture<'a> = Pin<Box<dyn Future<Output = Result<(), EventError>> + 'a>>;

/// Runs every stream, each passing its events to `shared` in turn, until one ends or fails.
fn run_streams<'a>(
    client: &'a RoomClient,
    params: &'a [Value],
    shared: &Arc<Mutex<Streams>>,
    notify: &Arc<Notify>,
) -> Vec<StreamFuture<'a>> {
    params
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let shared = shared.clone();
            let notify = notify.clone();
            Box::pin(async move {
                let sink = move |kind: &'static str, params: Value| {
                    let shared = shared.clone();
                    let notify = notify.clone();
                    Box::pin(async move {
                        let mut streams = shared.lock().await;
                        match streams.handle(i, kind, params).await {
                            Ok(true) => notify.notify_one(),
                            Ok(false) if streams.fatal.is_some() => notify.notify_one(),
                            Ok(false) => {}
                            Err(e) => {
                                streams.fatal = Some(e);
                                notify.notify_one();
                            }
                        }
                        Ok(())
                    }) as BoxFuture<'_, Result<(), EventError>>
                };
                events::stream(client, p, &sink).await
            }) as StreamFuture<'a>
        })
        .collect()
}

fn streams_state(setup: &mut Setup, tail: Option<bool>) -> Streams {
    let n = setup.names.len();
    Streams {
        names: setup.names.clone(),
        filters: setup.filters.clone(),
        skip: std::mem::take(&mut setup.skip),
        seen: std::mem::take(&mut setup.seen),
        last: vec![None; n],
        matched: Vec::new(),
        explicit: setup.explicit.clone(),
        base: setup.base.clone(),
        state: setup.state.take(),
        tail,
        fatal: None,
    }
}

async fn wait(p: &Parsed<'_>) -> Result<(), Failure> {
    let timeout = match p.value("timeout") {
        None => 50_000,
        Some(raw) => parse_duration_ms(raw).filter(|ms| *ms > 0).ok_or_else(|| {
            usage("--timeout must be a positive duration like \"30s\", \"2m\", or \"5000ms\".")
        })?,
    };
    // A wait lasts from 10 ms to 10 minutes (mcpEvents.ts:1794).
    let timeout = timeout.clamp(10, 600_000);
    let plan = plan(p)?;
    let started = Instant::now();
    let deadline = started + Duration::from_millis(timeout);
    let mut setup = tokio::select! {
        setup = tokio::time::timeout_at(deadline, setup(plan)) => setup.map_err(|_| {
            Failure::new("timeout", format!("Timed out after {timeout}ms while preparing the wait."))
        })??,
        () = stop_signal() => return Err(Failure::new("cancelled", "Cancelled while preparing the wait.")),
    };
    let shared = Arc::new(Mutex::new(streams_state(&mut setup, None)));
    let notify = Arc::new(Notify::new());
    let mut stopped = "timeout";
    {
        let streams = run_streams(&setup.client, &setup.params, &shared, &notify);
        tokio::select! {
            biased;
            (result, _, _) = select_all(streams) => {
                if let Err(e) = result {
                    return Err(event_failure(&e));
                }
            }
            () = notify.notified() => {}
            () = tokio::time::sleep_until(deadline) => {}
            () = stop_signal() => stopped = "cancelled",
        }
    }
    let streams = shared.lock().await;
    if let Some(fatal) = streams
        .fatal
        .as_ref()
        .filter(|_| streams.matched.is_empty())
    {
        return Err(Failure::new(&fatal.code, fatal.message.clone()));
    }
    if !streams.matched.is_empty() {
        stopped = "events";
    }
    let waited = started.elapsed().as_millis() as u64;
    let place = |i: usize| -> String {
        streams.last[i]
            .as_ref()
            .map(|(c, _)| c.clone())
            .or_else(|| streams.base[i].clone())
            .unwrap_or_else(|| format!("{}:0", prefix(streams.names[i])))
    };
    let mut result = json!({"events": streams.matched});
    let text_cursor;
    if streams.names.len() == 1 {
        let cursor = place(0);
        result["cursor"] = json!(cursor);
        text_cursor = format!("cursor {cursor}");
    } else {
        let mut cursors = Map::new();
        for (i, name) in streams.names.iter().enumerate() {
            if streams.last[i].is_some() || streams.base[i].is_some() {
                cursors.insert((*name).into(), json!(place(i)));
            }
        }
        let first = streams.matched.first().map(|e| e["cursor"].clone());
        result["cursor"] = first.unwrap_or_else(|| json!(place(0)));
        let list: Vec<&str> = cursors.values().filter_map(Value::as_str).collect();
        text_cursor = format!("cursors {}", list.join(", "));
        result["cursors"] = Value::Object(cursors);
    }
    result["stopped"] = json!(stopped);
    result["waitedMs"] = json!(waited);
    out(&if p.json {
        format!("{result}\n")
    } else if streams.matched.is_empty() {
        format!("({stopped} after {waited}ms; {text_cursor})\n")
    } else {
        let lines: Vec<String> = streams.matched.iter().map(line).collect();
        format!("{}\n", lines.join("\n"))
    });
    // The place moves only after the events are printed, so a lost line is never skipped.
    if stopped != "cancelled" {
        streams.save().await?;
    }
    Ok(())
}

async fn tail(p: &Parsed<'_>) -> Result<(), Failure> {
    let plan = plan(p)?;
    let mut setup = tokio::select! {
        setup = setup(plan) => setup?,
        () = stop_signal() => return Ok(()),
    };
    let shared = Arc::new(Mutex::new(streams_state(&mut setup, Some(p.json))));
    let notify = Arc::new(Notify::new());
    let streams = run_streams(&setup.client, &setup.params, &shared, &notify);
    let fatal = async {
        loop {
            notify.notified().await;
            if let Some(fatal) = shared.lock().await.fatal.take() {
                return fatal;
            }
        }
    };
    tokio::select! {
        (result, _, _) = select_all(streams) => result.map_err(|e| event_failure(&e))?,
        fatal = fatal => return Err(fatal),
        () = stop_signal() => {}
    }
    Ok(())
}
