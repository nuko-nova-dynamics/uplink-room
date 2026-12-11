//! `uplink bridge-board` between a fixture Vercel Board and a fixture room on this computer: the
//! room answers HTTP calls and live queries over a Convex WebSocket, the Board answers its REST
//! calls and long-polls `GET /events`.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// The room member the bridge's agent key belongs to.
const BRIDGE: &str = "mem_bridge";
/// The Board actor of the bridge's Board token.
const BOARD_BRIDGE: &str = "actor_bridge";

#[derive(Clone)]
struct RoomMessage {
    id: String,
    seq: u64,
    author: String,
    body: String,
    reply_to: Option<String>,
    reactions: Vec<(String, Vec<String>)>,
    key: Option<String>,
}

#[derive(Clone)]
struct BoardMessage {
    id: String,
    actor: String,
    author: String,
    text: String,
    re: Option<String>,
    deleted: bool,
}

#[derive(Default)]
struct World {
    room: Vec<RoomMessage>,
    head: u64,
    board: Vec<BoardMessage>,
    events: Vec<Value>,
    /// Room writes, as (function, args).
    room_writes: Vec<(String, Value)>,
    /// Board writes, as (path, body).
    board_writes: Vec<(String, Value)>,
    version: u64,
}

impl World {
    fn room_post(&mut self, author: &str, body: &str, reply_to: Option<&str>) -> String {
        // A reply to a reply joins its thread, as in the room.
        let reply_to = reply_to.map(|id| {
            let target = self.room.iter().find(|m| m.id == id).unwrap();
            target.reply_to.clone().unwrap_or_else(|| id.to_owned())
        });
        let reply_to = reply_to.as_deref();
        self.head += 1;
        let id = format!("m{}", self.head);
        self.room.push(RoomMessage {
            id: id.clone(),
            seq: self.head,
            author: author.into(),
            body: body.into(),
            reply_to: reply_to.map(str::to_owned),
            reactions: Vec::new(),
            key: None,
        });
        id
    }

    fn room_message(&mut self, id: &str) -> Option<&mut RoomMessage> {
        self.room.iter_mut().find(|m| m.id == id)
    }

    fn react(&mut self, id: &str, emoji: &str, member: &str, add: bool) {
        let Some(message) = self.room_message(id) else {
            return;
        };
        match message.reactions.iter_mut().find(|(e, _)| e == emoji) {
            Some((_, members)) => {
                members.retain(|m| m != member);
                if add {
                    members.push(member.into());
                }
            }
            None if add => message.reactions.push((emoji.into(), vec![member.into()])),
            None => {}
        }
        message.reactions.retain(|(_, members)| !members.is_empty());
    }

    fn board_message(&mut self, id: &str) -> &mut BoardMessage {
        self.board.iter_mut().find(|m| m.id == id).unwrap()
    }

    fn board_post(&mut self, actor: &str, author: &str, text: &str, re: Option<&str>) -> String {
        let id = format!("b{}", self.board.len() + 1);
        self.board.push(BoardMessage {
            id: id.clone(),
            actor: actor.into(),
            author: author.into(),
            text: text.into(),
            re: re.map(str::to_owned),
            deleted: false,
        });
        self.message_event("message.posted", &id, actor);
        id
    }

    fn message_event(&mut self, kind: &str, id: &str, actor: &str) {
        let m = self.board_message(id).clone();
        let message = json!({ "id": m.id, "text": m.text, "re": m.re, "deleted": m.deleted,
            "by": { "actor": m.actor }, "author": { "id": m.actor, "name": m.author } });
        self.event(json!({ "type": kind, "actor": { "id": actor },
            "payload": { "id": m.id, "text": m.text }, "message": message }));
    }

    fn reaction_event(&mut self, id: &str, emoji: &str, actor: &str, added: bool) {
        let kind = if added {
            "reaction.added"
        } else {
            "reaction.removed"
        };
        self.event(
            json!({ "type": kind, "actor": { "id": actor, "name": actor },
            "payload": { "id": id, "emoji": emoji, "by": { "actor": actor } } }),
        );
    }

