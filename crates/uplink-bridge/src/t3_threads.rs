//! Sharing this machine's T3 Code threads with the room. A thread T3 Code has is private until
//! someone on this machine picks it (`uplink-bridge t3-share`, or the app's machine settings):
//! pairing, choosing a project or starting a thread in T3 Code shares nothing. The room gets each
//! picked thread as a run, with where it stands, and hears when it stops being shared or T3 Code
//! closes it. The list of threads goes only to the person here, over the local socket.
//!
//! The choice belongs to one pairing and one T3 Code environment (`t3-threads.json`). A file saved
//! for another pairing is deleted unread, and one picked in another environment (T3 Code paired
//! again, another server) shares nothing until someone here picks again.
//!
//! One task keeps the connection to T3 Code: it follows T3 Code's shell (its projects and
//! threads), pairs with this machine's T3 Code by itself when it has no session or T3 Code refuses
//! the one it has, and answers the local requests about threads.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::io::Write;
use std::path::PathBuf;
use std::pin::Pin;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::{Instant, MissedTickBehavior, interval, sleep_until};

use crate::config;
use crate::t3::{self, Frame, Rpc, Session};

/// How long to wait before connecting to T3 Code again (t3code.ts, `retryMs`).
const RETRY: Duration = Duration::from_secs(5);
/// While T3 Code refuses the session or there is none: how often the saved one is read again
/// (`sessionPollMs`), and how often the bridge pairs by itself or tries the refused one anyway
/// (`refusedRetryMs`).
const SESSION_POLL: Duration = Duration::from_secs(30);
const REPAIR_WAIT: Duration = Duration::from_secs(300);
/// How soon before a session ends the bridge renews it (t3code.ts, `T3_RENEW_MS`).
const RENEW_BEFORE_MS: f64 = 8.0 * 24.0 * 60.0 * 60.0 * 1000.0;
/// A ping every 10 s; three missed and the server went quiet (t3client.ts).
const PING: Duration = Duration::from_secs(10);
/// Most threads one machine shares by pick (t3ShareSpec.ts, `T3_SHARE_MAX`).
const SHARE_MAX: usize = 500;
/// Runtime request kinds a person answers as an approval (T3 Code's `ProviderRequestKind`).
const APPROVAL_KINDS: [&str; 5] = [
    "command",
    "file-read",
    "file-change",
    "mcp-elicitation",
    "permission",
];

/// What the bridge passes on to the room.
pub enum Told {
    /// A `run_state_changed` for a shared thread.
    Run(Value),
    /// Where the T3 Code pairing stands, as `t3_status` says it.
    Status(Value),
    /// T3 Code closed a thread the room had, or it stopped being shared: its run takes no more
    /// messages.
    Closed(String),
}

type Answer = oneshot::Sender<Result<Value, String>>;

/// A local request about T3 Code threads.
pub enum Ask {
    /// `t3-threads`: this machine's threads and which of them the room gets.
    Threads(Answer),
    /// `t3-share`: share exactly the threads named.
    Share(Value, Answer),
}

/// The pairing the bridge runs for: a choice saved for any other is never used.
#[derive(Clone)]
pub struct Pairing {
    pub machine_id: String,
    pub team_id: Option<String>,
}

/// The running task. Dropping it ends the connection; the room hears nothing more.
pub struct T3 {
    asks: UnboundedSender<Ask>,
    task: JoinHandle<()>,
}

impl Drop for T3 {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl T3 {
    pub fn start(home: PathBuf, pairing: Pairing, told: UnboundedSender<Told>) -> Self {
        let (asks, asked) = unbounded_channel();
        let file = home.join("t3-threads.json");
        let saved = load(&file, &pairing);
        let applied = saved.as_ref().map(|saved| Selection {
            environment: Some(saved.environment.clone()),
            threads: saved.threads.iter().map(|t| t.id.clone()).collect(),
        });
        let threads = Threads {
            home,
            file,
            pairing,
            told,
            saved,
            applied: applied.unwrap_or_default(),
            revision: 0,
            session: None,
            refused_since: None,
            paired_at: None,
            environment: None,
            providers: Vec::new(),
            projects: HashMap::new(),
            threads: HashMap::new(),
            synced: false,
            shell: None,
            reading: HashMap::new(),
            admitted: HashSet::new(),
            reported: HashMap::new(),
            lost_runs: HashSet::new(),
            pending: HashMap::new(),
            generation: HashMap::new(),
            status: String::new(),
        };
        Self {
            asks,
            task: tokio::spawn(threads.run(asked)),
        }
    }

