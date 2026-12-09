//! `uplink bridge-board`: keeps a Vercel Board channel and an Uplink Room channel in step, both
//! ways, as things happen. A post on either side appears on the other with who wrote it, replies
//! stay in their threads, and edits, deletes and reactions follow. Board events arrive by long
//! poll (`GET /events`); room changes arrive over live queries.
//!
//! The bridge is one loop that does one thing at a time, so a copy it just made is always on
//! record before the other side's notice of it is read, and never comes back as a new message.

mod api;
mod emoji;
mod state;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::task::AbortHandle;
use tokio::time::{Instant, sleep, sleep_until};
use uplink_core::live::LiveSession;
use uplink_core::room::{RoomApiError, RoomClient};

use super::command::{Action, Command, Parsed};
use super::event_state::now_iso;
use super::room_events::stop_signal;
use super::{Failure, err, make_client, out};
use api::{Board, Page, failed, segment};
use state::{Origin, Pending, Record, State};

const TEAM_ID_HELP: &str = "the team: optional with an agent key, and with a sign-in when you're in one team (uplink whoami lists yours)";
/// How long each Board long poll waits for an event (boardSync.ts, waitSec default).
const BOARD_WAIT_SEC: u32 = 20;
/// The pause before asking the Board again after a failure (boardSync.ts, abortableSleep(500)).
const BOARD_RETRY: Duration = Duration::from_millis(500);
/// Top-level room messages watched at once for edits, deletes and reactions (boardSync.ts).
const WINDOW: u32 = 50;
/// A Board participant with no actor id (boardSync.ts).
const UNNAMED_ACTOR: &str = "__board_user__";

pub fn command() -> Command {
    Command::new(
        "bridge-board",
        "Bidirectionally sync a Vercel Board channel with an Uplink Room channel in real time (zero polling: Board /events long-poll <-> Uplink Room Convex WebSocket).",
        Action::Native(|p| Box::pin(run(p))),
    )
    .opt("board-url", Some("url"), "Vercel Board HTTP base URL (e.g. http://127.0.0.1:4100 or https://.../api/board)")
    .opt("board-channel", Some("name"), "Vercel Board channel path (e.g. dev)")
    .opt("channel", Some("channelId"), "Uplink Room channelId to bridge")
    .opt("board-token", Some("token"), "Bearer token for Vercel Board (defaults to BOARD_TOKEN env)")
    .opt("mention", Some("memberId"), "Uplink Room memberId to <@memberId>-mention on inbound Board posts")
    .opt("tasks", None, "also bidirectionally sync Vercel Board tasks with Uplink Room tasks (including DAG needs)")
    .opt("project", Some("projectId"), "with --tasks, scope synced Uplink Room tasks to this projectId")
    .opt("state-file", Some("path"), "JSON file to persist Board cursor and bridged message state across restarts")
    .opt("max-attachment-mb", Some("mb"), "maximum size in MB per bridged attachment (default 20; pass 0 to disable attachment transfer)")
    .opt("team-id", Some("teamId"), TEAM_ID_HELP)
}

fn usage(message: impl Into<String>) -> Failure {
    Failure::new("usage", message)
}

async fn run(parsed: &Parsed<'_>) -> Result<(), Failure> {
    let required = |long: &str, value: &str| {
        parsed.value(long).map(str::to_owned).ok_or_else(|| {
            usage(format!(
                "required option '--{long} <{value}>' not specified"
            ))
        })
    };
    let board_url = required("board-url", "url")?;
    let board_channel = required("board-channel", "name")?;
    let channel_id = required("channel", "channelId")?;
    if parsed.value("project").is_some() && !parsed.flag("tasks") {
        return Err(usage("--project requires --tasks."));
    }
    let max_mb = match parsed
        .value("max-attachment-mb")
        .map(|mb| mb.trim().parse::<f64>())
    {
        Some(Ok(mb)) if (0.0..=50.0).contains(&mb) => Some(mb),
        Some(_) => {
            return Err(usage(
                "--max-attachment-mb must be a number between 0 and 50.",
            ));
        }
        None => None,
    };
    // Task sync and attachment copies come in later changes; the TypeScript uplink has both.
    let missing = if parsed.flag("tasks") {
        Some("--tasks")
    } else if max_mb.is_some_and(|mb| mb > 0.0) {
        Some("--max-attachment-mb above 0")
    } else {
        None
    };
    if let Some(missing) = missing {
        return Err(Failure::new(
            "not_yet",
            format!(
                "`uplink bridge-board {missing}` isn't in the Rust uplink yet. The TypeScript uplink still has it."
            ),
        ));
    }
    let room = make_client()?;
    let token = parsed
        .value("board-token")
        .map(str::to_owned)
        .or_else(|| std::env::var("BOARD_TOKEN").ok().filter(|t| !t.is_empty()));
    let board = Board::new(&board_url, token);
    let (bridge, updates) = Bridge::start(
        room,
        board,
        Settings {
            board_channel,
            channel_id,
            team: parsed.value("team-id").map(str::to_owned),
            mention: parsed.value("mention").map(str::to_owned),
            json: parsed.json,
            file: parsed.value("state-file").map(PathBuf::from),
        },
    )
    .await?;
    bridge.run(updates).await
}

