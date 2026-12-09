//! `uplink join` and what a joined run does, against a fixture room on this computer.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::{Value, json};

type Replies = HashMap<String, VecDeque<(u16, Value)>>;

/// A room that answers the joined-run functions, serves uploads and files, and records every
/// call: (function, key, args), or ("POST /upload", "", body) for an upload.
struct Room {
    url: String,
    calls: Arc<Mutex<Vec<(String, String, Value)>>>,
    replies: Arc<Mutex<Replies>>,
}

fn answer(function: &str, args: &Value) -> (u16, Value) {
    let ok = |result: Value| (200, json!({ "ok": true, "result": result }));
    match function {
        "people.me" => ok(json!({ "name": "Ada", "teams": [
            { "teamId": "t1", "name": "Crew", "role": "admin" },
            { "teamId": "t2", "name": "Ops", "role": "member" } ] })),
        "joined.start" if args["teamId"] == "t1" => ok(json!({
            "token": "urt_run", "runId": "r1", "label": "Ada's agent", "teamId": "t1", "team": "Crew",
            "open": args["open"] == true, "heartbeatMs": 30000 })),
        "joined.start" => {
            ok(json!({ "token": "urt_run", "label": "Ada's agent", "heartbeatMs": 30000 }))
        }
        "joined.say" => ok(json!({ "messageId": "m9", "label": "Ada's agent",
            "place": args["in"].as_str().unwrap_or("#general") })),
        "joined.attachUrl" | "messages.attachUrl" => {
            ok(json!({ "uploadUrl": "UPLOAD", "uploadId": "u1" }))
        }
        "joined.take" => ok(json!({ "claimId": "c0", "messages": [], "waiting": 0 })),
        "joined.setOpen" => ok(json!({ "runId": "r1", "open": args["open"] })),
        "joined.pairCode" => ok(json!({ "code": "KIWI-42", "pairId": "p1", "expiresAt": 1 })),
        "joined.pairJoin" => ok(json!({ "pairId": "p1", "label": "Ada's agent",
            "people": [{ "id": "a", "name": "Ada", "you": true }, { "id": "l", "name": "Lin" }],
            "runs": [{ "id": "r2", "label": "Lin's agent" }], "agents": [] })),
        "pairs.list" => ok(json!([
            { "pairId": "p0", "endedAt": 5, "people": [] },
            { "pairId": "p1", "people": [{ "id": "a", "name": "Ada", "you": true }, { "id": "l", "name": "Lin" }] } ])),
        "joined.download" => ok(json!({ "messageId": "m1", "files": [
            { "name": "../why?.txt", "kind": "file", "size": 5, "url": "/files/1" },
            { "name": "notes.txt", "kind": "file", "size": 5, "url": "/files/2" } ] })),
        "joined.leave" | "joined.ack" | "joined.release" | "joined.heartbeat" | "pairs.end" => {
            ok(Value::Null)
        }
        _ => (
            404,
            json!({ "error": { "code": "not_found", "message": format!("No function {function}.") } }),
        ),
    }
}

impl Room {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let room = Self {
            url,
            calls: Arc::default(),
            replies: Arc::default(),
        };
        let (calls, replies) = (Arc::clone(&room.calls), Arc::clone(&room.replies));
        thread::spawn(move || {
            // Each connection on its own thread, so a joined run's keeper, which `join` starts in
            // the background and which talks to the room too, never holds up a test's call.
            for stream in listener.incoming().flatten() {
                let (calls, replies) = (Arc::clone(&calls), Arc::clone(&replies));
                thread::spawn(move || serve(stream, &calls, &replies));
            }
        });
        room
    }

    /// The next call of `function` gets this answer instead of the usual one.
    fn reply_once(&self, function: &str, status: u16, body: Value) {
        let mut replies = self.replies.lock().unwrap();
        let queue = replies.entry(function.into()).or_default();
        queue.push_back((status, body));
    }

    fn calls(&self) -> Vec<(String, String, Value)> {
        self.calls.lock().unwrap().clone()
    }

    fn calls_of(&self, function: &str) -> Vec<(String, Value)> {
        let calls = self.calls().into_iter().filter(|(f, _, _)| f == function);
        calls.map(|(_, key, args)| (key, args)).collect()
    }
}

