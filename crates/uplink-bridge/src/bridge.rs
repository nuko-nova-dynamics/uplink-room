//! `uplink-bridge run`: the bridge that keeps this paired machine in the room. It registers the
//! machine, takes the room's messages for it in order, starts and shares terminals, sends their
//! output and their runs' states, and answers commands on this machine over the local socket,
//! among them the hooks of Claude Code and Codex in its terminals.

use std::collections::HashMap;
use std::env;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::oneshot;
use tokio::time::{Instant, interval, interval_at, sleep, timeout_at};
use uplink_core::bridge::Link;
use uplink_core::room::RoomApiError;

use crate::adapters::{Follower, Tool};
use crate::limits::{Access, Limits, js_number};
use crate::local::{self, Asked, Kept};
use crate::pty::{Pty, PtyEvent};
use crate::rex::{self, Tabs};

mod rex_tabs;
mod spaces;
use crate::shell::{expand_home, terminal_shell};
use crate::t3_threads::{self, T3, Told};
use crate::{claude, codex, config};

/// The room shows a machine offline after 90 s without a word (HEARTBEAT_MS in
/// packages/bridge/src/convexLink.ts).
const HEARTBEAT: Duration = Duration::from_secs(30);
/// How long stopping waits for the room to hear the terminals end and for them to exit
/// (CLOSE_WAIT_MS in packages/bridge/src/bridge.ts).
const CLOSE_WAIT: Duration = Duration::from_secs(2);
/// Output goes out 30 ms after it starts to collect, or at once past 16 KiB (bridge.ts, onData).
const FLUSH_AFTER: Duration = Duration::from_millis(30);
const FLUSH_AT: usize = 16384;
/// A new terminal's size, columns by rows (bridge.ts, startTerminalNow).
const SIZE: (u16, u16) = (120, 30);
/// The sizes a terminal may be resized to; the room clamps to the same range (bridge.ts).
const COLS: (f64, f64) = (20.0, 500.0);
const ROWS: (f64, f64) = (5.0, 200.0);

const LOST: &str = "The bridge lost its room link. Sharing has stopped.";

/// What goes to the room, in order.
enum Out {
    Message(Value),
    Ack(f64),
    /// Answered once everything queued before it has gone.
    Sent(oneshot::Sender<()>),
}

/// What the bridge's own tasks tell its loop.
enum Wake {
    Flush(u64),
    /// The features the room named in its answer to a message.
    Features(Vec<String>),
    Lost(RoomApiError),
    /// The hook waiting on this approval went (Claude Code or Codex gave up on it).
    HookGone(u64, String),
}

/// What answers a local request.
type Answer = oneshot::Sender<Result<Value, String>>;

/// An approval a terminal's Claude Code or Codex waits on, which its driver answers in the room.
struct Approval {
    /// The id the room must answer, so an answer only applies to the approval it names.
    prompt_id: String,
    /// For Codex, the approval's text: one that ends unanswered goes back to Codex's own prompt,
    /// and the room hears it waits there. None for Claude Code, where it ends denied.
    codex_text: Option<String>,
    /// The hook's answer.
    decide: oneshot::Sender<Value>,
}

#[derive(Clone)]
pub(crate) struct Outbox(UnboundedSender<Out>);

impl Outbox {
    fn emit(&self, message: Value) {
        let _ = self.0.send(Out::Message(message));
    }

    fn sent(&self) -> oneshot::Receiver<()> {
        let (sent, done) = oneshot::channel();
        let _ = self.0.send(Out::Sent(sent));
        done
    }

    fn input_rejected(&self, terminal: &str, member: &str, reason: &str) {
        self.emit(json!({ "v": 1, "type": "input_rejected", "terminalId": terminal, "memberId": member, "reason": reason }));
    }

    fn start_failed(&self, terminal: &str, reason: &str) {
        self.emit(json!({ "v": 1, "type": "terminal_start_failed", "terminalId": terminal, "reason": reason }));
    }

    fn ended(&self, terminal: &str, reason: &str) {
        self.emit(
            json!({ "v": 1, "type": "terminal_ended", "terminalId": terminal, "reason": reason }),
        );
    }
}

/// What runs in a terminal: a program on the bridge's own pty, or a Rex tab's.
enum Program {
    Pty(Pty),
    Rex(rex::Shared),
}

impl Program {
    fn write(&self, data: &str) {
        match self {
            Self::Pty(pty) => pty.write(data),
            Self::Rex(tab) => tab.write(data),
        }
    }

    fn resize(&self, size: (u16, u16)) {
        match self {
            Self::Pty(pty) => pty.resize(size),
            Self::Rex(tab) => tab.resize(size),
        }
    }

    fn kill(&mut self) {
        match self {
            Self::Pty(pty) => pty.kill(),
            Self::Rex(tab) => tab.kill(),
        }
    }

    /// The Rex tab's connection, for one.
    fn tab(&self) -> Option<&rex::Shared> {
        match self {
            Self::Rex(tab) => Some(tab),
            Self::Pty(_) => None,
        }
    }
}

struct Terminal {
    /// Its id in the room, or for a terminal shared from this machine the local ref the room links
    /// to its own id (`terminal_linked`).
    id: String,
    program: Program,
    access: Access,
    started_by: String,
    driver: Option<String>,
    uses_slot: bool,
    room_started: bool,
    shared: bool,
    seq: u64,
    output: String,
    /// The start of a character the program hasn't finished writing.
    partial: Vec<u8>,
    flush_due: bool,
    /// The tool that reports this terminal's run, followed until the terminal is dropped.
    _follower: Option<Follower>,
    /// In its environment (`UPLINK_TERMINAL_SECRET`), so a local request that acts as this
    /// terminal (a hook) must come from its own processes.
    secret: String,
    approval: Option<Approval>,
    /// The terminal's Codex app server, once `uplink-bridge codex` registered it.
    #[cfg(unix)]
    codex: Option<codex::Link>,
}

