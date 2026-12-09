//! `uplink-bridge pair`, `unlink` and `stop-sharing` against a fixture room and a fixture running
//! bridge on this computer.

use std::fs;
use std::io::Write;
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use tungstenite::Message;

const BRIDGE: &str = env!("CARGO_BIN_EXE_uplink-bridge");

/// Convex timestamps on the sync protocol: a u64, little-endian, in base64.
const TS_0: &str = "AAAAAAAAAAA=";
const TS_1: &str = "AQAAAAAAAAA=";

/// A room deployment on Convex's sync protocol that answers `bridge:pair` with `result` and
/// records the arguments of every pairing.
struct Room {
    url: String,
    pairs: Arc<Mutex<Vec<Value>>>,
}

impl Room {
    fn start(result: Value) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let pairs = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&pairs);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let Ok(mut ws) = tungstenite::accept(stream) else {
                    continue;
                };
                while let Ok(message) = ws.read() {
                    let Message::Text(text) = message else {
                        continue;
                    };
                    let message: Value = serde_json::from_str(&text).unwrap();
                    if message["type"] != "Mutation" || message["udfPath"] != "bridge:pair" {
                        continue;
                    }
                    recorded.lock().unwrap().push(message["args"][0].clone());
                    let response = json!({ "type": "MutationResponse", "requestId": message["requestId"],
                        "success": true, "result": result, "ts": TS_1, "logLines": [] });
                    // The mutation completes once the client has seen the room reach its timestamp.
                    let reached = json!({ "type": "Transition",
                        "startVersion": { "querySet": 0, "identity": 0, "ts": TS_0 },
                        "endVersion": { "querySet": 0, "identity": 0, "ts": TS_1 }, "modifications": [] });
                    for frame in [response, reached] {
                        ws.send(Message::Text(frame.to_string().into())).unwrap();
                    }
                }
            }
        });
        Self { url, pairs }
    }

    fn pairs(&self) -> Vec<Value> {
        self.pairs.lock().unwrap().clone()
    }
}

/// A bridge running with the same folder, at the place the TypeScript bridge listens. It answers
/// `probe` and records every other request.
struct RunningBridge {
    requests: Arc<Mutex<Vec<Value>>>,
}

impl RunningBridge {
    fn start(home: &Path, answer: Value) -> Self {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .build()
            .unwrap();
        let mut listener = {
            let _entered = runtime.enter();
            Listener::bind(&socket_for(home))
        };
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&requests);
        thread::spawn(move || {
            runtime.block_on(async move {
                use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
                loop {
                    let mut stream = tokio::io::BufReader::new(listener.accept().await);
                    let mut line = String::new();
                    stream.read_line(&mut line).await.unwrap();
                    let request: Value = serde_json::from_str(&line).unwrap();
                    let response = if request["type"] == "probe" {
                        json!({ "result": {} })
                    } else {
                        recorded.lock().unwrap().push(request);
                        answer.clone()
                    };
                    stream
                        .get_mut()
                        .write_all(format!("{response}\n").as_bytes())
                        .await
                        .unwrap();
                    // Kept open until the command has read the answer and closed its end.
                    let _ = stream.read_line(&mut String::new()).await;
                }
            });
        });
        Self { requests }
    }

    fn requests(&self) -> Vec<Value> {
        self.requests.lock().unwrap().clone()
    }
}

#[cfg(unix)]
struct Listener(tokio::net::UnixListener);

#[cfg(unix)]
impl Listener {
    fn bind(path: &str) -> Self {
        Self(tokio::net::UnixListener::bind(path).unwrap())
    }

    async fn accept(&mut self) -> tokio::net::UnixStream {
        self.0.accept().await.unwrap().0
    }
}

#[cfg(windows)]
struct Listener {
    path: String,
    next: tokio::net::windows::named_pipe::NamedPipeServer,
}

#[cfg(windows)]
impl Listener {
    fn bind(path: &str) -> Self {
        let next = tokio::net::windows::named_pipe::ServerOptions::new()
            .first_pipe_instance(true)
            .create(path)
            .unwrap();
        Self {
            path: path.into(),
            next,
        }
    }

    async fn accept(&mut self) -> tokio::net::windows::named_pipe::NamedPipeServer {
        self.next.connect().await.unwrap();
        let fresh = tokio::net::windows::named_pipe::ServerOptions::new()
            .create(&self.path)
            .unwrap();
        std::mem::replace(&mut self.next, fresh)
    }
}

/// Where the TypeScript bridge listens for a folder (socketPathFor in packages/bridge/src/platform.ts).
fn socket_for(home: &Path) -> String {
    if cfg!(windows) {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(home.to_str().unwrap().as_bytes());
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        format!(r"\\.\pipe\uplink-bridge-{}", &hex[..12])
    } else {
        home.join("bridge.sock").to_str().unwrap().into()
    }
}