    pub fn ask(&self, ask: Ask) {
        let _ = self.asks.send(ask);
    }
}

/// The view `t3-threads` answers while sharing is stopped: T3 Code isn't read then.
pub fn stopped_view(machine_id: Option<&str>) -> Value {
    json!({ "machineId": machine_id, "revision": 0, "state": "sharing_stopped",
        "threads": [], "missing": [] })
}

/// Threads picked on this machine, for one T3 Code environment.
#[derive(Default)]
struct Selection {
    environment: Option<String>,
    threads: Vec<String>,
}

/// A thread as it was when it was picked, to show while T3 Code doesn't list it.
struct SavedThread {
    id: String,
    title: Option<String>,
    project: Option<String>,
}

struct Saved {
    environment: String,
    threads: Vec<SavedThread>,
}

/// What an answer from T3 Code is for.
enum Reading {
    /// The prompt of the request a thread waits on.
    Prompt {
        thread: String,
        generation: u64,
        request: String,
    },
    /// Whether a thread T3 Code removed was deleted or archived.
    Removed { thread: String, generation: u64 },
}

/// How an attempt to reach T3 Code went.
enum Opened {
    Connected {
        rpc: Box<Rpc>,
        session: Session,
        config: Value,
        shell: String,
    },
    /// T3 Code turned the session down.
    Refused(Session),
    Unreachable(Session),
    /// No session to try: none saved, and none from pairing by itself.
    NoSession,
}

type Opening = Pin<Box<dyn Future<Output = Opened> + Send>>;
type Renewing = Pin<Box<dyn Future<Output = Option<Session>> + Send>>;

struct Threads {
    home: PathBuf,
    file: PathBuf,
    pairing: Pairing,
    told: UnboundedSender<Told>,
    saved: Option<Saved>,
    /// What is shared now: the saved choice, less any stop a failed save didn't keep.
    applied: Selection,
    /// Bumped on each saved change; a save names the revision it was made from.
    revision: u64,
    session: Option<Session>,
    /// Set while T3 Code refuses the session.
    refused_since: Option<Instant>,
    /// The last time the bridge paired by itself, so it does at most once per REPAIR_WAIT.
    paired_at: Option<Instant>,
    /// The T3 Code environment this connection reached.
    environment: Option<String>,
    providers: Vec<Value>,
    projects: HashMap<String, Value>,
    threads: HashMap<String, Value>,
    /// True once this connection's first shell snapshot came.
    synced: bool,
    /// The id of the shell stream's request.
    shell: Option<String>,
    reading: HashMap<String, Reading>,
    /// Threads picked here that the room gets now, in this environment.
    admitted: HashSet<String>,
    /// What was last reported for each thread, and its state.
    reported: HashMap<String, (String, String)>,
    /// Threads a lost connection left Unknown in the room, not reported since.
    lost_runs: HashSet<String>,
    /// The request each thread waits on now, with the prompt the room was given.
    pending: HashMap<String, (String, Value)>,
    /// Bumped on each change to a thread, so a slow read can't report an old request.
    generation: HashMap<String, u64>,
    /// The last status told, so each change is told once.
    status: String,
}

impl Threads {
    async fn run(mut self, mut asked: UnboundedReceiver<Ask>) {
        self.reconcile();
        let mut rpc: Option<Box<Rpc>> = None;
        let mut opening: Option<Opening> = Some(self.open(true));
        let mut retry_at: Option<Instant> = None;
        let mut renewing: Option<Renewing> = None;
        let mut renew_at: Option<Instant> = None;
        let mut ping = interval(PING);
        ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut heard = Instant::now();
        loop {
            tokio::select! {
                ask = asked.recv() => match ask {
                    Some(Ask::Threads(answer)) => {
                        let _ = answer.send(Ok(self.view(rpc.is_some())));
                    }
                    Some(Ask::Share(request, answer)) => {
                        let result = self.share(&request, rpc.as_deref_mut()).await;
                        let _ = answer.send(result);
                    }
                    None => return,
                },
                opened = async { opening.as_mut().expect("guarded").await }, if opening.is_some() => {
                    opening = None;
                    match opened {
                        Opened::Connected { rpc: socket, session, config, shell } => {
                            self.connected(session, &config, shell);
                            renew_at = self.renew_at();
                            heard = Instant::now();
                            rpc = Some(socket);
                        }
                        Opened::Refused(session) => {
                            self.session = Some(session);
                            self.refused_since.get_or_insert_with(Instant::now);
                            retry_at = Some(Instant::now());
                        }
                        Opened::Unreachable(session) => {
                            self.refused_since = None;
                            self.set_status(json!({ "state": "unreachable" }), Some(&session));
                            self.session = Some(session);
                            retry_at = Some(Instant::now() + RETRY);
                        }
                        Opened::NoSession => {
                            if self.refused_since.is_some()
                                && let Some(session) = self.session.clone()
                            {
                                let expired = session.expires_at.is_some_and(|at| t3::now_ms() >= at);
                                let reason = if expired { "expired" } else { "refused" };
                                self.set_status(json!({ "state": "needs_pairing", "reason": reason }), Some(&session));
                            }
                            retry_at = Some(Instant::now() + SESSION_POLL);
                        }
                    }
                }
                frames = async { rpc.as_mut().expect("guarded").next().await }, if rpc.is_some() => {
                    heard = Instant::now();
                    let socket = rpc.as_mut().expect("guarded");
                    let open = match frames {
                        Some(frames) => self.frames(frames, socket).await,
                        None => false,
                    };
                    if !open {
                        rpc = None;
                        renewing = None;
                        renew_at = None;
                        self.lost();
                        retry_at = Some(Instant::now() + RETRY);
                    }
                }
                _ = ping.tick(), if rpc.is_some() => {
                    let socket = rpc.as_mut().expect("guarded");
                    if heard.elapsed() > PING * 3 || !socket.ping().await {
                        rpc = None;
                        renewing = None;
                        renew_at = None;
                        self.lost();
                        retry_at = Some(Instant::now() + RETRY);
                    }
                }
                () = sleep_until(retry_at.unwrap_or_else(Instant::now)), if retry_at.is_some() && opening.is_none() => {
                    retry_at = None;
                    opening = Some(self.open(false));
                }
                () = sleep_until(renew_at.unwrap_or_else(Instant::now)), if renew_at.is_some() && renewing.is_none() => {
                    renew_at = None;
                    renewing = Some(self.renew());
                }
                fresh = async { renewing.as_mut().expect("guarded").await }, if renewing.is_some() => {
                    renewing = None;
                    match fresh.filter(|fresh| Some(&fresh.token) != self.session.as_ref().map(|s| &s.token)) {
                        // The open socket stays; the next connection uses the new session.
                        Some(fresh) => {
                            self.set_status(self.connected_status(), Some(&fresh));
                            self.session = Some(fresh);
                            renew_at = self.renew_at();
                        }
                        None => renew_at = Some(Instant::now() + REPAIR_WAIT),
                    }
                }
            }
        }
    }