impl Terminal {
    /// The terminal goes away: its Codex server too, should its wrapper not have stopped it.
    fn end_codex(&mut self) {
        #[cfg(unix)]
        if let Some(link) = self.codex.take() {
            link.end();
        }
    }

    fn flush(&mut self, out: &Outbox) {
        self.flush_due = false;
        if !self.shared || self.output.is_empty() {
            return;
        }
        self.seq += 1;
        let data = std::mem::take(&mut self.output);
        out.emit(json!({ "v": 1, "type": "terminal_output", "terminalId": self.id, "seq": self.seq, "data": data }));
    }
}

/// A terminal to start, from the room or from this machine (`share`).
struct Start<'a> {
    id: String,
    command: Option<&'a str>,
    cwd: Option<&'a str>,
    access: Access,
    started_by: String,
    uses_slot: bool,
    /// A command the room asked a plain shell to run once: it gets the person's shell setup.
    one_shot: bool,
    /// Read as text, where color codes would only get in the way (no-color.org).
    no_color: bool,
    personal: bool,
}

struct Bridge {
    home: PathBuf,
    /// Where this bridge answers, which its terminals get in their environment.
    socket: String,
    token: String,
    belongs_to: Option<String>,
    linked_by: Option<String>,
    limits: Limits,
    /// Shared with the sender, which checks it as each message leaves.
    sharing: Arc<AtomicBool>,
    /// Sharing the room stopped can be resumed from the room; a stop on the machine can't.
    resumable: bool,
    room_features: Vec<String>,
    terminals: HashMap<u64, Terminal>,
    /// Programs ended here whose exit hasn't come yet; their terminal stays open until it does.
    ending: HashMap<u64, Pty>,
    /// The room's id for each terminal shared from this machine, to its local ref.
    linked: HashMap<String, String>,
    next_key: u64,
    out: Outbox,
    events: UnboundedSender<(u64, PtyEvent)>,
    /// The run states the tools in terminals report.
    runs: UnboundedSender<(u64, Value)>,
    wake: UnboundedSender<Wake>,
    /// The machine's T3 Code threads, while sharing.
    t3: Option<T3>,
    /// What the T3 Code side tells the room, and the pairing's last status, told again once the
    /// room says it takes `t3_status`.
    t3_told: UnboundedSender<Told>,
    t3_status: Option<Value>,
    rex: Tabs,
    /// Cua Spaces on this machine, when Cua is here.
    spaces: Option<spaces::Spaces>,
}

pub async fn run(home: &Path, socket: &str) -> Result<(), String> {
    let saved = config::load(home)?;
    let text = |field: &str| saved.get(field).and_then(Value::as_str).map(str::to_owned);
    let (Some(url), Some(token)) = (text("url"), text("token")) else {
        return Err("Pair this machine first.".into());
    };
    let limits = Limits::read(&saved["limits"])?;
    config::private_folder(home).map_err(|e| format!("Could not use {}: {e}", home.display()))?;
    #[cfg(windows)]
    crate::pty::end_terminals_with_bridge();

    let (asked_tx, mut asked) = unbounded_channel::<Asked>();
    let (hosts_tx, mut hosts) = unbounded_channel::<Kept>();
    let server = local::serve(socket, asked_tx, hosts_tx).await?;
    let mut link = Link::connect(&url, &token)
        .await
        .map_err(|e| e.message)?;
    let sharing = Arc::new(AtomicBool::new(true));
    let (out_tx, out_rx) = unbounded_channel();
    let (wake_tx, mut wake) = unbounded_channel();
    let (events_tx, mut events) = unbounded_channel();
    let (runs_tx, mut runs) = unbounded_channel();
    let (t3_tx, mut t3_told) = unbounded_channel();
    let (news_tx, mut news) = unbounded_channel();
    let (spaces_tx, mut spaces_told) = unbounded_channel();
    tokio::spawn(deliver(
        link.clone(),
        out_rx,
        Arc::clone(&sharing),
        wake_tx.clone(),
    ));
    let mut bridge = Bridge {
        home: home.into(),
        socket: socket.into(),
        token: token.clone(),
        belongs_to: text("belongsTo"),
        linked_by: text("linkedBy"),
        limits,
        sharing,
        resumable: false,
        room_features: Vec::new(),
        terminals: HashMap::new(),
        ending: HashMap::new(),
        linked: HashMap::new(),
        next_key: 0,
        out: Outbox(out_tx),
        events: events_tx,
        runs: runs_tx,
        wake: wake_tx,
        t3: None,
        t3_told: t3_tx,
        t3_status: None,
        rex: Tabs::new(socket, news_tx),
        spaces: None,
    };
    let mut tools = Tool::installed();
    if bridge.rex.available() {
        tools.push(rex::TOOL);
    }

    let after_seq = saved.get("afterSeq").and_then(Value::as_f64);
    let mut register = json!({
        "v": 1,
        "type": "register_machine",
        "hostname": gethostname::gethostname().to_string_lossy(),
        "os": crate::platform(),
        "bridgeVersion": "0.1.0",
        "tools": tools,
        "limits": bridge.limits.json(),
    });
    if let Some(seq) = after_seq {
        register["afterSeq"] = js_number(seq);
    }
    bridge.out.emit(register);
    if bridge.out.sent().await.is_err() {
        return Err(match wake.recv().await {
            Some(Wake::Lost(e)) => e.message,
            _ => LOST.into(),
        });
    }
    let mut cursor_seq = after_seq.unwrap_or(0.0);
    let mut inbox = link.inbox(cursor_seq).await.map_err(|e| e.message)?;
    println!("Bridge running.");
    bridge.start_t3();
    bridge.spaces =
        spaces::Spaces::start(bridge.out.clone(), bridge.limits.most_open, spaces_tx).await;

    let stop = stopped();
    tokio::pin!(stop);
    let mut heartbeat = interval_at(Instant::now() + HEARTBEAT, HEARTBEAT);
    let mut discovery = interval(rex::DISCOVERY);
    let outcome = loop {
        tokio::select! {
            update = inbox.next() => {
                let Some(Ok(messages)) = update else { break Err(LOST) };
                let mut advanced = false;
                let mut failed = false;
                for (seq, message) in messages {
                    if seq <= cursor_seq {
                        continue;
                    }
                    let handled = bridge.receive(&message).and_then(|()| {
                        config::update_pairing(home, &token, |saved| {
                            saved.insert("afterSeq".into(), js_number(seq));
                        })
                    });
                    if let Err(reason) = handled {
                        eprintln!("{reason}");
                        failed = true;
                        break;
                    }
                    cursor_seq = seq;
                    advanced = true;
                }
                if failed {
                    break Err(LOST);
                }
                if advanced {
                    let _ = bridge.out.0.send(Out::Ack(cursor_seq));
                    match link.inbox(cursor_seq).await {
                        Ok(next) => inbox = next,
                        Err(_) => break Err(LOST),
                    }
                }
            }
            Some((key, event)) = events.recv() => bridge.pty_event(key, event),
            Some((key, update)) = runs.recv() => bridge.run_state(key, update),
            Some(told) = t3_told.recv() => bridge.t3_told(told),
            Some(wake) = wake.recv() => match wake {
                Wake::Flush(key) => bridge.flush(key),
                Wake::Features(features) => bridge.learn(features),
                Wake::Lost(_) => break Err(LOST),
                Wake::HookGone(key, prompt) => bridge.hook_gone(key, &prompt),
            },
            Some((request, answer)) = asked.recv() => bridge.local(&request, answer),
            Some(host) = hosts.recv() => bridge.rex_connected(host),
            Some(news) = news.recv() => bridge.rex_news(news),
            Some(event) = spaces_told.recv() => bridge.space_event(event),
            _ = discovery.tick() => bridge.rex.look(),
            _ = heartbeat.tick() => {
                let mut link = link.clone();
                let lost = bridge.wake.clone();
                tokio::spawn(async move {
                    // A missed heartbeat is harmless; only a token the room no longer takes ends the bridge.
                    if let Err(e) = link.heartbeat().await
                        && (e.code == "unauthenticated" || e.code == "forbidden")
                    {
                        let _ = lost.send(Wake::Lost(e));
                    }
                });
            }
            () = &mut stop => break Ok(()),
        }
    };

    // Nothing more is asked of a bridge that is stopping.
    drop(server);
    bridge.close();
    let deadline = Instant::now() + CLOSE_WAIT;
    let _ = timeout_at(deadline, bridge.out.sent()).await;
    while !bridge.ending.is_empty() {
        match timeout_at(deadline, events.recv()).await {
            Ok(Some((key, PtyEvent::Exited(_)))) => {
                bridge.ending.remove(&key);
            }
            Ok(Some(_)) => {}
            _ => break,
        }
    }
    // The process is about to exit, which closes whatever a program that didn't end still holds;
    // closing a Windows console here could wait on it.
    for (_, pty) in bridge.ending.drain() {
        std::mem::forget(pty);
    }
    outcome.map_err(str::to_owned)
}