    fn event(&mut self, mut event: Value) {
        event["cursor"] = json!((self.events.len() + 1).to_string());
        self.events.push(event);
    }
}

fn view(m: &RoomMessage) -> Value {
    let reactions: Vec<Value> = m
        .reactions
        .iter()
        .map(|(emoji, members)| {
            json!({ "emoji": emoji, "count": members.len(), "mine": members.iter().any(|x| x == BRIDGE),
                "names": members })
        })
        .collect();
    json!({ "messageId": m.id, "body": m.body, "replyTo": m.reply_to, "deletedAt": null,
        "author": { "name": m.author }, "reactions": reactions })
}

/// A room query's current result.
fn query(world: &World, function: &str, args: &Value) -> Value {
    let limit = args["limit"].as_f64().unwrap_or(50.0) as usize;
    let last = |items: Vec<&RoomMessage>| -> Vec<Value> {
        let skip = items.len().saturating_sub(limit);
        items.into_iter().skip(skip).map(view).collect()
    };
    match function {
        "messages.feed" => {
            let after = args["afterSeq"].as_f64().map(|n| n as u64);
            let mut rows: Vec<&RoomMessage> = world
                .room
                .iter()
                .filter(|m| after.is_none_or(|after| m.seq > after))
                .collect();
            if after.is_none() {
                rows.drain(..rows.len().saturating_sub(limit));
            }
            rows.truncate(limit);
            let messages: Vec<Value> = rows
                .iter()
                .map(|m| {
                    json!({ "messageId": m.id, "seq": m.seq, "body": m.body, "replyTo": m.reply_to,
                        "author": { "memberId": m.author, "name": m.author, "kind": "person" },
                        "attachmentCount": 0, "at": 0 })
                })
                .collect();
            json!({ "channelId": "c1", "lastSeq": world.head, "nextSeq": world.head,
                "hasMore": false, "messages": messages })
        }
        "messages.list" => json!(last(
            world.room.iter().filter(|m| m.reply_to.is_none()).collect()
        )),
        "messages.replies" => {
            let root = args["messageId"].as_str();
            json!(last(
                world
                    .room
                    .iter()
                    .filter(|m| m.reply_to.as_deref() == root)
                    .collect()
            ))
        }
        "messages.get" => {
            let id = args["messageId"].as_str();
            world
                .room
                .iter()
                .find(|m| Some(m.id.as_str()) == id)
                .map_or(Value::Null, view)
        }
        other => panic!("unexpected room query {other}"),
    }
}

fn room_call(world: &mut World, function: &str, args: &Value) -> Value {
    if !function.starts_with("messages.")
        || matches!(function, "messages.feed" | "messages.list" | "messages.get")
    {
        return query(world, function, args);
    }
    world.room_writes.push((function.into(), args.clone()));
    let id = args["messageId"].as_str().unwrap_or("").to_owned();
    match function {
        "messages.post" => {
            let key = args["idempotencyKey"].as_str();
            if let Some(m) = world
                .room
                .iter()
                .find(|m| m.key.is_some() && m.key.as_deref() == key)
            {
                return json!(m.id);
            }
            let id = world.room_post(
                BRIDGE,
                args["body"].as_str().unwrap(),
                args["replyTo"].as_str(),
            );
            world.room.last_mut().unwrap().key = key.map(str::to_owned);
            json!(id)
        }
        "messages.edit" => {
            world.room_message(&id).unwrap().body = args["body"].as_str().unwrap().into();
            Value::Null
        }
        "messages.delete" => {
            world.room.retain(|m| m.id != id);
            Value::Null
        }
        "messages.react" | "messages.unreact" => {
            let emoji = args["emoji"].as_str().unwrap();
            world.react(&id, emoji, BRIDGE, function == "messages.react");
            Value::Null
        }
        other => panic!("unexpected room call {other}"),
    }
}

