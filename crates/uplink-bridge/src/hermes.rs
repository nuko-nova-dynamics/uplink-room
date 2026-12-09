//! Hermes Agent in a terminal the bridge starts with `hermes` (ADR 0040).
//!
//! From v0.23.0 `hermes` runs no agent in the terminal: its classic interface attaches to the
//! profile's gateway, which runs every session of the profile, and any client attached to a session
//! hears its events. The classic interface records the session a terminal runs in a breadcrumb named
//! after the terminal's tty (`hermes_cli/terminal_breadcrumbs.py`). The bridge owns that tty, so it
//! reads the breadcrumb and attaches to the session as one more gateway client, the way Hermes's own
//! CLI gets in (`hermes_cli/gateway_client.py`): `identify` and a one-use `session-ticket` on the
//! gateway's control socket, then the gateway's loopback WebSocket with the subprotocol
//! `hermes-gateway-v1` beside the ticket, and JSON-RPC there. The session's events give the run's
//! state. The bridge never starts a gateway: the terminal's `hermes` does.
//!
//! The breadcrumb first names a provisional id the gateway doesn't know, then the session once it
//! exists, and a new one after `/new` or `/resume`, so the bridge keeps reading it. Approvals and
//! questions stay in the terminal: the bridge never tells the gateway it answers them, and the room
//! shows the run waiting on a question to answer there.

use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpStream, UnixStream};
use tokio::sync::mpsc::UnboundedSender;
use tokio::time::{MissedTickBehavior, interval, timeout};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

const PROTOCOL: &str = "hermes-gateway-v1";
const TICKET_PREFIX: &str = "hermes-gateway-ticket.";
/// How often the breadcrumb is read again (`pollMs` in packages/bridge/src/hermesTerminal.ts).
const POLL: Duration = Duration::from_secs(1);
/// How long attaching may take at each step (`openHermesGateway`'s `timeoutMs`).
const OPEN_WAIT: Duration = Duration::from_secs(5);
/// How long a call waits for its answer (`HermesConnection.call`).
const CALL_WAIT: Duration = Duration::from_secs(30);
/// The most a control answer may hold (`control` in packages/bridge/src/hermesGateway.ts).
const CONTROL_MOST: u64 = 524_288;
/// Frames kept while a session is resumed; past it the bridge can't place them and tries again.
const MAX_RESUME_FRAMES: usize = 128;

/// The Hermes home a terminal's `hermes` uses, as Hermes picks it: `HERMES_HOME`, else the profile
/// its command names (`-p`, `--profile`), else the sticky `active_profile` in `~/.hermes`, else
/// `~/.hermes`.
pub fn home(profile: Option<String>) -> PathBuf {
    if let Some(home) = std::env::var_os("HERMES_HOME").filter(|home| !home.is_empty()) {
        return home.into();
    }
    let root = std::env::home_dir().unwrap_or_default().join(".hermes");
    let profile = profile.or_else(|| {
        let sticky = std::fs::read_to_string(root.join("active_profile")).ok()?;
        Some(sticky.trim().to_owned())
    });
    match profile {
        Some(profile) if !profile.is_empty() && profile != "default" => {
            root.join("profiles").join(profile)
        }
        _ => root,
    }
}

/// Follows the Hermes session the terminal on `tty` runs, for as long as the task lives. Each run
/// state goes to `report`, tagged with `key`.
pub async fn follow(home: PathBuf, tty: PathBuf, key: u64, report: UnboundedSender<(u64, Value)>) {
    let mut run = Run {
        breadcrumb: breadcrumb_file(&home, &tty),
        home,
        key,
        report,
        gateway: None,
        session: None,
        running: false,
        last_state: None,
    };
    let mut tick = interval(POLL);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        let heard = tokio::select! {
            _ = tick.tick() => None,
            heard = event(&mut run.gateway) => Some(heard),
        };
        match heard {
            None => run.poll().await,
            Some(None) => {
                run.gateway = None;
                run.session = None;
            }
            Some(Some(frame)) => {
                if run.live(&frame) {
                    run.poll().await;
                }
            }
        }
    }
}