/// Sends what the bridge queues, one message at a time and in order. Any failure ends the link:
/// the room would otherwise miss a message the ones after it depend on.
async fn deliver(
    mut link: Link,
    mut queue: UnboundedReceiver<Out>,
    sharing: Arc<AtomicBool>,
    wake: UnboundedSender<Wake>,
) {
    while let Some(out) = queue.recv().await {
        let result = match out {
            Out::Message(message) => {
                // Checked as it leaves: output read before sharing stopped never goes after it.
                if message["type"] == "terminal_output" && !sharing.load(Ordering::SeqCst) {
                    continue;
                }
                link.send(&message).await.map(|reply| {
                    if let Some(features) = reply["features"].as_array() {
                        let features = features.iter().filter_map(Value::as_str).map(str::to_owned);
                        let _ = wake.send(Wake::Features(features.collect()));
                    }
                })
            }
            Out::Ack(seq) => link.ack(seq).await,
            Out::Sent(done) => {
                let _ = done.send(());
                continue;
            }
        };
        if let Err(e) = result {
            sharing.store(false, Ordering::SeqCst);
            let _ = wake.send(Wake::Lost(e));
            return;
        }
    }
}

impl Bridge {
    fn sharing(&self) -> bool {
        self.sharing.load(Ordering::SeqCst)
    }

    /// Notes what the room says it takes. Once it names `bridge_features`, it hears which of its
    /// features this bridge handles: none yet, as threads and run messages are still to come.
    fn learn(&mut self, features: Vec<String>) {
        for feature in features {
            if self.room_features.contains(&feature) {
                continue;
            }
            if feature == "bridge_features" {
                self.out
                    .emit(json!({ "v": 1, "type": "bridge_features", "features": [] }));
            }
            if feature == rex::FEATURE {
                self.rex.enable_reports();
            }
            let t3_status = feature == "t3_status";
            self.room_features.push(feature);
            if t3_status && let Some(status) = self.t3_status.clone() {
                self.t3_told(Told::Status(status));
            }
        }
        self.report_rex();
    }

    fn receive(&mut self, message: &Value) -> Result<(), String> {
        if message["v"] != 1 {
            return Err("Unsupported bridge protocol version".into());
        }
        let kind = message["type"].as_str().unwrap_or_default();
        match kind {
            "unlink" => return self.unlink(),
            "stop_sharing" => self.stop_sharing(true),
            "resume_sharing" => {
                if !self.sharing() && self.resumable {
                    self.sharing.store(true, Ordering::SeqCst);
                    self.resumable = false;
                    self.start_t3();
                }
            }
            "room_features" => {
                let features = message["features"].as_array().into_iter().flatten();
                self.learn(
                    features
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect(),
                );
            }
            "start_terminal" => self.start_from_room(message),
            "share_rex_tab" => self.share_rex_tab(message),
            kind if spaces::is_space_message(kind) => self.space_message(message),
            _ if !self.sharing() => {}
            "terminal_linked" => {
                if let (Some(local), Some(id)) = (
                    message["localRef"].as_str(),
                    message["terminalId"].as_str(),
                ) && self.terminals.values().any(|t| t.id == local)
                {
                    self.linked.insert(id.into(), local.into());
                }
            }
            _ => self.terminal_message(kind, message),
        }
        Ok(())
    }

