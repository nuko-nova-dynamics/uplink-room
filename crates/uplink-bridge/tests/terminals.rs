//! `uplink-bridge run` against a fixture room: terminals the room starts and the ones shared from
//! this machine, what reaches the room from them, what the room's members can do to them, the
//! machine's own limits on them, and the run states tmux and herdr report for them and that Claude Code
//! and Codex report through the bridge's hooks.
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

/// Rex's CLI, as far as the bridge uses it, in a folder of its own: one session, "Work", with a
/// window "Build" holding the tab `b_tab1` and one other terminal; a status stream that says the
/// tab's program is blocked; and `new` answering with the tab `b_run`. It notes every call in
/// `calls`, the words of the tab it opens in `opened`, and the sizes it is asked for in `resized`.
fn rex_stand_in() -> (tempfile::TempDir, String) {
    let tools = tempfile::tempdir().unwrap();
    let windows = json!({ "windows": [{ "window_id": "w_1", "label": "Build", "layers": [{ "blocks": [
        { "block_id": "b_tab1", "label": "server", "creator_name": "com.superlogical.terminal" },
        { "block_id": "b_other", "label": "logs", "creator_name": "com.superlogical.terminal" },
        { "block_id": "b_notes", "creator_name": "com.superlogical.notes" },
    ] }] }] });
    let blocked = json!({ "type": "session_event", "payload": { "session_id": "s_1", "event": {
        "type": "block_event", "payload": { "block_id": "b_tab1", "creator_name": "com.superlogical.terminal",
        "name": "program_status_changed", "payload": { "record": { "state": "blocked", "msg": "Deploy now?" } } } } } });
    let script = format!(
        r#"#!/bin/sh
dir=$(dirname "$0")
echo "$*" >> "$dir/calls"
[ "$1" = --autostart=false ] || exit 9
shift
case "$1 $2" in
  "ls --json") echo '{{"sessions":[{{"session_id":"s_1","label":"Work"}}]}}' ;;
  "window ls") echo '{windows}' ;;
  "events -s") echo '{{"type":"client_connected"}}'; sleep 1; echo '{blocked}'; exec sleep 30 ;;
  "block call") case "$*" in
      *program_status*) echo '{{"records":[{{"state":"working"}}]}}' ;;
      *resize*) echo "$8" >> "$dir/resized" ;;
    esac ;;
  "new Uplink Room") printf '%s\n' "$@" > "$dir/opened"; echo '{{"block_ids":["b_run"]}}' ;;
  *) exit 1 ;;
esac
"#
    );
    let rex = tools.path().join("rex");
    fs::write(&rex, script).unwrap();
    fs::set_permissions(&rex, fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!(
        "{}:{}",
        tools.path().display(),
        std::env::var("PATH").unwrap()
    );
    (tools, path)
}

/// A shell command that runs `rex-host` as Rex runs a tab's program: in the tab's own terminal,
/// told its session and tab.
fn in_rex_tab(session: &str, tab: &str, words: &[String]) -> String {
    let quoted: Vec<String> = words.iter().map(|word| format!("'{word}'")).collect();
    format!(
        "env REX_SESSION={session} REX_BLOCK={tab} {}",
        quoted.join(" ")
    )
}

fn rex_found(room: &Room, what: &str, matches: impl Fn(&Value) -> bool) -> Value {
    room.wait_for(what, |m| m["type"] == "rex_found" && matches(m))
}

