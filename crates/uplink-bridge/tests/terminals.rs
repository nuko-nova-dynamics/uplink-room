//! `uplink-bridge run` against a fixture room: terminals the room starts and the ones shared from
//! this machine, what reaches the room from them, what the room's members can do to them, the
//! machine's own limits on them, and the run states tmux and herdr report for them.
//! The terminals run `/bin/sh`, so these run on Unix; Windows builds them but has no pty here.
#![cfg(unix)]

use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::net::TcpListener;
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{Value, json};
use tungstenite::Message;

const BRIDGE: &str = env!("CARGO_BIN_EXE_uplink-bridge");
const WAIT: Duration = Duration::from_secs(10);

#[derive(Default)]
struct Queue {
    /// The room's messages for the machine, by seq, until the bridge acknowledges them.
    waiting: Vec<(u64, Value)>,
    next_seq: u64,
    changed: bool,
    /// Every message the bridge sent, in order.
    sent: Vec<Value>,
}

/// A room deployment on Convex's sync protocol: it keeps the machine's queue for `bridge:inbox`,
/// answers `bridge:send` with the room's features, and records what the bridge sends.
struct Room {
    url: String,
    queue: Arc<Mutex<Queue>>,
}

impl Room {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let queue = Arc::new(Mutex::new(Queue {
            next_seq: 1,
            ..Queue::default()
        }));
        let shared = Arc::clone(&queue);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                stream
                    .set_read_timeout(Some(Duration::from_millis(20)))
                    .unwrap();
                let queue = Arc::clone(&shared);
                thread::spawn(move || {
                    if let Ok(ws) = tungstenite::accept(stream) {
                        Connection::new(ws, queue).serve();
                    }
                });
            }
        });
        Self { url, queue }
    }

    fn push(&self, message: Value) {
        let mut queue = self.queue.lock().unwrap();
        let seq = queue.next_seq;
        queue.next_seq += 1;
        queue.waiting.push((seq, message));
        queue.changed = true;
    }

    fn sent(&self) -> Vec<Value> {
        self.queue.lock().unwrap().sent.clone()
    }

    /// The first message the bridge sent that matches, once it has.
    fn wait_for(&self, what: &str, matches: impl Fn(&Value) -> bool) -> Value {
        let started = Instant::now();
        loop {
            if let Some(found) = self.sent().into_iter().find(&matches) {
                return found;
            }
            assert!(
                started.elapsed() < WAIT,
                "the room never got {what}: {:#?}",
                self.sent()
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// Everything a terminal showed the room so far.
    fn output(&self, terminal: &str) -> String {
        self.sent()
            .iter()
            .filter(|m| m["type"] == "terminal_output" && m["terminalId"] == terminal)
            .map(|m| m["data"].as_str().unwrap().to_owned())
            .collect()
    }

    fn wait_for_output(&self, terminal: &str, text: &str) {
        let started = Instant::now();
        while !self.output(terminal).contains(text) {
            assert!(
                started.elapsed() < WAIT,
                "{terminal} never showed {text:?}: {:?}",
                self.output(terminal)
            );
            thread::sleep(Duration::from_millis(20));
        }
    }
}

struct Connection {
    ws: tungstenite::WebSocket<std::net::TcpStream>,
    queue: Arc<Mutex<Queue>>,
    /// The client's latest query set, the one the room last confirmed to it, and the room's
    /// timestamp: each transition starts where the last one ended.
    query_set: u64,
    heard: u64,
    ts: u64,
    /// Open `bridge:inbox` subscriptions, with the cursor each was opened with.
    inboxes: Vec<(u64, u64)>,
}

impl Connection {
    fn new(ws: tungstenite::WebSocket<std::net::TcpStream>, queue: Arc<Mutex<Queue>>) -> Self {
        Self {
            ws,
            queue,
            query_set: 0,
            heard: 0,
            ts: 0,
            inboxes: Vec::new(),
        }
    }

    fn serve(mut self) {
        loop {
            match self.ws.read() {
                Ok(Message::Text(text)) => self.receive(serde_json::from_str(&text).unwrap()),
                Ok(_) => {}
                Err(tungstenite::Error::Io(e))
                    if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(_) => return,
            }
            let changed = std::mem::take(&mut self.queue.lock().unwrap().changed);
            if changed {
                let updates = self
                    .inboxes
                    .iter()
                    .map(|&(id, after)| self.inbox(id, after))
                    .collect();
                self.transition(updates);
            }
        }
    }

    fn receive(&mut self, message: Value) {
        match message["type"].as_str() {
            Some("ModifyQuerySet") => {
                let mut updates = Vec::new();
                for change in message["modifications"].as_array().unwrap() {
                    let id = change["queryId"].as_u64().unwrap();
                    if change["type"] == "Add" {
                        assert!(change["udfPath"].as_str().unwrap().ends_with(":inbox"));
                        let after = change["args"][0]["afterSeq"].as_f64().unwrap() as u64;
                        self.inboxes.push((id, after));
                        updates.push(self.inbox(id, after));
                    } else {
                        self.inboxes.retain(|&(open, _)| open != id);
                        updates.push(json!({ "type": "QueryRemoved", "queryId": id }));
                    }
                }
                self.query_set = message["newVersion"].as_u64().unwrap();
                self.transition(updates);
            }
            Some("Mutation") => {
                let args = &message["args"][0];
                let result = match message["udfPath"].as_str().unwrap().replace(".js", "").as_str() {
                    "bridge:send" => {
                        let mut queue = self.queue.lock().unwrap();
                        queue
                            .sent
                            .extend(args["messages"].as_array().unwrap().iter().cloned());
                        json!({ "features": ["bridge_features"] })
                    }
                    "bridge:ack" => {
                        let upto = args["upToSeq"].as_f64().unwrap() as u64;
                        let mut queue = self.queue.lock().unwrap();
                        queue.waiting.retain(|&(seq, _)| seq > upto);
                        Value::Null
                    }
                    _ => Value::Null,
                };
                let ts = self.ts + 1;
                let response = json!({ "type": "MutationResponse", "requestId": message["requestId"],
                    "success": true, "result": result, "ts": encode(ts), "logLines": [] });
                self.ws
                    .send(Message::Text(response.to_string().into()))
                    .unwrap();
                // The mutation completes once the client has seen the room reach its timestamp.
                self.transition(Vec::new());
            }
            _ => {}
        }
    }

    fn inbox(&self, id: u64, after: u64) -> Value {
        let queue = self.queue.lock().unwrap();
        let messages: Vec<Value> = queue
            .waiting
            .iter()
            .filter(|&&(seq, _)| seq > after)
            .map(|(seq, message)| json!({ "seq": seq, "message": message }))
            .collect();
        json!({ "type": "QueryUpdated", "queryId": id, "value": { "messages": messages },
            "logLines": [], "journal": null })
    }

    fn transition(&mut self, modifications: Vec<Value>) {
        let version = |query_set: u64, ts: u64| json!({ "querySet": query_set, "identity": 0, "ts": encode(ts) });
        let start = version(self.heard, self.ts);
        self.ts += 1;
        let frame = json!({ "type": "Transition", "startVersion": start,
            "endVersion": version(self.query_set, self.ts), "modifications": modifications });
        self.ws.send(Message::Text(frame.to_string().into())).unwrap();
        self.heard = self.query_set;
    }
}

/// Convex timestamps on the sync protocol: a u64, little-endian, in base64.
fn encode(ts: u64) -> String {
    base64::engine::general_purpose::STANDARD.encode(ts.to_le_bytes())
}

/// A bridge running for a machine paired with `room`, in a folder of its own.
struct Running {
    home: tempfile::TempDir,
    child: Child,
}

impl Running {
    fn start(room: &Room, belongs_to: Option<&str>, most_open: &str) -> Self {
        Self::start_with_path(room, belongs_to, most_open, &std::env::var("PATH").unwrap())
    }

    fn start_with_path(room: &Room, belongs_to: Option<&str>, most_open: &str, path: &str) -> Self {
        let home = tempfile::tempdir().unwrap();
        let config = json!({
            "url": room.url, "token": "ubt_test", "machineId": "m_1", "teamId": "t_1",
            "belongsTo": belongs_to, "linkedBy": "mem_owner", "afterSeq": 0,
            "limits": { "mostOpenAccess": most_open, "slots": 2, "longestProfileMs": 3_600_000 },
        });
        fs::write(home.path().join("bridge.json"), config.to_string()).unwrap();
        let child = Command::new(BRIDGE)
            .arg("run")
            .env("UPLINK_BRIDGE_HOME", home.path())
            .env_remove("UPLINK_BRIDGE_SOCKET")
            // A known shell, with no one's own setup, whoever runs the tests.
            .env("SHELL", "/bin/sh")
            .env("HOME", home.path())
            .env("ENV", "")
            .env("PATH", path)
            // Tests run inside tmux would otherwise have tmux refuse to attach.
            .env_remove("TMUX")
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        room.wait_for("the machine registering", |m| m["type"] == "register_machine");
        let running = Self { home, child };
        let started = Instant::now();
        while !running.home.path().join("bridge.sock").exists() {
            assert!(started.elapsed() < WAIT, "the bridge never listened");
            thread::sleep(Duration::from_millis(20));
        }
        running
    }

    fn command(&self, args: &[&str]) -> Output {
        Command::new(BRIDGE)
            .args(args)
            .env("UPLINK_BRIDGE_HOME", self.home.path())
            .env_remove("UPLINK_BRIDGE_SOCKET")
            .current_dir(self.home.path())
            .output()
            .unwrap()
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start_terminal(id: &str, started_by: &str, extra: Value) -> Value {
    let mut message = json!({ "v": 1, "type": "start_terminal", "terminalId": id,
        "startedBy": { "memberId": started_by, "name": started_by }, "usesSlot": true, "access": "drive" });
    message.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    message
}

fn input(id: &str, from: &str, data: &str) -> Value {
    json!({ "v": 1, "type": "input", "terminalId": id, "from": { "memberId": from, "name": from }, "data": data })
}

fn of(kind: &'static str, id: &'static str) -> impl Fn(&Value) -> bool {
    move |m| m["type"] == kind && m["terminalId"] == id
}

#[test]
fn a_room_terminal_shows_its_output_and_takes_its_drivers_typing_and_size() {
    let room = Room::start();
    let _bridge = Running::start(&room, None, "drive");

    room.push(start_terminal("term_1", "mem_a", json!({})));
    let started = room.wait_for("the terminal starting", of("terminal_started", "term_1"));
    assert_eq!(started["tool"], "shell");
    assert_eq!(started["access"], "drive");

    room.push(input("term_1", "mem_a", "stty size\r"));
    room.wait_for_output("term_1", "30 120");
    room.push(json!({ "v": 1, "type": "resize_terminal", "terminalId": "term_1",
        "from": { "memberId": "mem_a", "name": "A" }, "cols": 100, "rows": 40 }));
    room.push(input("term_1", "mem_a", "stty size\r"));
    room.wait_for_output("term_1", "40 100");

    room.push(input("term_1", "mem_b", "echo not mine\r"));
    let rejected = room.wait_for("the other member's typing refused", of("input_rejected", "term_1"));
    assert_eq!(rejected["memberId"], "mem_b");
    assert_eq!(rejected["reason"], "not_driver");
    assert!(!room.output("term_1").contains("not mine"));
}

#[test]
fn ctrl_c_interrupts_the_program_and_leaves_the_shell() {
    let room = Room::start();
    let _bridge = Running::start(&room, None, "drive");
    room.push(start_terminal("term_1", "mem_a", json!({})));
    room.wait_for("the terminal starting", of("terminal_started", "term_1"));

    room.push(input("term_1", "mem_a", "echo re''ady; sleep 30\r"));
    room.wait_for_output("term_1", "ready");
    room.push(input("term_1", "mem_a", "\u{3}"));
    room.push(input("term_1", "mem_a", "echo st''atus $?\r"));

    room.wait_for_output("term_1", "status 130");
}

#[test]
fn a_run_the_room_starts_reports_its_output_then_its_exit_code() {
    let room = Room::start();
    let _bridge = Running::start(&room, None, "drive");

    room.push(start_terminal("run_1", "mem_a", json!({ "harness": "shell",
        "command": "echo color=$NO_COLOR; exit 7" })));

    let ended = room.wait_for("the run ending", of("terminal_ended", "run_1"));
    assert_eq!(ended["exitCode"].as_f64(), Some(7.0));
    assert_eq!(ended["reason"], "exited");
    assert!(room.output("run_1").contains("color=1"));
    let sent = room.sent();
    let last_output = sent.iter().rposition(of("terminal_output", "run_1")).unwrap();
    assert!(last_output < sent.iter().position(of("terminal_ended", "run_1")).unwrap());
}

#[test]
fn stop_sharing_ends_the_rooms_terminals_and_refuses_new_ones() {
    let room = Room::start();
    let bridge = Running::start(&room, None, "drive");
    room.push(start_terminal("term_1", "mem_a", json!({})));
    room.wait_for("the terminal starting", of("terminal_started", "term_1"));

    let out = bridge.command(&["stop-sharing"]);

    assert!(out.status.success(), "{out:?}");
    assert_eq!(std::str::from_utf8(&out.stdout).unwrap(), "Sharing stopped.\n");
    let ended = room.sent().into_iter().find(of("terminal_ended", "term_1"));
    assert_eq!(ended.unwrap()["reason"], "stopped");
    room.push(start_terminal("term_2", "mem_a", json!({})));
    let refused = room.wait_for("the new terminal refused", of("terminal_start_failed", "term_2"));
    assert_eq!(refused["reason"], "sharing_stopped");
}

#[test]
fn a_terminal_shared_from_the_machine_reaches_the_room_under_its_room_id() {
    let room = Room::start();
    let bridge = Running::start(&room, Some("mem_owner"), "drive");

    let out = bridge.command(&["share", "--", "cat"]);

    assert!(out.status.success(), "{out:?}");
    let printed = std::str::from_utf8(&out.stdout).unwrap();
    let local_ref = printed.strip_prefix("Sharing terminal ").unwrap().trim_end();
    let started = room.wait_for("the shared terminal", |m| m["type"] == "terminal_started");
    assert_eq!(started["localRef"], local_ref);
    assert_eq!(started["terminalId"], Value::Null);
    room.push(json!({ "v": 1, "type": "terminal_linked", "localRef": local_ref, "terminalId": "term_room" }));
    room.push(input("term_room", "mem_owner", "hello\r"));
    room.wait_for_output(local_ref, "hello");
}

#[test]
fn a_personal_machine_below_drive_starts_terminals_only_for_its_person() {
    let room = Room::start();
    let _bridge = Running::start(&room, Some("mem_owner"), "suggest");

    room.push(start_terminal("term_teammate", "mem_b", json!({})));
    room.push(start_terminal("term_owner", "mem_owner", json!({})));

    let refused = room.wait_for("the teammate's terminal refused", of("terminal_start_failed", "term_teammate"));
    assert_eq!(refused["reason"], "owner_only");
    let started = room.wait_for("the owner's terminal", of("terminal_started", "term_owner"));
    assert_eq!(started["access"], "suggest");
}

#[test]
fn stopping_the_bridge_tells_the_room_its_terminals_ended() {
    let room = Room::start();
    let mut bridge = Running::start(&room, None, "drive");
    room.push(start_terminal("term_1", "mem_a", json!({})));
    room.wait_for("the terminal starting", of("terminal_started", "term_1"));

    let stopped = Command::new("kill")
        .args(["-TERM", &bridge.child.id().to_string()])
        .status()
        .unwrap();

    assert!(stopped.success());
    assert!(bridge.child.wait().unwrap().success());
    let ended = room.sent().into_iter().find(of("terminal_ended", "term_1"));
    assert_eq!(ended.unwrap()["reason"], "bridge_stopped");
    assert!(!bridge.home.path().join("bridge.sock").exists());
}

#[test]
fn limits_set_on_the_machine_lower_its_live_terminals_at_once_and_keep_them_live() {
    let room = Room::start();
    let bridge = Running::start(&room, None, "open");
    room.push(start_terminal(
        "term_1",
        "mem_a",
        json!({ "access": "open" }),
    ));
    let started = room.wait_for("the terminal starting", of("terminal_started", "term_1"));
    assert_eq!(started["access"], "open");

    let out = bridge.command(&["limits", "--most-open-access", "watch", "--slots", "0"]);

    assert!(out.status.success(), "{out:?}");
    let limits = json!({ "mostOpenAccess": "watch", "slots": 0, "longestProfileMs": 3_600_000 });
    assert_eq!(
        std::str::from_utf8(&out.stdout).unwrap(),
        format!("{}\n", serde_json::to_string_pretty(&limits).unwrap())
    );
    let sent = room.sent();
    let lowered = sent
        .iter()
        .position(of("terminal_access", "term_1"))
        .unwrap();
    assert_eq!(sent[lowered]["access"], "watch");
    let changed = sent
        .iter()
        .position(|m| m["type"] == "limits_changed")
        .unwrap();
    assert!(lowered < changed);
    // Convex sends every number as a float.
    let room_limits = &sent[changed]["limits"];
    assert_eq!(room_limits["mostOpenAccess"], "watch");
    assert_eq!(room_limits["slots"].as_f64(), Some(0.0));
    assert_eq!(room_limits["longestProfileMs"].as_f64(), Some(3_600_000.0));
    assert!(!sent.iter().any(of("terminal_ended", "term_1")));
    let saved: Value =
        serde_json::from_slice(&fs::read(bridge.home.path().join("bridge.json")).unwrap()).unwrap();
    assert_eq!(saved["limits"], limits);
    assert_eq!(saved["token"], "ubt_test");
    room.push(start_terminal("term_2", "mem_a", json!({})));
    let refused = room.wait_for(
        "a terminal past the slots refused",
        of("terminal_start_failed", "term_2"),
    );
    assert_eq!(refused["reason"], "no_free_slot");
}

/// The run states the bridge reported for a terminal, in order.
fn states(room: &Room, terminal: &str) -> Vec<Value> {
    room.sent()
        .into_iter()
        .filter(|m| m["type"] == "run_state_changed" && m["source"]["terminalId"] == terminal)
        .collect()
}

fn wait_for_state(room: &Room, terminal: &str, state: &str) -> Value {
    room.wait_for(&format!("{terminal} reporting {state}"), |m| {
        m["type"] == "run_state_changed"
            && m["source"]["terminalId"] == terminal
            && m["state"] == state
    })
}

/// A tmux server on a socket of its own, ended with the test.
struct Tmux {
    socket: String,
    _dir: tempfile::TempDir,
}

impl Tmux {
    fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("tmux.sock").to_string_lossy().into_owned();
        let tmux = Self { socket, _dir: dir };
        tmux.run(&["-f", "/dev/null", "new-session", "-d", "-s", "work"]);
        tmux
    }

    fn run(&self, args: &[&str]) {
        let status = Command::new("tmux")
            .args(["-S", &self.socket])
            .args(args)
            .env_remove("TMUX")
            .status()
            .unwrap();
        assert!(status.success(), "tmux {args:?} failed");
    }
}

impl Drop for Tmux {
    fn drop(&mut self) {
        let _ = Command::new("tmux")
            .args(["-S", &self.socket, "kill-server"])
            .status();
    }
}

#[test]
fn a_tmux_terminal_reports_the_run_state_its_options_set() {
    let installed = Command::new("sh")
        .args(["-c", "command -v tmux"])
        .output()
        .is_ok_and(|out| out.status.success());
    if !installed {
        eprintln!("skipped: tmux isn't installed");
        return;
    }
    let tmux = Tmux::start();
    let room = Room::start();
    let _bridge = Running::start(&room, None, "drive");

    let command = format!("tmux -S '{}' attach -t work", tmux.socket);
    room.push(start_terminal(
        "term_1",
        "mem_a",
        json!({ "command": command }),
    ));
    let started = room.wait_for("the terminal starting", of("terminal_started", "term_1"));
    assert_eq!(started["tool"], "tmux");
    tmux.run(&[
        "set-option",
        "-t",
        "work",
        "@uplink_prompt",
        "Approve build?",
    ]);
    tmux.run(&[
        "set-option",
        "-t",
        "work",
        "@uplink_prompt_kind",
        "approval",
    ]);
    tmux.run(&["set-option", "-t", "work", "@uplink_state", "waiting"]);

    let waiting = wait_for_state(&room, "term_1", "waiting");
    assert_eq!(waiting["prompt"]["kind"], "approval");
    assert_eq!(waiting["prompt"]["text"], "Approve build?");
    assert!(waiting["prompt"]["promptId"].is_string());
    tmux.run(&["set-option", "-t", "work", "@uplink_state", "done"]);
    wait_for_state(&room, "term_1", "done");
}

/// Hermes Agent's gateway, as far as the bridge uses it: the control socket in a Hermes home that
/// answers `identify` and `session-ticket`, and the loopback WebSocket that takes the ticket and
/// answers `session.resume`. `sess_1` is the only session it knows; once a client follows it, the
/// gateway pushes `events`.
fn hermes_gateway(hermes_home: &std::path::Path, events: Vec<Value>) {
    use std::io::{BufRead, BufReader, Write};
    use tungstenite::handshake::server::{Request, Response};

    let api = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", api.local_addr().unwrap());
    fs::create_dir_all(hermes_home).unwrap();
    let control = std::os::unix::net::UnixListener::bind(hermes_home.join("gateway.sock")).unwrap();
    let served = hermes_home.to_string_lossy().into_owned();
    thread::spawn(move || {
        for stream in control.incoming().flatten() {
            let mut line = String::new();
            BufReader::new(&stream).read_line(&mut line).unwrap();
            let request: Value = serde_json::from_str(&line).unwrap();
            let result = match request["verb"].as_str() {
                Some("identify") => json!({ "state": "ready", "instance_id": "inst_1",
                    "capabilities": ["session-authority-v1"], "api_origin": origin,
                    "served_profiles": [{ "home": served, "profile_id": "default" }] }),
                _ => json!({ "ticket": "tk_1" }),
            };
            let answer =
                json!({ "protocol": 1, "id": request["id"], "ok": true, "result": result });
            writeln!(&stream, "{answer}").unwrap();
        }
    });
    thread::spawn(move || {
        for stream in api.incoming().flatten() {
            let events = events.clone();
            thread::spawn(move || {
                let mut ws =
                    tungstenite::accept_hdr(stream, |request: &Request, mut response: Response| {
                        let offered = request.headers()["Sec-WebSocket-Protocol"]
                            .to_str()
                            .unwrap();
                        assert!(offered.contains("hermes-gateway-ticket.tk_1"), "{offered}");
                        response.headers_mut().insert(
                            "Sec-WebSocket-Protocol",
                            "hermes-gateway-v1".parse().unwrap(),
                        );
                        Ok(response)
                    })
                    .unwrap();
                while let Ok(Message::Text(text)) = ws.read() {
                    let call: Value = serde_json::from_str(&text).unwrap();
                    let known = call["params"]["session_id"] == "sess_1";
                    let answer = if known {
                        json!({ "jsonrpc": "2.0", "id": call["id"], "result": { "running": false,
                            "prompts": [], "replay_epoch": "ep_1", "last_sequence": 3 } })
                    } else {
                        json!({ "jsonrpc": "2.0", "id": call["id"], "error": { "code": -32000,
                            "message": "no such session", "data": { "reason": "not_found" } } })
                    };
                    ws.send(Message::Text(answer.to_string().into())).unwrap();
                    if known {
                        for event in &events {
                            let frame =
                                json!({ "jsonrpc": "2.0", "method": "event", "params": event });
                            ws.send(Message::Text(frame.to_string().into())).unwrap();
                        }
                    }
                }
            });
        }
    });
}

#[test]
fn a_hermes_terminal_reports_the_run_state_its_gateway_session_gives() {
    // Hermes's classic interface, as far as the bridge sees it: it records the terminal's session in
    // a breadcrumb named after its tty, first a provisional id the gateway doesn't know yet.
    let tools = tempfile::tempdir().unwrap();
    let hermes = tools.path().join("hermes");
    let script = r#"#!/bin/sh
crumbs="$HOME/.hermes/terminal-sessions"
name=$(tty | sed 's#^/*##; s#/*$##; s#[^A-Za-z0-9._-]#-#g')
mkdir -p "$crumbs"
echo '{"session_id":"provisional"}' > "$crumbs/tty-$name"
sleep 2
echo '{"session_id":"sess_1"}' > "$crumbs/tty-$name"
exec sleep 30
"#;
    fs::write(&hermes, script).unwrap();
    fs::set_permissions(&hermes, fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!(
        "{}:{}",
        tools.path().display(),
        std::env::var("PATH").unwrap()
    );
    let room = Room::start();
    let bridge = Running::start_with_path(&room, None, "drive", &path);
    let event = |seq: u64, kind: &str, payload: Value| json!({ "type": kind, "session_id": "sess_1", "replay_epoch": "ep_1", "seq": seq, "payload": payload });
    hermes_gateway(
        &bridge.home.path().join(".hermes"),
        vec![
            // From before the bridge followed the session: already counted in its snapshot.
            event(3, "message.complete", json!({ "outcome": "completed" })),
            event(4, "message.start", json!({})),
            json!({ "type": "message.complete", "session_id": "sess_other", "payload": {} }),
            event(
                5,
                "approval.request",
                json!({ "description": "Run the tests", "command": "cargo test" }),
            ),
            event(6, "approval.settled", json!({})),
            event(7, "message.complete", json!({ "outcome": "failed" })),
        ],
    );

    let registered = room.wait_for("the machine registering", |m| {
        m["type"] == "register_machine"
    });
    assert!(
        registered["tools"]
            .as_array()
            .unwrap()
            .contains(&json!("hermes-agent"))
    );
    room.push(start_terminal(
        "term_1",
        "mem_a",
        json!({ "command": "hermes" }),
    ));
    let started = room.wait_for("the terminal starting", of("terminal_started", "term_1"));
    assert_eq!(started["tool"], "hermes-agent");

    wait_for_state(&room, "term_1", "failed");
    let reported: Vec<Value> = states(&room, "term_1")
        .into_iter()
        .map(|m| m["state"].clone())
        .collect();
    assert_eq!(
        reported,
        ["unknown", "working", "waiting", "working", "failed"]
    );
    let waiting = wait_for_state(&room, "term_1", "waiting");
    assert_eq!(waiting["prompt"]["kind"], "question");
    assert_eq!(
        waiting["prompt"]["text"],
        "Run the tests: cargo test. Answer it in the terminal."
    );
}

#[test]
fn a_herdr_terminal_reports_the_run_state_herdr_keeps() {
    // herdr's CLI, as far as the bridge uses it: `hc events` prints the terminal's status changes
    // and its exit, and `hc attach` holds the terminal.
    let tools = tempfile::tempdir().unwrap();
    let hc = tools.path().join("hc");
    let event = |params: Value| {
        json!({ "jsonrpc": "2.0", "method": "event", "params": params }).to_string()
    };
    let script = format!(
        "#!/bin/sh\nif [ \"$1\" = events ]; then\n  echo '{}'\n  echo '{}'\n  echo '{}'\nfi\nexec sleep 10\n",
        event(
            json!({ "terminal": "t7", "type": "status", "data": { "status": { "state": "working" } } })
        ),
        event(json!({ "terminal": "t7", "type": "status",
            "data": { "status": { "state": "blocked", "kind": "permission", "msg": "Approve build?" } } })),
        event(json!({ "terminal": "t7", "type": "finished", "data": { "exit_code": 0 } })),
    );
    fs::write(&hc, script).unwrap();
    fs::set_permissions(&hc, fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!(
        "{}:{}",
        tools.path().display(),
        std::env::var("PATH").unwrap()
    );
    let room = Room::start();
    let _bridge = Running::start_with_path(&room, None, "drive", &path);

    let registered = room.wait_for("the machine registering", |m| {
        m["type"] == "register_machine"
    });
    assert!(
        registered["tools"]
            .as_array()
            .unwrap()
            .contains(&json!("herdr"))
    );
    room.push(start_terminal(
        "term_1",
        "mem_a",
        json!({ "command": "hc attach t7" }),
    ));
    let started = room.wait_for("the terminal starting", of("terminal_started", "term_1"));
    assert_eq!(started["tool"], "herdr");

    wait_for_state(&room, "term_1", "done");
    let reported: Vec<Value> = states(&room, "term_1")
        .into_iter()
        .map(|m| m["state"].clone())
        .collect();
    assert_eq!(reported, ["unknown", "working", "waiting", "done"]);
    let waiting = wait_for_state(&room, "term_1", "waiting");
    assert_eq!(waiting["prompt"]["kind"], "approval");
    assert_eq!(waiting["prompt"]["text"], "Approve build?");
    assert!(waiting["prompt"]["promptId"].is_string());
}