    fn terminal_message(&mut self, kind: &str, message: &Value) {
        // An answer to an approval names its run by `source` (packages/protocol, `answer_prompt`);
        // the other terminal messages name it by `terminalId`.
        let source = &message["source"];
        let id = match message["terminalId"].as_str() {
            Some(id) => id,
            None if source["kind"] == "terminal" => match source["terminalId"].as_str() {
                Some(id) => id,
                None => return,
            },
            None => return,
        };
        let local = self.linked.get(id).map_or(id, String::as_str);
        let found = self
            .terminals
            .iter_mut()
            .find(|(_, t)| t.id == local && t.shared);
        let from = message["from"]["memberId"].as_str().unwrap_or_default();
        let Some((&key, terminal)) = found else {
            if kind == "input" {
                self.out.input_rejected(id, from, "terminal_not_shared");
            }
            return;
        };
        match kind {
            "driver_changed" => {
                let next = message["driver"]["memberId"].as_str();
                // Below Drive the wheel can only go back to whoever started the terminal, or to
                // whoever the machine belongs to, so the room can't hand a Watch or Suggest
                // terminal to a teammate to type as them (ADR 0025).
                match next {
                    Some(member)
                        if terminal.access < Access::Drive
                            && member != terminal.started_by
                            && self.belongs_to.as_deref() != Some(member) =>
                    {
                        self.out
                            .input_rejected(&terminal.id, member, "driver_change_rejected");
                    }
                    _ => terminal.driver = next.map(str::to_owned),
                }
            }
            "change_access" => {
                if let Some(asked) = Access::parse(&message["access"]) {
                    terminal.access = asked.min(self.limits.most_open);
                    if terminal.access != asked {
                        let access = terminal.access.name();
                        self.out.emit(json!({ "v": 1, "type": "terminal_access", "terminalId": terminal.id, "access": access }));
                    }
                }
            }
            "stop_terminal" => self.end(key),
            // Access limits teammates, never the driver: only the driver's answer counts, and
            // only for the approval that waits now.
            "answer_prompt" => {
                let reason = match &terminal.approval {
                    _ if terminal.driver.as_deref() != Some(from) => Some("not_driver"),
                    None => Some("no_pending_approval"),
                    Some(approval) if message["promptId"] != approval.prompt_id.as_str() => {
                        Some("stale_prompt")
                    }
                    Some(_) => None,
                };
                match reason {
                    Some(reason) => self.out.input_rejected(&terminal.id, from, reason),
                    None => {
                        let allowed = message["answer"] == "allow";
                        self.settle_approval(key, Some(if allowed { "allow" } else { "deny" }));
                    }
                }
            }
            // The terminal has one size, so as with input only its driver sets it.
            "resize_terminal" => {
                if terminal.driver.as_deref() != Some(from) {
                    self.out.input_rejected(&terminal.id, from, "not_driver");
                } else if let (Some(cols), Some(rows)) =
                    (message["cols"].as_f64(), message["rows"].as_f64())
                {
                    let clamp = |n: f64, (low, high): (f64, f64)| n.round().clamp(low, high) as u16;
                    terminal
                        .program
                        .resize((clamp(cols, COLS), clamp(rows, ROWS)));
                }
            }
            // A Rex tab's program gets its terminal's own replies from Rex, which answers queries
            // even with no Rex app open. The room screen answers them too, so its automatic replies,
            // as the room marks them, are dropped: one answer per query. Typing always passes.
            "input"
                if terminal.program.tab().is_some()
                    && message["reply"] == true
                    && message["data"]
                        .as_str()
                        .is_some_and(rex::is_terminal_replies) => {}
            // At every access level, only the driver's input reaches the terminal.
            "input" => {
                if terminal.driver.as_deref() != Some(from) {
                    self.out.input_rejected(&terminal.id, from, "not_driver");
                } else if let Some(data) = message["data"].as_str() {
                    terminal.program.write(data);
                }
            }
            _ => {}
        }
    }

    fn start_from_room(&mut self, message: &Value) {
        let Some(id) = message["terminalId"].as_str() else {
            return;
        };
        if !self.sharing() {
            return self.out.start_failed(id, "sharing_stopped");
        }
        if self.terminals.values().any(|t| t.id == id) {
            return;
        }
        let started_by = message["startedBy"]["memberId"].as_str().unwrap_or_default();
        // Slots are counted from who the machine belongs to, never from the room's `usesSlot`.
        let uses_slot = self.belongs_to.as_deref() != Some(started_by);
        let refusal = if self.refuses_start(started_by, message["accountable"]["memberId"].as_str())
        {
            Some("owner_only")
        } else if message["inRex"] == true && !self.rex.available() {
            Some("rex_unavailable")
        } else if !message["profileId"].is_null() {
            // Profiles are still to come.
            Some("profile_not_supported")
        } else if uses_slot
            && self.terminals.values().filter(|t| t.uses_slot).count() >= self.limits.slots
        {
            Some("no_free_slot")
        } else {
            None
        };
        if let Some(reason) = refusal {
            return self.out.start_failed(id, reason);
        }
        let command = message["command"].as_str();
        let one_shot = message["harness"] == "shell" && command.is_some();
        if message["inRex"] == true && Access::parse(&message["access"]).is_some() {
            return self
                .rex
                .open(message, one_shot, one_shot || message["noColor"] == true);
        }
        let started = Access::parse(&message["access"])
            .ok_or_else(|| "The room asked for an unknown access level.".to_owned())
            .and_then(|access| {
                self.start(Start {
                    id: id.into(),
                    command,
                    cwd: message["cwd"].as_str(),
                    access,
                    started_by: started_by.into(),
                    uses_slot,
                    one_shot,
                    no_color: message["noColor"] == true,
                    personal: false,
                })
            });
        if let Err(reason) = started {
            eprintln!("Could not start a terminal for the room: {reason}");
            self.out.start_failed(id, "start_failed");
        }
    }

