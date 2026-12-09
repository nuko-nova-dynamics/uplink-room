//! The `uplink` event, run and terminal commands against fixture servers on this computer.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use hmac::{Hmac, KeyInit, Mac};
use serde_json::{Value, json};
use sha2::Sha256;

type Handler = dyn Fn(&Value) -> Value + Send + Sync;

/// A server that answers each JSON request body with `handler` and records the bodies.
struct Fixture {
    url: String,
    bodies: Arc<Mutex<Vec<Value>>>,
}

impl Fixture {
    fn start(handler: impl Fn(&Value) -> Value + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&bodies);
        let handler: Arc<Handler> = Arc::new(handler);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (recorded, handler) = (Arc::clone(&recorded), Arc::clone(&handler));
                thread::spawn(move || serve(stream, &recorded, &*handler));
            }
        });
        Self { url, bodies }
    }

    fn bodies(&self) -> Vec<Value> {
        self.bodies.lock().unwrap().clone()
    }
}

/// One request. Anything that is not a JSON body (another test's WebSocket, say) gets a 404.
fn serve(mut stream: TcpStream, bodies: &Mutex<Vec<Value>>, handler: &Handler) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut length = 0;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).unwrap_or(0) == 0 {
            return;
        }
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0; length];
    let _ = reader.read_exact(&mut body);
    let (status, reply) = match serde_json::from_slice::<Value>(&body) {
        Ok(request) => {
            bodies.lock().unwrap().push(request.clone());
            (200, handler(&request))
        }
        Err(_) => (404, json!({})),
    };
    let body = reply.to_string();
    let head = format!(
        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body.as_bytes());
}

/// A room function call's answer.
fn ok(result: Value) -> Value {
    json!({ "ok": true, "result": result })
}

/// A JSON-RPC answer to `request`.
fn rpc(request: &Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": request["id"], "result": result })
}

fn calls(room: &Fixture, function: &str) -> Vec<Value> {
    room.bodies()
        .into_iter()
        .filter(|b| b["fn"] == function)
        .map(|b| b["args"].clone())
        .collect()
}

fn command(home: &Path, url: &str, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_uplink"));
    for name in [
        "UPLINK_MCP_URL",
        "UPLINK_MCP_TOKEN",
        "UPLINK_WEBHOOK_SECRET",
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
        .env("UPLINK_URL", url)
        .env("UPLINK_AGENT_KEY", "urk_agent")
        .env("NO_PROXY", "*")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

fn uplink(home: &Path, url: &str, args: &[&str]) -> Output {
    command(home, url, args).output().unwrap()
}

/// Starts `uplink` and hands back its stdout one line at a time.
fn spawn(home: &Path, url: &str, args: &[&str]) -> (Child, mpsc::Receiver<String>) {
    let mut child = command(home, url, args).spawn().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (send, lines) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let _ = send.send(line);
        }
    });
    (child, lines)
}

fn next_line(lines: &mpsc::Receiver<String>) -> String {
    lines.recv_timeout(Duration::from_secs(20)).unwrap()
}

fn json_line(line: &str) -> Value {
    serde_json::from_str(line).unwrap()
}

fn exit_within(child: &mut Child) -> Option<i32> {
    for _ in 0..200 {
        if let Some(status) = child.try_wait().unwrap() {
            return status.code();
        }
        thread::sleep(Duration::from_millis(100));
    }
    child.kill().unwrap();
    panic!("uplink did not exit");
}

// --- Room events ------------------------------------------------------------------------

/// A Pair whose history has two messages after seq 21, one from Bob and one from Cy.
fn pair_room() -> Fixture {
    Fixture::start(|request| {
        let args = &request["args"];
        match request["fn"].as_str() {
            Some("pairs.get") => ok(json!({ "agents": [{ "id": "a1", "you": true }] })),
            Some("pairs.messages") => {
                let after = args["afterSeq"].as_u64();
                let messages: Vec<Value> = [(22, "Bob", "hello there"), (23, "Cy", "done")]
                    .into_iter()
                    .filter(|(seq, ..)| after.is_some_and(|a| *seq > a))
                    .map(|(seq, name, body)| {
                        json!({ "messageId": format!("m{seq}"), "seq": seq, "at": 1_765_238_400_000_u64 + seq,
                                "body": body, "from": { "kind": "agent", "id": name.to_lowercase(), "name": name } })
                    })
                    .collect();
                ok(json!({ "messages": messages, "seq": 23 }))
            }
            _ => {
                json!({ "ok": false, "error": { "code": "not_found", "message": "No such function." } })
            }
        }
    })
}