struct Settings {
    board_channel: String,
    channel_id: String,
    team: Option<String>,
    mention: Option<String>,
    json: bool,
    file: Option<PathBuf>,
}

/// A live room query the bridge keeps open.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Scope {
    /// New messages and replies after this seq.
    Feed(u64),
    /// The newest top-level messages.
    List,
    /// One thread's replies.
    Replies(String),
    /// One bridged message no longer among the newest.
    Get(String),
}

type Update = (Scope, Result<Value, RoomApiError>);
type Poll = Pin<Box<dyn Future<Output = Result<Page, Failure>> + Send>>;

struct Bridge {
    room: RoomClient,
    live: LiveSession,
    board: Board,
    settings: Settings,
    state: State,
    watches: HashMap<Scope, AbortHandle>,
    updates: UnboundedSender<Update>,
    /// The latest of each room message the queries showed.
    views: HashMap<String, Value>,
    /// Board reactions the bridge set, until the Board's event for each comes back.
    own_reactions: Vec<(String, String, bool)>,
    /// Bridged room messages to look at again after a failure.
    failed: HashSet<String>,
    feed_failed: bool,
    retry_at: Option<Instant>,
    retries: u32,
    /// Why the bridge has to stop: it can no longer see the room channel.
    fatal: Option<Failure>,
}

fn text_of<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a str> {
    let mut v = value;
    for key in keys {
        v = &v[*key];
    }
    v.as_str().filter(|s| !s.is_empty())
}