    /// While the machine's own limit is below Drive, a personal machine takes the room's terminals
    /// only for whoever it belongs to, or for an agent of theirs (ADR 0025). The room refuses them
    /// first; this is the machine's own check.
    fn refuses_start(&self, started_by: &str, accountable: Option<&str>) -> bool {
        let Some(person) = self.belongs_to.as_deref() else {
            return false;
        };
        self.limits.most_open < Access::Drive
            && started_by != person
            && accountable != Some(person)
    }

    fn start(&mut self, start: Start) -> Result<(), String> {
        let run = start
            .command
            .filter(|_| !start.one_shot)
            .map(|command| self.with_hooks(command));
        let shell = terminal_shell(run.as_deref().or(start.command), start.one_shot);
        let cwd = match start.cwd {
            Some(cwd) => expand_home(cwd),
            None => env::current_dir().map_err(|e| format!("Could not find this folder: {e}"))?,
        };
        let pwd = cwd.to_string_lossy();
        let mut set = Vec::new();
        // As node-pty did for the TypeScript bridge on Unix: programs read the terminal's type,
        // and a shell trusts an inherited PWD that names its folder.
        if cfg!(unix) {
            set.extend([("TERM", "xterm-256color"), ("PWD", &*pwd)]);
        }
        // A hook acts as this terminal with its id and the secret only its own processes have.
        let secret = new_secret();
        set.extend([
            ("UPLINK_TERMINAL_REF", &*start.id),
            ("UPLINK_TERMINAL_SECRET", &*secret),
            ("UPLINK_BRIDGE_SOCKET", &*self.socket),
        ]);
        let mut remove = Vec::new();
        if start.one_shot || start.no_color {
            set.push(("NO_COLOR", "1"));
            remove.push("FORCE_COLOR");
        }
        let key = self.next_key;
        self.next_key += 1;
        let pty = Pty::spawn(&shell, &cwd, &set, &remove, SIZE, key, self.events.clone())?;
        let access = start.access.min(self.limits.most_open);
        // The room and the tools see the command as asked, without the hooks.
        let command = start.command.unwrap_or(&shell.label);
        let tool = Tool::of(command);
        let mut started = json!({
            "v": 1,
            "type": "terminal_started",
            "localRef": start.id,
            "title": command,
            "tool": tool.map_or("shell", Tool::name),
            "access": access.name(),
        });
        if !start.personal {
            started["terminalId"] = start.id.clone().into();
        }
        if let Some(cwd) = start.cwd {
            started["cwd"] = cwd.into();
        }
        self.out.emit(started);
        self.out.emit(json!({ "v": 1, "type": "run_state_changed", "source": { "kind": "terminal", "terminalId": start.id }, "state": "unknown" }));
        if access != start.access {
            self.out.emit(json!({ "v": 1, "type": "terminal_access", "terminalId": start.id, "access": access.name() }));
        }
        let follower =
            tool.and_then(|tool| tool.follow(command, &cwd, pty.tty(), key, self.runs.clone()));
        self.terminals.insert(
            key,
            Terminal {
                id: start.id,
                program: Program::Pty(pty),
                access,
                driver: Some(start.started_by.clone()),
                started_by: start.started_by,
                uses_slot: start.uses_slot,
                room_started: !start.personal,
                shared: true,
                seq: 0,
                output: String::new(),
                partial: Vec::new(),
                flush_due: false,
                _follower: follower,
                secret,
                approval: None,
                #[cfg(unix)]
                codex: None,
            },
        );
        Ok(())
    }

    /// The command a terminal runs for `command`: Claude Code with the bridge's hooks, and on
    /// macOS and Linux Codex on an app server of its own with them. Anything else, and a command
    /// whose hooks can't be set up, runs as given.
    fn with_hooks(&self, command: &str) -> String {
        let tool = Tool::of(command);
        if !matches!(tool, Some(Tool::Claude | Tool::Codex)) {
            return command.into();
        }
        let hooked = env::current_exe()
            .map_err(|e| format!("Could not find the bridge's own program: {e}"))
            .and_then(|bridge| match tool {
                Some(Tool::Codex) if cfg!(windows) => Ok(command.into()),
                Some(Tool::Codex) => Ok(codex::session_command(command, &bridge.to_string_lossy())),
                _ => claude::write_settings(&self.home, &bridge)
                    .map(|file| claude::with_settings(command, &file)),
            });
        hooked.unwrap_or_else(|reason| {
            eprintln!("{reason}. The terminal starts without the bridge's hooks.");
            command.into()
        })
    }

    fn pty_event(&mut self, key: u64, event: PtyEvent) {
        match event {
            PtyEvent::Output(bytes) => {
                let Some(terminal) = self.terminals.get_mut(&key) else {
                    return;
                };
                if !terminal.shared {
                    return;
                }
                terminal.partial.extend_from_slice(&bytes);
                decode(&mut terminal.partial, &mut terminal.output);
                self.collected(key);
            }
            PtyEvent::Exited(code) => {
                if let Some(pty) = self.ending.remove(&key) {
                    close(pty);
                    return;
                }
                let Some(mut terminal) = self.terminals.remove(&key) else {
                    return;
                };
                terminal.flush(&self.out);
                if terminal.shared {
                    let mut ended = json!({ "v": 1, "type": "terminal_ended", "terminalId": terminal.id, "reason": "exited" });
                    if let Some(code) = code {
                        ended["exitCode"] = code.into();
                    }
                    self.out.emit(ended);
                }
                self.linked.retain(|_, local| *local != terminal.id);
                terminal.end_codex();
                if let Program::Pty(pty) = terminal.program {
                    close(pty);
                }
            }
        }
    }