    /// Whether the bridge may pair by itself now; noting that it does.
    fn may_pair(&mut self, skip_wait: bool) -> bool {
        let recent = self.paired_at.is_some_and(|at| at.elapsed() < REPAIR_WAIT);
        if recent && !skip_wait {
            return false;
        }
        self.paired_at = Some(Instant::now());
        true
    }

    /// The next attempt to reach T3 Code. A session saved since (`t3-pair`) is used at once.
    /// Without a session, or with one T3 Code refused, the bridge pairs with this machine's T3 Code
    /// by itself, at most once per REPAIR_WAIT; a refused session is tried again anyway once it has
    /// waited that long.
    fn open(&mut self, first: bool) -> Opening {
        let saved = config::load(&self.home)
            .ok()
            .and_then(|config| Session::saved(&config));
        if let Some(saved) = saved.filter(|saved| self.session.as_ref() != Some(saved)) {
            self.session = Some(saved.clone());
            return Box::pin(connect(saved));
        }
        let current = self.session.clone();
        let Some(refused_since) = self.refused_since.filter(|_| current.is_some()) else {
            if let Some(current) = current {
                return Box::pin(connect(current));
            }
            // Without a session there's none for T3 Code to refuse, so pairing can't loop.
            let may_pair = self.may_pair(first);
            let home = self.home.clone();
            return Box::pin(async move {
                match t3::fresh_session(&home, None, may_pair).await {
                    Some(session) => connect(session).await,
                    None => Opened::NoSession,
                }
            });
        };
        let try_same = refused_since.elapsed() >= REPAIR_WAIT;
        if try_same {
            self.refused_since = Some(Instant::now());
        }
        let may_pair = self.may_pair(false);
        let home = self.home.clone();
        Box::pin(async move {
            match t3::fresh_session(&home, current.as_ref(), may_pair).await {
                Some(session) => connect(session).await,
                None if try_same => connect(current.expect("checked above")).await,
                None => Opened::NoSession,
            }
        })
    }

    /// Pairs again by itself, for a session that ends soon.
    fn renew(&mut self) -> Renewing {
        let may_pair = self.may_pair(false);
        let home = self.home.clone();
        let current = self.session.clone();
        Box::pin(async move { t3::fresh_session(&home, current.as_ref(), may_pair).await })
    }

    /// When the session gets within RENEW_BEFORE_MS of its end.
    fn renew_at(&self) -> Option<Instant> {
        let ends = self.session.as_ref()?.expires_at?;
        let wait = (ends - RENEW_BEFORE_MS - t3::now_ms()).max(0.0);
        Some(Instant::now() + Duration::from_millis(wait.min(i32::MAX as f64) as u64))
    }

    fn connected_status(&self) -> Value {
        let mut status = json!({ "state": "connected" });
        if let Some(environment) = &self.environment {
            status["environmentId"] = environment.clone().into();
        }
        status
    }

    fn connected(&mut self, session: Session, config: &Value, shell: String) {
        self.refused_since = None;
        self.providers = config["providers"].as_array().cloned().unwrap_or_default();
        // Before the shell's snapshot, so only threads picked in this environment are reported.
        self.environment = config["environment"]["environmentId"]
            .as_str()
            .map(str::to_owned);
        self.reconcile();
        self.shell = Some(shell);
        self.set_status(self.connected_status(), Some(&session));
        self.session = Some(session);
    }

    fn set_status(&mut self, mut status: Value, session: Option<&Session>) {
        if let Some(at) = session.and_then(|s| s.expires_at) {
            status["expiresAt"] = crate::limits::js_number(at);
        }
        let key = status.to_string();
        if key != self.status {
            self.status = key;
            let _ = self.told.send(Told::Status(status));
        }
    }

    /// Handles what T3 Code sent. False when the connection must end: the shell stream ended, so
    /// the bridge would be blind.
    async fn frames(&mut self, frames: Vec<Frame>, rpc: &mut Rpc) -> bool {
        for frame in frames {
            match frame {
                Frame::Chunk(id, values) if Some(&id) == self.shell.as_ref() => {
                    for value in values {
                        self.shell_item(value, rpc).await;
                    }
                }
                Frame::Chunk(..) => {}
                Frame::Exit(id, _) if Some(&id) == self.shell.as_ref() => return false,
                Frame::Exit(id, result) => {
                    if let Some(reading) = self.reading.remove(&id) {
                        self.read(reading, result.ok());
                    }
                }
            }
        }
        true
    }