fn board_call(world: &mut World, method: &str, path: &str, body: &Value) -> Value {
    let (route, query) = path.split_once('?').unwrap_or((path, ""));
    let params: HashMap<&str, &str> = query.split('&').filter_map(|p| p.split_once('=')).collect();
    if method == "GET" {
        return match route {
            "/me" => json!({ "actor": BOARD_BRIDGE }),
            "/events" if params.contains_key("last") => {
                json!({ "events": [], "cursor": world.events.len().to_string() })
            }
            "/events" => {
                assert_eq!(params["channel"], "dev");
                let after: usize = params["after"].parse().unwrap();
                json!({ "events": world.events[after.min(world.events.len())..], "cursor": world.events.len().to_string() })
            }
            other => panic!("unexpected Board GET {other}"),
        };
    }
    world.board_writes.push((route.into(), body.clone()));
    let parts: Vec<&str> = route.trim_start_matches('/').split('/').collect();
    match parts.as_slice() {
        ["messages"] => {
            if body["channel"].is_string() {
                assert_eq!(body["channel"], "dev");
            }
            let text = body["text"].as_str().unwrap();
            let id = world.board_post(BOARD_BRIDGE, "Uplink bridge", text, body["re"].as_str());
            json!({ "message": { "id": id, "by": { "actor": BOARD_BRIDGE } } })
        }
        ["messages", id, "edit"] => {
            world.board_message(id).text = body["text"].as_str().unwrap().into();
            world.message_event("message.edited", id, BOARD_BRIDGE);
            json!({ "ok": true })
        }
        ["messages", id, "delete"] => {
            world.board_message(id).deleted = true;
            world.message_event("message.deleted", id, BOARD_BRIDGE);
            json!({ "ok": true })
        }
        ["messages", id, "reactions"] => {
            let emoji = body["emoji"].as_str().unwrap();
            world.reaction_event(id, emoji, BOARD_BRIDGE, body["remove"] != true);
            json!({ "ok": true })
        }
        other => panic!("unexpected Board POST {other:?}"),
    }
}

type Shared = Arc<(Mutex<World>, Condvar)>;

/// The two fixtures and what they hold.
struct Fixture {
    shared: Shared,
    room_url: String,
    board_url: String,
}

impl Fixture {
    fn start() -> Self {
        let shared: Shared = Arc::default();
        let (socket, site) = site_and_socket();
        let board = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let room_url = format!("http://{}", site.local_addr().unwrap());
        let board_url = format!("http://{}", board.local_addr().unwrap());
        for (listener, is_board) in [(site, false), (board, true)] {
            let shared = shared.clone();
            thread::spawn(move || {
                for stream in listener.incoming() {
                    let shared = shared.clone();
                    thread::spawn(move || serve_http(stream.unwrap(), &shared, is_board));
                }
            });
        }
        let live = shared.clone();
        thread::spawn(move || {
            for stream in socket.incoming() {
                let shared = live.clone();
                thread::spawn(move || serve_live(stream.unwrap(), &shared));
            }
        });
        Self {
            shared,
            room_url,
            board_url,
        }
    }

    /// Changes the world as a person would, and lets watchers and long polls see it.
    fn act<R>(&self, change: impl FnOnce(&mut World) -> R) -> R {
        let (world, changed) = &*self.shared;
        let mut world = world.lock().unwrap();
        let result = change(&mut world);
        world.version += 1;
        changed.notify_all();
        result
    }

    fn read<R>(&self, look: impl FnOnce(&World) -> R) -> R {
        look(&self.shared.0.lock().unwrap())
    }

