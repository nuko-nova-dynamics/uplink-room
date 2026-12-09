//! Sharing Cua Spaces: a running bridge with a fixture room, a stand-in `cua` CLI and a stand-in
//! `cua-spacesd`, reached through the bridge's own Space gateway. The stand-in `cua` is a shell
//! script, so these run on Unix.
#![cfg(unix)]

use std::collections::HashMap;
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{Value, json};
use tungstenite::Message;

const BRIDGE: &str = env!("CARGO_BIN_EXE_uplink-bridge");
const WAIT: Duration = Duration::from_secs(10);
const TOKEN: &str = "env-token-secret-123";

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
// The room: a deployment on Convex's sync protocol that keeps the machine's queue for
// `bridge:inbox`, answers `bridge:send`, and records what the bridge sends.
// ---------------------------------------------------------------------------------------------

#[derive(Default)]
struct Queue {
    waiting: Vec<(u64, Value)>,
    next_seq: u64,
    changed: bool,
    sent: Vec<Value>,
}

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

    fn of(&self, kind: &str) -> Vec<Value> {
        self.sent().into_iter().filter(|m| m["type"] == kind).collect()
    }

    /// The first message the bridge sent that matches, once it has.
    fn wait_for(&self, what: &str, matches: impl Fn(&Value) -> bool) -> Value {
        wait(what, || self.sent().into_iter().find(&matches))
    }
}

struct Connection {
    ws: tungstenite::WebSocket<TcpStream>,
    queue: Arc<Mutex<Queue>>,
    query_set: u64,
    heard: u64,
    ts: u64,
    inboxes: Vec<(u64, u64)>,
}

impl Connection {
    fn new(ws: tungstenite::WebSocket<TcpStream>, queue: Arc<Mutex<Queue>>) -> Self {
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

fn encode(ts: u64) -> String {
    base64::engine::general_purpose::STANDARD.encode(ts.to_le_bytes())
}

// ---------------------------------------------------------------------------------------------
// The Space: a stand-in `cua-spacesd` with a viewer page, a call that echoes the credential it
// got, `StreamService/OpenMedia` answering in gRPC-Web with a media ticket minted for that
// credential, and an echoing `/media` socket.
// ---------------------------------------------------------------------------------------------

#[derive(Default)]
struct Seen {
    /// Requests and upgrades that reached it.
    hits: usize,
    /// The paths media sockets attached at.
    media: Vec<String>,
    /// Bytes that reached it on a connection whose upgrade it refused.
    after_refusal: Vec<u8>,
}

struct Spacesd {
    url: String,
    seen: Arc<Mutex<Seen>>,
}

fn grpc_frame(flag: u8, body: &[u8]) -> Vec<u8> {
    let mut frame = vec![flag];
    frame.extend((body.len() as u32).to_be_bytes());
    frame.extend(body);
    frame
}

fn string_field(field: u8, value: &str) -> Vec<u8> {
    let mut bytes = vec![(field << 3) | 2, value.len() as u8];
    bytes.extend(value.as_bytes());
    bytes
}

/// A request head read off a connection: method, path and headers (names in lower case).
struct Head {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    length: usize,
}

fn head_of(bytes: &[u8]) -> Option<Head> {
    let end = bytes.windows(4).position(|w| w == b"\r\n\r\n")?;
    let text = String::from_utf8_lossy(&bytes[..end]);
    let mut lines = text.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let (method, path) = (first.next()?.to_owned(), first.next()?.to_owned());
    let headers = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_lowercase(), value.trim().to_owned()))
        .collect();
    Some(Head {
        method,
        path,
        headers,
        length: end + 4,
    })
}

impl Spacesd {
    fn start(title: &'static str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Seen::default()));
        let minted = Arc::new(Mutex::new(0));
        let shared = Arc::clone(&seen);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (seen, minted) = (Arc::clone(&shared), Arc::clone(&minted));
                thread::spawn(move || serve_space(stream, title, &seen, &minted));
            }
        });
        Self { url, seen }
    }
}

