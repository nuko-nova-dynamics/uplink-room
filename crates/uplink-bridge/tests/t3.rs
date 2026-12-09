//! Sharing T3 Code threads: `t3-pair` against a stand-in T3 Code server, and a running bridge that
//! follows that server's threads and shares only the ones picked here with a fixture room.
//! The stand-in `t3` CLI is a shell script, so these run on Unix.
#![cfg(unix)]

use std::collections::HashMap;
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{Value, json};
use tungstenite::Message;

const BRIDGE: &str = env!("CARGO_BIN_EXE_uplink-bridge");
const WAIT: Duration = Duration::from_secs(10);

/// Waits until `found` gives something.
fn wait<T>(what: &str, mut found: impl FnMut() -> Option<T>) -> T {
    let started = Instant::now();
    loop {
        if let Some(found) = found() {
            return found;
        }
        assert!(started.elapsed() < WAIT, "never saw {what}");
        thread::sleep(Duration::from_millis(20));
    }
}

// ---------------------------------------------------------------------------------------------
// The room: a deployment on Convex's sync protocol with nothing queued for the machine, that answers
// `bridge:send` with the room's features and records what the bridge sends.
// ---------------------------------------------------------------------------------------------

/// What the bridge sent the room, across its connections.
type Sent = Arc<Mutex<Vec<Value>>>;

struct Room {
    url: String,
    sent: Sent,
}

impl Room {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let sent = Sent::default();
        let shared = Arc::clone(&sent);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let sent = Arc::clone(&shared);
                thread::spawn(move || {
                    if let Ok(ws) = tungstenite::accept(stream) {
                        serve_room(ws, &sent);
                    }
                });
            }
        });
        Self { url, sent }
    }

    fn sent(&self) -> Vec<Value> {
        self.sent.lock().unwrap().clone()
    }

    fn forget(&self) {
        self.sent.lock().unwrap().clear();
    }

    fn wait_for(&self, what: &str, matches: impl Fn(&Value) -> bool) -> Value {
        wait(what, || self.sent().into_iter().find(&matches))
    }
}

/// One connection of the bridge's: its query set and timestamp start fresh, and each transition
/// starts where the last one ended.
fn serve_room(mut ws: tungstenite::WebSocket<TcpStream>, sent: &Sent) {
    let (mut query_set, mut heard, mut ts) = (0, 0, 0);
    let mut transition =
        |ws: &mut tungstenite::WebSocket<TcpStream>, query_set: u64, modifications: Vec<Value>| {
            let version =
                |set: u64, ts: u64| json!({ "querySet": set, "identity": 0, "ts": encode(ts) });
            let start = version(heard, ts);
            ts += 1;
            let frame = json!({ "type": "Transition", "startVersion": start,
            "endVersion": version(query_set, ts), "modifications": modifications });
            heard = query_set;
            ws.send(Message::Text(frame.to_string().into())).unwrap();
            ts
        };
    let mut now = 0;
    while let Ok(message) = ws.read() {
        let Message::Text(text) = message else {
            continue;
        };
        let message: Value = serde_json::from_str(&text).unwrap();
        match message["type"].as_str() {
            Some("ModifyQuerySet") => {
                let updates = message["modifications"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|change| change["type"] == "Add")
                    .map(|change| {
                        json!({ "type": "QueryUpdated", "queryId": change["queryId"],
                        "value": { "messages": [] }, "logLines": [], "journal": null })
                    })
                    .collect();
                query_set = message["newVersion"].as_u64().unwrap();
                now = transition(&mut ws, query_set, updates);
            }
            Some("Mutation") => {
                let args = &message["args"][0];
                let path = message["udfPath"].as_str().unwrap().replace(".js", "");
                let result = if path == "bridge:send" {
                    sent.lock()
                        .unwrap()
                        .extend(args["messages"].as_array().unwrap().iter().cloned());
                    json!({ "features": ["bridge_features", "t3_status", "thread_closed"] })
                } else {
                    Value::Null
                };
                let response = json!({ "type": "MutationResponse", "requestId": message["requestId"],
                    "success": true, "result": result, "ts": encode(now + 1), "logLines": [] });
                ws.send(Message::Text(response.to_string().into())).unwrap();
                // The mutation completes once the client has seen the room reach its timestamp.
                now = transition(&mut ws, query_set, Vec::new());
            }
            _ => {}
        }
    }
}