fn bridge(home: &Path, args: &[&str]) -> Output {
    Command::new(BRIDGE)
        .args(args)
        .env("UPLINK_BRIDGE_HOME", home)
        .env_remove("UPLINK_BRIDGE_SOCKET")
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).unwrap()
}

/// A machine the TypeScript bridge paired, with what it keeps for that pairing.
fn paired(home: &Path) -> Value {
    let config = json!({
        "url": "https://old-room.convex.cloud", "token": "ubt_old", "machineId": "m_old", "teamId": "t_old",
        "belongsTo": "mem_old", "linkedBy": "mem_old", "afterSeq": 41,
        "limits": { "mostOpenAccess": "drive", "slots": 3, "longestProfileMs": 3_600_000 },
        "t3": { "url": "http://127.0.0.1:3773", "token": "t3_session", "expiresAt": 1_800_000_000_000_u64 }
    });
    fs::write(
        home.join("bridge.json"),
        serde_json::to_string_pretty(&config).unwrap(),
    )
    .unwrap();
    fs::write(home.join("threads.json"), "{}").unwrap();
    fs::write(home.join("t3-threads.json"), "{}").unwrap();
    fs::create_dir_all(home.join("profiles").join("p1")).unwrap();
    fs::write(home.join("profiles").join("p1").join("cookies"), "x").unwrap();
    config
}

fn saved(home: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(home.join("bridge.json")).unwrap()).unwrap()
}

fn pairing_files_left(home: &Path) -> Vec<&'static str> {
    ["threads.json", "t3-threads.json", "profiles"]
        .into_iter()
        .filter(|name| home.join(name).exists())
        .collect()
}

#[test]
fn pairing_replaces_the_previous_pairing_and_keeps_the_machines_settings() {
    let home = tempfile::tempdir().unwrap();
    let before = paired(home.path());
    let room = Room::start(json!({
        "token": "ubt_new", "machineId": "m1", "teamId": "t1", "belongsTo": null, "linkedBy": "mem1"
    }));

    let out = bridge(home.path(), &["pair", "ABCD-EFGH", "--url", &room.url]);

    assert_eq!(text(&out.stderr), "");
    assert_eq!(
        text(&out.stdout),
        "Machine paired. Run uplink-bridge run to share terminals.\n"
    );
    assert!(out.status.success());
    let pairs = room.pairs();
    assert_eq!(pairs.len(), 1);
    assert_eq!(pairs[0]["code"], "ABCD-EFGH");
    assert_eq!(pairs[0]["acceptsRefusals"], true);
    assert!(!pairs[0]["hostname"].as_str().unwrap().is_empty());
    // The room has always been told the system in Node's names.
    assert!(["linux", "darwin", "win32"].contains(&pairs[0]["os"].as_str().unwrap()));
    assert_eq!(
        saved(home.path()),
        json!({
            "url": room.url, "limits": before["limits"], "t3": before["t3"],
            "token": "ubt_new", "machineId": "m1", "teamId": "t1", "belongsTo": null, "linkedBy": "mem1",
            "afterSeq": 0
        })
    );
    assert_eq!(pairing_files_left(home.path()), Vec::<&str>::new());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |name: &str| {
            fs::metadata(home.path().join(name))
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        };
        assert_eq!(mode("bridge.json"), 0o600, "it holds the machine's token");
        assert_eq!(mode(""), 0o700);
    }
}

#[test]
fn a_refused_code_leaves_the_machine_paired_as_it_was() {
    let home = tempfile::tempdir().unwrap();
    paired(home.path());
    let before = fs::read_to_string(home.path().join("bridge.json")).unwrap();
    let room = Room::start(json!({ "thrown": true, "refused": {
        "code": "invalid", "message": "This pairing code isn't valid, was used, or expired. Make a new one." } }));

    let out = bridge(home.path(), &["pair", "ABCD-EFGH", "--url", &room.url]);

    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        text(&out.stderr),
        "Bridge command failed: This pairing code isn't valid, was used, or expired. Make a new one.\n"
    );
    assert_eq!(
        fs::read_to_string(home.path().join("bridge.json")).unwrap(),
        before
    );
    assert_eq!(
        pairing_files_left(home.path()),
        ["threads.json", "t3-threads.json", "profiles"]
    );
}

#[test]
fn pairing_under_a_running_bridge_is_refused_before_the_code_is_used() {
    let home = tempfile::tempdir().unwrap();
    paired(home.path());
    let before = fs::read_to_string(home.path().join("bridge.json")).unwrap();
    let _running = RunningBridge::start(home.path(), json!({ "result": {} }));
    let room = Room::start(json!({}));

    let out = bridge(home.path(), &["pair", "ABCD-EFGH", "--url", &room.url]);

    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).starts_with(
            "Bridge command failed: A bridge is running with this config. Stop it first"
        ),
        "{}",
        text(&out.stderr)
    );
    assert_eq!(room.pairs(), Vec::<Value>::new());
    assert_eq!(
        fs::read_to_string(home.path().join("bridge.json")).unwrap(),
        before
    );
}