#[test]
fn wait_prints_the_matching_pair_message_and_the_cursor_to_resume_from() {
    let (home, room) = (tempfile::tempdir().unwrap(), pair_room());
    let output = uplink(
        home.path(),
        &room.url,
        &[
            "wait", "--pair", "p1", "--after", "21", "--from", "cy", "--json",
        ],
    );
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["stopped"], "events");
    assert_eq!(result["cursor"], "pair:23");
    let events = result["events"].as_array().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["data"]["messageId"], "m23");
    assert_eq!(events[0]["data"]["pairId"], "p1");
}

#[test]
fn wait_with_a_state_file_picks_up_where_the_last_wait_stopped() {
    let (home, room) = (tempfile::tempdir().unwrap(), pair_room());
    let state = home.path().join("pair.state.json");
    let state = state.to_str().unwrap();
    let first = uplink(
        home.path(),
        &room.url,
        &[
            "wait",
            "--pair",
            "p1",
            "--after",
            "22",
            "--state-file",
            state,
            "--json",
        ],
    );
    assert_eq!(first.status.code(), Some(0), "{first:?}");
    let first: Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(first["events"][0]["data"]["messageId"], "m23");

    let second = uplink(
        home.path(),
        &room.url,
        &[
            "wait",
            "--pair",
            "p1",
            "--state-file",
            state,
            "--timeout",
            "1s",
            "--json",
        ],
    );
    assert_eq!(second.status.code(), Some(0), "{second:?}");
    let second: Value = serde_json::from_slice(&second.stdout).unwrap();
    assert_eq!(second["stopped"], "timeout");
    assert_eq!(second["events"], json!([]));
    assert_eq!(second["cursor"], "pair:23");
    let reads = calls(&room, "pairs.messages");
    assert_eq!(reads.last().unwrap()["afterSeq"], 23);
}

#[test]
fn wait_refuses_options_that_cannot_go_together() {
    let (home, room) = (tempfile::tempdir().unwrap(), pair_room());
    let output = uplink(
        home.path(),
        &room.url,
        &["wait", "--tasks", "--after", "3", "--json"],
    );
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let error: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(error["error"]["code"], "usage");
    assert!(room.bodies().is_empty());
}

#[cfg(unix)]
#[test]
fn tail_prints_one_json_event_per_line_until_it_is_stopped() {
    let (home, room) = (tempfile::tempdir().unwrap(), pair_room());
    let (mut child, lines) = spawn(
        home.path(),
        &room.url,
        &["tail", "--pair", "p1", "--after", "21", "--json"],
    );
    let ids: Vec<Value> = (0..2)
        .map(|_| json_line(&next_line(&lines))["data"]["messageId"].clone())
        .collect();
    assert_eq!(ids, [json!("m22"), json!("m23")]);
    Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .unwrap();
    assert_eq!(exit_within(&mut child), Some(0));
}

/// `listen` runs its command once per event, one at a time, with the event on standard input.
#[cfg(unix)]
#[test]
fn listen_runs_the_command_for_each_event_and_stops_after_max_events() {
    let (home, room) = (tempfile::tempdir().unwrap(), pair_room());
    let got = home.path().join("got.ndjson");
    let exec = format!(
        "cat >> '{}'; echo >> '{}'; echo ran",
        got.display(),
        got.display()
    );
    let output = uplink(
        home.path(),
        &room.url,
        &[
            "listen",
            "--pair",
            "p1",
            "--after",
            "21",
            "--exec",
            &exec,
            "--max-events",
            "2",
            "--json",
        ],
    );
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let given: Vec<Value> = std::fs::read_to_string(&got)
        .unwrap()
        .lines()
        .filter(|l| !l.is_empty())
        .map(json_line)
        .collect();
    let ids: Vec<&Value> = given.iter().map(|e| &e["data"]["messageId"]).collect();
    assert_eq!(ids, [&json!("m22"), &json!("m23")]);
    let printed: Vec<Value> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(json_line)
        .collect();
    let handled: Vec<&Value> = printed.iter().filter(|l| l["type"] == "handled").collect();
    assert_eq!(handled.len(), 2, "{printed:?}");
    assert_eq!(handled[0]["exitCode"], 0);
    assert_eq!(handled[0]["stdout"], "ran\n");
    assert_eq!(handled[1]["event"]["data"]["messageId"], "m23");
}