    async fn shell_item(&mut self, item: Value, rpc: &mut Rpc) {
        match item["kind"].as_str().unwrap_or_default() {
            "snapshot" if item["resolvedRepositoryIdentityRoots"].is_array() => {
                // Not the whole shell: only the projects whose repositories T3 Code resolved, with
                // no threads. Replacing the shell with it would forget every thread.
                let roots: Vec<&Value> = item["resolvedRepositoryIdentityRoots"]
                    .as_array()
                    .map(|roots| roots.iter().collect())
                    .unwrap_or_default();
                for next in item["snapshot"]["projects"]
                    .as_array()
                    .into_iter()
                    .flatten()
                {
                    let Some(known) = next["id"].as_str().and_then(|id| self.projects.get_mut(id))
                    else {
                        continue;
                    };
                    let same_root = known["workspaceRoot"] == next["workspaceRoot"];
                    let resolved = roots.contains(&&known["workspaceRoot"])
                        || (known["repositoryIdentity"].is_null()
                            && !next["repositoryIdentity"].is_null());
                    if same_root && resolved {
                        known["repositoryIdentity"] = next["repositoryIdentity"].clone();
                    }
                }
            }
            "snapshot" if item["snapshot"].is_object() => {
                let snapshot = &item["snapshot"];
                self.projects = by_id(&snapshot["projects"]);
                self.threads = by_id(&snapshot["threads"]);
                let threads: Vec<Value> = self.threads.values().cloned().collect();
                for thread in threads {
                    self.refresh(&thread, rpc).await;
                }
                self.synced = true;
            }
            "project.updated" => {
                if let Some(id) = item["project"]["id"].as_str() {
                    self.projects.insert(id.into(), item["project"].clone());
                }
            }
            "project.removed" => {
                if let Some(id) = item["projectId"].as_str() {
                    self.projects.remove(id);
                }
            }
            "thread.updated" => {
                let thread = &item["thread"];
                let Some(id) = thread["id"].as_str() else {
                    return;
                };
                if item["location"] == "archive" {
                    self.threads.remove(id);
                    self.finish(thread, "done");
                } else {
                    self.threads.insert(id.into(), thread.clone());
                    self.refresh(thread, rpc).await;
                }
            }
            // Removed from the archive list (unarchived, or deleted from it) says nothing about
            // the active one.
            "thread.removed" if item["location"] != "archive" => {
                let Some(id) = item["threadId"].as_str() else {
                    return;
                };
                match self.threads.remove(id) {
                    Some(thread) => self.removed(&thread, rpc).await,
                    // A thread this connection never saw was never reported.
                    None => {
                        self.pending.remove(id);
                    }
                }
            }
            _ => {}
        }
    }

    fn bump(&mut self, id: &str) -> u64 {
        let generation = self.generation.entry(id.into()).or_default();
        *generation += 1;
        *generation
    }

    fn finished(&self, id: &str) -> bool {
        self.reported
            .get(id)
            .is_some_and(|(_, state)| matches!(state.as_str(), "done" | "failed" | "stopped"))
    }

    /// Tells the room where a shared thread stands, once per change.
    fn send(&mut self, thread: &Value, update: Value) {
        let id = text(&thread["id"]);
        if !self.admitted.contains(id) {
            return;
        }
        let key = json!([update, thread["title"]]).to_string();
        if self.reported.get(id).is_some_and(|(last, _)| *last == key) {
            return;
        }
        let state = update["state"].as_str().unwrap_or_default().to_owned();
        self.reported.insert(id.into(), (key, state));
        self.lost_runs.remove(id);
        let project = thread["projectId"]
            .as_str()
            .and_then(|p| self.projects.get(p));
        // The harness its provider runs, so the room names it Codex or Claude Code rather than
        // T3 Code. A provider T3 Code no longer lists, or one with no room harness, stays T3 Code.
        let driver = self
            .providers
            .iter()
            .find(|p| p["instanceId"] == thread["providerInstanceId"])
            .and_then(|p| p["driver"].as_str());
        let mut message = json!({ "v": 1, "type": "run_state_changed",
            "source": { "kind": "thread", "threadRef": id },
            "harness": driver.and_then(harness).unwrap_or("t3code") });
        message
            .as_object_mut()
            .expect("an object")
            .extend(update.as_object().cloned().unwrap_or_default());
        if let Some(title) = thread["title"].as_str() {
            message["title"] = title.into();
        }
        let repo = project.and_then(|p| {
            p["repositoryIdentity"]["canonicalKey"]
                .as_str()
                .or(p["workspaceRoot"].as_str())
        });
        if let Some(repo) = repo {
            message["repo"] = repo.into();
        }
        let _ = self.told.send(Told::Run(message));
    }

    async fn refresh(&mut self, thread: &Value, rpc: &mut Rpc) {
        if is_set(&thread["deletedAt"]) {
            return self.finish(thread, "stopped");
        }
        if is_set(&thread["archivedAt"]) {
            return self.finish(thread, "done");
        }
        let id = text(&thread["id"]).to_owned();
        let generation = self.bump(&id);
        if !(listed(thread) && self.admitted.contains(&id)) {
            return;
        }
        let request = &thread["pendingRuntimeRequest"];
        // A pending request needs a person whatever the run status says. Tool calls and sign-in
        // refreshes aren't a person's to answer.
        if needs_person(request) {
            let request = text(&request["id"]).to_owned();
            if let Some((waiting, prompt)) = self.pending.get(&id)
                && *waiting == request
            {
                let update = json!({ "state": "waiting", "prompt": prompt });
                return self.send(thread, update);
            }
            self.pending.remove(&id);
            let asked = rpc
                .request(
                    "orchestration.getThreadProjection",
                    json!({ "threadId": id }),
                )
                .await;
            match asked {
                Some(asked) => {
                    self.reading.insert(
                        asked,
                        Reading::Prompt {
                            thread: id,
                            generation,
                            request,
                        },
                    );
                }
                None => self.send(thread, unanswered()),
            }
            return;
        }
        self.pending.remove(&id);
        self.send(thread, json!({ "state": state_of(thread) }));
    }