/// The breadcrumb Hermes's classic interface keeps for the terminal on `tty`, named as it names
/// it: `/dev/pts/3` is `tty-dev-pts-3`.
fn breadcrumb_file(home: &Path, tty: &Path) -> PathBuf {
    let tty = tty.to_string_lossy();
    let name: String = tty
        .trim()
        .trim_matches('/')
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .take(120)
        .collect();
    home.join("terminal-sessions").join(format!("tty-{name}"))
}

/// The session a breadcrumb names, or none when there is none yet.
fn read_breadcrumb(file: &Path) -> Option<String> {
    let crumb: Value = serde_json::from_slice(&std::fs::read(file).ok()?).ok()?;
    let id = crumb["session_id"].as_str()?.trim();
    (!id.is_empty()).then(|| id.to_owned())
}

/// The session the bridge follows, once the gateway confirmed it.
struct Session {
    id: String,
    /// The gateway's replay position for this subscription: its epoch and last sequence number.
    cursor: Option<(Value, u64)>,
}

struct Run {
    home: PathBuf,
    breadcrumb: PathBuf,
    key: u64,
    report: UnboundedSender<(u64, Value)>,
    gateway: Option<Gateway>,
    session: Option<Session>,
    /// Whether a turn runs, as the session's events last said.
    running: bool,
    last_state: Option<String>,
}

impl Run {
    fn report(&mut self, update: Value) {
        self.last_state = update["state"].as_str().map(str::to_owned);
        let _ = self.report.send((self.key, update));
    }

    /// Reads the breadcrumb, and follows the session it names when that's new or the connection
    /// closed.
    async fn poll(&mut self) {
        let named = read_breadcrumb(&self.breadcrumb);
        let same = self.session.as_ref().map(|s| &s.id) == named.as_ref();
        if same && self.gateway.is_some() {
            return;
        }
        self.session = None;
        if let Some(id) = named {
            self.attach(id).await;
        }
    }

    /// Follows a session: `session.resume` subscribes this connection to its events and says
    /// whether a turn runs. An id the gateway doesn't know yet (the breadcrumb's provisional one),
    /// or no gateway yet, is tried again at the next read.
    async fn attach(&mut self, id: String) {
        if self.gateway.is_none() {
            self.gateway = Gateway::open(&self.home).await.ok();
        }
        let Some(gateway) = self.gateway.as_mut() else {
            return;
        };
        let mut heard = Vec::new();
        let resume = json!({ "session_id": id, "omit_messages": true });
        let snapshot = match gateway.call("session.resume", resume, &mut heard).await {
            Ok(snapshot) => snapshot,
            Err(Failed::Refused) => return,
            Err(Failed::Gone) => {
                self.gateway = None;
                return;
            }
        };
        // Frames the gateway pushed between taking the snapshot and answering.
        let mut frames = Vec::new();
        for frame in heard.into_iter().filter(|f| f["session_id"] == id.as_str()) {
            if frame["type"] == "session.replay_gap" {
                return;
            }
            if frame["type"] == "session.info" || event_update(&frame).is_some() {
                if frames.len() >= MAX_RESUME_FRAMES {
                    return;
                }
                frames.push(frame);
            }
        }
        let epoch = snapshot.get("replay_epoch").filter(|e| e.is_string());
        // A different epoch during the resume is the same loss of position as a gap.
        if let Some(epoch) = epoch
            && frames
                .iter()
                .any(|f| f.get("replay_epoch").is_some_and(|e| e != epoch))
        {
            return;
        }
        let cursor = epoch.zip(sequence(&snapshot["last_sequence"]));
        let mut session = Session {
            id,
            cursor: cursor.map(|(epoch, seq)| (epoch.clone(), seq)),
        };
        self.running = snapshot["running"] == true;
        let prompts = snapshot["prompts"].as_array();
        let mut update = match prompts.and_then(|p| p.first()) {
            Some(prompt) => {
                let kind = if prompt["kind"] == "clarify" {
                    "clarify.request"
                } else {
                    "approval.request"
                };
                Some(prompt_update(kind, prompt))
            }
            None => self.running.then(|| json!({ "state": "working" })),
        };
        // Only frames that provably come after the snapshot count, not history or frames an
        // older gateway sends without a position.
        let ordered = frames.iter().all(|frame| match &session.cursor {
            Some((epoch, _)) => {
                frame.get("replay_epoch") == Some(epoch) && sequence(&frame["seq"]).is_some()
            }
            None => false,
        });
        if let (true, Some((_, cursor))) = (ordered, session.cursor.as_mut()) {
            frames.sort_by_key(|frame| sequence(&frame["seq"]));
            for frame in &frames {
                let seq = sequence(&frame["seq"]).expect("checked as ordered");
                if seq <= *cursor {
                    continue;
                }
                *cursor = seq;
                update = self.apply(frame).or(update);
            }
        }
        self.session = Some(session);
        if let Some(update) = update {
            self.report(update);
        } else if ordered
            && !self.running
            && snapshot["running"] == false
            && prompts.is_some_and(Vec::is_empty)
            && matches!(self.last_state.as_deref(), Some("waiting" | "working"))
        {
            // The turn or question ended while the bridge wasn't attached, and an idle snapshot
            // doesn't say how.
            self.report(json!({ "state": "unknown" }));
        }
    }