fn serve_space(mut stream: TcpStream, title: &str, seen: &Mutex<Seen>, minted: &Mutex<u32>) {
    loop {
        // Peeked, so a socket upgrade can be handed to tungstenite with its request unread.
        let mut peeked = vec![0; 16384];
        let head = loop {
            let Ok(n) = stream.peek(&mut peeked) else {
                return;
            };
            if n == 0 {
                return;
            }
            if let Some(head) = head_of(&peeked[..n]) {
                break head;
            }
            thread::sleep(Duration::from_millis(5));
        };
        seen.lock().unwrap().hits += 1;
        let auth = head
            .headers
            .get("x-cua-env-authorization")
            .map_or("", |a| a.trim_start_matches("Bearer "))
            .to_owned();
        if head.headers.contains_key("upgrade") {
            if head.headers.get("sec-websocket-version").map(String::as_str) != Some("13") {
                // As cua-spacesd does: an ordinary answer, and the connection stays open.
                let mut skip = vec![0; head.length];
                stream.read_exact(&mut skip).unwrap();
                let _ = stream.write_all(
                    b"HTTP/1.1 400 Bad Request\r\ncontent-length: 0\r\nconnection: keep-alive\r\n\r\n",
                );
                let mut rest = Vec::new();
                let _ = stream.read_to_end(&mut rest);
                seen.lock().unwrap().after_refusal.extend(rest);
                return;
            }
            seen.lock().unwrap().media.push(head.path.clone());
            let Ok(mut ws) = tungstenite::accept(stream) else {
                return;
            };
            while let Ok(message) = ws.read() {
                if let Message::Text(text) = message {
                    let _ = ws.send(Message::Text(format!("echo:{text}").into()));
                }
            }
            return;
        }
        let body_length: usize = head
            .headers
            .get("content-length")
            .and_then(|l| l.parse().ok())
            .unwrap_or(0);
        let mut request = vec![0; head.length + body_length];
        if stream.read_exact(&mut request).is_err() {
            return;
        }
        let body = String::from_utf8_lossy(&request[head.length..]).into_owned();
        let (kind, answer): (&str, Vec<u8>) = match (head.method.as_str(), head.path.as_str()) {
            ("GET", "/viewer/") => ("text/html", format!("<title>{title}</title>").into()),
            ("POST", "/cua.env.v1.SystemService/GetCapabilities") => {
                ("application/grpc-web+proto", format!("caps:{body}:as={auth}").into())
            }
            ("POST", "/cua.env.v1.StreamService/OpenMedia") => {
                let mut count = minted.lock().unwrap();
                *count += 1;
                let ticket = format!("media-{count}-for-{auth}");
                let mut message = string_field(1, "session-1");
                message.extend(string_field(2, &ticket));
                message.extend(string_field(4, &format!("/media?ticket={ticket}")));
                let mut answer = grpc_frame(0, &message);
                answer.extend(grpc_frame(0x80, b"grpc-status:0\r\n"));
                ("application/grpc-web+proto", answer)
            }
            _ => ("text/plain", b"private".to_vec()),
        };
        let status = if kind == "text/plain" { "404 Not Found" } else { "200 OK" };
        let reply = format!(
            "HTTP/1.1 {status}\r\ncontent-type: {kind}\r\ncontent-length: {}\r\n\r\n",
            answer.len()
        );
        if stream.write_all(reply.as_bytes()).is_err() || stream.write_all(&answer).is_err() {
            return;
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Cua: a stand-in `cua` CLI that answers from files in `$CUA_HOME` and notes each call.
// ---------------------------------------------------------------------------------------------

const CUA: &str = r#"#!/bin/sh
# A stand-in for Cua's `cua` CLI: it answers from files in $CUA_HOME and notes each call's
# arguments in `args.log` and the token it got in CUA_ENV_TOKEN in `tokens.log`.
cd "$CUA_HOME" || exit 1
printf '%s\n' "$*" >> args.log
printf '%s %s\n' "$4" "${CUA_ENV_TOKEN:-none}" >> tokens.log
case "$1 $2" in
  "spaces ls") cat spaces.json ;;
  "sb ls") cat sandboxes.json ;;
  "sb info")
    [ -f "endpoint-$3" ] || { echo "cua: no sandbox $3" >&2; exit 1; }
    printf '{"id":"%s","endpoints":{"env":"%s"}}\n' "$3" "$(cat "endpoint-$3")" ;;
  "spacesd call")
    [ "$CUA_ENV_TOKEN" = "$(cat token)" ] || { echo "cua: permission denied" >&2; exit 1; }
    printf '%s %s\n' "$4" "$5" >> bodies.log
    case "$4" in
      SystemService/CreateViewerTicket)
        policy=$(printf '%s' "$5" | sed 's/.*"policy":"\([A-Z_]*\)".*/\1/')
        who=$(printf '%s' "$5" | sed 's/.*"principal":{"id":"\([a-z]*\)".*/\1/')
        [ -f "slow-$who" ] && sleep 4
        base="ticket-$policy-$who"
        n=$(( $(cat "count-$base" 2>/dev/null || echo 0) + 1 ))
        echo "$n" > "count-$base"
        ticket=$base
        [ "$n" -gt 1 ] && ticket="$base-$n"
        expires=$(cat expires 2>/dev/null || echo 2099-01-01T00:00:00Z)
        printf '{"ticket":"%s","expiresAt":"%s","viewerPath":"/viewer/#ticket=%s"}\n' "$ticket" "$expires" "$ticket" ;;
      ComputerService/Screenshot)
        printf '{"image":"ZmFrZS1qcGVn","format":"IMAGE_FORMAT_JPEG","imageSize":{"width":1280,"height":800},"screenshotId":"shot-1"}\n' ;;
      *) printf '{"report":{}}\n' ;;
    esac ;;
  *) echo "cua: unknown command $*" >&2; exit 1 ;;