/// Convex timestamps on the sync protocol: a u64, little-endian, in base64.
fn encode(ts: u64) -> String {
    base64::engine::general_purpose::STANDARD.encode(ts.to_le_bytes())
}

// ---------------------------------------------------------------------------------------------
// T3 Code: its pairing exchange and socket tickets over HTTP, and Effect RPC over `/ws`.
// ---------------------------------------------------------------------------------------------

#[derive(Default)]
struct T3State {
    /// The form bodies of each pairing exchange.
    exchanges: Vec<String>,
    /// T3 Code turns every session down.
    refuse: bool,
    config: Value,
    shell: Value,
    /// Each thread's projection, by id.
    projections: HashMap<String, Value>,
    /// Shell changes to send on the open shell stream.
    changes: Vec<Value>,
}

struct T3Code {
    url: String,
    state: Arc<Mutex<T3State>>,
}

/// The one-time token the stand-in takes, and the session it gives for it.
const PAIRING_TOKEN: &str = "pair-ok";
const SESSION: &str = "t3-session";

impl T3Code {
    fn start(state: T3State) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(Mutex::new(state));
        let shared = Arc::clone(&state);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let state = Arc::clone(&shared);
                thread::spawn(move || serve_t3(stream, state));
            }
        });
        Self { url, state }
    }

    fn change(&self, change: Value) {
        self.state.lock().unwrap().changes.push(change);
    }
}

fn serve_t3(stream: TcpStream, state: Arc<Mutex<T3State>>) {
    let mut peek = [0; 8];
    let read = stream.peek(&mut peek).unwrap_or(0);
    if peek[..read].starts_with(b"GET /ws") {
        if let Ok(ws) = tungstenite::accept(stream) {
            serve_rpc(ws, state);
        }
        return;
    }
    serve_http(stream, &state);
}