    /// Sends what a terminal collected 30 ms after it started to, or at once past 16 KiB.
    fn collected(&mut self, key: u64) {
        let Some(terminal) = self.terminals.get_mut(&key) else {
            return;
        };
        if terminal.output.len() >= FLUSH_AT {
            terminal.flush(&self.out);
        } else if !terminal.flush_due {
            terminal.flush_due = true;
            let wake = self.wake.clone();
            tokio::spawn(async move {
                sleep(FLUSH_AFTER).await;
                let _ = wake.send(Wake::Flush(key));
            });
        }
    }

    /// Passes on a run state a terminal's tool reported. Every approval gets a fresh id, so an
    /// answer can only apply to the approval it names.
    fn run_state(&mut self, key: u64, mut update: Value) {
        let Some(terminal) = self.terminals.get(&key).filter(|t| t.shared) else {
            return;
        };
        if update["prompt"]["kind"] == "approval" {
            update["prompt"]["promptId"] = uuid::Uuid::new_v4().to_string().into();
        }
        state(&self.out, &terminal.id, update);
    }

    /// Takes new limits set on this machine. Live terminals come down to them at once, and the
    /// room hears `limits_changed`, which keeps them live where registering again would end them.
    fn set_limits(&mut self, request: &Value) -> Result<Value, String> {
        let limits = Limits::read(&request["limits"])?;
        let shown = limits.json();
        // The limits belong to the machine, not to a pairing, so they're saved whatever the token.
        config::update(&self.home, |saved| {
            saved.insert("limits".into(), shown.clone());
        })?;
        for terminal in self.terminals.values_mut() {
            let access = terminal.access.min(limits.most_open);
            if access != terminal.access {
                terminal.access = access;
                if terminal.shared {
                    self.out.emit(json!({ "v": 1, "type": "terminal_access", "terminalId": terminal.id, "access": access.name() }));
                }
            }
        }
        if let Some(spaces) = &mut self.spaces {
            spaces.set_limits(limits.most_open);
        }
        self.limits = limits;
        self.out
            .emit(json!({ "v": 1, "type": "limits_changed", "limits": shown }));
        Ok(shown)
    }

    fn flush(&mut self, key: u64) {
        if let Some(terminal) = self.terminals.get_mut(&key) {
            terminal.flush(&self.out);
        }
    }

    /// Ends a terminal here. The room hears at once; its program may take longer to exit.
    fn end(&mut self, key: u64) {
        let Some(mut terminal) = self.terminals.remove(&key) else {
            return;
        };
        terminal.flush(&self.out);
        if terminal.shared {
            self.out.ended(&terminal.id, "stopped");
        }
        self.linked.retain(|_, local| *local != terminal.id);
        self.let_go(key, terminal);
        self.report_rex();
    }

    /// Ends a terminal's program, or for a tab the person opened in Rex only its sharing. A pty is
    /// kept until its program exits.
    fn let_go(&mut self, key: u64, mut terminal: Terminal) {
        terminal.program.kill();
        terminal.end_codex();
        if let Program::Pty(pty) = terminal.program {
            self.ending.insert(key, pty);
        }
    }

    /// Stops sharing every terminal. The ones the room started end; the ones shared from this
    /// machine keep running here, and Rex tabs are let go so they can be shared again. A stop made on the machine can't be undone from the room.
    fn stop_sharing(&mut self, by_room: bool) {
        if !by_room {
            self.resumable = false;
        } else if self.sharing() {
            self.resumable = true;
        }
        self.sharing.store(false, Ordering::SeqCst);
        self.t3 = None;
        if let Some(spaces) = &mut self.spaces {
            spaces.stop_all("stopped");
        }
        let ended: Vec<u64> = self.terminals.keys().copied().collect();
        for key in ended {
            self.settle_approval(key, None);
            let terminal = self.terminals.get_mut(&key).expect("listed above");
            terminal.output.clear();
            terminal.partial.clear();
            let was_shared = std::mem::replace(&mut terminal.shared, false);
            if was_shared {
                self.out.ended(&terminal.id, "stopped");
            }
            if terminal.room_started || terminal.program.tab().is_some() {
                let terminal = self.terminals.remove(&key).expect("listed above");
                self.let_go(key, terminal);
            }
        }
        self.report_rex();
    }

    /// Forgets this pairing: what was kept for it here, and its token, unless a new pairing
    /// replaced it meanwhile.
    fn unlink(&mut self) -> Result<(), String> {
        self.stop_sharing(false);
        config::forget_pairing_files(&self.home)?;
        config::update_pairing(&self.home, &self.token, config::forget_pairing)
    }

    /// Ends every terminal as the bridge stops. No exit code: the bridge stopped the work, it
    /// didn't finish.
    fn close(&mut self) {
        self.sharing.store(false, Ordering::SeqCst);
        self.resumable = false;
        self.t3 = None;
        if let Some(mut spaces) = self.spaces.take() {
            spaces.stop_all("bridge_stopped");
        }
        let keys: Vec<u64> = self.terminals.keys().copied().collect();
        for key in keys {
            let terminal = self.terminals.remove(&key).expect("listed above");
            if terminal.shared {
                self.out.ended(&terminal.id, "bridge_stopped");
            }
            self.let_go(key, terminal);
        }
    }