    /// A thread T3 Code removed. T3 Code sends the same removal for a deleted thread and an archived
    /// one, so its own record says which: deleting ends the work (Stopped), archiving puts it away
    /// (Done). One whose record can't be read is Unknown.
    async fn removed(&mut self, thread: &Value, rpc: &mut Rpc) {
        let id = text(&thread["id"]).to_owned();
        let generation = self.bump(&id);
        self.pending.remove(&id);
        if !self.reported.contains_key(&id) || self.finished(&id) {
            return self.finish(thread, "unknown");
        }
        let asked = rpc
            .request(
                "orchestration.getThreadProjection",
                json!({ "threadId": id }),
            )
            .await;
        match asked {
            Some(asked) => {
                self.reading.insert(
                    asked,
                    Reading::Removed {
                        thread: id,
                        generation,
                    },
                );
            }
            None => self.finish(thread, "unknown"),
        }
    }

    /// T3 Code answered a read; what it says applies only if nothing newer came for the thread.
    fn read(&mut self, reading: Reading, projection: Option<Value>) {
        match reading {
            Reading::Prompt {
                thread,
                generation,
                request,
            } => {
                if self.generation.get(&thread) != Some(&generation) {
                    return;
                }
                let Some(shell) = self.threads.get(&thread).cloned() else {
                    return;
                };
                let Some(projection) = projection else {
                    return self.send(&shell, unanswered());
                };
                match prompt(&projection, &request) {
                    Some(prompt) => {
                        self.pending.insert(thread, (request, prompt.clone()));
                        self.send(&shell, json!({ "state": "waiting", "prompt": prompt }));
                    }
                    None => self.send(&shell, json!({ "state": state_of(&shell) })),
                }
            }
            Reading::Removed { thread, generation } => {
                if self.generation.get(&thread) != Some(&generation) {
                    return;
                }
                let record = projection.map(|p| p["thread"].clone()).unwrap_or_default();
                let state = if is_set(&record["deletedAt"]) {
                    "stopped"
                } else if is_set(&record["archivedAt"]) {
                    "done"
                } else {
                    "unknown"
                };
                self.finish(&json!({ "id": thread }), state);
            }
        }
    }

    /// T3 Code deleted or archived a thread: a room that had it unfinished gets its final state,
    /// so a prompt doesn't stay with buttons that now fail; one already Done, Failed or Stopped gets
    /// no second one. Either way the room hears the thread closed.
    fn finish(&mut self, thread: &Value, state: &str) {
        let id = text(&thread["id"]).to_owned();
        self.bump(&id);
        self.pending.remove(&id);
        let told = self.reported.contains_key(&id);
        if told && !self.finished(&id) {
            self.send(thread, json!({ "state": state }));
        }
        if told {
            let _ = self.told.send(Told::Closed(id.clone()));
        }
        // Forgotten, so a lost connection doesn't turn this final state back into Unknown.
        self.reported.remove(&id);
        self.lost_runs.remove(&id);
    }

    /// A thread no longer shared: the room hears nothing more of it, its run goes Unknown unless it
    /// finished, and it takes no more messages. Its work goes on in T3 Code.
    fn withdraw(&mut self, id: &str) {
        self.bump(id);
        self.pending.remove(id);
        let told = self.reported.contains_key(id);
        if told && !self.finished(id) {
            let _ = self.told.send(Told::Run(unknown(id, None)));
        }
        let lost_run = self.lost_runs.remove(id);
        if told || lost_run {
            let _ = self.told.send(Told::Closed(id.into()));
        }
        self.reported.remove(id);
    }

    /// Applies the selection for this environment: withdraws what left it, admits what joined it.
    fn reconcile(&mut self) {
        let here = match &self.applied.environment {
            None => true,
            Some(picked) => self.environment.as_ref() == Some(picked),
        };
        let next: HashSet<String> = if here {
            self.applied.threads.iter().cloned().collect()
        } else {
            HashSet::new()
        };
        let before = std::mem::replace(&mut self.admitted, next);
        for id in before.difference(&self.admitted.clone()) {
            self.withdraw(id);
        }
    }

    /// The connection ended. Work the room has as Done, Failed or Stopped stays so; the rest goes
    /// Unknown until T3 Code says again.
    fn lost(&mut self) {
        self.synced = false;
        self.shell = None;
        self.reading.clear();
        self.pending.clear();
        let unfinished: Vec<String> = self
            .reported
            .keys()
            .filter(|id| !self.finished(id))
            .cloned()
            .collect();
        for id in unfinished {
            let _ = self.told.send(Told::Run(unknown(&id, Some("t3code"))));
            self.reported.remove(&id);
            self.lost_runs.insert(id);
        }
    }