fn serve_http(mut stream: TcpStream, state: &Mutex<T3State>) {
    let mut request = Vec::new();
    let mut byte = [0; 1];
    while !request.ends_with(b"\r\n\r\n") && stream.read(&mut byte).unwrap_or(0) == 1 {
        request.push(byte[0]);
    }
    let head = String::from_utf8_lossy(&request).to_lowercase();
    let length = head
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .map_or(0, |n| n.trim().parse().unwrap());
    let mut body = vec![0; length];
    stream.read_exact(&mut body).unwrap();
    let body = String::from_utf8(body).unwrap();
    let mut state = state.lock().unwrap();
    let authorized = head.contains(&format!("authorization: bearer {SESSION}")) && !state.refuse;
    let (status, answer) = if head.starts_with("post /oauth/token") {
        state.exchanges.push(body.clone());
        if body.contains(&format!("subject_token={PAIRING_TOKEN}&")) {
            (
                200,
                json!({ "access_token": SESSION, "token_type": "Bearer",
                "scope": "orchestration:read orchestration:operate", "expires_in": 2_592_000 }),
            )
        } else {
            (401, json!({ "error": "invalid_grant" }))
        }
    } else if head.starts_with("post /api/auth/websocket-ticket/rpc") && authorized {
        (200, json!({ "ticket": "ticket-1" }))
    } else {
        (401, json!({ "error": "unauthorized" }))
    };
    let body = answer.to_string();
    let reply = format!(
        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(reply.as_bytes());
}

fn serve_rpc(mut ws: tungstenite::WebSocket<TcpStream>, state: Arc<Mutex<T3State>>) {
    ws.get_ref()
        .set_read_timeout(Some(Duration::from_millis(20)))
        .unwrap();
    let mut shell = None;
    let send = |ws: &mut tungstenite::WebSocket<TcpStream>, frame: Value| {
        ws.send(Message::Text(frame.to_string().into())).is_ok()
    };
    loop {
        match ws.read() {
            Ok(Message::Text(text)) => {
                let frame: Value = serde_json::from_str(&text).unwrap();
                if frame["_tag"] != "Request" {
                    continue;
                }
                let id = frame["id"].clone();
                let state = state.lock().unwrap();
                let answer = match frame["tag"].as_str().unwrap() {
                    "server.getConfig" => Some(state.config.clone()),
                    "orchestration.subscribeShell" => {
                        shell = Some(id.clone());
                        let snapshot = json!({ "kind": "snapshot", "snapshot": state.shell });
                        if !send(
                            &mut ws,
                            json!({ "_tag": "Chunk", "requestId": id, "values": [snapshot] }),
                        ) {
                            return;
                        }
                        None
                    }
                    "orchestration.getThreadProjection" => state
                        .projections
                        .get(frame["payload"]["threadId"].as_str().unwrap())
                        .cloned(),
                    _ => None,
                };
                if let Some(value) = answer {
                    let exit = json!({ "_tag": "Exit", "requestId": id,
                        "exit": { "_tag": "Success", "value": value } });
                    if !send(&mut ws, exit) {
                        return;
                    }
                }
            }
            Ok(_) => {}
            Err(tungstenite::Error::Io(e))
                if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(_) => return,
        }
        let changes = std::mem::take(&mut state.lock().unwrap().changes);
        if let Some(id) = &shell
            && !changes.is_empty()
            && !send(
                &mut ws,
                json!({ "_tag": "Chunk", "requestId": id, "values": changes }),
            )
        {
            return;
        }
    }
}

fn thread(id: &str, title: &str, status: &str, request: Value) -> Value {
    json!({ "id": id, "projectId": "proj_web", "title": title, "providerInstanceId": "codex_1",
        "status": status, "activeRunId": null, "pendingRuntimeRequest": request,
        "updatedAt": "2026-12-01T10:00:00.000Z" })
}

/// T3 Code with one project and three threads: one working, one done, one waiting on an approval.
fn t3_code() -> T3Code {
    let mut projections = HashMap::new();
    projections.insert("th_wait".to_owned(), json!({
        "runtimeRequests": [{ "id": "req_1", "kind": "command", "status": "pending",
            "responseCapability": { "type": "live" } }],
        "turnItems": [{ "type": "approval", "requestId": "req_1", "reason": "Run the test suite?" }],
    }));
    T3Code::start(T3State {
        config: json!({ "providers": [{ "instanceId": "codex_1", "driver": "codex" }],
            "environment": { "environmentId": "env_1" } }),
        shell: json!({
            "projects": [{ "id": "proj_web", "title": "Web", "workspaceRoot": "/src/web",
                "repositoryIdentity": { "canonicalKey": "github.com/acme/web" } }],
            "threads": [
                thread("th_work", "Fix the login page", "running", Value::Null),
                thread("th_done", "Private notes", "completed", Value::Null),
                thread("th_wait", "Speed up CI", "running", json!({ "id": "req_1", "kind": "command" })),
            ],
        }),
        projections,
        ..T3State::default()
    })
}

// ---------------------------------------------------------------------------------------------
// The bridge.
// ---------------------------------------------------------------------------------------------

/// A bridge folder paired with `room`, with a T3 Code session for `t3`.
fn paired_home(room: &Room, t3: &T3Code) -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let config = json!({
        "url": room.url, "token": "ubt_test", "machineId": "m_1", "teamId": "t_1",
        "linkedBy": "mem_owner", "afterSeq": 0,
        "limits": { "mostOpenAccess": "drive", "slots": 2, "longestProfileMs": 3_600_000 },
        "t3": { "url": t3.url, "token": SESSION },
    });
    fs::write(home.path().join("bridge.json"), config.to_string()).unwrap();
    home
}