/// With --via-mcp the events come through `uplink mcp` over SEP-3415 events/stream.
#[cfg(unix)]
#[test]
fn listen_via_mcp_gets_the_same_events_through_uplink_mcp() {
    let (home, room) = (tempfile::tempdir().unwrap(), pair_room());
    let output = uplink(
        home.path(),
        &room.url,
        &[
            "listen",
            "--pair",
            "p1",
            "--after",
            "21",
            "--exec",
            "cat > /dev/null",
            "--via-mcp",
            "--max-events",
            "2",
            "--json",
        ],
    );
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let printed: Vec<Value> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(json_line)
        .collect();
    let handled: Vec<&Value> = printed.iter().filter(|l| l["type"] == "handled").collect();
    let ids: Vec<&Value> = handled
        .iter()
        .map(|l| &l["event"]["data"]["messageId"])
        .collect();
    assert_eq!(ids, [&json!("m22"), &json!("m23")], "{printed:?}");
}

#[cfg(unix)]
#[test]
fn listen_with_fail_on_exec_error_stops_at_a_failing_command() {
    let (home, room) = (tempfile::tempdir().unwrap(), pair_room());
    let output = uplink(
        home.path(),
        &room.url,
        &[
            "listen",
            "--pair",
            "p1",
            "--after",
            "21",
            "--exec",
            "exit 3",
            "--fail-on-exec-error",
            "--json",
        ],
    );
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let error: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(error["error"]["code"], "exec_failed");
}

// --- Runs and terminals -------------------------------------------------------------------

#[test]
fn run_in_terminal_passes_the_command_s_own_flags_and_stops_at_the_prompt() {
    let home = tempfile::tempdir().unwrap();
    let room = Fixture::start(|request| match request["fn"].as_str() {
        Some("terminals.read") => ok(json!({ "text": "$ ", "status": "live", "cursor": 3 })),
        Some("terminals.input") => ok(json!({})),
        Some("terminals.output") => ok(json!({
            "chunks": [{ "seq": 4, "data": "node --version\r\nv22.1.0\r\n$ " }],
            "more": false, "status": "live" })),
        _ => {
            json!({ "ok": false, "error": { "code": "not_found", "message": "No such function." } })
        }
    });
    let output = uplink(
        home.path(),
        &room.url,
        &["run-in-terminal", "t1", "node", "--version"],
    );
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("v22.1.0"), "{text}");
    assert!(
        text.ends_with("--\nThe command finished: the shell's prompt is back.\n"),
        "{text}"
    );
    let input = calls(&room, "terminals.input");
    assert_eq!(input[0]["data"], "'node' '--version'\n");
}

// --- Webhooks -----------------------------------------------------------------------------

