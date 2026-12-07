//! Exercise both MCP negotiations over real pipes and dispatch to a local Room HTTP endpoint.
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

struct Session {
    child: Child,
    to_server: Option<ChildStdin>,
    replies: mpsc::Receiver<Value>,
}

impl Session {
    fn start(addr: std::net::SocketAddr) -> Self {
        Self::with_command(addr, |_| {})
    }
    fn with_command(addr: std::net::SocketAddr, customize: impl FnOnce(&mut Command)) -> Self {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_uplink"));
        cmd.arg("mcp")
            .env("UPLINK_URL", format!("http://{addr}"))
            .env("UPLINK_AGENT_KEY", "test-key")
            .env("UPLINK_MCP_TOOLS", " tasks, joined ")
            .env_remove("UPLINK_MCP_CHANNEL")
            .env_remove("CLAUDE_CODE_SESSION_ID")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        customize(&mut cmd);
        let mut child = cmd.spawn().unwrap();
        let (tx, replies) = mpsc::channel();
        let from_server = child.stdout.take().unwrap();
        thread::spawn(move || {
            for line in BufReader::new(from_server).lines().map_while(Result::ok) {
                if tx
                    .send(serde_json::from_str(&line).expect("only JSON-RPC on stdout"))
                    .is_err()
                {
                    break;
                }
            }
        });
        Self {
            to_server: child.stdin.take(),
            child,
            replies,
        }
    }
    fn send(&mut self, value: Value) {
        let writer = self.to_server.as_mut().unwrap();
        writeln!(writer, "{value}").unwrap();
        writer.flush().unwrap();
    }
    fn request(&mut self, id: u64, method: &str, params: Value) -> Value {
        self.send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}));
        let reply = self
            .replies
            .recv_timeout(Duration::from_secs(10))
            .expect("server replied");
        assert_eq!(reply["id"], id, "{reply}");
        assert!(reply.get("error").is_none(), "{reply}");
        reply["result"].clone()
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn http_request(stream: &TcpStream) -> (String, String, Vec<u8>) {
    let mut reader = BufReader::new(stream);
    let mut request = String::new();
    reader.read_line(&mut request).unwrap();
    let mut length = 0;
    let mut bearer = String::new();
    for s in reader.by_ref().lines().map_while(Result::ok) {
        if s.is_empty() {
            break;
        }
        if let Some((k, v)) = s.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                length = v.trim().parse().unwrap();
            }
            if k.eq_ignore_ascii_case("authorization") {
                bearer = v.trim().to_owned();
            }
        }
    }
    let mut bytes = vec![0; length];
    reader.read_exact(&mut bytes).unwrap();
    (request, bearer, bytes)
}
fn http_reply(mut stream: TcpStream, status: &str, value: Value) {
    let body = value.to_string();
    write!(stream,"HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
}
fn serve(stream: TcpStream, requests: mpsc::Sender<Value>) {
    let (request, bearer, bytes) = http_request(&stream);
    assert_eq!(bearer, "Bearer test-key");
    let catalog = || {
        ["tasks.board","tasks.change","tasksx.other","joined.secret"]
        .map(|f|json!({"name":f,"kind":if f=="tasks.change"{"mutation"}else{"query"},
            "realm":if f.starts_with("joined."){"run"}else{"team"},"scope":"tasks.read",
            "description":"Example","inputSchema":{"type":"object","properties":{"value":{"type":"string"}}}}))
    };
    let (status, body) = if request.starts_with("GET /api/v1/functions ") {
        ("200 OK", json!({"functions":catalog()}))
    } else {
        assert!(request.starts_with("POST /api/v1/call "));
        let call: Value = serde_json::from_slice(&bytes).unwrap();
        let response = match call["fn"].as_str().unwrap() {
            "pairs.messages" => (
                "200 OK",
                json!({"ok":true,"result":{"messages":[],"seq":21}}),
            ),
            "runs.changesNamed" => (
                "200 OK",
                json!({"ok":true,"result":{"changes":[{"runId":"r1","state":"done"}],"cursor":"opaque-next"}}),
            ),
            "runs.changes" => (
                "200 OK",
                json!({"ok":true,"result":{"changes":[],"cursor":10,"more":true}}),
            ),
            "terminals.output" => (
                "200 OK",
                json!({"ok":true,"result":{"chunks":[{"seq":1,"data":"\x1b[31mjob"},{"seq":2,"data":" ✅\x1b[0m\r\n"}],"status":"ended","more":false,"exitCode":0,"runState":"done"}}),
            ),
            "members.me" => (
                "200 OK",
                json!({"ok":true,"result":{"lacksScopes":["tasks.read"],"addedBy":{"name":"Casey"}}}),
            ),
            "tasks.change" => ("200 OK", json!({"ok":true,"result":null})),
            "tasks.board" => (
                "403 Forbidden",
                json!({"error":{"code":"forbidden","message":"Needs tasks.read."}}),
            ),
            name => panic!("unexposed function forwarded: {name}"),
        };
        requests.send(call).unwrap();
        response
    };
    http_reply(stream, status, body);
}

#[test]
fn discovery_and_legacy_tools_obey_catalog_and_credential_boundaries() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let tx = tx.clone();
            thread::spawn(move || serve(stream.unwrap(), tx));
        }
    });
    let mut s = Session::start(addr);
    let info = s.request(1, "server/discover", json!({"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}}));
    assert!(info.to_string().contains("uplink-room"), "{info}");
    let init=s.request(2,"initialize",json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"parity","version":"1.0"}}));
    assert_eq!(init["serverInfo"]["name"], "uplink-room");
    s.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    let list = s.request(3, "tools/list", json!({}));
    let tools = list["tools"].as_array().unwrap();
    let board = tools.iter().find(|v| v["name"] == "tasks_board").unwrap();
    assert_eq!(board["annotations"]["readOnlyHint"], true);
    assert_eq!(
        board["inputSchema"]["properties"]["value"]["type"],
        "string"
    );
    assert!(
        board["description"]
            .as_str()
            .unwrap()
            .contains("Casey, who added you")
    );
    assert!(
        !tools
            .iter()
            .any(|v| v["name"] == "joined_secret" || v["name"] == "tasksx_other")
    );
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(1)).unwrap()["fn"],
        "members.me"
    );
    let res = s.request(
        4,
        "tools/call",
        json!({"name":"joined_secret","arguments":{}}),
    );
    assert_eq!(res["isError"], true);
    assert!(
        res["content"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("not_found:")
    );
    let res = s.request(
        5,
        "tools/call",
        json!({"name":"tasks_change","arguments":{"value":"ok"}}),
    );
    assert_eq!(res["content"][0]["text"], "ok");
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(1)).unwrap(),
        json!({"fn":"tasks.change","args":{"value":"ok"}})
    );
    let res = s.request(
        6,
        "tools/call",
        json!({"name":"tasks_board","arguments":{}}),
    );
    assert_eq!(res["isError"], true);
    assert_eq!(res["content"][0]["text"], "forbidden: Needs tasks.read.");
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(1)).unwrap()["fn"],
        "tasks.board"
    );
}