    /// A session event the gateway pushed. True when the bridge lost its place in the session and
    /// has to follow it again.
    fn live(&mut self, frame: &Value) -> bool {
        let Some(session) = self.session.as_mut() else {
            return false;
        };
        if frame["session_id"] != session.id.as_str() {
            return false;
        }
        let epoch = frame.get("replay_epoch");
        let moved = match &session.cursor {
            Some((current, _)) => epoch.is_some_and(|epoch| epoch != current),
            None => false,
        };
        // A gap or a new epoch: this subscription's position is lost.
        if frame["type"] == "session.replay_gap" || moved {
            self.session = None;
            return true;
        }
        if let (Some((_, cursor)), Some(_), Some(seq)) =
            (session.cursor.as_mut(), epoch, sequence(&frame["seq"]))
        {
            if seq <= *cursor {
                return false;
            }
            *cursor = seq;
        }
        if let Some(update) = self.apply(frame) {
            self.report(update);
        }
        false
    }

    fn apply(&mut self, frame: &Value) -> Option<Value> {
        match frame["type"].as_str() {
            Some("message.start") => self.running = true,
            Some("message.complete") => self.running = false,
            Some("session.info") => {
                if let Some(running) = frame["payload"]["running"].as_bool() {
                    self.running = running;
                }
            }
            _ => {}
        }
        event_update(frame)
    }
}

/// A frame's position in the session's replay, when it has one.
fn sequence(seq: &Value) -> Option<u64> {
    seq.as_u64()
}

/// The run state a session event says (canonical events, Hermes v0.23.0): a turn runs from
/// `message.start` to `message.complete`, whose `outcome` says how it ended. An approval or a
/// question the agent asks waits for the person in the terminal: the room can't answer it.
fn event_update(frame: &Value) -> Option<Value> {
    let payload = &frame["payload"];
    let kind = frame["type"].as_str()?;
    Some(match kind {
        "message.start" | "tool.start" | "approval.settled" | "clarify.settled" => {
            json!({ "state": "working" })
        }
        "approval.request" | "clarify.request" => prompt_update(kind, payload),
        "message.complete" => match payload["outcome"].as_str() {
            Some("failed") => json!({ "state": "failed" }),
            // A turn lost in a gateway crash: the room can't tell how it ended.
            Some("unknown") => json!({ "state": "unknown" }),
            _ => json!({ "state": "done" }),
        },
        _ => return None,
    })
}

fn prompt_update(kind: &str, payload: &Value) -> Value {
    let text = |field: &str| {
        payload[field]
            .as_str()
            .map(str::trim)
            .filter(|text| !text.is_empty())
    };
    let asked = if kind == "clarify.request" {
        text("question").map_or("Hermes Agent asks a question.".into(), str::to_owned)
    } else {
        match (text("description"), text("command")) {
            (Some(description), Some(command)) => format!("{description}: {command}."),
            (None, Some(command)) => format!("Allow {command}?"),
            (Some(description), None) => description.to_owned(),
            (None, None) => "Hermes Agent asks to go on.".into(),
        }
    };
    let text = format!("{asked} Answer it in the terminal.");
    json!({ "state": "waiting", "prompt": { "kind": "question", "text": text } })
}

/// The next session event on the gateway's connection, or none once it closed.
async fn event(gateway: &mut Option<Gateway>) -> Option<Value> {
    match gateway {
        Some(gateway) => gateway.event().await,
        None => std::future::pending().await,
    }
}

