//! The Notetaker against a fixture room: the Room API over HTTP and its live queries over Convex's
//! sync protocol, with a stand-in for the call's media, a transcriber that knows what each frame
//! level says, and a shell summarizer with a fixed answer. Nothing joins a real call or loads a
//! model. The summarizer runs under `sh`, so these run on Unix.
#![cfg(unix)]

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use base64::Engine;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep};
use tungstenite::Message;
use uplink_core::room::RoomClient;
use uplink_notetaker::media::{Heard, Media};
use uplink_notetaker::notetaker::Notetaker;
use uplink_notetaker::summary::Summarizer;
use uplink_notetaker::transcribe::{Hints, Transcriber, Transcription};
use uplink_notetaker::utterances::{DEFAULT_THRESHOLD, Utterance};

/// Long enough for a flush (every 3 s) or a first heartbeat (after 20 s) to happen.
const WAIT: Duration = Duration::from_secs(10);
const HEARTBEAT_WAIT: Duration = Duration::from_secs(30);

/// What the stand-in transcriber hears at each frame level: level `2000 + 1000 * i` says `SAID[i]`.
const SAID: [&str; 3] = [
    "We ship on Friday, everyone agrees.",
    "Ana, can you take the save slot bug?",
    "Sure, I'll fix the save slot bug.",
];

/// The summarizer's answer for a call that said `SAID`.
const ANSWER: &str = r#"{"outcome":{"text":"We ship on Friday.","lines":[1]},"tasks":[{"title":"Fix the save slot bug","owner":"Ana","lines":[2,3]}]}"#;

#[derive(Default)]
struct State {
    /// Every Room API call, and the stand-in media's joins and leaves, in order.
    log: Vec<(String, Value)>,
    /// What the room's queries answer, by [`query`]. A change reaches the live watches of it.
    answers: HashMap<String, Value>,
    version: u64,
    lease_held: bool,
    /// Errors the room answers a function with, in order, before answering it normally again.
    failures: HashMap<String, VecDeque<(u16, &'static str)>>,
    /// Each call's transcript as the room keeps it.
    transcripts: HashMap<String, Vec<Value>>,
    joins: u64,
    /// The live queries opened, by [`query`].
    watched: Vec<String>,
}

/// How the room names a query: its function, and the call it's about.
fn query(function: &str, args: &Value) -> String {
    match args["callId"].as_str() {
        Some(call) => format!("{function}:{call}"),
        None => function.to_owned(),
    }
}

fn member(id: &str) -> Value {
    let (name, kind) = match id {
        "ana" => ("Ana García", "person"),
        "julio" => ("Julio", "person"),
        "marta" => ("Marta Vidal", "person"),
        _ => ("Notetaker", "agent"),
    };
    json!({ "memberId": id, "name": name, "kind": kind })
}

/// A call's view with these people in it, besides the Notetaker. Ana and Julio have been in it.
fn view(call: &str, people: &[&str], ended: bool) -> Value {
    let participants: Vec<Value> = people
        .iter()
        .chain(&["notetaker"])
        .map(|id| {
            let mut participant = member(id);
            participant["takesNotes"] = json!(*id == "notetaker");
            participant
        })
        .collect();
    let mut view = json!({
        "callId": call,
        "channelId": "ch1",
        "participants": participants,
        "everyone": (["ana", "julio", "notetaker"].map(member)),
    });
    if ended {
        view["endedAt"] = json!(1_000);
    }
    view
}

struct Room {
    url: String,
    state: Arc<Mutex<State>>,
}

impl Room {
    fn start(lease_held: bool) -> Self {
        let state = Arc::new(Mutex::new(State {
            lease_held,
            ..State::default()
        }));
        {
            let mut state = state.lock().unwrap();
            state.answers.insert("calls.unfinished".into(), json!([]));
            state.answers.insert(
                "teams.members".into(),
                json!((["ana", "julio", "marta", "notetaker"].map(member))),
            );
            state.answers.insert(
                "channels.list".into(),
                json!([{ "channelId": "ch1", "name": "reef-runner" }]),
            );
        }
        // The Room API's site and its sync socket are adjacent ports, as in a local deployment.
        let (socket, site) = loop {
            let socket = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let port = socket.local_addr().unwrap().port();
            if let Some(next) = port.checked_add(1)
                && let Ok(site) = TcpListener::bind(("127.0.0.1", next))
            {
                break (socket, site);
            }
        };
        let url = format!("http://{}", site.local_addr().unwrap());
        let shared = Arc::clone(&state);
        thread::spawn(move || {
            for stream in site.incoming().flatten() {
                let state = Arc::clone(&shared);
                thread::spawn(move || serve_http(stream, &state));
            }
        });
        let shared = Arc::clone(&state);
        thread::spawn(move || {
            for stream in socket.incoming().flatten() {
                stream
                    .set_read_timeout(Some(Duration::from_millis(20)))
                    .unwrap();
                let state = Arc::clone(&shared);
                thread::spawn(move || {
                    if let Ok(ws) = tungstenite::accept(stream) {
                        Connection::new(ws, state).serve();
                    }
                });
            }
        });
        Self { url, state }
    }