#[test]
fn unlinking_with_no_bridge_running_forgets_the_pairing() {
    let home = tempfile::tempdir().unwrap();
    let before = paired(home.path());

    let out = bridge(home.path(), &["unlink"]);

    assert_eq!(text(&out.stderr), "");
    assert_eq!(text(&out.stdout), "Machine unlinked.\n");
    assert!(out.status.success());
    assert_eq!(
        saved(home.path()),
        json!({ "url": before["url"], "limits": before["limits"], "t3": before["t3"] })
    );
    assert_eq!(pairing_files_left(home.path()), Vec::<&str>::new());
}

#[test]
fn unlinking_tells_the_running_bridge_then_forgets_the_pairing() {
    let home = tempfile::tempdir().unwrap();
    let before = paired(home.path());
    let running = RunningBridge::start(home.path(), json!({ "result": {} }));

    let out = bridge(home.path(), &["unlink"]);

    assert_eq!(text(&out.stdout), "Machine unlinked.\n");
    assert!(out.status.success());
    assert_eq!(running.requests(), [json!({ "type": "unlink" })]);
    assert_eq!(
        saved(home.path()),
        json!({ "url": before["url"], "limits": before["limits"], "t3": before["t3"] })
    );
}

#[test]
fn stop_sharing_asks_the_running_bridge_and_passes_on_its_refusal() {
    let home = tempfile::tempdir().unwrap();
    paired(home.path());
    let running = RunningBridge::start(home.path(), json!({ "result": {} }));

    let out = bridge(home.path(), &["stop-sharing"]);

    assert_eq!(text(&out.stdout), "Sharing stopped.\n");
    assert!(out.status.success());
    assert_eq!(running.requests(), [json!({ "type": "stop-sharing" })]);

    let other = tempfile::tempdir().unwrap();
    let _refusing = RunningBridge::start(
        other.path(),
        json!({ "error": "Local bridge command failed" }),
    );
    let out = bridge(other.path(), &["stop-sharing"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        text(&out.stderr),
        "Bridge command failed: Local bridge command failed\n"
    );
}

#[test]
fn stop_sharing_with_no_bridge_running_fails() {
    let home = tempfile::tempdir().unwrap();

    let out = bridge(home.path(), &["stop-sharing"]);

    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        text(&out.stderr),
        "Bridge command failed: No bridge is running with this config, so nothing is shared.\n"
    );
}

#[test]
fn a_config_lock_left_by_an_exited_process_does_not_block() {
    let home = tempfile::tempdir().unwrap();
    paired(home.path());
    let mut child = Command::new(BRIDGE)
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let pid = child.id();
    child.wait().unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let mut lock = fs::File::create(home.path().join("bridge.json.lock")).unwrap();
    write!(lock, "{}", json!({ "pid": pid, "nonce": "n", "at": now })).unwrap();
    drop(lock);

    let started = Instant::now();
    let out = bridge(home.path(), &["unlink"]);

    assert_eq!(text(&out.stderr), "");
    assert!(out.status.success());
    // A live holder would keep it waiting 10 seconds before giving up.
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(!home.path().join("bridge.json.lock").exists());
    assert_eq!(saved(home.path())["token"], Value::Null);
}

#[test]
fn commands_not_rewritten_yet_say_so() {
    let home = tempfile::tempdir().unwrap();

    let out = bridge(home.path(), &["t3-threads"]);

    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        text(&out.stderr),
        "Bridge command failed: `uplink-bridge t3-threads` isn't in the Rust uplink-bridge yet. The TypeScript uplink-bridge still has it.\n"
    );
    let usage = bridge(home.path(), &[]);
    assert!(usage.status.success());
    assert!(text(&usage.stdout).starts_with("Usage: uplink-bridge pair <code> --url <url> |"));
}

#[test]
fn pairing_with_a_room_that_cannot_be_reached_says_so() {
    let home = tempfile::tempdir().unwrap();
    paired(home.path());
    let before = fs::read_to_string(home.path().join("bridge.json")).unwrap();
    let url = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}", listener.local_addr().unwrap())
    };

    let out = bridge(home.path(), &["pair", "ABCD-EFGH", "--url", &url]);

    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        text(&out.stderr),
        format!("Bridge command failed: Could not reach {url}.\n")
    );
    assert_eq!(
        fs::read_to_string(home.path().join("bridge.json")).unwrap(),
        before
    );
}