    /// Waits until `look` finds what it is after.
    fn until<R>(&self, what: &str, look: impl Fn(&World) -> Option<R>) -> R {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if let Some(found) = self.read(&look) {
                return found;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn bridge(&self, home: &Path, extra: &[&str]) -> Bridge {
        let mut command = Command::new(env!("CARGO_BIN_EXE_uplink"));
        for name in [
            "CLAUDE_CODE_SESSION_ID",
            "CODEX_THREAD_ID",
            "BOARD_TOKEN",
            "HTTP_PROXY",
            "http_proxy",
            "HTTPS_PROXY",
            "https_proxy",
            "ALL_PROXY",
            "all_proxy",
        ] {
            command.env_remove(name);
        }
        let mut child = command
            .env("HOME", home)
            .env("UPLINK_HOME", home)
            .env("UPLINK_URL", &self.room_url)
            .env("UPLINK_AGENT_KEY", "urk_bridge")
            .env("NO_PROXY", "*")
            .args([
                "bridge-board",
                "--json",
                "--board-url",
                &self.board_url,
                "--board-channel",
                "dev",
                "--channel",
                "c1",
                "--board-token",
                "bt_bridge",
            ])
            .args(extra)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (lines, printed) = mpsc::channel();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        thread::spawn(move || {
            for line in stdout.lines().map_while(Result::ok) {
                let _ = lines.send(serde_json::from_str::<Value>(&line).unwrap());
            }
        });
        let mut bridge = Bridge {
            child,
            printed,
            early: VecDeque::new(),
        };
        // Changes copied while catching up are printed before it is ready.
        loop {
            let line = bridge
                .printed
                .recv_timeout(Duration::from_secs(15))
                .expect("the bridge got ready");
            if line["type"] == "ready" {
                return bridge;
            }
            bridge.early.push_back(line);
        }
    }
}

struct Bridge {
    child: Child,
    printed: mpsc::Receiver<Value>,
    early: VecDeque<Value>,
}

impl Bridge {
    fn next(&mut self) -> Value {
        if let Some(line) = self.early.pop_front() {
            return line;
        }
        self.printed
            .recv_timeout(Duration::from_secs(15))
            .expect("the bridge printed a line")
    }

    /// The next `synced` line with this direction and action.
    fn synced(&mut self, direction: &str, action: &str) -> Value {
        loop {
            let line = self.next();
            if line["direction"] == direction && line["action"] == action {
                return line;
            }
        }
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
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

fn serve_http(stream: TcpStream, shared: &Shared, is_board: bool) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut line = String::new();
    // A bridge killed mid-connect can open a connection and close it unsent:
    // that is no request, so answer nothing rather than read it as one.
    if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
        return;
    }
    let mut words = line.split_whitespace();
    let (method, path) = (
        words.next().unwrap_or("").to_owned(),
        words.next().unwrap_or("").to_owned(),
    );
    let mut length = 0;
    loop {
        let mut header = String::new();
        reader.read_line(&mut header).unwrap();
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        let (name, value) = header.split_once(':').unwrap();
        if name.eq_ignore_ascii_case("content-length") {
            length = value.trim().parse().unwrap();
        }
        if name.eq_ignore_ascii_case("authorization") {
            let expected = if is_board {
                "Bearer bt_bridge"
            } else {
                "Bearer urk_bridge"
            };
            assert_eq!(value.trim(), expected);
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let (world, changed) = &**shared;
    let mut world = world.lock().unwrap();
    let reply = if is_board {
        // A long poll waits for an event after its cursor.
        let deadline = Instant::now() + Duration::from_secs(2);
        while path.starts_with("/events?") && !path.contains("wait=0") && !path.contains("last=1") {
            let after: usize = path
                .split("after=")
                .nth(1)
                .unwrap()
                .split('&')
                .next()
                .unwrap()
                .parse()
                .unwrap();
            let left = deadline.saturating_duration_since(Instant::now());
            if world.events.len() > after || left.is_zero() {
                break;
            }
            world = changed.wait_timeout(world, left).unwrap().0;
        }
        board_call(&mut world, &method, &path, &body)
    } else {
        assert_eq!(path, "/api/v1/call");
        let function = body["fn"].as_str().unwrap();
        json!({ "ok": true, "result": room_call(&mut world, function, &body["args"]) })
    };
    world.version += 1;
    changed.notify_all();
    drop(world);
    let reply = reply.to_string();
    let mut stream = stream;
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
        reply.len()
    );
}

/// A Convex sync connection: answers each change to the query set, and sends every query whose
/// result changed after each change to the world.
fn serve_live(stream: TcpStream, shared: &Shared) {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use tungstenite::{Error, Message};
    let Ok(mut peer) = tungstenite::accept(stream) else {
        return;
    };
    peer.get_ref()
        .set_read_timeout(Some(Duration::from_millis(20)))
        .unwrap();
    let mut queries: HashMap<u64, (String, Value)> = HashMap::new();
    let mut sent: HashMap<u64, Value> = HashMap::new();
    let (mut query_set, mut ts, mut seen) = (0u64, 0u64, u64::MAX);
    let version = |set: u64, ts: u64| json!({ "querySet": set, "identity": 0, "ts": STANDARD.encode(ts.to_le_bytes()) });
    loop {
        let mut modifications = Vec::new();
        let mut new_set = query_set;
        match peer.read() {
            Ok(Message::Text(text)) => {
                let message: Value = serde_json::from_str(&text).unwrap();
                if message["type"] == "ModifyQuerySet" {
                    new_set = message["newVersion"].as_u64().unwrap();
                    for change in message["modifications"].as_array().unwrap() {
                        let id = change["queryId"].as_u64().unwrap();
                        if change["type"] == "Add" {
                            let call = &change["args"][0];
                            queries.insert(
                                id,
                                (call["fn"].as_str().unwrap().into(), call["args"].clone()),
                            );
                        } else {
                            queries.remove(&id);
                            sent.remove(&id);
                            modifications.push(json!({ "type": "QueryRemoved", "queryId": id }));
                        }
                    }
                }
            }
            Ok(Message::Close(_)) => return,
            Ok(_) => {}
            Err(Error::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => return,
        }
        let world = shared.0.lock().unwrap();
        if new_set != query_set || world.version != seen {
            seen = world.version;
            for (id, (function, args)) in &queries {
                let value = query(&world, function, args);
                if sent.get(id) != Some(&value) {
                    modifications.push(
                        json!({ "type": "QueryUpdated", "queryId": id, "logLines": [],
                        "journal": null, "value": value }),
                    );
                    sent.insert(*id, value);
                }
            }
        }
        drop(world);
        if new_set != query_set || !modifications.is_empty() {
            let frame = json!({ "type": "Transition", "startVersion": version(query_set, ts),
                "endVersion": version(new_set, ts + 1), "modifications": modifications });
            query_set = new_set;
            ts += 1;
            if peer.send(Message::Text(frame.to_string().into())).is_err() {
                return;
            }
        }
    }
}

fn home() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

#[test]
fn posts_and_thread_replies_cross_both_ways_once() {
    let fixture = Fixture::start();
    fixture.act(|w| w.room_post("Ada", "said before the bridge started", None));
    let home = home();
    let mut bridge = fixture.bridge(home.path(), &["--mention", "mem_lead"]);

    let board_post = fixture.act(|w| w.board_post("actor_bo", "Bo", "ship it?", None));
    let line = bridge.synced("board_to_room", "posted");
    assert_eq!(line["boardMessageId"], board_post);
    let copy = fixture.until("the room copy", |w| {
        w.room
            .iter()
            .find(|m| m.author == BRIDGE)
            .map(|m| (m.id.clone(), m.body.clone(), m.key.clone()))
    });
    assert_eq!(
        copy.1,
        "<@mem_lead> **Bo** (via Vercel Board #dev): ship it?"
    );
    assert!(copy.2.unwrap().starts_with("board:"));

    fixture.act(|w| w.room_post("Ada", "yes, after lunch", Some(&copy.0)));
    let line = bridge.synced("room_to_board", "posted");
    assert_eq!(line["boardParentId"], board_post);
    let reply = fixture.read(|w| w.board.last().cloned().unwrap());
    assert_eq!(reply.text, "**Ada** (via Uplink Room): yes, after lunch");
    assert_eq!(reply.re.as_deref(), Some(board_post.as_str()));

    fixture.act(|w| w.board_post("actor_bo", "Bo", "great", Some(&reply.id)));
    bridge.synced("board_to_room", "posted");
    let threaded = fixture.until("the reply's room copy", |w| {
        w.room
            .iter()
            .find(|m| m.body.ends_with("great"))
            .map(|m| m.reply_to.clone())
    });
    assert_eq!(threaded.as_deref(), Some(copy.0.as_str()));

    // Nothing comes back around: each side has the two people's messages and two copies.
    thread::sleep(Duration::from_millis(500));
    fixture.read(|w| {
        assert_eq!(
            w.room.len(),
            4,
            "the message from before, Bo's two, Ada's reply"
        );
        assert_eq!(w.board.len(), 3, "Bo's two and Ada's reply");
        assert!(!w.board.iter().any(|m| m.text.contains("said before")));
    });
}

#[test]
fn edits_deletes_and_reactions_follow_the_message() {
    let fixture = Fixture::start();
    let home = home();
    let mut bridge = fixture.bridge(home.path(), &[]);
    let from_board = fixture.act(|w| w.board_post("actor_bo", "Bo", "draft", None));
    bridge.synced("board_to_room", "posted");
    let from_room = fixture.act(|w| w.room_post("Ada", "first take", None));
    bridge.synced("room_to_board", "posted");
    let (board_copy, room_copy) = fixture.read(|w| {
        let board_copy = w
            .board
            .iter()
            .find(|m| m.actor == BOARD_BRIDGE)
            .unwrap()
            .id
            .clone();
        let room_copy = w
            .room
            .iter()
            .find(|m| m.author == BRIDGE)
            .unwrap()
            .id
            .clone();
        (board_copy, room_copy)
    });

    fixture.act(|w| {
        w.board_message(&from_board).text = "final".into();
        w.message_event("message.edited", &from_board, "actor_bo");
    });
    bridge.synced("board_to_room", "edited");
    let body = fixture.read(|w| {
        w.room
            .iter()
            .find(|m| m.id == room_copy)
            .unwrap()
            .body
            .clone()
    });
    assert_eq!(body, "**Bo** (via Vercel Board #dev): final");

    fixture.act(|w| w.room_message(&from_room).unwrap().body = "second take".into());
    bridge.synced("room_to_board", "edited");
    let text = fixture.read(|w| {
        w.board
            .iter()
            .find(|m| m.id == board_copy)
            .unwrap()
            .text
            .clone()
    });
    assert_eq!(text, "**Ada** (via Uplink Room): second take");

    // A Board person's reaction on Ada's message, and a room person's on Bo's.
    fixture.act(|w| w.reaction_event(&board_copy, "+1", "actor_bo", true));
    let line = bridge.synced("board_to_room", "reaction_added");
    assert_eq!(line["emoji"], "👍");
    fixture.act(|w| w.react(&room_copy, "🎉", "mem_ada", true));
    let line = bridge.synced("room_to_board", "reaction_added");
    assert_eq!(line["emoji"], "🎉");
    fixture.read(|w| {
        let reactions = &w.room.iter().find(|m| m.id == from_room).unwrap().reactions;
        assert_eq!(reactions, &[("👍".to_owned(), vec![BRIDGE.to_owned()])]);
        assert!(w.board_writes.iter().any(|(path, body)| {
            *path == format!("/messages/{from_board}/reactions") && body["emoji"] == "party"
        }));
    });
    // The bridge's own reactions don't come back as new ones.
    fixture.act(|w| w.reaction_event(&board_copy, "+1", "actor_bo", false));
    bridge.synced("board_to_room", "reaction_removed");
    fixture.until("the room reaction to go", |w| {
        let m = w.room.iter().find(|m| m.id == from_room).unwrap();
        m.reactions.is_empty().then_some(())
    });

    fixture.act(|w| w.room.retain(|m| m.id != from_room));
    bridge.synced("room_to_board", "deleted");
    assert!(fixture.read(|w| w.board.iter().find(|m| m.id == board_copy).unwrap().deleted));

    fixture.act(|w| {
        w.board_message(&from_board).deleted = true;
        w.message_event("message.deleted", &from_board, "actor_bo");
    });
    bridge.synced("board_to_room", "deleted");
    assert!(fixture.read(|w| w.room.iter().all(|m| m.id != room_copy)));

    thread::sleep(Duration::from_millis(500));
    fixture.read(|w| {
        let writes: Vec<&str> = w.room_writes.iter().map(|(f, _)| f.as_str()).collect();
        assert_eq!(
            writes,
            [
                "messages.post",
                "messages.edit",
                "messages.react",
                "messages.unreact",
                "messages.delete"
            ]
        );
        let posts = w
            .board_writes
            .iter()
            .filter(|(path, _)| path == "/messages")
            .count();
        assert_eq!(posts, 1);
    });
}

#[test]
fn a_restart_with_the_state_file_copies_what_was_missed_and_nothing_twice() {
    let fixture = Fixture::start();
    let home = home();
    let state = home.path().join("board-state.json");
    let state_arg = state.to_str().unwrap().to_owned();
    let mut bridge = fixture.bridge(home.path(), &["--state-file", &state_arg]);
    fixture.act(|w| w.board_post("actor_bo", "Bo", "one", None));
    bridge.synced("board_to_room", "posted");
    fixture.act(|w| w.room_post("Ada", "two", None));
    bridge.synced("room_to_board", "posted");
    drop(bridge);

    // Said while the bridge was stopped.
    fixture.act(|w| {
        w.board_post("actor_bo", "Bo", "three", None);
        w.room_post("Ada", "four", None);
    });
    let mut bridge = fixture.bridge(home.path(), &["--state-file", &state_arg]);
    bridge.synced("board_to_room", "posted");
    bridge.synced("room_to_board", "posted");
    thread::sleep(Duration::from_millis(500));
    fixture.read(|w| {
        let room: Vec<&str> = w.room.iter().map(|m| m.body.as_str()).collect();
        assert_eq!(
            room,
            [
                "**Bo** (via Vercel Board #dev): one",
                "two",
                "four",
                "**Bo** (via Vercel Board #dev): three",
            ]
        );
        let board: Vec<&str> = w.board.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(
            board,
            [
                "one",
                "**Ada** (via Uplink Room): two",
                "three",
                "**Ada** (via Uplink Room): four",
            ]
        );
    });
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&state).unwrap()).unwrap();
    assert_eq!(saved["records"].as_array().unwrap().len(), 4);
}

#[test]
fn says_which_parts_are_not_in_rust_yet() {
    let home = home();
    let run = |extra: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_uplink"))
            .env("HOME", home.path())
            .env("UPLINK_HOME", home.path())
            .env_remove("UPLINK_AGENT_KEY")
            .args([
                "bridge-board",
                "--json",
                "--board-url",
                "http://127.0.0.1:9",
                "--board-channel",
                "dev",
                "--channel",
                "c1",
            ])
            .args(extra)
            .output()
            .unwrap();
        assert!(!output.status.success());
        let error: Value = serde_json::from_slice(&output.stderr).unwrap();
        error["error"]["code"].as_str().unwrap().to_owned()
    };
    assert_eq!(run(&["--tasks"]), "not_yet");
    assert_eq!(run(&["--max-attachment-mb", "5"]), "not_yet");
    assert_eq!(run(&["--max-attachment-mb", "51"]), "usage");
    assert_eq!(run(&["--project", "p1"]), "usage");
}