    fn local(&mut self, request: &Value, answer: Answer) {
        let result = match request["type"].as_str().unwrap_or_default() {
            "hook" | "codex-hook" => return self.hook(request, answer),
            #[cfg(unix)]
            "codex-server" => Ok(self.codex_server(request)),
            "probe" => Ok(json!({})),
            // The desktop app restarts itself to update only while nothing would end. A tab the
            // person opened in Rex outlives the bridge.
            "busy" => {
                let ending = |t: &&Terminal| t.program.tab().is_none_or(|tab| tab.owns);
                Ok(json!({ "terminals": self.terminals.values().filter(ending).count() }))
            }
            "stop-sharing" => {
                self.stop_sharing(false);
                Ok(json!({}))
            }
            "unlink" => self.unlink().map(|()| json!({})),
            "share" => self.share(request),
            "limits" => self.set_limits(request),
            "t3-threads" => match &self.t3 {
                Some(t3) => return t3.ask(t3_threads::Ask::Threads(answer)),
                None => Ok(t3_threads::stopped_view(self.pairing().map(|p| p.machine_id).as_deref())),
            },
            "t3-share" => match &self.t3 {
                Some(t3) => return t3.ask(t3_threads::Ask::Share(request.clone(), answer)),
                None => Err("Sharing is stopped on this machine, so its T3 Code threads can't be shared. Resume sharing first.".into()),
            },
            "rex-tabs" => Ok(json!({ "tabs": self.rex.list(&self.rex_shared()) })),
            "share-rex" => self.share_rex_locally(request),
            "unshare-rex" => self.unshare_rex_locally(request),
            _ => Err("Local bridge command failed".into()),
        };
        self.answer(answer, result);
    }

    /// The pairing this bridge runs for, as `bridge.json` names it.
    fn pairing(&self) -> Option<t3_threads::Pairing> {
        let saved = config::load(&self.home).ok()?;
        Some(t3_threads::Pairing {
            machine_id: saved.get("machineId")?.as_str()?.into(),
            team_id: saved
                .get("teamId")
                .and_then(Value::as_str)
                .map(str::to_owned),
        })
    }

    /// Starts following this machine's T3 Code, for a bridge that shares.
    fn start_t3(&mut self) {
        if let Some(pairing) = self.pairing() {
            self.t3 = Some(T3::start(self.home.clone(), pairing, self.t3_told.clone()));
        }
    }

    /// Passes on what the T3 Code side says, while sharing and only what the room takes.
    fn t3_told(&mut self, told: Told) {
        let message = match told {
            Told::Run(message) => message,
            Told::Status(status) => {
                self.t3_status = Some(status.clone());
                if !self.room_features.iter().any(|f| f == "t3_status") {
                    return;
                }
                let mut message = json!({ "v": 1, "type": "t3_status" });
                message
                    .as_object_mut()
                    .expect("an object")
                    .extend(status.as_object().cloned().unwrap_or_default());
                message
            }
            Told::Closed(thread) => {
                if !self.room_features.iter().any(|f| f == "thread_closed") {
                    return;
                }
                json!({ "v": 1, "type": "thread_closed", "threadRef": thread })
            }
        };
        if self.sharing() && self.t3.is_some() {
            self.out.emit(message);
        }
    }

    /// Answered once the room has heard, so whoever asked can count on it.
    fn answer(&self, answer: Answer, result: Result<Value, String>) {
        let sent = self.out.sent();
        tokio::spawn(async move {
            let _ = sent.await;
            let _ = answer.send(result);
        });
    }

    /// The shared terminal a local request acts as: the one it names, when it gives the secret
    /// the bridge put in that terminal's environment. A process outside the terminal can't act
    /// as its run by naming its id, though one running as the same user can still read the
    /// terminal's environment.
    fn as_terminal(&self, request: &Value) -> Option<u64> {
        let (id, secret) = (request["terminalId"].as_str()?, request["secret"].as_str()?);
        if !self.sharing() {
            return None;
        }
        let same = |kept: &str| {
            kept.len() == secret.len()
                && kept
                    .bytes()
                    .zip(secret.bytes())
                    .fold(0, |differ, (a, b)| differ | (a ^ b))
                    == 0
        };
        self.terminals
            .iter()
            .find(|(_, t)| t.shared && t.id == id && same(&t.secret))
            .map(|(&key, _)| key)
    }

    /// A Claude Code hook (`hook EVENT`) or a Codex one (`codex-hook EVENT`) in one of this
    /// bridge's terminals: the run's state goes to the room, and an approval waits for the run's
    /// driver to answer it there. Answers the JSON the tool reads from the hook; `{}` changes
    /// nothing.
    fn hook(&mut self, request: &Value, answer: Answer) {
        let codex = request["type"] == "codex-hook";
        let event = request["event"].as_str().unwrap_or_default();
        let payload = &request["payload"];
        let approval = event == "PermissionRequest";
        let Some(key) = self.as_terminal(request) else {
            // Anything that isn't the terminal's own process is denied.
            let refused = if approval && !codex {
                claude::decision("deny")
            } else {
                json!({})
            };
            return self.answer(answer, Ok(refused));
        };
        #[cfg(unix)]
        if let (true, Some(thread), Some(link)) = (
            codex,
            payload["session_id"].as_str().filter(|t| !t.is_empty()),
            &self.terminals[&key].codex,
        ) {
            link.bind(thread);
        }
        let update = if codex {
            codex::update(event, payload)
        } else {
            claude::update(event, payload)
        };
        let Some(mut update) = update else {
            return self.answer(answer, Ok(json!({})));
        };
        if !codex {
            // Claude Code moved on, so an approval it asked for was answered in the terminal.
            self.settle_approval(key, None);
        }
        let terminal = self.terminals.get_mut(&key).expect("found above");
        if !approval {
            // A command running beside one that waits on an approval says it works, which would
            // take the approval out of the room while Codex still waits: the room hears Working
            // once it's answered.
            if terminal.approval.is_none() {
                state(&self.out, &terminal.id, update);
            }
            return self.answer(answer, Ok(json!({})));
        }
        // One at a time: another that Codex asks meanwhile, from a command running beside the
        // first, gets no decision, so Codex asks in the terminal.
        if terminal.approval.is_some() {
            return self.answer(answer, Ok(json!({})));
        }
        let prompt_id = uuid::Uuid::new_v4().to_string();
        update["prompt"]["promptId"] = prompt_id.clone().into();
        let (decide, decided) = oneshot::channel();
        terminal.approval = Some(Approval {
            prompt_id: prompt_id.clone(),
            codex_text: codex.then(|| update["prompt"]["text"].as_str().unwrap_or_default().into()),
            decide,
        });
        state(&self.out, &terminal.id, update);
        let wake = self.wake.clone();
        let mut answer = answer;
        tokio::spawn(async move {
            let decision = tokio::select! {
                decision = decided => Some(decision),
                () = answer.closed() => None,
            };
            match decision {
                Some(Ok(decision)) => {
                    let _ = answer.send(Ok(decision));
                }
                // The terminal went, and its approval with it.
                Some(Err(_)) => {}
                None => {
                    let _ = wake.send(Wake::HookGone(key, prompt_id));
                }
            }
        });
    }