fn serve(
    mut stream: TcpStream,
    calls: &Mutex<Vec<(String, String, Value)>>,
    replies: &Mutex<Replies>,
) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let path = line.split_whitespace().nth(1).unwrap_or("").to_owned();
    let (mut length, mut key) = (0, String::new());
    loop {
        let mut header = String::new();
        reader.read_line(&mut header).unwrap();
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        let (name, value) = header.split_once(':').unwrap();
        match name.to_ascii_lowercase().as_str() {
            "content-length" => length = value.trim().parse().unwrap(),
            "authorization" => key = value.trim().trim_start_matches("Bearer ").to_owned(),
            _ => {}
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    let origin = format!("http://{}", stream.local_addr().unwrap());
    let (status, reply) = match path.as_str() {
        "/api/v1/functions" => (200, json!({ "version": "1", "functions": [] }).to_string()),
        "/upload" => {
            let sent = String::from_utf8_lossy(&body).into_owned();
            calls
                .lock()
                .unwrap()
                .push(("POST /upload".into(), key, json!(sent)));
            (200, json!({ "storageId": "s1" }).to_string())
        }
        "/files/1" => (200, "hello".into()),
        "/files/2" => (200, "notes".into()),
        // Anything but a Room API call (the keeper's live connection) isn't served here.
        _ if serde_json::from_slice::<Value>(&body).is_err() => (404, "{}".into()),
        _ => {
            let request: Value = serde_json::from_slice(&body).unwrap();
            let function = request["fn"].as_str().unwrap().to_owned();
            let args = request["args"].clone();
            calls
                .lock()
                .unwrap()
                .push((function.clone(), key, args.clone()));
            let scripted = replies
                .lock()
                .unwrap()
                .get_mut(&function)
                .and_then(VecDeque::pop_front);
            let (status, reply) = scripted.unwrap_or_else(|| answer(&function, &args));
            let reply = reply
                .to_string()
                .replace("UPLOAD", &format!("{origin}/upload"));
            (status, reply)
        }
    };
    let head = format!(
        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        reply.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(reply.as_bytes());
}

/// A private home signed in as a person (`uplink login`), with the room's address.
fn signed_in(room: &Room) -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let config = json!({ "url": room.url, "signIn": "urs_person" });
    std::fs::write(home.path().join("cli.json"), config.to_string()).unwrap();
    home
}

/// `uplink` with a private home and the room's address, outside any agent session.
fn command(home: &Path, room: &Room) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_uplink"));
    outside_sessions(&mut command, home, room);
    command
}

fn outside_sessions(command: &mut Command, home: &Path, room: &Room) {
    for name in [
        "UPLINK_AGENT_KEY",
        "CLAUDE_CODE_SESSION_ID",
        "CODEX_THREAD_ID",
        "CLAUDE_PROJECT_DIR",
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
    ] {
        command.env_remove(name);
    }
    command
        .env("HOME", home)
        .env("UPLINK_HOME", home)
        .env("UPLINK_URL", &room.url)
        .env("NO_PROXY", "*");
}