    fn set(&self, query: &str, value: Value) {
        let mut state = self.state.lock().unwrap();
        state.answers.insert(query.into(), value);
        state.version += 1;
    }

    fn fail(&self, function: &str, status: u16, code: &'static str) {
        let mut state = self.state.lock().unwrap();
        state
            .failures
            .entry(function.into())
            .or_default()
            .push_back((status, code));
    }

    fn hold_lease(&self) {
        self.state.lock().unwrap().lease_held = true;
    }

    fn log(&self) -> Vec<(String, Value)> {
        self.state.lock().unwrap().log.clone()
    }

    /// The arguments of every call to `function` so far.
    fn calls_to(&self, function: &str) -> Vec<Value> {
        self.log()
            .into_iter()
            .filter(|(f, _)| f == function)
            .map(|(_, args)| args)
            .collect()
    }

    /// Where in the log the first call to `function` is.
    fn position(&self, function: &str) -> usize {
        self.log()
            .iter()
            .position(|(f, _)| f == function)
            .unwrap_or_else(|| panic!("no {function}"))
    }

    fn transcript(&self, call: &str) -> Vec<Value> {
        let state = self.state.lock().unwrap();
        state.transcripts.get(call).cloned().unwrap_or_default()
    }

    async fn until(&self, what: &str, within: Duration, done: impl Fn(&Self) -> bool) {
        let started = Instant::now();
        while !done(self) {
            assert!(
                started.elapsed() < within,
                "the room never saw {what}: {:#?}",
                self.log()
            );
            sleep(Duration::from_millis(20)).await;
        }
    }

    /// The `n`th call to `function` (from 1), once it's made.
    async fn nth(&self, function: &str, n: usize, within: Duration) -> Value {
        self.until(&format!("call {n} of {function}"), within, |room| {
            room.calls_to(function).len() >= n
        })
        .await;
        self.calls_to(function).swap_remove(n - 1)
    }

    async fn first(&self, function: &str) -> Value {
        self.nth(function, 1, WAIT).await
    }

    async fn transcript_of(&self, call: &str, lines: usize) -> Vec<Value> {
        self.until(&format!("{lines} line(s) of {call}"), WAIT, |room| {
            room.transcript(call).len() >= lines
        })
        .await;
        self.transcript(call)
    }

    /// Waits for the Notetaker's live view of the call and the team's names, which help it spell.
    async fn until_watched(&self, call: &str) {
        let watch = format!("calls.get:{call}");
        self.until("the call watched", WAIT, |room| {
            room.state.lock().unwrap().watched.contains(&watch)
                && !room.calls_to("teams.members").is_empty()
        })
        .await;
        // The first answer is on its way back.
        sleep(Duration::from_millis(300)).await;
    }
}

fn answer(state: &mut State, function: &str, args: &Value) -> Result<Value, (u16, &'static str)> {
    if let Some(failure) = state
        .failures
        .get_mut(function)
        .and_then(VecDeque::pop_front)
    {
        return Err(failure);
    }
    let call = args["callId"].as_str().unwrap_or_default().to_owned();
    Ok(match function {
        "calls.claimLease" => json!({ "held": state.lease_held, "leaseMs": 45_000 }),
        "calls.join" => {
            state.joins += 1;
            let n = state.joins;
            json!({ "url": format!("wss://media.invalid/{call}"), "token": format!("token-{n}"), "participationId": format!("part-{n}") })
        }
        "calls.addTranscript" => {
            let everyone = state.answers[&format!("calls.get:{call}")]["everyone"].clone();
            let lines = state.transcripts.entry(call).or_default();
            for line in args["lines"].as_array().unwrap() {
                // A line's key makes a resend harmless.
                if lines.iter().any(|kept| kept["key"] == line["key"]) {
                    continue;
                }
                let speaker = everyone
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|m| m["memberId"] == line["speakerId"])
                    .cloned()
                    .unwrap();
                lines.push(json!({ "speaker": speaker, "text": line["text"], "at": line["at"], "key": line["key"] }));
            }
            Value::Null
        }
        "calls.transcript" => {
            json!({ "lines": state.transcripts.get(&call).cloned().unwrap_or_default() })
        }
        _ => state
            .answers
            .get(&query(function, args))
            .cloned()
            .unwrap_or(Value::Null),
    })
}