    fn state(&self, open: bool) -> &'static str {
        if open && self.synced {
            "ready"
        } else if self.refused_since.is_some() {
            "needs_pairing"
        } else if self.session.is_none() {
            "not_paired"
        } else {
            "connecting"
        }
    }

    /// This machine's threads and which of them the room gets, for the person here.
    fn view(&self, open: bool) -> Value {
        let state = self.state(open);
        let ready = state == "ready";
        let mut threads: Vec<Value> = Vec::new();
        if ready {
            for thread in self.threads.values().filter(|t| listed(t)) {
                let project = thread["projectId"]
                    .as_str()
                    .and_then(|p| self.projects.get(p));
                let name = project
                    .and_then(|p| p["title"].as_str())
                    .map(str::trim)
                    .filter(|title| !title.is_empty())
                    .map(str::to_owned)
                    .or_else(|| project.map(|p| folder_name(text(&p["workspaceRoot"]))))
                    .unwrap_or_else(|| "No repo".into());
                let mut shown = json!({ "id": thread["id"], "title": thread["title"],
                    "projectId": thread["projectId"], "project": name,
                    "state": catalog_state(thread),
                    "shared": self.admitted.contains(text(&thread["id"])), "fromRoom": false });
                if let Some(root) = project.and_then(|p| p["workspaceRoot"].as_str()) {
                    shown["projectRoot"] = root.into();
                }
                if let Some(at) = thread["updatedAt"].as_str() {
                    shown["updatedAt"] = at.into();
                }
                threads.push(shown);
            }
        }
        let listed_ids: HashSet<&str> = threads.iter().map(|t| text(&t["id"])).collect();
        let here = self
            .saved
            .as_ref()
            .filter(|saved| self.environment.as_ref() == Some(&saved.environment));
        let missing: Vec<Value> = match here {
            Some(saved) if ready => saved
                .threads
                .iter()
                .filter(|t| !listed_ids.contains(t.id.as_str()))
                .map(saved_json)
                .collect(),
            _ => Vec::new(),
        };
        let mut view = json!({ "machineId": self.pairing.machine_id, "revision": self.revision,
            "state": state, "threads": threads, "missing": missing });
        if let Some(environment) = &self.environment {
            view["environmentId"] = environment.clone().into();
            if let Some(saved) = &self.saved
                && saved.environment != *environment
                && !saved.threads.is_empty()
            {
                view["otherEnvironment"] = saved.threads.len().into();
            }
        }
        view
    }

    /// Shares exactly the threads named, from the list `revision` named, in the T3 Code environment
    /// it named. Stops take effect at once, saved or not; new shares only once saved, so a thread
    /// is never shared on a choice the bridge would forget.
    async fn share(&mut self, request: &Value, rpc: Option<&mut Rpc>) -> Result<Value, String> {
        let open = rpc.is_some();
        let ask = read_share_request(request)
            .map_err(|field| format!("Invalid T3 Code sharing request: {field}."))?;
        if ask.machine_id != self.pairing.machine_id {
            return Err("This computer's bridge runs for another pairing now. Open its machine's settings again.".into());
        }
        if ask.revision != self.revision {
            return Err(
                "The threads shared here changed meanwhile. Check the list again, then save."
                    .into(),
            );
        }
        let environment = match &self.environment {
            Some(environment) if self.state(open) == "ready" => environment.clone(),
            _ => {
                return Err(
                    "T3 Code isn't connected to the bridge right now. Open T3 Code, then try again."
                        .into(),
                );
            }
        };
        if environment != ask.environment {
            return Err("T3 Code on this computer is another environment now. Check the list again, then save.".into());
        }
        let view = self.view(open);
        let listed: HashMap<&str, &Value> = view["threads"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|t| (text(&t["id"]), t))
            .collect();
        let before: &[SavedThread] = match &self.saved {
            Some(saved) if saved.environment == environment => &saved.threads,
            _ => &[],
        };
        let mut next = Vec::new();
        for id in &ask.threads {
            if let Some(thread) = listed.get(id.as_str()) {
                next.push(SavedThread {
                    id: id.clone(),
                    title: Some(cut(text(&thread["title"]))),
                    project: Some(cut(text(&thread["project"]))),
                });
            } else if let Some(kept) = before.iter().find(|t| t.id == *id) {
                next.push(SavedThread {
                    id: kept.id.clone(),
                    title: kept.title.clone(),
                    project: kept.project.clone(),
                });
            } else {
                return Err("A thread picked isn't in T3 Code's list on this computer any more. Check the list again, then save.".into());
            }
        }
        // Stops first, at once: if the save fails, they hold until the bridge restarts.
        let applied = if self.applied.environment.as_ref() == Some(&environment) {
            std::mem::take(&mut self.applied.threads)
        } else {
            Vec::new()
        };
        let still: Vec<String> = applied
            .iter()
            .filter(|id| next.iter().any(|t| t.id == **id))
            .cloned()
            .collect();
        let stopped = still.len() < applied.len();
        self.applied = Selection {
            environment: Some(environment.clone()),
            threads: still,
        };
        self.reconcile();
        let saved = Saved {
            environment: environment.clone(),
            threads: next,
        };
        if let Err(e) = save(&self.file, &self.pairing, &saved) {
            let held = if stopped {
                "Threads you stopped sharing are private now, but would be shared again after the bridge restarts."
            } else {
                "Nothing new is shared."
            };
            return Err(format!(
                "Couldn't save the choice on this computer ({e}). {held} Try again."
            ));
        }
        let threads = saved.threads.iter().map(|t| t.id.clone()).collect();
        self.saved = Some(saved);
        self.revision += 1;
        self.applied = Selection {
            environment: Some(environment),
            threads,
        };
        let before = self.admitted.clone();
        self.reconcile();
        // A thread just picked is reported as T3 Code has it now; while connecting, the next
        // snapshot reports it instead.
        if let Some(rpc) = rpc.filter(|_| self.synced) {
            let joined: Vec<Value> = self
                .admitted
                .difference(&before)
                .filter_map(|id| self.threads.get(id).cloned())
                .collect();
            for thread in joined {
                self.refresh(&thread, rpc).await;
            }
        }
        Ok(self.view(open))
    }
}