esac
"#;

struct Cua {
    home: tempfile::TempDir,
}

impl Cua {
    /// Cua with the local Space `studio` at `spacesd` and a relay to another machine, which isn't
    /// this machine's to share.
    fn new(spacesd: &Spacesd) -> Self {
        let home = tempfile::tempdir().unwrap();
        let cua = home.path().join("cua");
        fs::write(&cua, CUA).unwrap();
        fs::set_permissions(&cua, fs::Permissions::from_mode(0o755)).unwrap();
        let cua = Self { home };
        cua.write("token", TOKEN);
        cua.write(
            "spaces-credentials.json",
            &json!({ "local:studio": { "token": TOKEN } }).to_string(),
        );
        cua.set_spaces(&[("local:studio", "")]);
        cua.set_endpoint(&spacesd.url);
        cua
    }

    fn path(&self, name: &str) -> PathBuf {
        self.home.path().join(name)
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.path(name), text).unwrap();
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.path(name)).unwrap_or_default()
    }

    /// What `spaces ls` lists: `studio` with the power state `spaces ls` records, which is empty
    /// for a stopped local container, so the sandbox listing has the state.
    fn set_spaces(&self, spaces: &[(&str, &str)]) {
        let mut listed = vec![json!({ "id": "relay:0123abcd", "name": "someone-elses-mac", "os": "macos" })];
        let mut sandboxes = Vec::new();
        for &(id, state) in spaces {
            listed.push(json!({ "id": id, "name": "studio", "display_name": "studio",
                "os": "linux", "kind": "container" }));
            let state = if state.is_empty() { "running" } else { state };
            sandboxes.push(json!({ "id": id, "state": state }));
        }
        self.write("spaces.json", &json!({ "spaces": listed }).to_string());
        self.write("sandboxes.json", &Value::from(sandboxes).to_string());
    }

    fn set_endpoint(&self, url: &str) {
        self.write("endpoint-local:studio", url);
    }
}

// ---------------------------------------------------------------------------------------------
// The bridge, and how a teammate's viewer reaches it.
// ---------------------------------------------------------------------------------------------

struct Running {
    _home: tempfile::TempDir,
    child: Child,
}

