//! Putting a joined Codex session's messages into it through Codex's app server (ADR 0026, ADR
//! 0032). Interactive `codex` serves one app server for the person's Codex home, on a Unix control
//! socket at `$CODEX_HOME/app-server-control/app-server-control.sock`: WebSocket over that socket,
//! JSON-RPC 2.0 without the `jsonrpc` header. During a turn a message goes in with `turn/steer`
//! (which needs the turn's id, from `thread/turns/list`); between turns `codex queue --resume`
//! queues it and starts a turn.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::UnixStream;
use tokio::sync::watch;
use tokio::time::timeout;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

use super::Session;
use super::keeper::{RETRY_MIN, longer};

/// How long the handshake and `initialize` may take (codexAppServer.ts).
const OPEN_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a call waits for its answer (codexAppServer.ts CALL_TIMEOUT_MS).
const CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// How long `codex queue` may run (codexAppServer.ts).
const QUEUE_TIMEOUT: Duration = Duration::from_secs(60);

fn control_socket(codex_home: &Path) -> PathBuf {
    codex_home
        .join("app-server-control")
        .join("app-server-control.sock")
}

/// A connection to Codex's app server.
struct AppServer {
    socket: WebSocketStream<UnixStream>,
    next: u64,
}

impl AppServer {
    async fn open(codex_home: &Path) -> Option<Self> {
        let path = std::fs::canonicalize(control_socket(codex_home)).ok()?;
        let opening = async {
            let stream = UnixStream::connect(path).await.ok()?;
            let (socket, _) = tokio_tungstenite::client_async("ws://localhost/", stream)
                .await
                .ok()?;
            let mut server = Self { socket, next: 1 };
            let client = json!({ "clientInfo": { "name": "uplink_room", "title": "Uplink Room", "version": "1" } });
            server.call("initialize", client).await?;
            server
                .send(json!({ "method": "initialized", "params": {} }))
                .await?;
            Some(server)
        };
        timeout(OPEN_TIMEOUT, opening).await.ok().flatten()
    }

    async fn send(&mut self, message: Value) -> Option<()> {
        self.socket
            .send(Message::text(message.to_string()))
            .await
            .ok()
    }

    /// A call's result; None when Codex refused it, didn't answer, or the connection closed.
    async fn call(&mut self, method: &str, params: Value) -> Option<Value> {
        let id = self.next;
        self.next += 1;
        self.send(json!({ "method": method, "id": id, "params": params }))
            .await?;
        let answer = async {
            while let Some(Ok(message)) = self.socket.next().await {
                let Message::Text(text) = message else {
                    continue;
                };
                let Ok(reply) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };
                // Notifications, and requests the person's terminal answers, aren't this call's.
                if reply.get("method").is_some() || reply["id"] != id {
                    continue;
                }
                return reply
                    .get("error")
                    .is_none()
                    .then(|| reply["result"].clone());
            }
            None
        };
        timeout(CALL_TIMEOUT, answer).await.ok().flatten()
    }

    /// The thread's turn in progress, if one is: the newest turn, when it is `inProgress`.
    async fn active_turn(&mut self, thread: &str) -> Option<Option<String>> {
        self.call(
            "thread/resume",
            json!({ "threadId": thread, "excludeTurns": true }),
        )
        .await?;
        let listed = self
            .call(
                "thread/turns/list",
                json!({ "threadId": thread, "limit": 1, "sortDirection": "desc", "itemsView": "notLoaded" }),
            )
            .await?;
        let turn = &listed["data"][0];
        Some(
            (turn["status"] == "inProgress")
                .then(|| turn["id"].as_str().map(str::to_owned))
                .flatten(),
        )
    }

    async fn steer(&mut self, thread: &str, turn: &str, text: &str) -> bool {
        let input = json!([{ "type": "text", "text": text }]);
        self.call(
            "turn/steer",
            json!({ "threadId": thread, "input": input, "expectedTurnId": turn }),
        )
        .await
        .is_some()
    }
}

/// `codex queue --thread <id> --message <text> --resume` with the session's Codex home.
async fn queue(codex_home: &Path, thread: &str, text: &str) -> bool {
    let mut command = tokio::process::Command::new("codex");
    command
        .args(["queue", "--thread", thread, "--message", text, "--resume"])
        .env("CODEX_HOME", codex_home)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    matches!(timeout(QUEUE_TIMEOUT, command.status()).await, Ok(Ok(status)) if status.success())
}

/// What one delivery step did: nothing left, more to take now, or a failure to try again later.
enum Step {
    Done,
    More,
    Retry,
}

/// One take, put into the session: steered into its turn in progress, else queued for the next.
async fn step(session: &Session, codex_home: &Path, ended: &AtomicBool) -> Step {
    let Some(mut server) = AppServer::open(codex_home).await else {
        return Step::Retry;
    };
    let thread = session.session_ref.as_str();
    let Some(turn) = server.active_turn(thread).await else {
        return Step::Retry;
    };
    let how = if turn.is_some() {
        "mid_task"
    } else {
        "next_turn"
    };
    let taken = match super::take(session, how).await {
        super::Taken::Messages(taken) => taken,
        super::Taken::Nothing => return Step::Done,
        super::Taken::Failed => return Step::Retry,
        super::Taken::Ended => {
            ended.store(true, Ordering::Relaxed);
            return Step::Done;
        }
    };
    let text = uplink_core::joined::format_deliveries(
        taken["messages"].as_array().map_or(&[], Vec::as_slice),
    );
    // A turn that ended between the two calls refuses the steer: the message waits for the next.
    let put = match &turn {
        Some(turn) => {
            server.steer(thread, turn, &text).await || queue(codex_home, thread, &text).await
        }
        None => queue(codex_home, thread, &text).await,
    };
    let _ = server.socket.close(None).await;
    super::settle(session, &taken, put).await;
    match (put, taken["waiting"].as_u64().unwrap_or_default() > 0) {
        (false, _) => Step::Retry,
        (true, true) => Step::More,
        (true, false) => Step::Done,
    }
}

/// Delivers while messages wait: right away while a step leaves more, after a pause that doubles
/// while Codex or the room can't be reached, and again on each new count from the live watch.
pub async fn deliver(session: Session, mut waiting: watch::Receiver<u64>, ended: Arc<AtomicBool>) {
    let Some(codex_home) = session.codex_home.clone().map(PathBuf::from) else {
        return;
    };
    loop {
        let mut pause = RETRY_MIN;
        while *waiting.borrow_and_update() > 0 && !ended.load(Ordering::Relaxed) {
            match step(&session, &codex_home, &ended).await {
                Step::Done => break,
                Step::More => pause = RETRY_MIN,
                Step::Retry => {
                    tokio::time::sleep(pause).await;
                    pause = longer(pause);
                }
            }
        }
        if waiting.changed().await.is_err() {
            return;
        }
    }
}