fn init(s: &mut Session) {
    s.request(1,"initialize",json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"probe","version":"1"}}));
    s.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
}

#[test]
fn named_checkpoint_never_falls_back_and_utf16_terminal_output_resumes() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        for conn in listener.incoming() {
            serve(conn.unwrap(), tx.clone());
        }
    });
    let mut s = Session::start(addr);
    init(&mut s);
    let result=s.request(2,"tools/call",json!({"name":"wait_for_named_runs","arguments":{"runIds":["r1"],"after":"opaque-prev","teamId":"t"}}));
    let parsed: Value =
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(parsed["cursor"], "opaque-next");
    assert_eq!(parsed["stopped"], "changed");
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(1)).unwrap(),
        json!({"fn":"runs.changesNamed","args":{"runIds":["r1"],"after":"opaque-prev","teamId":"t"}})
    );
    let bad = s.request(
        3,
        "tools/call",
        json!({"name":"wait_for_runs","arguments":{"after":10}}),
    );
    assert_eq!(bad["isError"], true);
    assert!(
        bad["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("without advancing")
    );
    assert_eq!(rx.recv().unwrap()["fn"], "runs.changes");
    let result = s.request(
        4,
        "tools/call",
        json!({"name":"wait_for_terminal","arguments":{"terminalId":"term","teamId":"scope"}}),
    );
    let parsed: Value =
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(parsed["text"], "job ✅\n");
    assert_eq!(parsed["cursor"], 2);
    assert_eq!(parsed["cursorOffset"], 0);
    assert_eq!(parsed["finished"], true);
    assert_eq!(parsed["exitCode"], 0);
    assert_eq!(
        rx.recv().unwrap(),
        json!({"fn":"terminals.output","args":{"terminalId":"term","teamId":"scope","afterSeq":0,"limit":16}})
    );
}