    /// Ends the approval a terminal waits on: with the driver's answer from the room, or with
    /// none when it ended some other way.
    fn settle_approval(&mut self, key: u64, answer: Option<&str>) {
        let live = self.sharing();
        let Some(terminal) = self.terminals.get_mut(&key) else {
            return;
        };
        let Some(approval) = terminal.approval.take() else {
            return;
        };
        let (decision, update) = match (answer, approval.codex_text) {
            (Some(answer), codex) => {
                let after = if answer == "allow" || codex.is_some() {
                    "working"
                } else {
                    "unknown"
                };
                (claude::decision(answer), json!({ "state": after }))
            }
            (None, None) => (claude::decision("deny"), json!({ "state": "unknown" })),
            // Codex now asks in the terminal, where the room can't answer.
            (None, Some(text)) => (
                json!({}),
                json!({ "state": "waiting", "prompt": { "kind": "question",
                    "text": format!("{text} Answer it in the terminal.") } }),
            ),
        };
        let _ = approval.decide.send(decision);
        if live && terminal.shared {
            state(&self.out, &terminal.id, update);
        }
    }

    fn hook_gone(&mut self, key: u64, prompt_id: &str) {
        let waiting = self.terminals.get(&key).and_then(|t| t.approval.as_ref());
        if waiting.is_some_and(|approval| approval.prompt_id == prompt_id) {
            self.settle_approval(key, None);
        }
    }

    /// `uplink-bridge codex` started the terminal's Codex on an app server of its own and says
    /// where, or with `ended` that it stopped that server.
    #[cfg(unix)]
    fn codex_server(&mut self, request: &Value) -> Value {
        let Some(key) = self.as_terminal(request) else {
            return json!({});
        };
        let terminal = self.terminals.get_mut(&key).expect("found above");
        terminal.codex = None;
        let socket = request["socket"].as_str().filter(|s| !s.is_empty());
        if let (false, Some(socket)) = (request["ended"] == true, socket) {
            let pid = request["pid"]
                .as_i64()
                .and_then(|pid| i32::try_from(pid).ok())
                .filter(|&pid| pid > 0);
            terminal.codex = Some(codex::Link::start(
                socket.into(),
                pid,
                key,
                self.runs.clone(),
            ));
        }
        json!({})
    }

    /// Shares a terminal started here. Whoever linked the machine starts and drives it.
    fn share(&mut self, request: &Value) -> Result<Value, String> {
        if !self.sharing() {
            return Err("Sharing has stopped. Restart the bridge, or resume sharing from the room if it was stopped there.".into());
        }
        let access = match &request["access"] {
            Value::Null => self.limits.most_open,
            asked => Access::parse(asked).ok_or("Unknown access level")?,
        };
        let id = uuid::Uuid::new_v4().to_string();
        self.start(Start {
            id: id.clone(),
            command: request["command"].as_str(),
            cwd: request["cwd"].as_str(),
            access,
            started_by: self.linked_by.clone().unwrap_or_else(|| "local".into()),
            uses_slot: false,
            one_shot: false,
            no_color: false,
            personal: true,
        })?;
        Ok(json!({ "localRef": id }))
    }
}

/// Tells the room a terminal's run state.
fn state(out: &Outbox, terminal: &str, update: Value) {
    let mut message = json!({ "v": 1, "type": "run_state_changed", "source": { "kind": "terminal", "terminalId": terminal } });
    if let (Some(message), Value::Object(update)) = (message.as_object_mut(), update) {
        message.extend(update);
    }
    out.emit(message);
}

/// The bytes of two version 4 UUIDs (244 random bits), as base64url.
fn new_secret() -> String {
    use base64::Engine;
    let bytes: Vec<u8> = (0..2)
        .flat_map(|_| *uuid::Uuid::new_v4().as_bytes())
        .collect();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// Moves what `partial` holds of whole characters to `output`, keeping the start of one the
/// program hasn't finished writing. Bytes that are no character become U+FFFD: the room refuses a
/// string that isn't well formed, and with it the link.
pub(crate) fn decode(partial: &mut Vec<u8>, output: &mut String) {
    let mut rest = &partial[..];
    loop {
        match std::str::from_utf8(rest) {
            Ok(text) => {
                output.push_str(text);
                rest = &[];
                break;
            }
            Err(e) => {
                let (good, bad) = rest.split_at(e.valid_up_to());
                output.push_str(std::str::from_utf8(good).expect("checked as valid"));
                let Some(len) = e.error_len() else {
                    rest = bad;
                    break;
                };
                output.push(char::REPLACEMENT_CHARACTER);
                rest = &bad[len..];
            }
        }
    }
    *partial = rest.to_vec();
}

/// Closes a terminal off the runtime: on Windows closing the console waits for its output to be
/// read.
fn close(pty: Pty) {
    std::thread::spawn(move || drop(pty));
}

/// Settles on Ctrl-C, or on Unix when the bridge is asked to stop (SIGTERM, as systemd does).
async fn stopped() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let Ok(mut term) = signal(SignalKind::terminate()) else {
            let _ = tokio::signal::ctrl_c().await;
            return;
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(windows)]
    let _ = tokio::signal::ctrl_c().await;
}