fn command(home: &Path, args: &[&str]) -> Output {
    Command::new(BRIDGE)
        .args(args)
        .env("UPLINK_BRIDGE_HOME", home)
        .env_remove("UPLINK_BRIDGE_SOCKET")
        // No `t3` CLI of whoever runs the tests.
        .env("HOME", home)
        .env("UPLINK_T3", home.join("no-t3"))
        .output()
        .unwrap()
}

fn printed(out: &Output) -> String {
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout.clone()).unwrap()
}

struct Running(Child);

impl Running {
    fn start(home: &Path, room: &Room) -> Self {
        let _ = fs::remove_file(home.join("bridge.sock"));
        let child = Command::new(BRIDGE)
            .arg("run")
            .env("UPLINK_BRIDGE_HOME", home)
            .env_remove("UPLINK_BRIDGE_SOCKET")
            .env("HOME", home)
            .env("UPLINK_T3", home.join("no-t3"))
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        room.wait_for("the machine registering", |m| {
            m["type"] == "register_machine"
        });
        wait("the bridge listening", || {
            home.join("bridge.sock").exists().then_some(())
        });
        Self(child)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn run_of(thread: &'static str) -> impl Fn(&Value) -> bool {
    move |m| m["type"] == "run_state_changed" && m["source"]["threadRef"] == thread
}

#[test]
fn t3_pair_exchanges_a_one_time_token_for_a_session_it_keeps() {
    let t3 = T3Code::start(T3State::default());
    let home = tempfile::tempdir().unwrap();

    let refused = command(
        home.path(),
        &["t3-pair", "--url", &t3.url, "--token", "stale"],
    );
    assert!(!refused.status.success());
    assert!(!home.path().join("bridge.json").exists());

    let out = printed(&command(
        home.path(),
        &["t3-pair", "--url", &t3.url, "--token", PAIRING_TOKEN],
    ));
    assert!(
        out.starts_with(&format!(
            "Paired with T3 Code at {} (orchestration:read orchestration:operate) until ",
            t3.url
        )),
        "{out}"
    );
    let saved: Value =
        serde_json::from_str(&fs::read_to_string(home.path().join("bridge.json")).unwrap())
            .unwrap();
    assert_eq!(saved["t3"]["url"], t3.url.as_str());
    assert_eq!(saved["t3"]["token"], SESSION);
    assert!(saved["t3"]["expiresAt"].as_f64().unwrap() > 1.7e12);
    let exchange = t3.state.lock().unwrap().exchanges.last().cloned().unwrap();
    assert!(
        exchange.contains("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Atoken-exchange")
    );
    assert!(exchange.contains("scope=orchestration%3Aread+orchestration%3Aoperate"));

    // Without --token, this machine's t3 CLI mints one for the bridge's scopes.
    let cli = home.path().join("t3");
    fs::write(
        &cli,
        format!(
            "#!/bin/sh\necho \"$@\" > '{}'\necho '{{\"credential\":\"{PAIRING_TOKEN}\"}}'\n",
            home.path().join("t3-args").display()
        ),
    )
    .unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o755)).unwrap();
    let minted = Command::new(BRIDGE)
        .args(["t3-pair", "--url", &t3.url])
        .env("UPLINK_BRIDGE_HOME", home.path())
        .env("UPLINK_T3", &cli)
        .output()
        .unwrap();
    printed(&minted);
    let args = fs::read_to_string(home.path().join("t3-args")).unwrap();
    assert_eq!(
        args.trim(),
        "auth pairing create --scope orchestration:read --scope orchestration:operate --ttl 5m --label Uplink Room bridge --json"
    );
}