fn site_and_socket() -> (TcpListener, TcpListener) {
    loop {
        let socket = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = socket.local_addr().unwrap().port();
        if let Some(site) = port.checked_add(1)
            && let Ok(http) = TcpListener::bind(("127.0.0.1", site))
        {
            return (socket, http);
        }
    }
}

#[test]
fn pair_event_is_pushed_over_a_real_convex_watch_without_polling() {
    // Room URL and sync socket are adjacent ports, matching a local Convex deployment.
    let (socket, http) = site_and_socket();
    let addr = http.local_addr().unwrap();
    let (calls, requested) = mpsc::channel();
    thread::spawn(move || {
        for conn in http.incoming() {
            serve(conn.unwrap(), calls.clone());
        }
    });
    let (close, done) = mpsc::channel();
    let ws = thread::spawn(move || {
        use base64::{Engine, engine::general_purpose::STANDARD};
        use tungstenite::Message;
        let (tcp, _) = socket.accept().unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut peer = tungstenite::accept(tcp).unwrap();
        loop {
            let Message::Text(text) = peer.read().unwrap() else {
                continue;
            };
            let msg: Value = serde_json::from_str(&text).unwrap();
            if msg["type"] != "ModifyQuerySet" {
                continue;
            }
            let add = &msg["modifications"][0];
            assert_eq!(
                add["args"],
                json!([{"key":"test-key","fn":"pairs.messages","args":{"pairId":"p","limit":50.0},"acceptsRefusals":true}])
            );
            let version = |set: Value, n: u64| json!({"querySet":set,"identity":0,"ts":STANDARD.encode(n.to_le_bytes())});
            let value = json!({"messages":[{"messageId":"m","seq":22,"at":1000,"body":"hello","from":{"name":"Pat"}}],"seq":22});
            let frame = json!({"type":"Transition","startVersion":version(json!(0),0),"endVersion":version(msg["newVersion"].clone(),1),"modifications":[{"type":"QueryUpdated","queryId":add["queryId"],"logLines":[],"journal":null,"value":value}]});
            peer.send(Message::Text(frame.to_string().into())).unwrap();
            break;
        }
        done.recv_timeout(Duration::from_secs(10)).unwrap();
    });
    let mut s = Session::start(addr);
    init(&mut s);
    let list = s.request(2, "events/list", json!({}));
    assert_eq!(list["events"].as_array().unwrap().len(), 4);
    s.send(json!({"jsonrpc":"2.0","id":3,"method":"events/stream","params":{"name":"room.pair.message","arguments":{"pairId":"p"}}}));
    let pop = || s.replies.recv_timeout(Duration::from_secs(8)).unwrap();
    let active = pop();
    assert_eq!(active["method"], "notifications/events/active", "{active}");
    assert_eq!(active["params"]["cursor"], "pair:21");
    let ev = pop();
    assert_eq!(ev["method"], "notifications/events/event", "{ev}");
    assert_eq!(ev["params"]["data"]["body"], "hello");
    assert_eq!(ev["params"]["cursor"], "pair:22");
    assert_eq!(
        ev["params"]["_meta"]["io.modelcontextprotocol/subscriptionId"],
        3
    );
    assert_eq!(ev["params"]["timestamp"], "1970-01-01T00:00:01.000Z");
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use sha2::{Digest, Sha256};
    let hash = URL_SAFE_NO_PAD.encode(&Sha256::digest("room.pair.message:p:m:22")[..16]);
    assert_eq!(ev["params"]["eventId"], format!("evt_{hash}"));
    assert_eq!(
        requested.recv().unwrap(),
        json!({"fn":"pairs.messages","args":{"pairId":"p","limit":1}})
    );
    assert!(requested.try_recv().is_err());
    drop(s);
    close.send(()).unwrap();
    ws.join().unwrap();
}