enum Failed {
    /// The gateway refused the call: it did nothing.
    Refused,
    /// The connection closed, or no answer came.
    Gone,
}

/// A connection to the gateway serving a Hermes home.
struct Gateway {
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
    next_id: u64,
}

impl Gateway {
    /// Attaches to the gateway serving `home`: identify, a ticket, and the WebSocket. Fails when no
    /// gateway runs there (yet), or one that isn't ready or doesn't serve this home.
    async fn open(home: &Path) -> Result<Self, String> {
        let control = control_socket(home)?;
        let identity = ask(&control, json!({ "verb": "identify" })).await?;
        if identity["state"] != "ready" {
            let state = identity["state"].as_str().unwrap_or("not ready");
            return Err(format!("Hermes's gateway is {state}."));
        }
        let shares = identity["capabilities"]
            .as_array()
            .is_some_and(|c| c.contains(&json!("session-authority-v1")));
        if !shares {
            return Err("This Hermes gateway has no shared sessions.".into());
        }
        let profile = identity["served_profiles"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|served| served["home"].as_str().is_some_and(|h| same_home(h, home)))
            .filter_map(|served| served["profile_id"].as_str())
            .next_back();
        let (Some(profile), Some(instance)) = (profile, identity["instance_id"].as_str()) else {
            return Err("Hermes's gateway doesn't serve this home.".into());
        };
        let url = loopback_socket(identity["api_origin"].as_str())?;
        let params =
            json!({ "profile_id": profile, "instance_id": instance, "purpose": "interactive" });
        let grant = ask(
            &control,
            json!({ "verb": "session-ticket", "params": params }),
        )
        .await?;
        let Some(ticket) = grant["ticket"].as_str().filter(|t| !t.is_empty()) else {
            return Err("Hermes's gateway gave no ticket.".into());
        };

        let mut request = url.into_client_request().map_err(|e| e.to_string())?;
        let protocols = HeaderValue::from_str(&format!("{PROTOCOL}, {TICKET_PREFIX}{ticket}"))
            .map_err(|_| "Hermes's gateway gave a ticket that can't be sent.")?;
        request
            .headers_mut()
            .insert("Sec-WebSocket-Protocol", protocols);
        let (socket, response) = timeout(OPEN_WAIT, tokio_tungstenite::connect_async(request))
            .await
            .map_err(|_| "Hermes's gateway didn't open its socket.")?
            .map_err(|_| "Hermes's gateway refused the socket.")?;
        if response.headers().get("Sec-WebSocket-Protocol")
            != Some(&HeaderValue::from_static(PROTOCOL))
        {
            return Err("Hermes's gateway spoke another protocol.".into());
        }
        Ok(Self { socket, next_id: 0 })
    }

    /// Calls `method`. Session events heard while waiting for its answer go to `heard`.
    async fn call(
        &mut self,
        method: &str,
        params: Value,
        heard: &mut Vec<Value>,
    ) -> Result<Value, Failed> {
        self.next_id += 1;
        let id = self.next_id;
        let request = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let answer = async {
            self.socket
                .send(Message::Text(request.to_string().into()))
                .await
                .map_err(|_| Failed::Gone)?;
            loop {
                let frame = self.frame().await.ok_or(Failed::Gone)?;
                if frame["id"] == id {
                    return match frame.get("error") {
                        Some(error) if !error.is_null() => Err(Failed::Refused),
                        _ => Ok(frame.get("result").cloned().unwrap_or_else(|| json!({}))),
                    };
                }
                if let Some(event) = as_event(frame) {
                    heard.push(event);
                }
            }
        };
        timeout(CALL_WAIT, answer)
            .await
            .unwrap_or(Err(Failed::Gone))
    }

    /// The next session event, or none once the connection closed. Questions the gateway asks a
    /// client (approvals in a TUI) go only to one that said it answers them, which this never
    /// says, so the person answers in the terminal.
    async fn event(&mut self) -> Option<Value> {
        loop {
            if let Some(event) = as_event(self.frame().await?) {
                return Some(event);
            }
        }
    }