#[test]
fn only_threads_picked_here_reach_the_room_and_the_choice_outlasts_the_bridge() {
    let room = Room::start();
    let t3 = t3_code();
    let home = paired_home(&room, &t3);
    let bridge = Running::start(home.path(), &room);

    let status = room.wait_for("T3 Code's status", |m| m["type"] == "t3_status");
    assert_eq!(status["state"], "connected");
    assert_eq!(status["environmentId"], "env_1");
    let listed = wait("T3 Code's threads", || {
        let out = printed(&command(home.path(), &["t3-threads"]));
        out.contains("th_wait").then_some(out)
    });
    assert!(
        listed.contains("private  th_work  Fix the login page (Web, working)"),
        "{listed}"
    );
    assert!(
        listed.contains("private  th_wait  Speed up CI (Web, waiting)"),
        "{listed}"
    );

    let out = printed(&command(home.path(), &["t3-share", "th_work", "th_wait"]));
    assert!(out.contains("shared   th_work"), "{out}");

    let working = room.wait_for("the working thread", run_of("th_work"));
    assert_eq!(working["state"], "working");
    assert_eq!(working["harness"], "codex");
    assert_eq!(working["repo"], "github.com/acme/web");
    assert_eq!(working["title"], "Fix the login page");
    let waiting = room.wait_for("the waiting thread", run_of("th_wait"));
    assert_eq!(waiting["state"], "waiting");
    assert_eq!(
        waiting["prompt"],
        json!({ "kind": "question", "text": "Run the test suite? Answer it in T3 Code." })
    );
    let saved: Value =
        serde_json::from_str(&fs::read_to_string(home.path().join("t3-threads.json")).unwrap())
            .unwrap();
    assert_eq!(saved["machineId"], "m_1");
    assert_eq!(saved["environmentId"], "env_1");
    assert_eq!(saved["threads"][0]["id"], "th_work");

    // T3 Code archives a shared thread: the room gets its last state and hears it closed.
    t3.change(json!({ "kind": "thread.updated", "location": "archive",
        "thread": thread("th_wait", "Speed up CI", "running", Value::Null) }));
    let closed = room.wait_for("the archived thread closed", |m| {
        m["type"] == "thread_closed"
    });
    assert_eq!(closed["threadRef"], "th_wait");
    let last = room.sent().into_iter().rfind(run_of("th_wait")).unwrap();
    assert_eq!(last["state"], "done");

    // A bridge started again shares the same threads, with nobody picking them again.
    drop(bridge);
    room.forget();
    let _bridge = Running::start(home.path(), &room);
    room.wait_for("the picked thread again", run_of("th_work"));

    // Stopping sharing one: its run goes Unknown and closes in the room, and it stays private.
    let out = printed(&command(home.path(), &["t3-unshare", "th_work"]));
    assert!(out.contains("private  th_work"), "{out}");
    let withdrawn = room.wait_for("the thread withdrawn", |m| {
        m["type"] == "thread_closed" && m["threadRef"] == "th_work"
    });
    assert_eq!(withdrawn["threadRef"], "th_work");
    let last = room.sent().into_iter().rfind(run_of("th_work")).unwrap();
    assert_eq!(last["state"], "unknown");
    assert!(
        !room.sent().iter().any(run_of("th_done")),
        "a thread nobody picked reached the room"
    );
}

#[test]
fn a_session_t3_code_turns_down_asks_for_pairing_again() {
    let room = Room::start();
    let t3 = t3_code();
    t3.state.lock().unwrap().refuse = true;
    let home = paired_home(&room, &t3);
    let _bridge = Running::start(home.path(), &room);

    let status = room.wait_for("T3 Code's status", |m| m["type"] == "t3_status");
    assert_eq!(status["state"], "needs_pairing");
    assert_eq!(status["reason"], "refused");
    let out = printed(&command(home.path(), &["t3-threads"]));
    assert_eq!(
        out,
        "The bridge isn't paired with T3 Code on this machine: uplink-bridge t3-pair.\n"
    );
}