fn run(mut command: Command, args: &[&str], stdin: &str) -> Output {
    let mut child = command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn uplink(home: &Path, room: &Room, args: &[&str]) -> Output {
    run(command(home, room), args, "")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Joins this test's process as an agent the tool doesn't know, which hears with `uplink inbox`.
/// The commands after it find the run by that process, a parent of each.
fn join(home: &Path, room: &Room) {
    let output = uplink(
        home,
        room,
        &[
            "join",
            "--team",
            "crew",
            "--harness",
            "test-agent",
            "--session",
            "s1",
        ],
    );
    assert!(output.status.success(), "{}", text(&output.stderr));
}

#[test]
fn join_starts_a_run_with_the_person_s_sign_in_and_says_how_it_hears() {
    let room = Room::start();
    let home = signed_in(&room);
    let args = [
        "join",
        "--team",
        "crew",
        "--harness",
        "Test-Agent",
        "--session",
        "s1",
        "--title",
        "Fixing login",
        "--json",
    ];
    let output = uplink(home.path(), &room, &args);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let joined: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        joined,
        json!({ "runId": "r1", "label": "Ada's agent", "teamId": "t1", "open": false, "hearing": "none", "via": "inbox" })
    );
    assert_eq!(
        room.calls_of("joined.start"),
        [(
            "urs_person".to_owned(),
            json!({ "harness": "test-agent", "sessionRef": "s1", "hearing": "none", "teamId": "t1", "title": "Fixing login" })
        )]
    );
    // The run token is kept for the session's later commands, and only there.
    let saved: Value = serde_json::from_slice(
        &std::fs::read(home.path().join("joined/test-agent-s1.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(saved["token"], "urt_run");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let file = std::fs::metadata(home.path().join("joined/test-agent-s1.json")).unwrap();
        assert_eq!(file.permissions().mode() & 0o777, 0o600);
    }

    let output = uplink(
        home.path(),
        &room,
        &[
            "join",
            "--team",
            "crew",
            "--harness",
            "test-agent",
            "--session",
            "s1",
        ],
    );
    let said = text(&output.stdout);
    assert!(
        said.starts_with("This session joined Crew as Ada's agent (run r1). It is closed:"),
        "{said}"
    );
    assert!(said.contains("`uplink inbox` lists the new ones"), "{said}");
}

#[test]
fn join_explains_what_it_needs() {
    let room = Room::start();
    let home = tempfile::tempdir().unwrap();
    let mut agent = command(home.path(), &room);
    agent.env("UPLINK_AGENT_KEY", "urk_agent");
    let output = run(agent, &["join", "--harness", "x", "--session", "s"], "");
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        text(&output.stderr),
        "not_signed_in: uplink join acts as you: sign in with `uplink login --url <site url>` first (an agent key can't join).\n"
    );

    let home = signed_in(&room);
    let output = uplink(home.path(), &room, &["join", "--session", "s"]);
    assert!(
        text(&output.stderr).starts_with("usage: Can't tell which agent this is"),
        "{}",
        text(&output.stderr)
    );
    let output = uplink(
        home.path(),
        &room,
        &["join", "--team", "Nope", "--harness", "x", "--session", "s"],
    );
    assert_eq!(
        text(&output.stderr),
        "usage: None of your teams match \"Nope\". Yours: Crew (t1), Ops (t2). Pass the teamId.\n"
    );
    assert!(room.calls_of("joined.start").is_empty());
}

#[test]
fn say_and_reply_post_as_the_run_with_their_files() {
    let room = Room::start();
    let home = signed_in(&room);
    join(home.path(), &room);

    let output = uplink(
        home.path(),
        &room,
        &["say", "--in", "#general", "hello", "everyone"],
    );
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_eq!(
        text(&output.stdout),
        "Posted in #general as Ada's agent (message m9).\n"
    );

    let file = home.path().join("shot.png");
    std::fs::write(&file, "PNG").unwrap();
    let mut reply = command(home.path(), &room);
    reply.current_dir(home.path());
    let output = run(
        reply,
        &["reply", "m1", "--stdin", "--file", "shot.png"],
        "Done.\n",
    );
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_eq!(
        text(&output.stdout),
        "Replied in #general as Ada's agent (message m9).\n"
    );
    let says = room.calls_of("joined.say");
    assert_eq!(
        says[0],
        (
            "urt_run".to_owned(),
            json!({ "in": "#general", "text": "hello everyone" })
        )
    );
    assert_eq!(
        says[1],
        (
            "urt_run".to_owned(),
            json!({ "replyTo": "m1", "text": "Done.\n",
                "attachments": [{ "uploadId": "u1", "storageId": "s1", "name": "shot.png" }] })
        )
    );
    assert_eq!(room.calls_of("joined.attachUrl")[0].0, "urt_run");
    assert_eq!(room.calls_of("POST /upload")[0].1, json!("PNG"));

    let output = uplink(home.path(), &room, &["say", "hi"]);
    assert_eq!(
        text(&output.stderr),
        "usage: required option '--in <place>' not specified\n"
    );
    let output = uplink(
        home.path(),
        &room,
        &["say", "--in", "#general", "--file", "missing.png", "look"],
    );
    assert!(
        text(&output.stderr).starts_with("usage: Could not read missing.png:"),
        "{}",
        text(&output.stderr)
    );
    assert_eq!(room.calls_of("joined.say").len(), 2, "nothing more posted");
}

#[test]
fn inbox_prints_the_run_s_new_messages_and_marks_them_read() {
    let room = Room::start();
    let home = signed_in(&room);
    let output = uplink(home.path(), &room, &["inbox"]);
    assert!(
        text(&output.stderr).starts_with("not_joined: This session hasn't joined the room."),
        "{}",
        text(&output.stderr)
    );

    join(home.path(), &room);
    let message = json!({ "messageId": "m1", "place": "#general", "text": "Can you look?",
        "from": { "name": "Grace", "kind": "person" }, "accountable": { "name": "Grace" }, "fromDriver": true });
    room.reply_once(
        "joined.take",
        200,
        json!({ "ok": true, "result": { "claimId": "c1", "messages": [message], "waiting": 2 } }),
    );
    let output = uplink(home.path(), &room, &["inbox"]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let printed = text(&output.stdout);
    assert!(
        printed.starts_with("Uplink Room: 1 new message for this run."),
        "{printed}"
    );
    assert!(
        printed.contains("Message m1 in #general, from Grace, a person.")
            && printed.contains("\n> Can you look?\n"),
        "{printed}"
    );
    assert!(
        printed.ends_with("\n\n2 more wait: run uplink inbox again.\n"),
        "{printed}"
    );
    assert_eq!(
        room.calls_of("joined.ack"),
        [("urt_run".to_owned(), json!({ "claimId": "c1" }))]
    );

    let output = uplink(home.path(), &room, &["inbox"]);
    assert_eq!(text(&output.stdout), "No new messages for Ada's agent.\n");
}

#[test]
fn a_run_whose_token_stopped_working_is_forgotten() {
    let room = Room::start();
    let home = signed_in(&room);
    join(home.path(), &room);
    room.reply_once(
        "joined.say",
        401,
        json!({ "error": { "code": "unauthenticated", "message": "This run ended." } }),
    );
    let output = uplink(home.path(), &room, &["say", "--in", "#general", "hi"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        text(&output.stderr),
        "not_joined: This run ended. This session is no longer joined.\n"
    );
    assert!(!home.path().join("joined/test-agent-s1.json").exists());
}

#[test]
fn open_close_and_leave() {
    let room = Room::start();
    let home = signed_in(&room);
    join(home.path(), &room);
    let output = uplink(home.path(), &room, &["open"]);
    assert_eq!(
        text(&output.stdout),
        "Ada's agent in Crew: It is open: anyone in the team can see it and message it, with <@run:r1> in a message. uplink close hides it again.\n"
    );
    let output = uplink(home.path(), &room, &["close", "--json"]);
    assert_eq!(text(&output.stdout), "{\"runId\":\"r1\",\"open\":false}\n");

    let output = uplink(home.path(), &room, &["leave"]);
    assert_eq!(
        text(&output.stdout),
        "Left: Ada's agent is no longer a live run in Crew.\n"
    );
    assert_eq!(
        room.calls_of("joined.leave"),
        [("urt_run".to_owned(), json!({ "reason": "left" }))]
    );
    assert!(!home.path().join("joined/test-agent-s1.json").exists());
    let output = uplink(home.path(), &room, &["say", "--in", "#general", "hi"]);
    assert!(text(&output.stderr).starts_with("not_joined:"));
}

#[test]
fn pair_joins_in_no_team_first_then_makes_or_uses_a_code() {
    let room = Room::start();
    let home = signed_in(&room);
    let mut pair = command(home.path(), &room);
    pair.env("CODEX_THREAD_ID", "thread-1");
    let output = run(pair, &["pair"], "");
    assert!(output.status.success(), "{}", text(&output.stderr));
    let said = text(&output.stdout);
    assert!(
        said.starts_with("Pair code KIWI-42. It works once, for 10 minutes:"),
        "{said}"
    );
    assert!(
        said.contains("\n\nThis session joined Uplink Room as Ada's agent, in no team"),
        "{said}"
    );
    let start = &room.calls_of("joined.start")[0].1;
    assert_eq!(start["harness"], "codex");
    assert_eq!(start["sessionRef"], "thread-1");
    assert_eq!(room.calls_of("joined.pairCode")[0].0, "urt_run");

    let mut pair = command(home.path(), &room);
    pair.env("CODEX_THREAD_ID", "thread-1");
    let output = run(pair, &["pair", "KIWI-42"], "");
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert!(
        text(&output.stdout).starts_with(
            "This session is in a Pair with Lin now, as Ada's agent. In it: Lin's agent. Pair p1.\n"
        ),
        "{}",
        text(&output.stdout)
    );
    assert_eq!(
        room.calls_of("joined.pairJoin"),
        [("urt_run".to_owned(), json!({ "code": "KIWI-42" }))]
    );
    assert_eq!(room.calls_of("joined.start").len(), 1, "joined once");

    let output = uplink(home.path(), &room, &["pair", "KIWI-42", "--end"]);
    assert_eq!(
        text(&output.stderr),
        "usage: Pass one: a code to join, --resume, or --end.\n"
    );
}

#[test]
fn pair_end_ends_the_person_s_only_live_pair() {
    let room = Room::start();
    let home = signed_in(&room);
    let output = uplink(home.path(), &room, &["pair", "--end"]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_eq!(
        text(&output.stdout),
        "Ended the Pair with Lin: its runs and agents left it, and its people can still read it in Uplink Room.\n"
    );
    assert_eq!(
        room.calls_of("pairs.end"),
        [("urs_person".to_owned(), json!({ "pairId": "p1" }))]
    );
}

#[test]
fn upload_prints_what_messages_post_takes() {
    let room = Room::start();
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join("report.pdf");
    std::fs::write(&file, "%PDF").unwrap();
    let mut agent = command(home.path(), &room);
    agent.env("UPLINK_AGENT_KEY", "urk_agent");
    let path = file.to_string_lossy();
    let output = run(agent, &["upload", &path, "--name", "Q3.pdf", "--json"], "");
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_eq!(
        text(&output.stdout),
        "{\"uploadId\":\"u1\",\"storageId\":\"s1\",\"name\":\"Q3.pdf\"}\n"
    );
    assert_eq!(
        room.calls_of("messages.attachUrl"),
        [("urk_agent".to_owned(), json!({}))]
    );
    assert_eq!(room.calls_of("POST /upload")[0].1, json!("%PDF"));
}

#[test]
fn download_saves_a_message_s_files_without_overwriting_anything() {
    let room = Room::start();
    let home = signed_in(&room);
    join(home.path(), &room);
    let dir = home.path().join("got");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("notes.txt"), "mine").unwrap();
    let path = dir.to_string_lossy();
    let output = uplink(home.path(), &room, &["download", "m1", "--dir", &path]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let (why, notes) = (dir.join("why_.txt"), dir.join("notes (2).txt"));
    assert_eq!(
        text(&output.stdout),
        format!(
            "Saved 2 files of message m1:\n{}\n{}\n",
            why.display(),
            notes.display()
        )
    );
    assert_eq!(std::fs::read_to_string(why).unwrap(), "hello");
    assert_eq!(std::fs::read_to_string(&notes).unwrap(), "notes");
    assert_eq!(
        std::fs::read_to_string(dir.join("notes.txt")).unwrap(),
        "mine"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(notes).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

/// In Claude Code the hooks go in the project's own settings and come out when the run leaves.
/// Claude Code is a shell named `claude` here: the commands it runs find it among their parents.
#[cfg(unix)]
#[test]
fn join_in_claude_code_adds_hooks_and_leave_takes_them_out() {
    let room = Room::start();
    let home = signed_in(&room);
    let project = tempfile::tempdir().unwrap();
    let claude = home.path().join("claude");
    std::os::unix::fs::symlink("/bin/sh", &claude).unwrap();
    // The settings path is the project's real one: macOS's temp folder sits behind a symlink.
    let settings = project
        .path()
        .canonicalize()
        .unwrap()
        .join(".claude/settings.local.json");
    let script = format!(
        "\"$UPLINK\" join --team Crew --json > joined.json; cp {settings} during.json; \"$UPLINK\" leave > left.txt; exit 0",
        settings = settings.display()
    );
    let mut claude_code = Command::new(&claude);
    outside_sessions(&mut claude_code, home.path(), &room);
    claude_code
        .env("CLAUDE_CODE_SESSION_ID", "abc")
        .env("UPLINK", env!("CARGO_BIN_EXE_uplink"))
        .env("CLAUDE_PROJECT_DIR", project.path())
        .current_dir(project.path());
    let output = run(claude_code, &["-c", &script], "");
    assert!(output.status.success(), "{}", text(&output.stderr));

    let joined: Value =
        serde_json::from_slice(&std::fs::read(project.path().join("joined.json")).unwrap())
            .unwrap();
    assert_eq!(joined["via"], "hooks");
    assert_eq!(joined["hearing"], "mid_task");
    assert_eq!(joined["settingsFile"], settings.to_string_lossy().as_ref());
    let during: Value =
        serde_json::from_slice(&std::fs::read(project.path().join("during.json")).unwrap())
            .unwrap();
    let home_path = home.path().to_string_lossy();
    assert_eq!(
        during["hooks"]["PostToolUse"],
        json!([{ "matcher": "*", "hooks": [{ "type": "command", "command": env!("CARGO_BIN_EXE_uplink"),
            "args": ["hook", "claude", "post-tool-use", "--home", home_path], "timeout": 30 }] }])
    );
    assert_eq!(
        during["hooks"]["Stop"][0]["hooks"][0]["asyncRewake"],
        json!(true)
    );
    assert_eq!(
        room.calls_of("joined.start")[0].1["hearing"],
        json!("mid_task")
    );
    assert_eq!(
        std::fs::read_to_string(project.path().join("left.txt")).unwrap(),
        "Left: Ada's agent is no longer a live run in Crew.\n"
    );
    assert!(!settings.exists(), "the file the join made is gone");
}

/// The hooks `uplink join` writes, run as Claude Code runs them: with the session's id on
/// standard input and only `--home` to find the run. During a turn a hook hands the session its
/// messages as context; once the session is idle, the Stop waiter wakes it with exit code 2; and
/// the session's end leaves the room.
#[cfg(unix)]
#[test]
fn claude_code_hooks_deliver_messages_and_end_the_run() {
    let room = Room::start();
    let home = signed_in(&room);
    let project = tempfile::tempdir().unwrap();
    let claude = home.path().join("claude");
    std::os::unix::fs::symlink("/bin/sh", &claude).unwrap();
    let settings = project
        .path()
        .canonicalize()
        .unwrap()
        .join(".claude/settings.local.json");
    for (id, text) in [("m1", "Mid-task note"), ("m2", "Next task")] {
        let message = json!({ "messageId": id, "place": "#general", "text": text,
            "from": { "name": "Grace", "kind": "person" }, "accountable": { "name": "Grace" } });
        room.reply_once(
            "joined.take",
            200,
            json!({ "ok": true, "result": { "claimId": id, "messages": [message], "waiting": 0 } }),
        );
    }
    let hook = |event: &str, name: &str, out: &str| {
        format!(
            "echo '{{\"session_id\":\"abc\",\"hook_event_name\":\"{name}\"}}' | env -u UPLINK_HOME \"$UPLINK\" hook claude {event} --home \"$HOOK_HOME\" {out}; echo $? >> codes.txt"
        )
    };
    let script = [
        "\"$UPLINK\" join --team Crew > /dev/null".to_owned(),
        hook("post-tool-use", "PostToolUse", "> post.json"),
        hook("stop", "Stop", "2> stop.txt"),
        hook("session-end", "SessionEnd", ""),
    ]
    .join("; ");
    let mut claude_code = Command::new(&claude);
    outside_sessions(&mut claude_code, home.path(), &room);
    claude_code
        .env("CLAUDE_CODE_SESSION_ID", "abc")
        .env("UPLINK", env!("CARGO_BIN_EXE_uplink"))
        .env("HOOK_HOME", home.path())
        .env("CLAUDE_PROJECT_DIR", project.path())
        .current_dir(project.path());
    let output = run(claude_code, &["-c", &script], "");
    assert!(output.status.success(), "{}", text(&output.stderr));
    let read = |name: &str| std::fs::read_to_string(project.path().join(name)).unwrap();

    assert_eq!(read("codes.txt"), "0\n2\n0\n");
    let post: Value = serde_json::from_str(&read("post.json")).unwrap();
    assert_eq!(post["hookSpecificOutput"]["hookEventName"], "PostToolUse");
    let context = post["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert!(context.contains("\n> Mid-task note\n"), "{context}");
    assert!(
        read("stop.txt").contains("\n> Next task\n"),
        "{}",
        read("stop.txt")
    );
    let takes: Vec<_> = room
        .calls_of("joined.take")
        .into_iter()
        .map(|(_, a)| a)
        .collect();
    assert_eq!(takes[0]["how"], "mid_task");
    assert_eq!(takes[1]["how"], "next_turn");
    assert_eq!(
        room.calls_of("joined.ack"),
        [
            ("urt_run".to_owned(), json!({ "claimId": "m1" })),
            ("urt_run".to_owned(), json!({ "claimId": "m2" }))
        ]
    );
    assert_eq!(
        room.calls_of("joined.leave"),
        [("urt_run".to_owned(), json!({ "reason": "session_ended" }))]
    );
    assert!(!settings.exists(), "the hooks came out");
    assert!(!home.path().join("joined/claude-code-abc.json").exists());
}

/// The keeper `uplink join` starts sends the run's heartbeat while the harness runs, and ends the
/// run once the harness exits.
#[cfg(unix)]
#[test]
fn the_keeper_beats_while_the_harness_runs_and_leaves_when_it_exits() {
    let room = Room::start();
    let home = signed_in(&room);
    let mut harness = Command::new("sleep").arg("60").spawn().unwrap();
    let session = json!({ "url": room.url, "token": "urt_run", "runId": "r1", "label": "Ada's agent",
        "teamId": "t1", "team": "Crew", "harness": "test-agent", "sessionRef": "s1",
        "hearing": "none", "via": "inbox", "heartbeatMs": 100, "harnessPid": harness.id(),
        "joinedAt": 0 });
    let joined = home.path().join("joined");
    std::fs::create_dir_all(&joined).unwrap();
    std::fs::write(joined.join("test-agent-s1.json"), session.to_string()).unwrap();

    let mut keeper = Command::new(env!("CARGO_BIN_EXE_uplink"));
    outside_sessions(&mut keeper, home.path(), &room);
    let mut keeper = keeper
        .env_remove("UPLINK_HOME")
        .args(["joined-keeper", "test-agent-s1", "--home"])
        .arg(home.path())
        .spawn()
        .unwrap();
    let started = std::time::Instant::now();
    while room.calls_of("joined.heartbeat").is_empty() {
        assert!(started.elapsed().as_secs() < 10, "no heartbeat");
        thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(room.calls_of("joined.leave").is_empty());

    harness.kill().unwrap();
    harness.wait().unwrap();
    assert!(keeper.wait().unwrap().success());
    assert_eq!(
        room.calls_of("joined.heartbeat")[0],
        ("urt_run".to_owned(), json!({}))
    );
    assert_eq!(
        room.calls_of("joined.leave"),
        [("urt_run".to_owned(), json!({ "reason": "session_ended" }))]
    );
    assert!(!joined.join("test-agent-s1.json").exists());
}