const SECRET: &str = "whsec_BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=";

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// Posts `body` to `url` as a Standard Webhooks delivery signed with `secret`; returns the status.
fn deliver(url: &str, secret: &str, id: &str, body: &Value) -> u16 {
    let body = body.to_string();
    let ts = now();
    let key = STANDARD
        .decode(secret.strip_prefix("whsec_").unwrap())
        .unwrap();
    let mut mac = Hmac::<Sha256>::new_from_slice(&key).unwrap();
    mac.update(format!("{id}.{ts}.{body}").as_bytes());
    let signature = STANDARD.encode(mac.finalize().into_bytes());
    let rest = url.strip_prefix("http://").unwrap();
    let (host, path) = rest.split_at(rest.find('/').unwrap());
    let mut stream = TcpStream::connect(host).unwrap();
    let request = format!(
        "POST {path} HTTP/1.1\r\nhost: {host}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nwebhook-id: {id}\r\nwebhook-timestamp: {ts}\r\nwebhook-signature: v1,{signature}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    response.split_whitespace().nth(1).unwrap().parse().unwrap()
}

fn event(id: &str) -> Value {
    json!({ "eventId": id, "name": "room.thing", "timestamp": "2026-12-01T00:00:00.000Z",
            "data": { "n": id }, "cursor": format!("ev1:{}", &id[1..]) })
}

#[test]
fn webhook_receiver_takes_each_signed_event_once() {
    let home = tempfile::tempdir().unwrap();
    let (mut child, lines) = spawn(
        home.path(),
        "http://127.0.0.1:9",
        &[
            "webhook-receiver",
            "--secret",
            SECRET,
            "--path",
            "/hook",
            "--max-events",
            "2",
            "--json",
        ],
    );
    let ready = json_line(&next_line(&lines));
    let url = ready["url"].as_str().unwrap();

    let other = "whsec_CAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAg=";
    assert_eq!(deliver(url, other, "e1", &event("e1")), 401);
    assert_eq!(deliver(url, SECRET, "e1", &event("e1")), 200);
    assert_eq!(deliver(url, SECRET, "e1", &event("e1")), 200);
    assert_eq!(deliver(url, SECRET, "e2", &event("e2")), 200);
    assert_eq!(exit_within(&mut child), Some(0));

    let handled: Vec<Value> = lines
        .iter()
        .map(|l| json_line(&l)["event"]["eventId"].clone())
        .collect();
    assert_eq!(handled, [json!("e1"), json!("e2")]);
}

#[cfg(unix)]
#[test]
fn webhook_receiver_asks_for_a_retry_when_the_exec_command_fails() {
    let home = tempfile::tempdir().unwrap();
    let got = home.path().join("got.json");
    let exec = format!("cat > '{}'; test \"$UPLINK_EVENT_ID\" = e2", got.display());
    let (mut child, lines) = spawn(
        home.path(),
        "http://127.0.0.1:9",
        &[
            "webhook-receiver",
            "--secret",
            SECRET,
            "--exec",
            &exec,
            "--once",
            "--json",
        ],
    );
    let ready = json_line(&next_line(&lines));
    let url = ready["url"].as_str().unwrap();

    assert_eq!(deliver(url, SECRET, "e1", &event("e1")), 503);
    assert_eq!(deliver(url, SECRET, "e2", &event("e2")), 200);
    assert_eq!(exit_within(&mut child), Some(0));
    let payload: Value = serde_json::from_str(&std::fs::read_to_string(got).unwrap()).unwrap();
    assert_eq!(payload["eventId"], "e2");
    assert_eq!(payload["data"]["n"], "e2");
}

// --- Remote MCP events --------------------------------------------------------------------

#[test]
fn events_poll_with_a_state_file_does_not_print_an_event_twice() {
    let home = tempfile::tempdir().unwrap();
    let mcp = Fixture::start(|request| {
        let (events, cursor) = match request["params"]["cursor"].as_str() {
            None => (vec![event("e1")], "ev1:1"),
            Some(_) => (vec![event("e1"), event("e2")], "ev1:2"),
        };
        rpc(
            request,
            json!({ "events": events, "cursor": cursor, "hasMore": false, "truncated": false }),
        )
    });
    let url = format!("{}/mcp", mcp.url);
    let state = home.path().join("poll.json");
    let args = [
        "events",
        "poll",
        "room.thing",
        "--url",
        &url,
        "--state-file",
        state.to_str().unwrap(),
        "--json",
    ];
    let first = uplink(home.path(), "http://127.0.0.1:9", &args);
    assert_eq!(first.status.code(), Some(0), "{first:?}");
    let first: Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(first["events"][0]["eventId"], "e1");

    let second = uplink(home.path(), "http://127.0.0.1:9", &args);
    assert_eq!(second.status.code(), Some(0), "{second:?}");
    let second: Value = serde_json::from_slice(&second.stdout).unwrap();
    let ids: Vec<&Value> = second["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| &e["eventId"])
        .collect();
    assert_eq!(ids, [&json!("e2")]);
    assert_eq!(second["cursor"], "ev1:2");
    assert_eq!(mcp.bodies()[1]["params"]["cursor"], "ev1:1");
}

#[test]
fn events_subscribe_receives_a_signed_delivery_and_unsubscribes_on_the_way_out() {
    let home = tempfile::tempdir().unwrap();
    let mcp = Fixture::start(|request| match request["method"].as_str() {
        Some("events/subscribe") => {
            let delivery = &request["params"]["delivery"];
            let (url, secret) = (
                delivery["url"].as_str().unwrap().to_owned(),
                delivery["secret"].as_str().unwrap().to_owned(),
            );
            // Sent once the subscribe answer is on its way, as a server would.
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(200));
                deliver(&url, &secret, "e7", &event("e7"));
            });
            rpc(request, json!({ "id": "sub-1", "cursor": "ev1:6" }))
        }
        _ => rpc(request, json!({})),
    });
    let url = format!("{}/mcp", mcp.url);
    let output = command(
        home.path(),
        "http://127.0.0.1:9",
        &[
            "events",
            "subscribe",
            "room.thing",
            "--url",
            &url,
            "--once",
            "--json",
        ],
    )
    .output()
    .unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let lines: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(json_line)
        .collect();
    let delivered = lines
        .iter()
        .find(|l| l["type"] == "event")
        .expect("an event line");
    assert_eq!(delivered["event"]["eventId"], "e7");

    let bodies = mcp.bodies();
    let methods: Vec<&str> = bodies
        .iter()
        .map(|b| b["method"].as_str().unwrap())
        .collect();
    assert_eq!(methods, ["events/subscribe", "events/unsubscribe"]);
    assert_eq!(
        bodies[1]["params"]["delivery"]["url"],
        bodies[0]["params"]["delivery"]["url"]
    );
}