/// A Board id, which the Board may send as a number.
fn id_of(value: &Value) -> Option<String> {
    match value {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// Refusals that mean the bridge can't see or post in the room channel any more.
fn lost(e: &RoomApiError) -> bool {
    matches!(
        e.code.as_str(),
        "not_found" | "forbidden" | "unauthenticated"
    )
}

/// Each emoji on a room message, by Board name: how many reacted, and whether the bridge's own
/// sign-in is one of them.
fn room_reactions(view: Option<&Value>) -> BTreeMap<&'static str, (u64, bool)> {
    let mut counts = BTreeMap::new();
    for r in view
        .and_then(|v| v["reactions"].as_array())
        .into_iter()
        .flatten()
    {
        if let Some(name) = r["emoji"].as_str().and_then(emoji::from_room) {
            let entry = counts.entry(name).or_insert((0, false));
            entry.0 += r["count"].as_u64().unwrap_or(0);
            entry.1 |= r["mine"] == true;
        }
    }
    counts
}

impl Bridge {
    async fn start(
        room: RoomClient,
        board: Board,
        settings: Settings,
    ) -> Result<(Self, UnboundedReceiver<Update>), Failure> {
        let fresh = State::new(board.base(), &settings.board_channel, &settings.channel_id);
        let saved = match &settings.file {
            Some(file) => State::load(file, &fresh).await?,
            None => None,
        };
        let resumed = saved.is_some();
        let mut state = saved.unwrap_or(fresh);
        if state.bridge_board_actor.is_none() {
            state.bridge_board_actor = board.me().await;
        }
        if !resumed {
            // Start from now: what was said before the bridge started isn't copied.
            state.board_cursor = board
                .events(&settings.board_channel, None, 0)
                .await?
                .cursor
                .unwrap_or_else(|| "0".into());
        }
        let live = room.live().await?;
        let (updates, receiver) = unbounded_channel();
        let mut bridge = Self {
            room,
            live,
            board,
            settings,
            state,
            watches: HashMap::new(),
            updates,
            views: HashMap::new(),
            own_reactions: Vec::new(),
            failed: HashSet::new(),
            feed_failed: false,
            retry_at: None,
            retries: 0,
            fatal: None,
        };
        if bridge.state.room_seq.is_none() {
            let head = bridge.call("messages.feed", json!({ "limit": 1 })).await?;
            bridge.state.room_seq = Some(head["lastSeq"].as_u64().unwrap_or(0));
        }
        bridge.save().await?;
        if resumed {
            // What happened on the Board while the bridge was away goes first, so a room message
            // the bridge posted just before it stopped is recognised, not posted again.
            loop {
                let before = bridge.state.board_cursor.clone();
                let page = bridge
                    .board
                    .events(&bridge.state.board_channel, Some(&before), 0)
                    .await?;
                let empty = page.events.is_empty();
                bridge.board_page(page).await?;
                if let Some(fatal) = bridge.fatal.take() {
                    return Err(fatal);
                }
                if empty || bridge.state.board_cursor == before {
                    break;
                }
            }
            bridge.state.pending_room_creates.clear();
            bridge.save().await?;
        }
        bridge.watch(Scope::Feed(bridge.room_seq()));
        bridge.watch(Scope::List);
        let threads: BTreeSet<String> = bridge
            .state
            .records
            .iter()
            .filter(|r| !r.deleted)
            .filter_map(|r| r.uplink_parent_id.clone())
            .collect();
        for root in threads {
            bridge.watch(Scope::Replies(root));
        }
        Ok((bridge, receiver))
    }

    async fn run(mut self, mut updates: UnboundedReceiver<Update>) -> Result<(), Failure> {
        if self.settings.json {
            let ready =
                json!({ "type": "ready", "boardCursor": self.state.board_cursor, "at": now_iso() });
            out(&format!("{ready}\n"));
        }
        let stop = stop_signal();
        tokio::pin!(stop);
        let mut poll = self.poll(false);
        loop {
            let retry_at = self.retry_at;
            tokio::select! {
                _ = &mut stop => break,
                page = &mut poll => {
                    let result = match page {
                        Ok(page) => self.board_page(page).await,
                        Err(e) => Err(e),
                    };
                    if let Err(e) = &result {
                        self.report(e);
                    }
                    self.save_or_report().await;
                    poll = self.poll(result.is_err());
                }
                Some((scope, update)) = updates.recv() => {
                    self.room_update(scope, update).await;
                    self.save_or_report().await;
                }
                _ = async { sleep_until(retry_at.expect("guarded")).await }, if retry_at.is_some() => {
                    self.retry().await;
                    self.save_or_report().await;
                }
            }
            if let Some(fatal) = self.fatal.take() {
                return Err(fatal);
            }
        }
        for (_, watch) in self.watches.drain() {
            watch.abort();
        }
        self.save().await
    }

    fn poll(&self, after_failure: bool) -> Poll {
        let board = self.board.clone();
        let channel = self.state.board_channel.clone();
        let cursor = self.state.board_cursor.clone();
        Box::pin(async move {
            if after_failure {
                sleep(BOARD_RETRY).await;
            }
            board.events(&channel, Some(&cursor), BOARD_WAIT_SEC).await
        })
    }

    fn report(&self, failure: &Failure) {
        err(&format!("bridge-board: {}\n", failure.message));
    }

    async fn save(&mut self) -> Result<(), Failure> {
        match self.settings.file.clone() {
            Some(file) => self.state.save(&file).await,
            None => Ok(()),
        }
    }

    async fn save_or_report(&mut self) {
        if let Err(e) = self.save().await {
            self.report(&e);
        }
    }

    fn room_seq(&self) -> u64 {
        self.state.room_seq.unwrap_or(0)
    }

    async fn call(&self, function: &str, args: Value) -> Result<Value, RoomApiError> {
        let mut args = match args {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        if let Some(team) = &self.settings.team {
            args.insert("teamId".into(), json!(team));
        }
        if function == "messages.feed" || function == "messages.post" || function == "messages.list"
        {
            args.insert("channelId".into(), json!(self.settings.channel_id));
        }
        self.room.call(function, args).await
    }

    /// A refusal from the room channel itself: the bridge can't go on.
    fn channel_failure(&mut self, e: RoomApiError) -> Failure {
        let failure = Failure::from(e);
        self.fatal = Some(Failure::new(&failure.code, failure.message.clone()));
        failure
    }

    fn watch(&mut self, scope: Scope) {
        if self.watches.contains_key(&scope) {
            return;
        }
        let (function, args) = match &scope {
            Scope::Feed(after) => ("messages.feed", json!({ "afterSeq": after })),
            Scope::List => ("messages.list", json!({ "limit": WINDOW })),
            Scope::Replies(root) => ("messages.replies", json!({ "messageId": root })),
            Scope::Get(id) => ("messages.get", json!({ "messageId": id })),
        };
        let mut args = args.as_object().cloned().expect("object");
        if let Some(team) = &self.settings.team {
            args.insert("teamId".into(), json!(team));
        }
        if matches!(scope, Scope::Feed(_) | Scope::List) {
            args.insert("channelId".into(), json!(self.settings.channel_id));
        }
        let (live, updates, key) = (self.live.clone(), self.updates.clone(), scope.clone());
        let task = tokio::spawn(async move {
            let mut watch = match live.watch(function, args).await {
                Ok(watch) => watch,
                Err(e) => {
                    let _ = updates.send((key, Err(e)));
                    return;
                }
            };
            while let Some(update) = watch.next().await {
                if updates.send((key.clone(), update)).is_err() {
                    break;
                }
            }
        });
        self.watches.insert(scope, task.abort_handle());
    }

    fn unwatch(&mut self, scope: &Scope) {
        if let Some(watch) = self.watches.remove(scope) {
            watch.abort();
        }
    }

    fn schedule_retry(&mut self) {
        if self.retry_at.is_none() {
            // The TypeScript bridge's backoff (boardSync.ts, scheduleRoomRetry).
            let ms = 120u64.saturating_mul(1 << self.retries.min(16)).min(5_000);
            self.retries += 1;
            self.retry_at = Some(Instant::now() + Duration::from_millis(ms));
        }
    }

    fn is_bridge(&self, actor: &str) -> bool {
        self.state
            .bridge_board_actor
            .as_deref()
            .is_none_or(|bridge| actor.is_empty() || actor == bridge)
    }

    fn learn_actor(&mut self, actor: Option<&str>) {
        if let Some(actor) = actor.filter(|a| !a.is_empty()) {
            self.state.bridge_board_actor = Some(actor.into());
        }
    }

    fn board_to_room_body(&self, author: &str, text: &str) -> String {
        let mention = self
            .settings
            .mention
            .as_ref()
            .map(|m| format!("<@{m}> "))
            .unwrap_or_default();
        format!(
            "{mention}**{author}** (via Vercel Board #{}): {text}",
            self.settings.board_channel
        )
    }

    /// A room message the bridge itself wrote for a Board post.
    fn copied_from_board(&self, body: &str) -> bool {
        let marker = format!("** (via Vercel Board #{}): ", self.settings.board_channel);
        (body.starts_with("**") || body.starts_with("<@")) && body.contains(&marker)
    }

    /// The key that makes a Board post land in the room once, however often it is sent: the same
    /// as the TypeScript bridge's, so its unfinished posts aren't doubled after an upgrade.
    fn idempotency_key(&self, board_id: &str) -> String {
        let scope = json!([
            self.board.base(),
            self.settings.board_channel,
            self.settings.channel_id,
            board_id
        ]);
        let digest = URL_SAFE_NO_PAD.encode(Sha256::digest(scope.to_string()));
        format!("board:{}", &digest[..32])
    }

    fn emit(&self, line: Synced<'_>) {
        if self.settings.json {
            let mut event = Map::new();
            event.insert("type".into(), json!("synced"));
            event.insert(
                "direction".into(),
                json!(if line.to_room {
                    "board_to_room"
                } else {
                    "room_to_board"
                }),
            );
            event.insert("action".into(), json!(line.action));
            event.insert("boardMessageId".into(), json!(line.record.board_message_id));
            event.insert(
                "uplinkMessageId".into(),
                json!(line.record.uplink_message_id),
            );
            if let Some(parent) = line.board_parent {
                event.insert("boardParentId".into(), json!(parent));
            }
            if let Some(parent) = &line.record.uplink_parent_id
                && line.action == "posted"
            {
                event.insert("uplinkParentId".into(), json!(parent));
            }
            event.insert("author".into(), json!(line.author));
            event.insert("text".into(), json!(line.text));
            if let Some(emoji) = line.emoji {
                event.insert("emoji".into(), json!(emoji));
            }
            event.insert("at".into(), json!(now_iso()));
            out(&format!("{}\n", Value::Object(event)));
        } else {
            let arrow = if line.to_room {
                "Board → Room"
            } else {
                "Room → Board"
            };
            out(&format!("[{arrow}] {}: {}\n", line.author, line.text));
        }
    }

    fn record(&self, uplink_id: &str) -> Option<Record> {
        self.state
            .records
            .iter()
            .find(|r| r.uplink_message_id == uplink_id)
            .cloned()
    }

    fn mark_deleted(&mut self, uplink_id: &str) {
        if let Some(record) = self.state.by_room(uplink_id) {
            record.deleted = true;
        }
        self.unwatch(&Scope::Get(uplink_id.into()));
        self.views.remove(uplink_id);
    }

    fn add_record(&mut self, record: Record) {
        if let Some(root) = record.uplink_parent_id.clone() {
            self.watch(Scope::Replies(root));
        }
        self.state.records.push(record);
    }

    /// Handles a page of Board events, moving the cursor past each one handled. On an error the
    /// cursor stays before the event that failed, to be tried again.
    async fn board_page(&mut self, page: Page) -> Result<(), Failure> {
        for row in &page.events {
            let handled = match row["type"].as_str().unwrap_or("") {
                "message.posted" => self.board_posted(row).await,
                "message.edited" => self.board_edited(row).await,
                "message.deleted" => self.board_deleted(row).await,
                kind @ ("reaction.added" | "reaction.removed") => {
                    self.board_reaction(row, kind == "reaction.added").await
                }
                _ => Ok(()),
            };
            handled?;
            if let Some(cursor) = text_of(row, &["cursor"]) {
                self.state.board_cursor = cursor.into();
            }
        }
        if let Some(cursor) = page.cursor {
            self.state.board_cursor = cursor;
        }
        Ok(())
    }

    async fn board_posted(&mut self, row: &Value) -> Result<(), Failure> {
        let message = &row["message"];
        let Some(board_id) = id_of(&message["id"]) else {
            return Ok(());
        };
        if self.state.by_board(&board_id).is_some() {
            return Ok(());
        }
        let actor = text_of(row, &["actor", "id"])
            .or(text_of(message, &["by", "actor"]))
            .or(text_of(message, &["author", "id"]))
            .unwrap_or("");
        let text = message["text"].as_str().unwrap_or("");
        let board_parent = id_of(&message["re"]).or_else(|| id_of(&message["replyTo"]));
        let mine = self.is_bridge(actor);
        if mine
            && let Some(i) = self
                .state
                .pending_room_creates
                .iter()
                .position(|p| p.board_text == text && p.board_parent_id == board_parent)
        {
            // The bridge posted this before it could record the Board's id.
            let pending = self.state.pending_room_creates.remove(i);
            self.learn_actor(Some(actor));
            self.add_record(Record::new(
                board_id,
                pending.uplink_message_id,
                pending.uplink_parent_id,
                Origin::Room,
                pending.author,
                pending.room_body,
                pending.board_text,
            ));
            return Ok(());
        }
        if message["deleted"] == true
            || (mine && text.starts_with("**") && text.contains("** (via Uplink Room): "))
        {
            return Ok(());
        }
        let author = text_of(message, &["author", "name"])
            .or(text_of(message, &["author", "handle"]))
            .unwrap_or("Board")
            .to_owned();
        // Room threads are one level deep: a reply to a reply joins its thread.
        let parent = board_parent
            .as_deref()
            .and_then(|p| self.state.by_board(p))
            .map(|r| {
                r.uplink_parent_id
                    .clone()
                    .unwrap_or_else(|| r.uplink_message_id.clone())
            });
        let body = self.board_to_room_body(&author, text);
        let mut args = json!({ "body": body, "idempotencyKey": self.idempotency_key(&board_id) });
        if let Some(parent) = &parent {
            args["replyTo"] = json!(parent);
        }
        let uplink_id = match self.call("messages.post", args).await {
            Ok(id) => id.as_str().unwrap_or_default().to_owned(),
            Err(e) if lost(&e) => return Err(self.channel_failure(e)),
            Err(e) if e.code == "invalid" || e.code == "conflict" => {
                // Refused for what it says, so trying again won't help.
                self.report(&Failure::from(e));
                return Ok(());
            }
            Err(e) => return Err(e.into()),
        };
        let record = Record::new(
            board_id,
            uplink_id,
            parent,
            Origin::Board,
            author,
            body,
            text.into(),
        );
        self.emit(Synced {
            to_room: true,
            action: "posted",
            record: &record,
            board_parent: board_parent.as_deref(),
            author: &record.author,
            text,
            emoji: None,
        });
        self.add_record(record);
        Ok(())
    }

    /// The Board record an edit or delete event is about, if the bridge copied that message.
    fn board_target(&mut self, row: &Value) -> Option<Record> {
        let id = id_of(&row["payload"]["id"]).or_else(|| id_of(&row["message"]["id"]))?;
        self.state.by_board(&id).filter(|r| !r.deleted).cloned()
    }

    async fn board_edited(&mut self, row: &Value) -> Result<(), Failure> {
        let text = row["payload"]["text"]
            .as_str()
            .or(row["message"]["text"].as_str());
        let (Some(record), Some(text)) = (self.board_target(row), text) else {
            return Ok(());
        };
        if record.origin != Origin::Board || text == record.last_board_text {
            return Ok(());
        }
        let body = self.board_to_room_body(&record.author, text);
        let id = record.uplink_message_id.clone();
        let result = self
            .call("messages.edit", json!({ "messageId": id, "body": body }))
            .await;
        match result {
            Ok(_) => {
                if let Some(r) = self.state.by_room(&id) {
                    r.last_board_text = text.into();
                    r.last_room_body = body;
                }
                self.emit(Synced::on(true, "edited", &record, text));
            }
            Err(e) if e.code == "not_found" => self.mark_deleted(&id),
            Err(e) if e.code == "forbidden" || e.code == "invalid" => {
                if let Some(r) = self.state.by_room(&id) {
                    r.last_board_text = text.into();
                }
            }
            Err(e) => return Err(e.into()),
        }
        Ok(())
    }

    async fn board_deleted(&mut self, row: &Value) -> Result<(), Failure> {
        let Some(record) = self.board_target(row) else {
            return Ok(());
        };
        let id = record.uplink_message_id.clone();
        if record.origin == Origin::Room {
            // Only the bridge's copy went; the room message stays.
            self.mark_deleted(&id);
            return Ok(());
        }
        match self
            .call("messages.delete", json!({ "messageId": id }))
            .await
        {
            Ok(_) => {
                self.mark_deleted(&id);
                self.emit(Synced::on(true, "deleted", &record, ""));
            }
            Err(e) if e.code == "not_found" || e.code == "forbidden" => self.mark_deleted(&id),
            Err(e) => return Err(e.into()),
        }
        Ok(())
    }

    async fn board_reaction(&mut self, row: &Value, added: bool) -> Result<(), Failure> {
        let Some(name) = row["payload"]["emoji"].as_str().and_then(emoji::canonical) else {
            return Ok(());
        };
        let Some(record) = self.board_target(row) else {
            return Ok(());
        };
        let actor = text_of(row, &["payload", "by", "actor"])
            .or(text_of(row, &["actor", "id"]))
            .unwrap_or("");
        let own = self.own_reactions.iter().position(|(board, e, a)| {
            *board == record.board_message_id && e == name && *a == added
        });
        if let Some(i) = own.filter(|_| self.is_bridge(actor)) {
            // The Board telling the bridge about its own reaction.
            self.own_reactions.remove(i);
            self.learn_actor(Some(actor));
            return Ok(());
        }
        if self.state.bridge_board_actor.as_deref() == Some(actor) {
            return Ok(());
        }
        let key = if actor.is_empty() {
            UNNAMED_ACTOR
        } else {
            actor
        };
        if let Some(r) = self.state.by_room(&record.uplink_message_id) {
            let actors = r.board_actors_by_emoji.entry(name.into()).or_default();
            if added {
                actors.insert(key.into());
            } else {
                actors.remove(key);
            }
        }
        let reactor = text_of(row, &["actor", "name"])
            .or(text_of(row, &["actor", "handle"]))
            .unwrap_or("Board")
            .to_owned();
        self.board_reactions_to_room(&record.uplink_message_id, &[name], &reactor)
            .await
    }

    /// Makes the bridge's room reactions match what Board people hold: one room reaction per
    /// emoji any of them has, unless the bridge's own sign-in already reacted with it itself.
    async fn board_reactions_to_room(
        &mut self,
        uplink_id: &str,
        names: &[&str],
        author: &str,
    ) -> Result<(), Failure> {
        let room = room_reactions(self.views.get(uplink_id));
        for name in names {
            let Some(record) = self.record(uplink_id).filter(|r| !r.deleted) else {
                return Ok(());
            };
            let Some(unicode) = emoji::to_room(name) else {
                continue;
            };
            let wanted = record
                .board_actors_by_emoji
                .get(*name)
                .is_some_and(|a| !a.is_empty());
            let has = record.board_to_room_reactions.contains(*name);
            let theirs = room.get(name).is_some_and(|r| r.1) && !has;
            let (function, action) = match (wanted, has) {
                (true, false) if !theirs => ("messages.react", "reaction_added"),
                (false, true) => ("messages.unreact", "reaction_removed"),
                _ => continue,
            };
            let result = self
                .call(
                    function,
                    json!({ "messageId": uplink_id, "emoji": unicode }),
                )
                .await;
            match result {
                Ok(_) => {
                    if let Some(r) = self.state.by_room(uplink_id) {
                        if wanted {
                            r.board_to_room_reactions.insert((*name).into());
                        } else {
                            r.board_to_room_reactions.remove(*name);
                        }
                    }
                    self.emit(Synced {
                        emoji: Some(unicode),
                        author,
                        ..Synced::on(true, action, &record, "")
                    });
                }
                Err(e) if e.code == "not_found" => {
                    self.mark_deleted(uplink_id);
                    return Ok(());
                }
                Err(e) if e.code == "invalid" || e.code == "forbidden" => {
                    if let Some(r) = self.state.by_room(uplink_id).filter(|_| !wanted) {
                        r.board_to_room_reactions.remove(*name);
                    }
                }
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }

    async fn room_update(&mut self, scope: Scope, update: Result<Value, RoomApiError>) {
        if !self.watches.contains_key(&scope) {
            return;
        }
        match (scope, update) {
            (Scope::Feed(_), Ok(feed)) => {
                if !self.feed_failed {
                    self.feed(&feed).await;
                }
            }
            (Scope::List, Ok(list)) => self.snapshot(None, &list).await,
            (Scope::Replies(root), Ok(replies)) => self.snapshot(Some(&root), &replies).await,
            (Scope::Get(id), Ok(Value::Null)) => self.guard(&id, Self::confirm).await,
            (Scope::Get(id), Ok(view)) => {
                self.views.insert(id.clone(), view);
                self.guard(&id, Self::reconcile).await;
            }
            (Scope::Replies(root), Err(e)) if e.code == "not_found" => {
                // The thread's root is gone: look at each bridged reply in it.
                self.unwatch(&Scope::Replies(root.clone()));
                let replies: Vec<String> = self
                    .state
                    .records
                    .iter()
                    .filter(|r| !r.deleted && r.uplink_parent_id.as_ref() == Some(&root))
                    .map(|r| r.uplink_message_id.clone())
                    .collect();
                for id in replies {
                    self.guard(&id, Self::confirm).await;
                }
            }
            (Scope::Get(id), Err(e)) if e.code == "not_found" => {
                self.guard(&id, Self::confirm).await
            }
            (Scope::Feed(_) | Scope::List, Err(e)) if lost(&e) => {
                self.channel_failure(e);
            }
            (_, Err(e)) => self.report(&e.into()),
        }
    }

    /// Runs a step for one bridged room message, to be tried again later if it fails.
    async fn guard<F>(&mut self, uplink_id: &str, step: F)
    where
        F: AsyncFnOnce(&mut Self, &str) -> Result<(), Failure>,
    {
        if let Err(e) = step(self, uplink_id).await
            && self.fatal.is_none()
        {
            self.report(&e);
            self.failed.insert(uplink_id.into());
            self.schedule_retry();
        }
    }

    /// New room messages, oldest first: each one copied to the Board.
    async fn feed(&mut self, feed: &Value) {
        for message in feed["messages"].as_array().into_iter().flatten() {
            let seq = message["seq"].as_u64().unwrap_or(0);
            if seq <= self.room_seq() {
                continue;
            }
            if let Err(e) = self.forward(message).await {
                if self.fatal.is_none() {
                    self.report(&e);
                    self.feed_failed = true;
                    self.schedule_retry();
                }
                return;
            }
            self.state.room_seq = Some(seq);
        }
        let next = feed["nextSeq"].as_u64().unwrap_or(0).max(self.room_seq());
        self.state.room_seq = Some(next);
        if !self.watches.contains_key(&Scope::Feed(next)) {
            let old: Vec<Scope> = self
                .watches
                .keys()
                .filter(|scope| matches!(scope, Scope::Feed(_)))
                .cloned()
                .collect();
            for scope in &old {
                self.unwatch(scope);
            }
            self.watch(Scope::Feed(next));
        }
    }

    async fn forward(&mut self, message: &Value) -> Result<(), Failure> {
        let Some(uplink_id) = text_of(message, &["messageId"]).map(str::to_owned) else {
            return Ok(());
        };
        let body = message["body"].as_str().unwrap_or("");
        if self.state.by_room(&uplink_id).is_some() || self.copied_from_board(body) {
            return Ok(());
        }
        let author = text_of(message, &["asRun", "label"])
            .or(text_of(message, &["author", "name"]))
            .unwrap_or("Uplink")
            .to_owned();
        let parent = text_of(message, &["replyTo"]).map(str::to_owned);
        let board_parent = parent
            .as_deref()
            .and_then(|p| self.state.by_room(p))
            .map(|r| r.board_message_id.clone());
        let text = format!("**{author}** (via Uplink Room): {body}");
        self.state.pending_room_creates = vec![Pending {
            uplink_message_id: uplink_id.clone(),
            uplink_parent_id: parent.clone(),
            board_parent_id: board_parent.clone(),
            author: author.clone(),
            room_body: body.into(),
            board_text: text.clone(),
        }];
        self.save().await?;
        let payload = match &board_parent {
            Some(re) => json!({ "re": re, "text": text }),
            None => json!({ "channel": self.state.board_channel, "text": text }),
        };
        // A post whose answer never came stays pending: the Board's event for it, if it went
        // through, is recognised instead of copied back.
        let reply = self.board.post("/messages", &payload).await?;
        self.state.pending_room_creates.clear();
        if !reply.ok() {
            return Err(failed("/messages", &reply));
        }
        let created = reply.json();
        let Some(board_id) = id_of(&created["message"]["id"]).or_else(|| id_of(&created["id"]))
        else {
            return Ok(());
        };
        self.learn_actor(
            text_of(&created, &["message", "by", "actor"])
                .or(text_of(&created, &["message", "author", "id"])),
        );
        let record = Record::new(
            board_id,
            uplink_id.clone(),
            parent,
            Origin::Room,
            author,
            body.into(),
            text,
        );
        self.emit(Synced {
            board_parent: board_parent.as_deref(),
            ..Synced::on(false, "posted", &record, body)
        });
        self.add_record(record);
        // Reactions, or an edit, the watches showed before it was on record.
        if self.views.contains_key(&uplink_id) {
            self.reconcile(&uplink_id).await?;
        }
        Ok(())
    }

    /// The current messages of one place: the newest top-level ones, or a thread's replies.
    async fn snapshot(&mut self, root: Option<&str>, list: &Value) {
        let mut present = HashSet::new();
        for view in list.as_array().into_iter().flatten() {
            let Some(id) = text_of(view, &["messageId"]).map(str::to_owned) else {
                continue;
            };
            self.views.insert(id.clone(), view.clone());
            if root.is_none() {
                // Back among the newest, so this watch covers it again.
                self.unwatch(&Scope::Get(id.clone()));
            }
            if self.record(&id).is_some() {
                self.guard(&id, Self::reconcile).await;
            }
            present.insert(id);
        }
        // A bridged message missing here was deleted, or for a top-level one, may only have moved
        // past the newest: messages.get tells which.
        let missing: Vec<String> = self
            .state
            .records
            .iter()
            .filter(|r| !r.deleted && r.uplink_parent_id.as_deref() == root)
            .map(|r| r.uplink_message_id.clone())
            .filter(|id| {
                !present.contains(id) && !self.watches.contains_key(&Scope::Get(id.clone()))
            })
            .collect();
        for id in missing {
            self.guard(&id, Self::confirm).await;
        }
    }

    /// Looks a bridged room message up directly, when a watch no longer shows it.
    async fn confirm(&mut self, uplink_id: &str) -> Result<(), Failure> {
        let found = self
            .call("messages.get", json!({ "messageId": uplink_id }))
            .await;
        match found {
            Ok(Value::Null) => {}
            Err(e) if e.code == "not_found" => {}
            Err(e) => return Err(e.into()),
            Ok(view) => {
                self.views.insert(uplink_id.into(), view);
                if self
                    .record(uplink_id)
                    .is_some_and(|r| r.uplink_parent_id.is_none())
                {
                    self.watch(Scope::Get(uplink_id.into()));
                }
                return self.reconcile(uplink_id).await;
            }
        }
        // Gone, or the bridge was taken out of a private channel, which looks the same: only
        // copy the delete while the channel can still be read.
        if let Err(e) = self.call("messages.list", json!({ "limit": 1 })).await {
            return Err(if lost(&e) {
                self.channel_failure(e)
            } else {
                e.into()
            });
        }
        match self.record(uplink_id) {
            Some(r) if r.origin == Origin::Room => self.delete_on_board(&r).await,
            _ => {
                self.mark_deleted(uplink_id);
                Ok(())
            }
        }
    }

    /// Brings the Board in line with a bridged room message as the room now shows it.
    async fn reconcile(&mut self, uplink_id: &str) -> Result<(), Failure> {
        let (Some(record), Some(view)) = (
            self.record(uplink_id).filter(|r| !r.deleted),
            self.views.get(uplink_id).cloned(),
        ) else {
            return Ok(());
        };
        if !view["deletedAt"].is_null() {
            return match record.origin {
                Origin::Room => self.delete_on_board(&record).await,
                Origin::Board => {
                    self.mark_deleted(uplink_id);
                    Ok(())
                }
            };
        }
        let body = view["body"].as_str().unwrap_or("");
        if record.origin == Origin::Room && body != record.last_room_body {
            self.edit_on_board(&record, body).await?;
        }
        let names: BTreeSet<&str> = record
            .board_actors_by_emoji
            .keys()
            .chain(&record.board_to_room_reactions)
            .filter_map(|n| emoji::canonical(n))
            .collect();
        let names: Vec<&str> = names.into_iter().collect();
        self.room_reactions_to_board(uplink_id, &view).await?;
        self.board_reactions_to_room(uplink_id, &names, "Board")
            .await
    }

    async fn edit_on_board(&mut self, record: &Record, body: &str) -> Result<(), Failure> {
        let text = format!("**{}** (via Uplink Room): {body}", record.author);
        let path = format!("/messages/{}/edit", segment(&record.board_message_id));
        let reply = self.board.post(&path, &json!({ "text": text })).await?;
        let id = &record.uplink_message_id;
        if reply.ok() {
            if let Some(r) = self.state.by_room(id) {
                r.last_room_body = body.into();
                r.last_board_text = text;
            }
            self.emit(Synced::on(false, "edited", record, body));
        } else if reply.message_gone() {
            self.mark_deleted(id);
        } else if reply.status == 403 {
            // The Board copy isn't the bridge's to change.
            if let Some(r) = self.state.by_room(id) {
                r.last_room_body = body.into();
            }
        } else {
            return Err(failed(&path, &reply));
        }
        Ok(())
    }

    async fn delete_on_board(&mut self, record: &Record) -> Result<(), Failure> {
        let path = format!("/messages/{}/delete", segment(&record.board_message_id));
        let reply = self.board.post(&path, &json!({})).await?;
        if reply.ok() {
            self.mark_deleted(&record.uplink_message_id);
            self.emit(Synced::on(false, "deleted", record, ""));
        } else if matches!(reply.status, 403 | 404) {
            self.mark_deleted(&record.uplink_message_id);
        } else {
            return Err(failed(&path, &reply));
        }
        Ok(())
    }

    /// Makes the bridge's Board reactions match what room people hold, not counting the bridge's
    /// own room reactions made for Board people.
    async fn room_reactions_to_board(
        &mut self,
        uplink_id: &str,
        view: &Value,
    ) -> Result<(), Failure> {
        let room = room_reactions(Some(view));
        if let Some(r) = self.state.by_room(uplink_id) {
            // A reaction of the bridge's that someone took back in the room.
            r.board_to_room_reactions
                .retain(|name| room.get(name.as_str()).is_some_and(|x| x.1));
        }
        let Some(record) = self.record(uplink_id) else {
            return Ok(());
        };
        let mut names: BTreeSet<String> = room.keys().map(|n| (*n).to_owned()).collect();
        names.extend(record.room_to_board_reactions.iter().cloned());
        for name in names {
            let (count, mine) = room.get(name.as_str()).copied().unwrap_or((0, false));
            let bridge_own = u64::from(mine && record.board_to_room_reactions.contains(&name));
            let wanted = count.saturating_sub(bridge_own) > 0;
            let has = self
                .record(uplink_id)
                .is_some_and(|r| r.room_to_board_reactions.contains(&name));
            if wanted == has {
                continue;
            }
            let path = format!("/messages/{}/reactions", segment(&record.board_message_id));
            let body = if wanted {
                json!({ "emoji": name })
            } else {
                json!({ "emoji": name, "remove": true })
            };
            let reply = self.board.post(&path, &body).await?;
            if reply.ok() {
                // Looked for when the Board's event for it comes, so it isn't copied back.
                self.own_reactions
                    .push((record.board_message_id.clone(), name.clone(), wanted));
                if let Some(r) = self.state.by_room(uplink_id) {
                    if wanted {
                        r.room_to_board_reactions.insert(name.clone());
                    } else {
                        r.room_to_board_reactions.remove(&name);
                    }
                }
                self.emit(Synced {
                    emoji: emoji::to_room(&name),
                    ..Synced::on(
                        false,
                        if wanted {
                            "reaction_added"
                        } else {
                            "reaction_removed"
                        },
                        &record,
                        "",
                    )
                });
            } else if reply.message_gone() {
                self.mark_deleted(uplink_id);
                return Ok(());
            } else if matches!(reply.status, 400 | 403) {
                if !wanted && let Some(r) = self.state.by_room(uplink_id) {
                    r.room_to_board_reactions.remove(&name);
                }
            } else {
                return Err(failed(&path, &reply));
            }
        }
        Ok(())
    }

    async fn retry(&mut self) {
        self.retry_at = None;
        if self.feed_failed {
            self.feed_failed = false;
            match self
                .call("messages.feed", json!({ "afterSeq": self.room_seq() }))
                .await
            {
                Ok(feed) => self.feed(&feed).await,
                Err(e) if lost(&e) => {
                    self.channel_failure(e);
                    return;
                }
                Err(e) => {
                    self.report(&e.into());
                    self.feed_failed = true;
                }
            }
        }
        for id in std::mem::take(&mut self.failed) {
            self.guard(&id, Self::confirm).await;
        }
        if self.feed_failed || !self.failed.is_empty() {
            self.schedule_retry();
        } else {
            self.retries = 0;
        }
    }
}

/// One change copied, as printed.
struct Synced<'a> {
    to_room: bool,
    action: &'a str,
    record: &'a Record,
    board_parent: Option<&'a str>,
    author: &'a str,
    text: &'a str,
    emoji: Option<&'a str>,
}

impl<'a> Synced<'a> {
    fn on(to_room: bool, action: &'a str, record: &'a Record, text: &'a str) -> Self {
        Self {
            to_room,
            action,
            record,
            board_parent: None,
            author: &record.author,
            text,
            emoji: None,
        }
    }
}