/// A rejoin while the first take is in flight must put the old claim back on its own run.
/// Only the new run's message can be sent on this Claude Code transport.
#[test]
fn channel_rejoin_releases_old_claim_and_delivers_new_claim() {
    exercise_inflight_take(false);
}

#[test]
fn closing_stdio_releases_inflight_claim_without_notifying_or_acknowledging() {
    exercise_inflight_take(true);
}

fn exercise_inflight_take(close_stdio: bool) {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use std::fs;
    use tungstenite::Message;
    let home = tempfile::tempdir().unwrap();
    let joined = home.path().join("joined");
    fs::create_dir(&joined).unwrap();
    let receipt = joined.join("claude-code-room__test.json");
    let (socket, http) = site_and_socket();
    let addr = http.local_addr().unwrap();
    let save = |token: &str| {
        let tmp = joined.join("replacement");
        fs::write(&tmp,json!({"token":token,"via":"channel","url":format!("http://{addr}"),"label":token,"harnessPid":std::process::id()}).to_string()).unwrap();
        fs::rename(tmp, &receipt).unwrap();
    };
    save("old");
    let (registered, registration) = mpsc::channel();
    let (start_delivery, delivery) = mpsc::channel();
    let ws = thread::spawn(move || {
        for &token in if close_stdio {
            &["old"][..]
        } else {
            &["old", "new"][..]
        } {
            let (tcp, _) = socket.accept().unwrap();
            tcp.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
            let mut peer = tungstenite::accept(tcp).unwrap();
            loop {
                let Message::Text(text) = peer.read().unwrap() else {
                    continue;
                };
                let msg: Value = serde_json::from_str(&text).unwrap();
                if msg["type"] != "ModifyQuerySet" {
                    continue;
                }
                let add = &msg["modifications"][0];
                assert_eq!(
                    add["args"],
                    json!([{"key":token,"fn":"joined.waiting","args":{},"acceptsRefusals":true}])
                );
                let version = |set: Value, n: u64| json!({"querySet":set,"identity":0,"ts":STANDARD.encode(n.to_le_bytes())});
                let frame = json!({"type":"Transition","startVersion":version(json!(0),0),"endVersion":version(msg["newVersion"].clone(),1),"modifications":[{"type":"QueryUpdated","queryId":add["queryId"],"logLines":[],"journal":null,"value":{"waiting":1.0}}]});
                if token == "old" {
                    registered.send(()).unwrap();
                    delivery
                        .recv_timeout(Duration::from_secs(8))
                        .expect("test released the waiting update");
                }
                peer.send(Message::Text(frame.to_string().into())).unwrap();
                break;
            }
            // Keep this connection open until the client retires it (it must not reconnect using the old receipt).
            thread::spawn(move || while peer.read().is_ok() {});
        }
    });
    let (taken, taking) = mpsc::channel();
    let (updated, replaced) = mpsc::channel();
    let (settled, settlements) = mpsc::channel();
    let server = thread::spawn(move || {
        let operations = [
            ("old", "take"),
            ("old", "release"),
            ("new", "take"),
            ("new", "ack"),
        ];
        for &(token, operation) in &operations[..if close_stdio { 2 } else { 4 }] {
            let (stream, _) = http.accept().unwrap();
            let (path, key, data) = http_request(&stream);
            assert!(path.starts_with("POST /api/v1/call "));
            assert_eq!(key, format!("Bearer {token}"));
            let req: Value = serde_json::from_slice(&data).unwrap();
            assert_eq!(req["fn"], format!("joined.{operation}"));
            let out = if operation == "take" {
                assert_eq!(req["args"]["how"], "next_turn");
                if token == "old" {
                    taken.send(()).unwrap();
                    replaced.recv_timeout(Duration::from_secs(8)).unwrap();
                }
                json!({"claimId":token,"messages":[{"messageId":token,"place":"pair","from":{"name":"Pat","kind":"person"},"accountable":{"name":"Pat"},"fromDriver":true,"text":format!("message-{token}")}],"waiting":0})
            } else {
                assert_eq!(req["args"], json!({"claimId":token}));
                Value::Null
            };
            http_reply(stream, "200 OK", json!({"ok":true,"result":out}));
        }
        settled.send(()).unwrap();
    });
    let mut s = Session::with_command(addr, |cmd| {
        cmd.arg("--channel")
            .env("UPLINK_HOME", home.path())
            .env("CLAUDE_CODE_SESSION_ID", "room💡test");
    });
    let response=s.request(1,"initialize",json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"probe","version":"1"}}));
    assert!(response["capabilities"]["experimental"]["claude/channel"].is_object());
    s.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    // On Windows, the harness lineage check can take up to 15 seconds before starting the watch.
    let startup = if cfg!(windows) {
        Duration::from_secs(15)
    } else {
        Duration::ZERO
    };
    registration
        .recv_timeout(startup + Duration::from_secs(8))
        .expect("original run registered its authenticated waiting watch");
    start_delivery.send(()).unwrap();
    taking
        .recv_timeout(Duration::from_secs(8))
        .expect("original run took a claim");
    let marker = home.path().join("channels/room__test");
    assert_eq!(
        fs::read_to_string(&marker).unwrap(),
        s.child.id().to_string()
    );
    if close_stdio {
        drop(s.to_server.take());
        // Teardown withdraws the channel advertisement before waiting for an outstanding claim.
        // Waiting for this observable transition avoids a race between the pipe EOF and HTTP reply.
        let deadline = std::time::Instant::now() + Duration::from_secs(6);
        while marker.exists() && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(
            !marker.exists(),
            "stdio close must retire the channel before the held take completes"
        );
        updated.send(()).unwrap();
        assert!(
            matches!(
                s.replies.recv_timeout(Duration::from_secs(8)),
                Err(mpsc::RecvTimeoutError::Disconnected)
            ),
            "no channel notification may escape on a closed transport"
        );
        assert!(s.child.wait().unwrap().success());
        settlements
            .recv_timeout(Duration::from_secs(8))
            .expect("room received release, not ack, for the exact in-flight claim");
        ws.join().unwrap();
        server.join().unwrap();
        return;
    }
    save("new");
    updated.send(()).unwrap();
    let ev = s.replies.recv_timeout(Duration::from_secs(8)).unwrap();
    assert_eq!(ev["method"], "notifications/claude/channel");
    assert_eq!(
        ev["params"]["meta"],
        json!({"message_ids":"new","run":"new"})
    );
    assert!(
        ev["params"]["content"]
            .as_str()
            .unwrap()
            .contains("> message-new")
    );
    ws.join().unwrap();
    server.join().unwrap();
    drop(s.to_server.take());
    assert!(s.child.wait().unwrap().success());
    assert!(!marker.exists(), "clean shutdown retires its announcement");
}