    /// The next JSON frame, skipping anything else.
    async fn frame(&mut self) -> Option<Value> {
        loop {
            match self.socket.next().await? {
                Ok(Message::Text(text)) => {
                    if let Ok(frame) = serde_json::from_str(text.as_str()) {
                        return Some(frame);
                    }
                }
                Ok(Message::Close(_)) | Err(_) => return None,
                Ok(_) => {}
            }
        }
    }
}

fn as_event(frame: Value) -> Option<Value> {
    let Value::Object(mut frame) = frame else {
        return None;
    };
    if frame.get("method")? != "event" {
        return None;
    }
    let params = frame.remove("params")?;
    params["type"].is_string().then_some(params)
}

/// The gateway's control socket: `gateway.sock` in the home, or where `gateway.sock.path` points
/// when the home is too deep for a socket path.
fn control_socket(home: &Path) -> Result<PathBuf, String> {
    use std::os::unix::fs::FileTypeExt;
    let direct = home.join("gateway.sock");
    if std::fs::symlink_metadata(&direct).is_ok_and(|found| found.file_type().is_socket()) {
        return Ok(direct);
    }
    let pointer = home.join("gateway.sock.path");
    let target =
        std::fs::read_to_string(&pointer).map_err(|e| format!("{}: {e}", pointer.display()))?;
    let target = Path::new(target.trim());
    if !target.is_absolute() || !target.to_string_lossy().ends_with("/control.sock") {
        return Err(format!(
            "{} doesn't name a control socket.",
            pointer.display()
        ));
    }
    Ok(target.into())
}

/// One request line to the control socket, and its answer's `result`. Only a gateway running as
/// this OS user is asked: the socket's peer must be this user.
async fn ask(socket: &Path, request: Value) -> Result<Value, String> {
    let exchange = async {
        let mut stream = UnixStream::connect(socket)
            .await
            .map_err(|e| e.to_string())?;
        let peer = stream.peer_cred().map_err(|e| e.to_string())?;
        // SAFETY: getuid has no preconditions.
        if peer.uid() != unsafe { libc::getuid() } {
            return Err(format!("{} isn't this user's.", socket.display()));
        }
        let mut line = json!({ "protocol": 1, "id": 1 });
        if let (Some(line), Value::Object(request)) = (line.as_object_mut(), request) {
            line.extend(request);
        }
        let mut text = line.to_string();
        text.push('\n');
        stream
            .write_all(text.as_bytes())
            .await
            .map_err(|e| e.to_string())?;
        let mut answer = Vec::new();
        BufReader::new(stream.take(CONTROL_MOST))
            .read_until(b'\n', &mut answer)
            .await
            .map_err(|e| e.to_string())?;
        if answer.last() != Some(&b'\n') {
            return Err("Hermes's gateway answered too much, or not at all.".into());
        }
        serde_json::from_slice::<Value>(&answer).map_err(|e| e.to_string())
    };
    let answer = timeout(OPEN_WAIT, exchange)
        .await
        .map_err(|_| "Hermes's gateway didn't answer.".to_owned())??;
    match answer.get("result") {
        Some(result) if answer["ok"] == true && result.is_object() => Ok(result.clone()),
        _ => Err(format!(
            "Hermes's gateway refused: {}",
            answer["error"].as_str().unwrap_or("no answer")
        )),
    }
}

fn same_home(served: &str, home: &Path) -> bool {
    let served = Path::new(served);
    served == home
        || served
            .canonicalize()
            .ok()
            .zip(home.canonicalize().ok())
            .is_some_and(|(a, b)| a == b)
}

/// The gateway's WebSocket address, from its `api_origin`, which must be on this machine's
/// loopback.
fn loopback_socket(origin: Option<&str>) -> Result<String, String> {
    let away = || "Hermes's gateway isn't on this machine's loopback.".to_owned();
    let origin = origin.ok_or("Hermes's gateway gave no address.")?;
    let authority = origin.strip_prefix("http://").ok_or_else(away)?;
    let authority = authority.split(['/', '?', '#']).next().unwrap_or_default();
    let (host, port) = match authority.strip_prefix('[') {
        Some(rest) => rest.split_once("]:").ok_or_else(away)?,
        None => authority.rsplit_once(':').ok_or_else(away)?,
    };
    let loopback = host
        .parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_loopback());
    if !loopback || port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
        return Err(away());
    }
    Ok(format!("ws://{authority}/api/ws"))
}