fn serve_http(stream: TcpStream, state: &Mutex<State>) {
    let mut reader = BufReader::new(&stream);
    let mut request = String::new();
    if reader.read_line(&mut request).is_err() || request.is_empty() {
        return;
    }
    assert!(request.starts_with("POST /api/v1/call "), "{request}");
    let mut length = 0;
    for header in reader.by_ref().lines().map_while(Result::ok) {
        if header.is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().unwrap();
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    let call: Value = serde_json::from_slice(&body).unwrap();
    let function = call["fn"].as_str().unwrap();
    let (status, body) = {
        let mut state = state.lock().unwrap();
        state.log.push((function.into(), call["args"].clone()));
        match answer(&mut state, function, &call["args"]) {
            Ok(result) => (200, json!({ "ok": true, "result": result })),
            Err((status, code)) => (status, json!({ "error": { "code": code, "message": code } })),
        }
    };
    let body = body.to_string();
    let _ = write!(
        &stream,
        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

/// One client of the sync protocol: it answers each live query with the room's current answer,
/// and again whenever the room changes.
struct Connection {
    ws: tungstenite::WebSocket<TcpStream>,
    state: Arc<Mutex<State>>,
    queries: Vec<(u64, String)>,
    /// The client's latest query set, the one last confirmed to it, and the room's timestamp.
    query_set: u64,
    heard: u64,
    ts: u64,
    version: u64,
}

impl Connection {
    fn new(ws: tungstenite::WebSocket<TcpStream>, state: Arc<Mutex<State>>) -> Self {
        Self {
            ws,
            state,
            queries: Vec::new(),
            query_set: 0,
            heard: 0,
            ts: 0,
            version: 0,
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
            let version = self.state.lock().unwrap().version;
            if version != self.version {
                self.version = version;
                let updates = self.queries.iter().map(|(id, q)| self.updated(*id, q)).collect();
                self.transition(updates);
            }
        }
    }

    fn receive(&mut self, message: Value) {
        if message["type"] != "ModifyQuerySet" {
            return;
        }
        let mut updates = Vec::new();
        for change in message["modifications"].as_array().unwrap() {
            let id = change["queryId"].as_u64().unwrap();
            if change["type"] == "Add" {
                let live = &change["args"][0];
                assert_eq!(live["key"], "test-key");
                let q = query(live["fn"].as_str().unwrap(), &live["args"]);
                self.state.lock().unwrap().watched.push(q.clone());
                updates.push(self.updated(id, &q));
                self.queries.push((id, q));
            } else {
                self.queries.retain(|(open, _)| *open != id);
                updates.push(json!({ "type": "QueryRemoved", "queryId": id }));
            }
        }
        self.query_set = message["newVersion"].as_u64().unwrap();
        self.transition(updates);
    }

    fn updated(&self, id: u64, query: &str) -> Value {
        let state = self.state.lock().unwrap();
        let value = state.answers.get(query).cloned().unwrap_or(Value::Null);
        json!({ "type": "QueryUpdated", "queryId": id, "value": value, "logLines": [], "journal": null })
    }

    fn transition(&mut self, modifications: Vec<Value>) {
        let encode = |ts: u64| base64::engine::general_purpose::STANDARD.encode(ts.to_le_bytes());
        let version = |query_set: u64, ts: u64| json!({ "querySet": query_set, "identity": 0, "ts": encode(ts) });
        let start = version(self.heard, self.ts);
        self.ts += 1;
        let frame = json!({ "type": "Transition", "startVersion": start,
            "endVersion": version(self.query_set, self.ts), "modifications": modifications });
        let _ = self.ws.send(Message::Text(frame.to_string().into()));
        self.heard = self.query_set;
    }
}

/// A call the stand-in media joined: the test speaks into it.
struct Joined {
    url: String,
    token: String,
    heard: mpsc::UnboundedSender<Heard>,
}

impl Joined {
    /// `speaker` says `SAID[phrase]` for half a second from `at`, then is quiet long enough to end it.
    fn say(&self, speaker: &str, phrase: usize, at: u64) {
        let level = 2000 + 1000 * phrase as i16;
        for frame in 0..130 {
            let samples = vec![if frame < 50 { level } else { 0 }; 160];
            self.hear(Heard::Audio {
                speaker: speaker.into(),
                samples,
                at: at + frame * 10,
            });
        }
    }

    fn hear(&self, heard: Heard) {
        self.heard.send(heard).unwrap();
    }
}

struct StandInMedia {
    state: Arc<Mutex<State>>,
    joined: mpsc::UnboundedSender<Joined>,
}

impl Media for StandInMedia {
    type Session = String;

    async fn join(
        &self,
        url: &str,
        token: &str,
    ) -> Result<(String, mpsc::UnboundedReceiver<Heard>), String> {
        let (heard, hearing) = mpsc::unbounded_channel();
        self.state
            .lock()
            .unwrap()
            .log
            .push(("media.join".into(), json!(token)));
        let _ = self.joined.send(Joined {
            url: url.into(),
            token: token.into(),
            heard,
        });
        Ok((token.into(), hearing))
    }

    async fn leave(&self, token: String) {
        self.state
            .lock()
            .unwrap()
            .log
            .push(("media.leave".into(), json!(token)));
    }
}

/// Hears `SAID[i]` in frames at level `2000 + 1000 * i`, and keeps the hints it was given.
struct StandInTranscriber {
    hints: Arc<Mutex<Vec<Hints>>>,
}

impl Transcriber for StandInTranscriber {
    async fn transcribe(&self, utterance: Utterance, hints: Hints) -> Result<Transcription, String> {
        self.hints.lock().unwrap().push(hints);
        let level = utterance.samples.iter().max().copied().unwrap_or(0);
        Ok(Transcription {
            text: SAID[(level as usize - 2000) / 1000].into(),
            language: Some("en".into()),
        })
    }
}

struct Running {
    joins: mpsc::UnboundedReceiver<Joined>,
    hints: Arc<Mutex<Vec<Hints>>>,
    stop: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
}

impl Running {
    fn start(room: &Room) -> Self {
        let (joined, joins) = mpsc::unbounded_channel();
        let hints = Arc::default();
        let notetaker = Notetaker::new(
            RoomClient::new(&room.url, "test-key").unwrap(),
            StandInMedia {
                state: Arc::clone(&room.state),
                joined,
            },
            StandInTranscriber {
                hints: Arc::clone(&hints),
            },
            Summarizer::new(format!("cat >/dev/null; printf '%s' '{ANSWER}'")),
            DEFAULT_THRESHOLD,
        );
        let (stop, stopped) = oneshot::channel::<()>();
        let task = tokio::spawn(notetaker.run(async {
            let _ = stopped.await;
        }));
        Self {
            joins,
            hints,
            stop: Some(stop),
            task,
        }
    }

    async fn joined(&mut self, within: Duration) -> Joined {
        tokio::time::timeout(within, self.joins.recv())
            .await
            .expect("the Notetaker joined a call's media")
            .unwrap()
    }

    async fn stop(mut self) {
        self.stop.take().unwrap().send(()).unwrap();
        tokio::time::timeout(WAIT, self.task)
            .await
            .expect("the Notetaker stopped")
            .unwrap();
    }
}

fn invite(room: &Room, call: &str) {
    room.set(
        "calls.invitations",
        json!([{ "callId": call, "channelId": "ch1" }]),
    );
    room.set(&format!("calls.get:{call}"), view(call, &["ana", "julio"], false));
}

#[tokio::test(flavor = "multi_thread")]
async fn joins_an_invited_call_transcribes_each_person_and_posts_notes_and_tasks_when_the_people_leave()
{
    let room = Room::start(true);
    invite(&room, "c1");
    let mut notetaker = Running::start(&room);
    let call = notetaker.joined(WAIT).await;
    assert_eq!(
        room.calls_to("calls.join"),
        [json!({ "channelId": "ch1", "callId": "c1" })]
    );
    assert_eq!(
        (call.url.as_str(), call.token.as_str()),
        ("wss://media.invalid/c1", "token-1")
    );
    room.until_watched("c1").await;

    // Ana is on two devices: both are her lines.
    call.say("ana.laptop", 0, 10_000);
    call.say("julio.phone", 1, 12_000);
    call.say("ana.phone", 2, 14_000);
    let lines: Vec<(Value, Value)> = room
        .transcript_of("c1", 3)
        .await
        .iter()
        .map(|line| (line["speaker"]["memberId"].clone(), line["text"].clone()))
        .collect();
    assert_eq!(
        lines,
        [("ana", SAID[0]), ("julio", SAID[1]), ("ana", SAID[2])].map(|(who, said)| (json!(who), json!(said)))
    );
    // Speech-to-text is told the call's people first, then the rest of the team.
    assert_eq!(
        notetaker.hints.lock().unwrap().last().unwrap().names,
        ["Ana García", "Julio", "Marta Vidal"]
    );

    room.set("calls.get:c1", view("c1", &[], false));
    let proposed = room.first("calls.propose").await;
    assert_eq!(
        room.calls_to("calls.leave"),
        [json!({ "participationId": "part-1" })]
    );
    assert!(room.position("media.leave") < room.position("calls.leave"));
    assert!(room.position("calls.leave") < room.position("calls.postNotes"));
    assert_eq!(
        room.calls_to("calls.postNotes"),
        [json!({ "callId": "c1", "body": "We ship on Friday." })]
    );
    let tasks = proposed["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0]["title"], "Fix the save slot bug");
    assert_eq!(tasks[0]["ownerId"], "ana");
    let key = tasks[0]["key"].as_str().unwrap();
    assert!(key.len() == 32 && key.chars().all(|c| c.is_ascii_hexdigit()), "{key}");
    notetaker.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_where_nobody_spoke_gets_no_notes() {
    let room = Room::start(true);
    invite(&room, "c1");
    let mut notetaker = Running::start(&room);
    let _call = notetaker.joined(WAIT).await;
    room.set("calls.get:c1", view("c1", &["ana"], true));
    room.first("calls.transcript").await;
    sleep(Duration::from_millis(500)).await;
    assert_eq!(room.calls_to("calls.leave").len(), 1);
    assert!(room.calls_to("calls.postNotes").is_empty());
    assert!(room.calls_to("calls.propose").is_empty());
    notetaker.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn lines_the_room_did_not_take_are_sent_again_under_the_same_keys() {
    let room = Room::start(true);
    room.fail("calls.addTranscript", 500, "internal");
    room.fail("calls.addTranscript", 503, "unavailable");
    invite(&room, "c1");
    let mut notetaker = Running::start(&room);
    let call = notetaker.joined(WAIT).await;
    call.say("ana.laptop", 0, 0);
    room.until("the lines taken", Duration::from_secs(15), |room| {
        room.transcript("c1").len() == 1
    })
    .await;
    let keys: Vec<Value> = room
        .calls_to("calls.addTranscript")
        .iter()
        .map(|sent| sent["lines"][0]["key"].clone())
        .collect();
    assert_eq!(keys.len(), 3);
    assert!(keys.iter().all(|key| *key == keys[0]), "{keys:?}");
    notetaker.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_revoked_key_stops_listening_without_leaving_or_writing_notes() {
    let room = Room::start(true);
    room.fail("calls.heartbeat", 401, "unauthenticated");
    invite(&room, "c1");
    let mut notetaker = Running::start(&room);
    let call = notetaker.joined(WAIT).await;
    call.say("ana.laptop", 0, 0);
    room.nth("media.leave", 1, HEARTBEAT_WAIT).await;
    sleep(Duration::from_millis(500)).await;
    assert!(room.calls_to("calls.leave").is_empty());
    assert!(room.calls_to("calls.transcript").is_empty());
    assert!(room.calls_to("calls.postNotes").is_empty());
    notetaker.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn dropped_by_the_room_from_a_live_call_it_joins_again() {
    let room = Room::start(true);
    room.fail("calls.heartbeat", 409, "conflict");
    invite(&room, "c1");
    let mut notetaker = Running::start(&room);
    let _call = notetaker.joined(WAIT).await;
    room.nth("calls.join", 2, HEARTBEAT_WAIT).await;
    room.set("calls.get:c1", view("c1", &[], true));
    // It leaves under its new join.
    assert_eq!(
        room.first("calls.leave").await,
        json!({ "participationId": "part-2" })
    );
    notetaker.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn replaced_by_another_notetaker_process_it_stops_without_leaving_or_writing_notes() {
    let room = Room::start(true);
    invite(&room, "c1");
    let mut notetaker = Running::start(&room);
    let call = notetaker.joined(WAIT).await;
    call.say("ana.laptop", 0, 0);
    call.hear(Heard::Replaced);
    room.first("media.leave").await;
    // What it heard still reaches the room.
    room.transcript_of("c1", 1).await;
    sleep(Duration::from_millis(500)).await;
    assert!(room.calls_to("calls.leave").is_empty());
    assert!(room.calls_to("calls.postNotes").is_empty());
    notetaker.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn disconnected_from_the_calls_media_it_writes_the_notes() {
    let room = Room::start(true);
    invite(&room, "c1");
    let mut notetaker = Running::start(&room);
    let call = notetaker.joined(WAIT).await;
    for (phrase, speaker) in ["ana.laptop", "julio.phone", "ana.laptop"].iter().enumerate() {
        call.say(speaker, phrase, phrase as u64 * 2000);
    }
    call.hear(Heard::Disconnected);
    room.first("calls.propose").await;
    assert_eq!(room.transcript("c1").len(), 3);
    assert_eq!(room.calls_to("calls.leave").len(), 1);
    assert_eq!(room.calls_to("calls.postNotes").len(), 1);
    notetaker.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn without_the_call_lease_it_joins_nothing_until_it_holds_it() {
    let room = Room::start(false);
    invite(&room, "c1");
    let mut notetaker = Running::start(&room);
    room.first("calls.claimLease").await;
    sleep(Duration::from_secs(1)).await;
    assert!(room.calls_to("calls.join").is_empty());
    assert!(!room
        .state
        .lock()
        .unwrap()
        .watched
        .contains(&"calls.invitations".to_owned()));
    room.hold_lease();
    let call = notetaker.joined(Duration::from_secs(20)).await;
    assert_eq!(call.url, "wss://media.invalid/c1");
    notetaker.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn taking_the_lease_it_rejoins_live_calls_and_writes_notes_for_ended_ones_left_unfinished() {
    let room = Room::start(true);
    room.set(
        "calls.unfinished",
        json!([
            { "callId": "live", "channelId": "ch1", "ended": false },
            { "callId": "ended", "channelId": "ch1", "ended": true },
        ]),
    );
    room.set("calls.get:live", view("live", &["ana"], false));
    room.set("calls.get:ended", view("ended", &[], true));
    room.state.lock().unwrap().transcripts.insert(
        "ended".into(),
        SAID.iter()
            .enumerate()
            .map(|(i, said)| json!({ "speaker": member(["ana", "julio", "ana"][i]), "text": said, "at": i * 1000 }))
            .collect(),
    );
    let mut notetaker = Running::start(&room);
    let call = notetaker.joined(WAIT).await;
    assert_eq!(call.url, "wss://media.invalid/live");
    let proposed = room.first("calls.propose").await;
    assert_eq!(proposed["callId"], "ended");
    assert_eq!(proposed["tasks"][0]["ownerId"], "ana");
    assert_eq!(
        room.calls_to("calls.postNotes"),
        [json!({ "callId": "ended", "body": "We ship on Friday." })]
    );
    notetaker.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_leaves_its_calls_with_what_it_heard_and_releases_the_lease() {
    let room = Room::start(true);
    invite(&room, "c1");
    let mut notetaker = Running::start(&room);
    let call = notetaker.joined(WAIT).await;
    call.say("ana.laptop", 0, 0);
    room.until("the line heard", WAIT, |_| {
        !notetaker.hints.lock().unwrap().is_empty()
    })
    .await;
    notetaker.stop().await;
    assert_eq!(room.transcript("c1").len(), 1);
    assert!(room.position("media.leave") < room.position("calls.leave"));
    assert!(room.calls_to("calls.postNotes").is_empty());
    assert_eq!(
        room.log().last().unwrap(),
        &("calls.releaseLease".to_owned(), json!({ "holder": room.calls_to("calls.claimLease")[0]["holder"] }))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_join_that_failed_is_tried_again_while_the_invite_is_pending() {
    let room = Room::start(true);
    room.fail("calls.join", 503, "unavailable");
    invite(&room, "c1");
    let mut notetaker = Running::start(&room);
    let call = notetaker.joined(Duration::from_secs(15)).await;
    assert_eq!(call.token, "token-1");
    assert_eq!(room.calls_to("calls.join").len(), 2);
    notetaker.stop().await;
}