/// Connects with `session`, reads T3 Code's config and opens its shell stream.
async fn connect(session: Session) -> Opened {
    let failed = |session: Session, failure: t3::Failure| {
        if failure.refused {
            Opened::Refused(session)
        } else {
            Opened::Unreachable(session)
        }
    };
    let mut rpc = match Rpc::connect(&session).await {
        Ok(rpc) => Box::new(rpc),
        Err(failure) => return failed(session, failure),
    };
    let gone = Opened::Unreachable;
    let Some(asked) = rpc.request("server.getConfig", json!({})).await else {
        return gone(session);
    };
    let config = loop {
        let Some(frames) = rpc.next().await else {
            return gone(session);
        };
        let answer = frames.into_iter().find_map(|frame| match frame {
            Frame::Exit(id, result) if id == asked => Some(result),
            _ => None,
        });
        match answer {
            Some(Ok(config)) => break config,
            Some(Err(failure)) => return failed(session, failure),
            None => {}
        }
    };
    let families = config["shellThreadFamilies"] == true;
    let mut options = json!({});
    if families {
        options["omitIdleSubagents"] = true.into();
        if config["shellOlderSettled"] == true {
            options["omitOlderSettled"] = true.into();
        }
    }
    let Some(shell) = rpc.request("orchestration.subscribeShell", options).await else {
        return gone(session);
    };
    Opened::Connected {
        rpc,
        session,
        config,
        shell,
    }
}

fn by_id(list: &Value) -> HashMap<String, Value> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| Some((item["id"].as_str()?.to_owned(), item.clone())))
        .collect()
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn is_set(value: &Value) -> bool {
    !value.is_null()
}

fn cut(text: &str) -> String {
    text.chars().take(200).collect()
}

/// A thread T3 Code lists as its own: not archived or deleted, and not a subagent or side chat
/// inside another.
fn listed(thread: &Value) -> bool {
    !is_set(&thread["archivedAt"])
        && !is_set(&thread["deletedAt"])
        && thread["lineage"]["relationshipToParent"] != "subagent"
        && thread["lineage"]["sideChat"] != true
}

fn needs_person(request: &Value) -> bool {
    let kind = text(&request["kind"]);
    request.is_object() && (kind == "user_input" || APPROVAL_KINDS.contains(&kind))
}

/// The room harness a T3 Code provider driver runs.
fn harness(driver: &str) -> Option<&'static str> {
    Some(match driver {
        "claudeAgent" | "claude" => "claude-code",
        "codex" => "codex",
        "grok" => "grok-build",
        "opencode" => "opencode",
        "cursor" => "cursor",
        _ => return None,
    })
}

/// T3 Code's run status as the room's. Idle and rolled-back threads are Unknown.
fn state_of(thread: &Value) -> &'static str {
    let status = thread["activityRunStatus"]
        .as_str()
        .or(thread["status"].as_str())
        .unwrap_or_default();
    match status {
        "running" | "preparing" | "queued" | "starting" | "waiting" => "working",
        "completed" => "done",
        "failed" => "failed",
        "interrupted" | "cancelled" => "stopped",
        _ => "unknown",
    }
}

/// Where a thread stands, for the person picking threads to share.
fn catalog_state(thread: &Value) -> &'static str {
    if needs_person(&thread["pendingRuntimeRequest"]) {
        return "waiting";
    }
    match state_of(thread) {
        "unknown" => "idle",
        state => state,
    }
}

fn folder_name(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    trimmed
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(trimmed)
        .to_owned()
}

fn unknown(id: &str, harness: Option<&str>) -> Value {
    let mut message = json!({ "v": 1, "type": "run_state_changed",
        "source": { "kind": "thread", "threadRef": id }, "state": "unknown" });
    if let Some(harness) = harness {
        message["harness"] = harness.into();
    }
    message
}

/// A thread waits on a person, but its prompt couldn't be read.
fn unanswered() -> Value {
    json!({ "state": "waiting", "prompt": { "kind": "question",
        "text": "T3 Code is waiting for an answer. Open the thread in T3 Code." } })
}