impl Running {
    fn start(room: &Room, cua: &Cua, most_open: &str) -> Self {
        let home = tempfile::tempdir().unwrap();
        let config = json!({
            "url": room.url, "token": "ubt_test", "machineId": "m_1", "teamId": "t_1",
            "linkedBy": "julio", "afterSeq": 0,
            "limits": { "mostOpenAccess": most_open, "slots": 2, "longestProfileMs": 3_600_000 },
        });
        fs::write(home.path().join("bridge.json"), config.to_string()).unwrap();
        let child = Command::new(BRIDGE)
            .arg("run")
            .env("UPLINK_BRIDGE_HOME", home.path())
            .env_remove("UPLINK_BRIDGE_SOCKET")
            .env("HOME", home.path())
            .env("UPLINK_CUA", cua.path("cua"))
            .env("CUA_HOME", cua.home.path())
            .env("UPLINK_SPACE_GATEWAY_HOSTS", "127.0.0.1")
            .env("UPLINK_SPACE_GATEWAY_PORT", "0")
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        room.wait_for("Cua's Spaces", |m| m["type"] == "spaces_found");
        Self { _home: home, child }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn julio() -> Value {
    json!({ "memberId": "julio", "name": "Julio" })
}

fn ana() -> Value {
    json!({ "memberId": "ana", "name": "Ana" })
}

/// Shares `studio` as `space` and waits for the bridge's answer.
fn share(room: &Room, space: &str, space_ref: &str, access: &str) -> Value {
    room.push(json!({ "v": 1, "type": "share_space", "spaceId": space, "spaceRef": space_ref,
        "sharedBy": julio(), "access": access }));
    room.wait_for("the share's answer", |m| {
        (m["type"] == "space_shared" || m["type"] == "space_share_failed") && m["spaceId"] == space
    })
}

/// Asks Cua for its Spaces now, rather than waiting for the bridge's next look: sharing a Space
/// Cua doesn't know looks, and is refused once the look is done.
fn look(room: &Room, n: u32) {
    share(room, &format!("look-{n}"), "local:nowhere", "watch");
}

fn open_view(room: &Room, view: &str, viewer: Value, interactive: bool) -> Value {
    room.push(json!({ "v": 1, "type": "open_space_view", "spaceId": "space-1", "viewId": view,
        "viewer": viewer, "interactive": interactive }));
    room.wait_for("the view's answer", |m| {
        (m["type"] == "space_view_ready" || m["type"] == "space_view_failed") && m["viewId"] == view
    })
}

/// One request on a connection of its own, written as given so nothing normalizes the path.
fn http(base: &str, method: &str, path: &str, headers: &str, body: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(base.trim_start_matches("http://")).unwrap();
    let request = format!(
        "{method} {path} HTTP/1.1\r\nhost: gateway\r\nconnection: close\r\ncontent-length: {}\r\n{headers}\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).unwrap();
    let mut answer = Vec::new();
    let _ = stream.read_to_end(&mut answer);
    let answer = String::from_utf8_lossy(&answer).into_owned();
    let status = answer
        .get(9..12)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let body = answer.split_once("\r\n\r\n").map_or("", |(_, b)| b).to_owned();
    (status, body)
}

/// The view's route, without its `viewer/`.
fn route(view: &Value) -> String {
    view["path"]
        .as_str()
        .unwrap()
        .trim_end_matches("viewer/")
        .to_owned()
}

/// Calls `StreamService/OpenMedia` through a view's route, as Cua's viewer does, and gives the
/// socket path and media ticket it got.
fn open_media(base: &str, view: &Value, headers: &str) -> (String, String) {
    let path = format!("{}cua.env.v1.StreamService/OpenMedia", route(view));
    let (status, body) = http(base, "POST", &path, headers, "");
    assert_eq!(status, 200, "{body}");
    let at = body.find("/media?ticket=").expect("a media path");
    let socket: String = body[at..]
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || "/?=-_.".contains(*c))
        .collect();
    let ticket = socket.split_once('=').unwrap().1.to_owned();
    (socket, ticket)
}

/// Attaches a socket: the socket, or the status the upgrade was refused with.
fn attach(base: &str, view: &Value, socket: &str, protocols: Option<&str>) -> Result<tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<TcpStream>>, u16> {
    use tungstenite::client::IntoClientRequest;
    let url = format!(
        "{}{}{}",
        base.replace("http", "ws"),
        route(view).trim_end_matches('/'),
        socket
    );
    let mut request = url.into_client_request().unwrap();
    if let Some(protocols) = protocols {
        request
            .headers_mut()
            .insert("sec-websocket-protocol", protocols.parse().unwrap());
    }
    match tungstenite::connect(request) {
        Ok((ws, _)) => Ok(ws),
        Err(tungstenite::Error::Http(response)) => Err(response.status().as_u16()),
        Err(e) => panic!("the socket failed: {e}"),
    }
}

fn echoes(ws: &mut tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<TcpStream>>) -> bool {
    ws.send(Message::Text("frame".into())).is_ok()
        && matches!(ws.read(), Ok(Message::Text(text)) if text.as_str() == "echo:frame")
}

/// Whether the gateway closed the socket within a while.
fn closed(ws: &mut tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<TcpStream>>) -> bool {
    if let tungstenite::stream::MaybeTlsStream::Plain(stream) = ws.get_ref() {
        stream.set_read_timeout(Some(WAIT)).unwrap();
    }
    !matches!(ws.read(), Ok(Message::Text(_)))
}

fn gateway(shared: &Value) -> String {
    shared["gateway"][0].as_str().unwrap().to_owned()
}

fn setup(most_open: &str) -> (Room, Spacesd, Cua, Running) {
    let room = Room::start();
    let spacesd = Spacesd::start("Cua viewer");
    let cua = Cua::new(&spacesd);
    let bridge = Running::start(&room, &cua, most_open);
    (room, spacesd, cua, bridge)
}

// ---------------------------------------------------------------------------------------------

#[test]
fn only_a_space_cua_knows_here_is_shared_at_the_machines_limit_and_its_token_stays_out_of_cuas_arguments() {
    let (room, _spacesd, cua, _bridge) = setup("suggest");

    let found = room.of("spaces_found");
    assert_eq!(
        found[0]["spaces"],
        json!([{ "spaceRef": "local:studio", "name": "studio", "os": "linux", "kind": "container", "state": "running" }])
    );
    let relay = share(&room, "space-x", "relay:0123abcd", "watch");
    assert_eq!(relay["type"], "space_share_failed");
    assert_eq!(relay["reason"], "unknown_space");

    let shared = share(&room, "space-1", "local:studio", "open");
    assert_eq!(shared["type"], "space_shared");
    assert_eq!(shared["access"], "suggest");
    assert!(gateway(&shared).starts_with("http://127.0.0.1:"));
    // The room keeps its own level on the acknowledgement; the clamp is said apart.
    let clamped = room.wait_for("the clamp", |m| m["type"] == "space_access");
    assert_eq!(clamped["access"], "suggest");
    // Looking again found nothing new, so nothing new was reported.
    assert_eq!(room.of("spaces_found").len(), 1);
    open_view(&room, "view-1", julio(), true);

    assert!(cua.read("tokens.log").contains(&format!("SystemService/CreateViewerTicket {TOKEN}")));
    assert!(!cua.read("args.log").contains(TOKEN));
}

#[test]
fn only_the_driver_gets_an_interactive_view_and_every_call_carries_the_views_own_ticket() {
    let (room, spacesd, cua, _bridge) = setup("open");
    let base = gateway(&share(&room, "space-1", "local:studio", "drive"));

    let mine = open_view(&room, "view-julio", julio(), true);
    // The room asks for an interactive view for Ana, who doesn't drive: she gets one to watch.
    let hers = open_view(&room, "view-ana", ana(), true);

    assert_eq!(mine["interactive"], true);
    assert_eq!(mine["ticket"], "ticket-SESSION_POLICY_ALLOW_ACTIVATION-julio");
    assert_eq!(hers["interactive"], false);
    assert_eq!(hers["ticket"], "ticket-SESSION_POLICY_VIEW_ONLY-ana");
    let bodies = cua.read("bodies.log");
    assert!(bodies.contains(r#""ttl":"300s","policy":"SESSION_POLICY_ALLOW_ACTIVATION","clipboard":true"#));
    assert!(bodies.contains(r#""policy":"SESSION_POLICY_VIEW_ONLY","clipboard":false"#));

    let path = hers["path"].as_str().unwrap();
    assert!(path.starts_with("/v/") && path.ends_with("/viewer/"), "{path}");
    assert_eq!(http(&base, "GET", path, "", ""), (200, "<title>Cua viewer</title>".into()));
    // Whatever credential the page sends, the gateway calls cua-spacesd with this view's ticket.
    let forged = format!("x-cua-env-authorization: Bearer {}\r\nauthorization: Bearer {}\r\n", mine["ticket"].as_str().unwrap(), mine["ticket"].as_str().unwrap());
    let caps = format!("{}cua.env.v1.SystemService/GetCapabilities", route(&hers));
    assert_eq!(
        http(&base, "POST", &caps, &forged, "hi").1,
        "caps:hi:as=ticket-SESSION_POLICY_VIEW_ONLY-ana"
    );
    assert_eq!(http(&base, "GET", "/v/not-a-real-key-at-all/viewer/", "", "").0, 404);

    // The socket attaches only with a media ticket this route's own OpenMedia gave.
    let (socket, _) = open_media(&base, &hers, "");
    let (_, julios) = open_media(&base, &mine, "");
    assert_eq!(attach(&base, &hers, &format!("/media?ticket={julios}"), None).err(), Some(403));
    assert_eq!(attach(&base, &hers, "/media", Some(&format!("rcdp.v2, cua.ticket.{julios}"))).err(), Some(403));
    assert_eq!(attach(&base, &hers, "/media", None).err(), Some(403));
    let mut ws = attach(&base, &hers, &socket, None).unwrap();
    assert!(echoes(&mut ws));
    assert_eq!(spacesd.seen.lock().unwrap().media, [socket]);
}

#[test]
fn passing_the_wheel_cuts_the_old_drivers_socket_without_waiting_for_cua_and_below_drive_only_the_sharer_takes_it() {
    let (room, _spacesd, cua, _bridge) = setup("open");
    let base = gateway(&share(&room, "space-1", "local:studio", "suggest"));
    let view = open_view(&room, "view-julio", julio(), true);
    let (socket, _) = open_media(&base, &view, "");
    let mut ws = attach(&base, &view, &socket, None).unwrap();

    room.push(json!({ "v": 1, "type": "space_driver_changed", "spaceId": "space-1", "driver": ana() }));
    let rejected = room.wait_for("the change refused", |m| m["type"] == "space_rejected");
    assert_eq!(rejected["memberId"], "ana");
    assert_eq!(rejected["reason"], "driver_change_rejected");
    assert!(echoes(&mut ws));

    // Carl's ticket takes seconds to mint; the wheel moving behind it doesn't wait for it.
    cua.write("slow-carl", "");
    room.push(json!({ "v": 1, "type": "open_space_view", "spaceId": "space-1", "viewId": "view-carl",
        "viewer": { "memberId": "carl", "name": "Carl" }, "interactive": false }));
    room.push(json!({ "v": 1, "type": "change_space_access", "spaceId": "space-1", "access": "drive" }));
    room.push(json!({ "v": 1, "type": "space_driver_changed", "spaceId": "space-1", "driver": ana() }));

    assert!(closed(&mut ws));
    assert!(room.of("space_view_ready").iter().all(|m| m["viewId"] != "view-carl"));
    assert_eq!(http(&base, "GET", view["path"].as_str().unwrap(), "", "").0, 404);
    // Julio watches now: asking for an interactive view gets one to watch.
    assert_eq!(open_view(&room, "view-julio-2", julio(), true)["interactive"], false);
    room.wait_for("Carl's view", |m| m["type"] == "space_view_ready" && m["viewId"] == "view-carl");
}

#[test]
fn space_actions_run_in_order_only_for_the_driver_with_the_spaces_own_token() {
    let (room, _spacesd, cua, _bridge) = setup("open");
    share(&room, "space-1", "local:studio", "drive");

    let actions = [
        ("a1", ana(), json!({ "kind": "type", "text": "rm -rf /" })),
        ("a2", julio(), json!({ "kind": "screenshot" })),
        ("a3", julio(), json!({ "kind": "click", "x": 40, "y": 12, "screenshotId": "shot-1" })),
        ("a4", julio(), json!({ "kind": "key", "keys": ["ctrl", "s"] })),
        ("a5", julio(), json!({ "kind": "key", "keys": ["F13x"] })),
    ];
    for (id, from, action) in actions {
        room.push(json!({ "v": 1, "type": "space_action", "spaceId": "space-1", "actionId": id,
            "from": from, "action": action }));
    }

    let results = wait("every result", || {
        let results = room.of("space_action_result");
        (results.len() == 5).then_some(results)
    });
    let summary: Vec<(&str, bool, &str)> = results
        .iter()
        .map(|r| (r["actionId"].as_str().unwrap(), r["ok"] == true, r["error"].as_str().unwrap_or("")))
        .collect();
    assert_eq!(
        summary,
        [("a1", false, "not_driver"), ("a2", true, ""), ("a3", true, ""), ("a4", true, ""), ("a5", false, "invalid_action")]
    );
    let shot = &results[1]["screenshot"];
    assert_eq!((&shot["image"], &shot["format"], &shot["screenshotId"]), (&json!("ZmFrZS1qcGVn"), &json!("jpeg"), &json!("shot-1")));
    assert_eq!((shot["width"].as_f64(), shot["height"].as_f64()), (Some(1280.0), Some(800.0)));
    let bodies = cua.read("bodies.log");
    assert!(bodies.contains(r#"ComputerService/Pointer {"target":{"space":"COORDINATE_SPACE_SCREENSHOT","screenshotId":"shot-1"},"click":{"position":{"x":40,"y":12},"button":"MOUSE_BUTTON_LEFT"}}"#), "{bodies}");
    assert!(bodies.contains(r#"ComputerService/Keyboard {"press":{"key":{"character":"s"},"modifiers":["KEY_CONTROL"]}}"#), "{bodies}");
    assert!(!bodies.contains("rm -rf"));
    let tokens = cua.read("tokens.log");
    assert!(tokens.contains(&format!("ComputerService/Pointer {TOKEN}")));
}

#[test]
fn a_views_path_reaches_nothing_but_its_spaces_cua_spacesd_and_a_refused_upgrade_closes_the_connection() {
    let (room, spacesd, _cua, _bridge) = setup("open");
    let other = Spacesd::start("private");
    let base = gateway(&share(&room, "space-1", "local:studio", "drive"));
    let driving = open_view(&room, "view-1", julio(), true);
    let view = open_view(&room, "view-ana", ana(), false);
    let prefix = route(&view).trim_end_matches('/').to_owned();
    let elsewhere = other.url.trim_start_matches("http://");

    for path in [
        format!("///{elsewhere}/viewer/"),
        format!("//{elsewhere}/viewer/"),
        format!("/.//{elsewhere}/viewer/"),
        format!("/../../{elsewhere}"),
        format!("/%2F%2F{elsewhere}/viewer/"),
        "/viewer/..%2F..%2Fprivate".into(),
        "/files/anything".into(),
    ] {
        let (status, _) = http(&base, "GET", &format!("{prefix}{path}"), "", "");
        assert!([400, 404].contains(&status), "{path} answered {status}");
    }
    assert_eq!(http(&base, "POST", &format!("{prefix}/cua.env.v1.Other.Thing/Call"), "", "{}").0, 404);
    assert_eq!(other.seen.lock().unwrap().hits, 0);

    // A bad socket upgrade with a media ticket of this route, then a request smuggled behind it
    // with the old driver's ticket: the refusal closes the connection.
    let (socket, _) = open_media(&base, &view, "");
    let mut stream = TcpStream::connect(base.trim_start_matches("http://")).unwrap();
    let smuggled = format!(
        "GET {prefix}{socket} HTTP/1.1\r\nhost: x\r\nconnection: Upgrade\r\nupgrade: websocket\r\nsec-websocket-version: 99\r\nsec-websocket-key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\nPOST /cua.env.v1.ComputerService/Pointer HTTP/1.1\r\nhost: x\r\nx-cua-env-authorization: Bearer {}\r\ncontent-length: 2\r\n\r\n{{}}",
        driving["ticket"].as_str().unwrap()
    );
    stream.write_all(smuggled.as_bytes()).unwrap();
    stream.set_read_timeout(Some(WAIT)).unwrap();
    let mut answer = Vec::new();
    let _ = stream.read_to_end(&mut answer);
    let answer = String::from_utf8_lossy(&answer).to_lowercase();
    assert!(answer.starts_with("http/1.1 400"), "{answer}");
    assert!(answer.contains("connection: close"), "{answer}");
    thread::sleep(Duration::from_millis(200));
    assert!(spacesd.seen.lock().unwrap().after_refusal.is_empty());
}

#[test]
fn a_shared_space_ends_when_sharing_stops_when_cua_drops_it_or_when_the_room_unshares_it() {
    let (room, _spacesd, cua, _bridge) = setup("open");
    let base = gateway(&share(&room, "space-1", "local:studio", "drive"));
    let view = open_view(&room, "view-julio", julio(), true);
    let ended = |space: &str| {
        room.wait_for("the Space ending", |m| m["type"] == "space_ended" && m["spaceId"] == space)["reason"].clone()
    };

    room.push(json!({ "v": 1, "type": "stop_sharing" }));
    assert_eq!(ended("space-1"), "stopped");
    assert_eq!(http(&base, "GET", view["path"].as_str().unwrap(), "", "").0, 404);
    assert_eq!(share(&room, "space-2", "local:studio", "watch")["reason"], "sharing_stopped");

    room.push(json!({ "v": 1, "type": "resume_sharing" }));
    assert_eq!(share(&room, "space-3", "local:studio", "watch")["type"], "space_shared");
    cua.set_spaces(&[]);
    look(&room, 1);
    assert_eq!(ended("space-3"), "gone");
    assert_eq!(room.of("spaces_found").last().unwrap()["spaces"], json!([]));

    cua.set_spaces(&[("local:studio", "")]);
    assert_eq!(share(&room, "space-4", "local:studio", "watch")["type"], "space_shared");
    room.push(json!({ "v": 1, "type": "unshare_space", "spaceId": "space-4" }));
    assert_eq!(ended("space-4"), "stopped");
}

#[test]
fn a_space_stopped_in_cua_refuses_views_and_actions_and_comes_back_at_its_new_address() {
    let (room, _spacesd, cua, _bridge) = setup("open");
    let base = gateway(&share(&room, "space-1", "local:studio", "drive"));
    let view = open_view(&room, "view-julio", julio(), true);
    let power = || -> Vec<Value> { room.of("space_power").iter().map(|m| m["state"].clone()).collect() };

    // `spaces ls` leaves a stopped local container's state empty; only the sandbox listing has it.
    cua.set_spaces(&[("local:studio", "stopped")]);
    look(&room, 1);
    assert_eq!(power(), ["stopped"]);
    assert_eq!(room.of("spaces_found").last().unwrap()["spaces"][0]["state"], "stopped");
    assert_eq!(http(&base, "GET", view["path"].as_str().unwrap(), "", "").0, 404);
    assert_eq!(open_view(&room, "view-2", julio(), true)["reason"], "space_stopped");
    room.push(json!({ "v": 1, "type": "space_action", "spaceId": "space-1", "actionId": "a1",
        "from": julio(), "action": { "kind": "screenshot" } }));
    let refused = room.wait_for("the action refused", |m| m["type"] == "space_action_result");
    assert_eq!(refused["error"], "space_stopped");

    // It runs again, at another address.
    let moved = Spacesd::start("Space B");
    cua.set_endpoint(&moved.url);
    cua.set_spaces(&[("local:studio", "")]);
    look(&room, 2);
    wait("it running again", || (power().len() == 2).then_some(()));
    let view = open_view(&room, "view-3", julio(), true);
    assert_eq!(view["interactive"], true);
    assert_eq!(http(&base, "GET", view["path"].as_str().unwrap(), "", "").1, "<title>Space B</title>");
    look(&room, 3);
    assert_eq!(power(), ["stopped", "running"]);
    assert!(room.of("space_ended").is_empty());
}

#[test]
fn a_views_ticket_is_renewed_before_it_ends_and_the_video_keeps_playing() {
    let (room, _spacesd, cua, _bridge) = setup("open");
    // Tickets Cua says end in 61 seconds, so the bridge renews them a minute early: at once.
    let soon = jiff::Timestamp::now() + jiff::SignedDuration::from_secs(61);
    cua.write("expires", &soon.to_string());
    let base = gateway(&share(&room, "space-1", "local:studio", "drive"));
    let view = open_view(&room, "view-ana", ana(), false);
    // The renewed ticket lasts, so it is the only renewal.
    cua.write("expires", "2099-01-01T00:00:00Z");
    let (socket, _) = open_media(&base, &view, "");
    let mut ws = attach(&base, &view, &socket, None).unwrap();

    let renewed = room.wait_for("the renewal", |m| m["type"] == "space_view_renewed");
    assert_eq!(renewed["viewId"], "view-ana");

    let caps = format!("{}cua.env.v1.SystemService/GetCapabilities", route(&view));
    assert_eq!(http(&base, "POST", &caps, "", "x").1, "caps:x:as=ticket-SESSION_POLICY_VIEW_ONLY-ana-2");
    assert!(echoes(&mut ws));
    room.push(json!({ "v": 1, "type": "close_space_view", "spaceId": "space-1", "viewId": "view-ana" }));
    assert!(closed(&mut ws));
}