fn wait_for_file(path: &std::path::Path) -> String {
    let started = Instant::now();
    loop {
        if let Ok(text) = fs::read_to_string(path) {
            return text;
        }
        assert!(
            started.elapsed() < WAIT,
            "{} never appeared",
            path.display()
        );
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_rex_tab_is_found_shared_and_let_go_while_its_program_keeps_running() {
    let (tools, path) = rex_stand_in();
    let room = Room::start();
    let bridge = Running::start_with_path(&room, None, "drive", &path);
    let registered = room.wait_for("the machine registering", |m| {
        m["type"] == "register_machine"
    });
    assert!(
        registered["tools"]
            .as_array()
            .unwrap()
            .contains(&json!("rex-tabs"))
    );
    room.push(json!({ "v": 1, "type": "room_features", "features": ["rex"] }));

    // The person's tab: its program is a shell, run through rex-host inside the tab.
    let host = [
        BRIDGE.to_owned(),
        "rex-host".into(),
        "--".into(),
        "sh".into(),
    ];
    room.push(start_terminal(
        "term_tab",
        "mem_a",
        json!({ "command": in_rex_tab("s_1", "b_tab1", &host) }),
    ));
    let found = rex_found(&room, "the tab with its labels", |m| {
        m["tabs"][0]["title"] == "Build · server"
    });
    assert_eq!(found["running"], true);
    assert_eq!(found["otherTabs"].as_f64(), Some(1.0));
    let tab = &found["tabs"][0];
    assert_eq!(
        (&tab["tabRef"], &tab["sessionRef"], &tab["session"]),
        (&json!("b_tab1"), &json!("s_1"), &json!("Work"))
    );
    let listed = bridge.command(&["rex-tabs"]);
    assert!(
        String::from_utf8_lossy(&listed.stdout).contains("b_tab1  Work / Build · server  'sh'"),
        "{listed:?}"
    );

    room.push(
        json!({ "v": 1, "type": "share_rex_tab", "terminalId": "term_rex", "tabRef": "b_tab1",
        "access": "drive", "sharedBy": { "memberId": "mem_a", "name": "A" } }),
    );
    let started = room.wait_for("the tab shared", of("terminal_started", "term_rex"));
    assert_eq!(started["tool"], "rex");
    assert_eq!(started["localRef"], "b_tab1");
    assert_eq!(
        started["rex"],
        json!({ "sessionRef": "s_1", "tabRef": "b_tab1" })
    );
    let size = room.wait_for("the tab's size", of("terminal_size", "term_rex"));
    assert_eq!((size["cols"].as_f64(), size["rows"].as_f64()), (Some(120.0), Some(30.0)));
    rex_found(&room, "the tab as shared", |m| {
        m["tabs"][0]["terminalRef"] == "term_rex"
    });

    // The room screen's own answer to a query is dropped: Rex answers it in the tab. Had it
    // reached the shell, the next line would not run.
    room.push(json!({ "v": 1, "type": "input", "terminalId": "term_rex", "from": { "memberId": "mem_a", "name": "A" },
        "data": "\u{1b}[?1;2c", "reply": true }));
    room.push(input("term_rex", "mem_a", "echo shared-$((40+2))\r"));
    room.wait_for_output("term_rex", "shared-42");

    wait_for_state(&room, "term_rex", "waiting");
    let reported: Vec<Value> = states(&room, "term_rex")
        .into_iter()
        .map(|m| m["state"].clone())
        .collect();
    assert_eq!(reported[..3], ["unknown", "working", "waiting"]);
    let waiting = wait_for_state(&room, "term_rex", "waiting");
    assert_eq!(
        waiting["prompt"],
        json!({ "kind": "question", "text": "Deploy now? Answer it in the terminal." })
    );

    room.push(
        json!({ "v": 1, "type": "resize_terminal", "terminalId": "term_rex",
        "from": { "memberId": "mem_a", "name": "A" }, "cols": 100, "rows": 40 }),
    );
    let resized = wait_for_file(&tools.path().join("resized"));
    assert_eq!(
        serde_json::from_str::<Value>(resized.trim()).unwrap(),
        json!({ "columns": 100, "rows": 40 })
    );

    // Unsharing lets the tab go; its program keeps running in Rex.
    let unshared = bridge.command(&["unshare-rex", "b_tab1"]);
    assert!(unshared.status.success(), "{unshared:?}");
    let ended = room.wait_for("the share ending", of("terminal_ended", "term_rex"));
    assert_eq!(ended["reason"], "stopped");
    room.push(input("term_tab", "mem_a", "echo still-$((2+3))\r"));
    room.wait_for_output("term_tab", "still-5");

    // Shared again from the machine, by the end of its id, then its program exits.
    let shared = bridge.command(&["share-rex", "tab1"]);
    assert_eq!(
        String::from_utf8_lossy(&shared.stdout),
        "Sharing Rex tab b_tab1\n",
        "{shared:?}"
    );
    let again = room.wait_for("the tab shared from the machine", |m| {
        m["type"] == "terminal_started" && m["localRef"] == "b_tab1" && m["terminalId"].is_null()
    });
    assert_eq!(again["tool"], "rex");
    assert!(String::from_utf8_lossy(&bridge.command(&["rex-tabs"]).stdout).contains("(shared)"));
    room.push(input("term_tab", "mem_a", "exit 4\r"));
    let exited = room.wait_for("the tab's program exiting", of("terminal_ended", "b_tab1"));
    assert_eq!((&exited["reason"], exited["exitCode"].as_f64()), (&json!("exited"), Some(4.0)));
    rex_found(&room, "no tabs left", |m| m["tabs"] == json!([]));
}

#[test]
fn a_run_the_room_starts_in_rex_opens_a_tab_and_ends_with_its_program() {
    let (tools, path) = rex_stand_in();
    let room = Room::start();
    let bridge = Running::start_with_path(&room, None, "drive", &path);
    room.push(json!({ "v": 1, "type": "room_features", "features": ["rex"] }));

    room.push(start_terminal(
        "term_run",
        "mem_a",
        json!({ "inRex": true, "title": "Deploy",
        "command": "echo in-rex; exit 3" }),
    ));
    let opened = wait_for_file(&tools.path().join("opened"));
    let words: Vec<String> = opened.lines().map(str::to_owned).collect();
    let dashes = words.iter().position(|word| word == "--").unwrap();
    assert_eq!(words[..4], ["new", "Uplink Room", "--window", "Deploy"]);
    let socket = bridge.home.path().join("bridge.sock");
    assert_eq!(
        words[dashes + 1..dashes + 7],
        [
            BRIDGE,
            "rex-host",
            "--socket",
            socket.to_str().unwrap(),
            "--terminal",
            "term_run"
        ]
    );

    // Rex runs the tab's program in a terminal of its own.
    room.push(start_terminal(
        "term_tab",
        "mem_a",
        json!({ "command": in_rex_tab("s_9", "b_run", &words[dashes + 1..]) }),
    ));
    let started = room.wait_for("the run's tab shared", of("terminal_started", "term_run"));
    assert_eq!(
        (&started["tool"], &started["localRef"]),
        (&json!("rex"), &json!("term_run"))
    );
    room.wait_for_output("term_run", "in-rex");
    let ended = room.wait_for("the run ending", of("terminal_ended", "term_run"));
    assert_eq!((&ended["reason"], ended["exitCode"].as_f64()), (&json!("exited"), Some(3.0)));
}

#[test]
fn rex_open_opens_a_shareable_tab_in_the_uplink_room_session() {
    let (tools, path) = rex_stand_in();
    let home = tempfile::tempdir().unwrap();
    let out = Command::new(BRIDGE)
        .args(["rex-open", "--title", "Server", "--", "npm", "run", "dev"])
        .env("UPLINK_BRIDGE_HOME", home.path())
        .env("PATH", &path)
        .env_remove("REX_SESSION")
        .current_dir(home.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "Opened Rex tab b_run. Share it in Uplink Room (Settings, Machines) or with uplink-bridge share-rex b_run.\n"
    );
    let opened = fs::read_to_string(tools.path().join("opened")).unwrap();
    let words: Vec<&str> = opened.lines().collect();
    assert_eq!(words[..4], ["new", "Uplink Room", "--window", "Server"]);
    assert!(
        words.ends_with(&["--command", "'npm' 'run' 'dev'"]),
        "{words:?}"
    );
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

/// Writes an executable script into `dir`.
fn stand_in(dir: &std::path::Path, name: &str, script: &str) {
    let file = dir.join(name);
    fs::write(&file, script).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
}

fn with_path(dir: &std::path::Path) -> String {
    format!("{}:{}", dir.display(), std::env::var("PATH").unwrap())
}

/// Waits for a file a stand-in writes, and reads it.
fn read_when_written(file: &std::path::Path) -> String {
    let started = Instant::now();
    loop {
        if let Ok(text) = fs::read_to_string(file) {
            return text;
        }
        assert!(started.elapsed() < WAIT, "{} was never written", file.display());
        thread::sleep(Duration::from_millis(20));
    }
}

/// The variables a hook acts as its terminal with, from what `env` printed in the terminal.
fn terminal_env(printed: &str) -> Vec<(String, String)> {
    printed
        .lines()
        .filter_map(|line| line.split_once('='))
        .filter(|(name, _)| name.starts_with("UPLINK_"))
        .map(|(name, value)| (name.into(), value.into()))
        .collect()
}

/// Runs a hook as Claude Code or Codex would: the event's JSON on stdin, the answer on stdout.
fn run_hook(mut command: Command, env: &[(String, String)], payload: Value) -> String {
    let mut hook = command
        .envs(env.iter().map(|(name, value)| (name, value)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Write;
    hook.stdin
        .take()
        .unwrap()
        .write_all(payload.to_string().as_bytes())
        .unwrap();
    let out = hook.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

fn reported(room: &Room, terminal: &str) -> Vec<Value> {
    states(room, terminal)
        .into_iter()
        .map(|m| m["state"].clone())
        .collect()
}

#[test]
fn a_claude_code_terminal_reports_its_run_through_the_bridges_hooks() {
    // Claude Code as far as the bridge uses it: it takes `--settings FILE` and runs the hooks
    // there, as the test does below with what it printed.
    let tools = tempfile::tempdir().unwrap();
    let printed = tools.path().join("printed");
    fs::create_dir(&printed).unwrap();
    stand_in(
        tools.path(),
        "claude",
        &format!(
            "#!/bin/sh\nenv > '{0}/env'\nprintf '%s\\n' \"$@\" > '{0}/args.tmp'\nmv '{0}/args.tmp' '{0}/args'\nexec sleep 30\n",
            printed.display()
        ),
    );
    let room = Room::start();
    let _bridge = Running::start_with_path(&room, None, "drive", &with_path(tools.path()));
    let registered = room.wait_for("the machine registering", |m| m["type"] == "register_machine");
    assert!(registered["tools"].as_array().unwrap().contains(&json!("claude")));

    room.push(start_terminal("term_claude", "mem_a", json!({ "command": "claude --model opus" })));
    let started = room.wait_for("the terminal starting", of("terminal_started", "term_claude"));
    assert_eq!(started["tool"], "claude");
    assert_eq!(started["title"], "claude --model opus");

    let args = read_when_written(&printed.join("args"));
    let args: Vec<&str> = args.lines().collect();
    assert_eq!(args[0], "--settings");
    assert_eq!(args[2..], ["--model", "opus"]);
    let settings: Value = serde_json::from_str(&fs::read_to_string(args[1]).unwrap()).unwrap();
    let env = terminal_env(&fs::read_to_string(printed.join("env")).unwrap());
    let hook = |event: &str, env: &[(String, String)]| {
        let hook = &settings["hooks"][event][0]["hooks"][0];
        let mut command = Command::new(hook["command"].as_str().unwrap());
        command.args(hook["args"].as_array().unwrap().iter().map(|a| a.as_str().unwrap()));
        run_hook(command, env, json!({ "hook_event_name": event }))
    };

    // Only the terminal's own processes have its secret.
    let stranger: Vec<(String, String)> = env
        .iter()
        .map(|(name, value)| match name.as_str() {
            "UPLINK_TERMINAL_SECRET" => (name.clone(), "not-the-secret".into()),
            _ => (name.clone(), value.clone()),
        })
        .collect();
    assert_eq!(hook("UserPromptSubmit", &stranger), "{}\n");
    assert_eq!(reported(&room, "term_claude"), ["unknown"]);

    assert_eq!(hook("UserPromptSubmit", &env), "{}\n");
    assert_eq!(hook("PostToolUse", &env), "{}\n");
    assert_eq!(hook("Stop", &env), "{}\n");
    assert_eq!(hook("StopFailure", &env), "{}\n");
    assert_eq!(
        reported(&room, "term_claude"),
        ["unknown", "working", "working", "done", "failed"]
    );
}

#[derive(Default)]
struct AppServerState {
    /// Threads a connection followed (`thread/resume`).
    resumed: Vec<String>,
    /// A thread whose turn fails now, told to the connection that follows it.
    fail: Option<String>,
}

/// A Codex session as far as the bridge uses it: `codex app-server` (served by the test on the
/// socket the wrapper names) and the terminal UI on it. Its first server hashes hooks differently
/// from the bridge, as a newer Codex might, so the wrapper has to start it again.
struct CodexSession {
    room: Room,
    _bridge: Running,
    _tools: tempfile::TempDir,
    terminal: &'static str,
    server: Arc<Mutex<AppServerState>>,
    /// Each hooked event's command, as the server was given it.
    hooks: Vec<(String, String)>,
    env: Vec<(String, String)>,
}

impl CodexSession {
    fn start(terminal: &'static str) -> Self {
        let tools = tempfile::tempdir().unwrap();
        let printed = tools.path().join("printed");
        fs::create_dir(&printed).unwrap();
        stand_in(
            tools.path(),
            "codex",
            &format!(
                "#!/bin/sh\nif [ \"$1\" = app-server ]; then\n  env > '{0}/server.env'\n  printf '%s\\n' \"$@\" > '{0}/server.tmp'\n  mv '{0}/server.tmp' '{0}/server.args'\n  exec sleep 30\nfi\nprintf '%s\\n' \"$@\" > '{0}/tui.args'\nexec sleep 30\n",
                printed.display()
            ),
        );
        let room = Room::start();
        let bridge = Running::start_with_path(&room, None, "drive", &with_path(tools.path()));
        room.push(start_terminal(terminal, "mem_a", json!({ "command": "codex" })));
        let started = room.wait_for("the terminal starting", of("terminal_started", terminal));
        assert_eq!(started["tool"], "codex");

        let server = Arc::new(Mutex::new(AppServerState::default()));
        let first = Self::serve(&printed, false, &server);
        assert!(!first.iter().any(|arg| arg.contains("from-codex")));
        let args = Self::serve(&printed, true, &server);
        let socket = &args[args.iter().position(|arg| arg == "--listen").unwrap() + 1];
        let tui = read_when_written(&printed.join("tui.args"));
        assert_eq!(tui.lines().collect::<Vec<_>>(), ["--remote", socket.as_str()]);

        let hooks = args
            .iter()
            .filter_map(|arg| {
                let (event, rest) = arg.strip_prefix("hooks.")?.split_once('=')?;
                let quoted = rest.split_once("command=\"")?.1.split_once("\",timeout=")?.0;
                Some((event.into(), quoted.replace("\\\"", "\"").replace("\\\\", "\\")))
            })
            .collect();
        let env = terminal_env(&fs::read_to_string(printed.join("server.env")).unwrap());
        Self { room, _bridge: bridge, _tools: tools, terminal, server, hooks, env }
    }

    /// Serves one start of the app server and gives its arguments. An untrusting server says
    /// it would trust the bridge's hooks by its own hash; a trusting one trusts them only by it.
    fn serve(printed: &std::path::Path, trusting: bool, state: &Arc<Mutex<AppServerState>>) -> Vec<String> {
        let file = printed.join("server.args");
        let args: Vec<String> = read_when_written(&file).lines().map(Into::into).collect();
        fs::remove_file(&file).unwrap();
        let at = args.iter().position(|arg| arg == "--listen").unwrap() + 1;
        let socket = args[at].strip_prefix("unix://").unwrap();
        let listener = std::os::unix::net::UnixListener::bind(socket).unwrap();
        let trusted = trusting
            && args.iter().any(|arg| arg.starts_with("hooks.state=") && arg.contains("\"sha256:from-codex\""));
        let state = Arc::clone(state);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let state = Arc::clone(&state);
                thread::spawn(move || {
                    if let Ok(ws) = tungstenite::accept(stream) {
                        Self::answer(ws, trusted, &state);
                    }
                });
            }
        });
        args
    }

    fn answer(
        mut ws: tungstenite::WebSocket<std::os::unix::net::UnixStream>,
        trusted: bool,
        state: &Mutex<AppServerState>,
    ) {
        ws.get_ref().set_read_timeout(Some(Duration::from_millis(20))).unwrap();
        let mut following = None;
        loop {
            match ws.read() {
                Ok(Message::Text(text)) => {
                    let call: Value = serde_json::from_str(&text).unwrap();
                    let result = match call["method"].as_str().unwrap() {
                        "initialize" => json!({ "userAgent": "codex-stand-in/1" }),
                        "hooks/list" => {
                            let hooks: Vec<Value> = ["session_start", "user_prompt_submit", "pre_tool_use",
                                "post_tool_use", "permission_request", "stop", "interrupt"]
                                .iter()
                                .map(|event| json!({ "key": format!("/<session-flags>/config.toml:{event}:0:0"),
                                    "currentHash": "sha256:from-codex", "enabled": true,
                                    "trustStatus": if trusted { "trusted" } else { "untrusted" } }))
                                .collect();
                            json!({ "data": [{ "hooks": hooks }] })
                        }
                        "thread/resume" => {
                            let thread = call["params"]["threadId"].as_str().unwrap().to_owned();
                            state.lock().unwrap().resumed.push(thread.clone());
                            following = Some(thread);
                            json!({})
                        }
                        _ => continue,
                    };
                    let answer = json!({ "id": call["id"], "result": result });
                    ws.send(Message::Text(answer.to_string().into())).unwrap();
                }
                Ok(_) => {}
                Err(tungstenite::Error::Io(e))
                    if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(_) => return,
            }
            let mut state = state.lock().unwrap();
            if following.is_some() && state.fail == following {
                state.fail = None;
                let failed = json!({ "method": "turn/completed",
                    "params": { "threadId": following, "turn": { "status": "failed" } } });
                ws.send(Message::Text(failed.to_string().into())).unwrap();
            }
        }
    }

    fn hook(&self, event: &str, payload: Value) -> String {
        let command = &self.hooks.iter().find(|(named, _)| named == event).unwrap().1;
        let mut shell = Command::new("/bin/sh");
        shell.args(["-c", command]);
        run_hook(shell, &self.env, payload)
    }
}

#[test]
fn a_codex_terminal_reports_its_run_through_its_own_app_server() {
    let codex = CodexSession::start("term_codex_states");
    let room = &codex.room;

    assert_eq!(codex.hook("UserPromptSubmit", json!({ "session_id": "thr_1" })), "{}\n");
    wait_for_state(room, codex.terminal, "working");
    // Codex fires no hook when a turn fails: the bridge hears it from the thread it follows.
    let started = Instant::now();
    while !codex.server.lock().unwrap().resumed.contains(&"thr_1".to_owned()) {
        assert!(started.elapsed() < WAIT, "the bridge never followed the session's thread");
        thread::sleep(Duration::from_millis(20));
    }
    codex.server.lock().unwrap().fail = Some("thr_1".into());
    wait_for_state(room, codex.terminal, "failed");
    assert_eq!(codex.hook("Stop", json!({ "session_id": "thr_1" })), "{}\n");

    assert_eq!(reported(room, codex.terminal), ["unknown", "working", "failed", "done"]);
}

#[test]
fn a_codex_approval_waits_for_the_drivers_answer_in_the_room() {
    let codex = Arc::new(CodexSession::start("term_codex_approval"));
    let room = &codex.room;

    let asking = Arc::clone(&codex);
    let decision = thread::spawn(move || {
        asking.hook("PermissionRequest", json!({ "session_id": "thr_1", "tool_name": "Bash",
            "tool_input": { "command": "rm -rf build", "description": "Remove the build folder" } }))
    });
    let waiting = wait_for_state(room, codex.terminal, "waiting");
    let prompt = &waiting["prompt"];
    assert_eq!(prompt["kind"], "approval");
    assert_eq!(prompt["text"], "Remove the build folder");
    assert_eq!(prompt["action"], "rm -rf build");
    let answer = |from: &str| json!({ "v": 1, "type": "answer_prompt",
        "source": { "kind": "terminal", "terminalId": codex.terminal },
        "from": { "memberId": from, "name": from }, "promptId": prompt["promptId"], "answer": "allow" });

    room.push(answer("mem_b"));
    let rejected = room.wait_for("the teammate's answer refused", of("input_rejected", codex.terminal));
    assert_eq!(rejected["reason"], "not_driver");
    room.push(answer("mem_a"));

    let decision: Value = serde_json::from_str(&decision.join().unwrap()).unwrap();
    assert_eq!(decision, json!({ "hookSpecificOutput": { "hookEventName": "PermissionRequest",
        "decision": { "behavior": "allow" } } }));
    wait_for_state(room, codex.terminal, "working");
}