/// What the room shows for the request a thread waits on. Requests are answered in T3 Code: the
/// room gets each as a question that says so. A secret or a link card waits on a person all the
/// same, but a secret never goes through the room. None when the request no longer waits.
fn prompt(projection: &Value, request: &str) -> Option<Value> {
    let question = |text: String| Some(json!({ "kind": "question", "text": text }));
    let items = projection["turnItems"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let found = projection["runtimeRequests"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|r| r["id"] == request);
    let Some(found) = found else {
        let card = items.iter().find(|i| {
            i["id"] == request && (i["type"] == "secret_request" || i["type"] == "link_request")
        })?;
        if card["type"] == "secret_request" {
            if card["secretStatus"] != "pending" {
                return None;
            }
            let label = text(&card["label"]).trim();
            let what = if label.is_empty() { "a secret" } else { label };
            return question(format!(
                "The agent asks for {what}. Enter it in T3 Code; secrets never go through the room."
            ));
        }
        if card["linkStatus"] != "pending" {
            return None;
        }
        return question(
            "The agent asks to link another machine to T3 Code. Answer it in T3 Code.".into(),
        );
    };
    if found["status"] != "pending" {
        return None;
    }
    let item = items.iter().find(|i| i["requestId"] == request);
    if found["kind"] == "user_input" {
        let asked: Vec<String> = item
            .and_then(|i| i["questions"].as_array())
            .into_iter()
            .flatten()
            .map(|q| {
                let labels: Vec<&str> = q["options"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|o| text(&o["label"]))
                    .collect();
                if labels.is_empty() {
                    text(&q["question"]).to_owned()
                } else {
                    format!("{} ({})", text(&q["question"]), labels.join(" / "))
                }
            })
            .collect();
        let asked = asked.join("\n");
        return question(if asked.is_empty() {
            "The agent asked a question. Answer it in T3 Code.".into()
        } else {
            asked
        });
    }
    let reason = item.and_then(|i| i["reason"].as_str().or(i["prompt"].as_str()));
    let asks = reason.map_or_else(
        || {
            format!(
                "The agent asks to {}.",
                text(&found["kind"]).replacen('-', " ", 1)
            )
        },
        str::to_owned,
    );
    question(format!("{asks} Answer it in T3 Code."))
}

/// A T3 Code thread or environment id, as the bridge takes it.
fn is_id(id: &str) -> bool {
    (1..=200).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'))
}

struct ShareRequest {
    machine_id: String,
    environment: String,
    revision: u64,
    threads: Vec<String>,
}

/// A `t3-share` request, with each thread named once, or the name of the field that's wrong
/// (t3ShareSpec.ts, `readShareRequest`).
fn read_share_request(value: &Value) -> Result<ShareRequest, &'static str> {
    if !value.is_object() {
        return Err("not an object");
    }
    let machine_id = value["machineId"]
        .as_str()
        .filter(|m| !m.is_empty() && m.chars().count() <= 200)
        .ok_or("machineId")?;
    let environment = value["environmentId"]
        .as_str()
        .filter(|e| is_id(e))
        .ok_or("environmentId")?;
    let revision = value["revision"]
        .as_u64()
        .filter(|&r| r < (1 << 53))
        .ok_or("revision")?;
    let listed = value["threads"]
        .as_array()
        .filter(|list| list.len() <= SHARE_MAX)
        .ok_or("threads")?;
    let mut threads: Vec<String> = Vec::new();
    for id in listed {
        let id = id.as_str().filter(|id| is_id(id)).ok_or("threads")?;
        if !threads.iter().any(|known| known == id) {
            threads.push(id.into());
        }
    }
    Ok(ShareRequest {
        machine_id: machine_id.into(),
        environment: environment.into(),
        revision,
        threads,
    })
}

fn saved_json(thread: &SavedThread) -> Value {
    let mut saved = json!({ "id": thread.id });
    if let Some(title) = &thread.title {
        saved["title"] = title.clone().into();
    }
    if let Some(project) = &thread.project {
        saved["project"] = project.clone().into();
    }
    saved
}

/// The saved choice, if it was saved for this pairing. Any other file is deleted unread; an
/// unreadable one shares nothing, and the next save replaces it.
fn load(file: &std::path::Path, pairing: &Pairing) -> Option<Saved> {
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(file).ok()?).ok()?;
    let environment = saved["environmentId"].as_str().filter(|e| is_id(e));
    let valid = saved["v"] == 1
        && saved["machineId"] == pairing.machine_id.as_str()
        && saved["teamId"].as_str() == pairing.team_id.as_deref()
        && environment.is_some()
        && saved["threads"].is_array();
    if !valid {
        let _ = std::fs::remove_file(file);
        return None;
    }
    let threads = saved["threads"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| t["id"].as_str().is_some_and(is_id))
        .take(SHARE_MAX)
        .map(|t| SavedThread {
            id: text(&t["id"]).into(),
            title: t["title"].as_str().map(cut),
            project: t["project"].as_str().map(cut),
        })
        .collect();
    Some(Saved {
        environment: environment?.into(),
        threads,
    })
}

/// Saves the choice whole, or not at all: a crash mid-write leaves the previous one.
fn save(file: &std::path::Path, pairing: &Pairing, saved: &Saved) -> std::io::Result<()> {
    let mut whole = json!({ "v": 1, "machineId": pairing.machine_id,
        "environmentId": saved.environment,
        "threads": saved.threads.iter().map(saved_json).collect::<Vec<_>>() });
    if let Some(team) = &pairing.team_id {
        whole["teamId"] = team.clone().into();
    }
    let folder = file.parent().expect("a file in the bridge's folder");
    config::private_folder(folder)?;
    let temp = folder.join(format!("t3-threads.json.{}.tmp", crate::lock::nonce()));
    let written = config::private_file(&temp)
        .and_then(|mut f| f.write_all(whole.to_string().as_bytes()))
        .and_then(|()| std::fs::rename(&temp, file));
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    written
}
