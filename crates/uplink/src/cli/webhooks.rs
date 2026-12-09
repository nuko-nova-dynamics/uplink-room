//! Receiving SEP-3415 event deliveries as Standard Webhooks: signature and freshness checks,
//! replay protection that survives restarts, `/.well-known` discovery, and waking a command per
//! event. `uplink webhook-receiver` is the plain receiver; `uplink events subscribe` runs the
//! same receiver behind its own subscription.

use std::collections::HashMap;
use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use hmac::{Hmac, KeyInit, Mac};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::header::{ALLOW, CONNECTION, CONTENT_LENGTH, CONTENT_TYPE, HeaderMap, HeaderName};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use hyper_util::server::graceful::GracefulShutdown;
use serde_json::{Map, Value, json};
use sha2::Sha256;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use super::command::{Action, Command, Parsed};
use super::event_state::{now_iso, read_optional, write_atomic};
use super::room_events::stop_signal;
use super::{Failure, err, out};

pub const WELL_KNOWN: &str = "/.well-known/mcp-webhook-receiver.json";
/// SEP-3415's recommended delivery size limit (mcpWebhookReceiver.ts:13).
const MAX_BODY: usize = 256 * 1024;
/// Standard Webhooks' freshness window either side of now (mcpWebhookReceiver.ts:15).
const TOLERANCE_SEC: i64 = 5 * 60;
/// Longest catch-up cursor a gap notice may carry (mcpWebhookReceiver.ts:17).
const MAX_GAP_CURSOR: usize = 16 * 1024;
/// How long delivery IDs are remembered (mcpWebhookReceiver.ts:19).
const MAX_REPLAY_AGE_SEC: i64 = 7 * 24 * 3600;
/// How many delivery IDs are remembered before the floor moves up (mcpWebhookReceiver.ts:21).
const MAX_REPLAY_ENTRIES: usize = 1000;
/// Larger events reach `--exec` on stdin only, since environments have size limits
/// (eventsCli.ts:56).
const MAX_ENV_JSON: usize = 32 * 1024;

pub fn commands() -> Vec<Command> {
    vec![
        Command::new(
            "webhook-receiver",
            "Run a verified SEP-3415 Standard Webhooks HTTP receiver for Uplink Room remote /mcp subscriptions (with replay protection, rotation, /.well-known discovery, and optional --exec wake).",
            Action::Native(|p| Box::pin(receiver_command(p))),
        )
        .opt("host", Some("host"), "bind host (default 127.0.0.1)")
        .opt("port", Some("port"), "bind port (default 0 for ephemeral)")
        .opt("path", Some("path"), "webhook path (default random /hooks/<token>)")
        .opt("secret", Some("whsec"), "primary whsec_ signing secret (or UPLINK_WEBHOOK_SECRET; auto-generated if omitted)")
        .opt("secret-file", Some("path"), "read primary whsec_ signing secret from a file")
        .opt("old-secret", Some("whsec..."), "additional prior whsec_ signing secret(s) accepted during key rotation")
        .opt("state-file", Some("path"), "persist replay-guard deduplication state atomically across restarts")
        .opt("well-known", None, "serve GET /.well-known/mcp-webhook-receiver.json")
        .opt("exec", Some("command"), "shell command to wake sequentially on each verified event (non-zero exit returns HTTP 503 for retry)")
        .opt("once", None, "exit cleanly after handling one verified event")
        .opt("max-events", Some("n"), "exit cleanly after handling this many verified events"),
    ]
}

fn usage(message: impl Into<String>) -> Failure {
    Failure::new("usage", message)
}

pub fn now_sec() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    // The OS random source failing is not something the receiver can work around.
    getrandom::fill(&mut bytes).expect("the system random source is unavailable");
    bytes
}

/// A `whsec_` secret's key: strict base64 of 24 to 64 bytes.
fn secret_key(secret: &str) -> Option<Vec<u8>> {
    let key = STANDARD.decode(secret.strip_prefix("whsec_")?).ok()?;
    (24..=64).contains(&key.len()).then_some(key)
}

/// The secret, trimmed, if it is a usable Standard Webhooks secret; `source` names where it came
/// from in the error.
pub fn check_secret(secret: &str, source: &str) -> Result<String, Failure> {
    let secret = secret.trim();
    match secret_key(secret) {
        Some(_) => Ok(secret.to_owned()),
        None => Err(usage(format!(
            "{source} must be a valid Standard Webhooks secret (whsec_ followed by base64 of 24..64 bytes)."
        ))),
    }
}

pub fn generate_secret() -> String {
    format!("whsec_{}", STANDARD.encode(random::<32>()))
}

/// A path nobody can guess, so only the subscriber's server knows where to deliver.
pub fn random_path() -> String {
    format!("/hooks/{}", URL_SAFE_NO_PAD.encode(random::<18>()))
}

/// The delivery's ID and timestamp if any secret signed it and it is fresh; otherwise the status
/// to answer: 401, or 410 for a signed but stale delivery. The signature is checked before the
/// time so a forger can't learn anything from the difference.
fn verify(
    secrets: &[String],
    headers: &HeaderMap,
    body: &[u8],
    now: i64,
) -> Result<(String, i64), u16> {
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .unwrap_or_default()
    };
    let (id, raw_ts, raw_sig) = (
        header("webhook-id"),
        header("webhook-timestamp"),
        header("webhook-signature"),
    );
    if id.is_empty() || id.contains(char::is_whitespace) || raw_sig.is_empty() {
        return Err(401);
    }
    if raw_ts.is_empty() || !raw_ts.bytes().all(|b| b.is_ascii_digit()) {
        return Err(401);
    }
    let ts: i64 = raw_ts.parse().map_err(|_| 401u16)?;
    let macs: Vec<Vec<u8>> = raw_sig
        .split_whitespace()
        .filter_map(|token| STANDARD.decode(token.strip_prefix("v1,")?).ok())
        .collect();
    let signed = secrets.iter().filter_map(|s| secret_key(s)).any(|key| {
        macs.iter().any(|got| {
            let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(&key) else {
                return false;
            };
            mac.update(format!("{id}.{ts}.").as_bytes());
            mac.update(body);
            mac.verify_slice(got).is_ok()
        })
    });
    if !signed {
        return Err(401);
    }
    if now - ts > TOLERANCE_SEC {
        return Err(410);
    }
    if ts - now > TOLERANCE_SEC {
        return Err(401);
    }
    Ok((id.to_owned(), ts))
}

/// Delivery IDs already accepted, so a sender's retry is acknowledged but not handled twice.
/// Past the size limit the oldest seconds are dropped and anything older is refused outright.
#[derive(Clone, Default)]
pub struct Replay {
    floor: Option<i64>,
    recent: Vec<(String, i64)>,
}

impl Replay {
    pub async fn load(path: &Path) -> Result<Self, Failure> {
        let Some(text) = read_optional(path).await? else {
            return Ok(Self::default());
        };
        let bad = |why: &str| {
            usage(format!(
                "Invalid webhook replay state file {}: {why}",
                path.display()
            ))
        };
        let value: Value =
            serde_json::from_str(&text).map_err(|e| bad(&format!("not valid JSON ({e}).")))?;
        let Value::Object(obj) = value else {
            return Err(bad("expected a JSON object."));
        };
        let recent = obj
            .get("recent")
            .and_then(Value::as_array)
            .ok_or_else(|| bad("missing recent array."))?
            .iter()
            .map(|entry| match entry.as_array().map(Vec::as_slice) {
                Some([Value::String(id), Value::Number(ts), ..]) => ts
                    .as_f64()
                    .map(|ts| (id.clone(), ts as i64))
                    .ok_or_else(|| bad("malformed recent entry.")),
                _ => Err(bad("malformed recent entry.")),
            })
            .collect::<Result<_, _>>()?;
        let floor = match obj.get("floorSec") {
            None => None,
            Some(v) => Some(
                v.as_f64()
                    .ok_or_else(|| bad("floorSec must be a number."))? as i64,
            ),
        };
        Ok(Self { floor, recent })
    }

    /// The guard as a state file keeps it, alone or inside a subscription's state.
    pub fn to_json(&self) -> Value {
        let mut state = Map::new();
        if let Some(floor) = self.floor {
            state.insert("floorSec".into(), json!(floor));
        }
        let recent: Vec<Value> = self.recent.iter().map(|(id, ts)| json!([id, ts])).collect();
        state.insert("recent".into(), Value::Array(recent));
        Value::Object(state)
    }

    /// A guard from a subscription's saved state, keeping whatever entries are well formed.
    pub fn from_json(value: &Value) -> Self {
        let recent = value["recent"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|entry| Some((entry[0].as_str()?.to_owned(), entry[1].as_f64()? as i64)))
            .collect();
        Self {
            floor: value["floorSec"].as_f64().map(|f| f as i64),
            recent,
        }
    }

    async fn save(&self, path: &Path) -> Result<(), Failure> {
        let text = serde_json::to_string_pretty(&self.to_json()).unwrap_or_default();
        write_atomic(path, &format!("{text}\n")).await
    }

    /// The status to answer without handling the delivery, if any.
    pub fn refuse(&self, id: &str, ts: i64, now: i64) -> Option<u16> {
        if self.recent.iter().any(|(seen, _)| seen == id) {
            return Some(200);
        }
        if ts < now - MAX_REPLAY_AGE_SEC || self.floor.is_some_and(|floor| ts < floor) {
            return Some(410);
        }
        None
    }

    pub fn commit(&mut self, id: &str, ts: i64, now: i64) {
        self.recent.push((id.to_owned(), ts));
        self.recent.retain(|(_, t)| *t >= now - MAX_REPLAY_AGE_SEC);
        if self.recent.len() <= MAX_REPLAY_ENTRIES {
            return;
        }
        self.recent.sort_by_key(|(_, t)| *t);
        let newest = self.recent.last().map_or(ts, |(_, t)| *t);
        // Whole seconds go at once, and never the newest, so the floor can't refuse an unseen
        // delivery from the same second as one already accepted.
        let mut cut = 0;
        while self.recent.len() - cut > MAX_REPLAY_ENTRIES && self.recent[cut].1 < newest {
            let second = self.recent[cut].1;
            while cut < self.recent.len() && self.recent[cut].1 == second {
                cut += 1;
            }
            self.floor = Some(self.floor.unwrap_or(0).max(second + 1));
        }
        self.recent.drain(..cut);
    }

    /// Handles one delivery: answers retries and stale ones itself, otherwise runs `handle` and
    /// remembers the delivery (in `file` too) only once it succeeded.
    pub async fn accept<F: Future<Output = Result<(), ()>>>(
        &mut self,
        file: Option<&Path>,
        delivery: &Delivery,
        handle: impl FnOnce() -> F,
    ) -> u16 {
        let now = now_sec();
        if let Some(status) = self.refuse(&delivery.id, delivery.timestamp, now) {
            return status;
        }
        if handle().await.is_err() {
            return 503;
        }
        let before = self.clone();
        self.commit(&delivery.id, delivery.timestamp, now);
        if let Some(file) = file
            && self.save(file).await.is_err()
        {
            *self = before;
            return 503;
        }
        200
    }
}

/// What a verified delivery carried.
pub enum Envelope {
    /// An event occurrence: eventId, name, timestamp, data and maybe cursor.
    Event(Value),
    /// Events were dropped; the sender's catch-up cursor, if it fits.
    Gap(Option<String>),
    /// The subscription ended, with the sender's reason if given.
    Terminated(Option<Value>),
}

/// A verified delivery waiting for its handler's verdict, which becomes the HTTP status.
pub struct Delivery {
    /// Which of the receiver's paths it came to.
    pub hook: usize,
    pub id: String,
    pub timestamp: i64,
    pub subscription: Option<String>,
    pub envelope: Envelope,
    pub done: oneshot::Sender<u16>,
}

/// A path the receiver accepts deliveries at, and the secrets that may sign them. The secrets
/// can change while it runs, to rotate them.
pub struct Hook {
    pub path: String,
    pub secrets: Secrets,
}

/// The secrets that may sign one path's deliveries, shared with whoever rotates them.
type Secrets = Arc<Mutex<Vec<String>>>;

struct Server {
    /// Each path's index among the hooks, and its secrets.
    hooks: HashMap<String, (usize, Secrets)>,
    paths: Vec<String>,
    well_known: bool,
    deliveries: mpsc::UnboundedSender<Delivery>,
}

/// A running receiver; deliveries arrive on the channel `listen` returns alongside it.
pub struct Receiver {
    pub base_url: String,
    pub port: u16,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl Receiver {
    /// Stops accepting connections and lets requests in flight finish. Drop the deliveries
    /// channel first, so any still waiting are answered 503 and retried later.
    pub async fn close(self) {
        let _ = self.stop.send(());
        let _ = self.task.await;
    }
}

pub async fn listen(
    host: &str,
    port: u16,
    hooks: Vec<Hook>,
    well_known: bool,
) -> Result<(Receiver, mpsc::UnboundedReceiver<Delivery>), Failure> {
    let listener = TcpListener::bind((host, port))
        .await
        .map_err(|e| Failure::new("error", format!("Could not listen on {host}:{port}: {e}")))?;
    let port = listener.local_addr().map_or(port, |a| a.port());
    let shown = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    let (tx, rx) = mpsc::unbounded_channel();
    let server = Arc::new(Server {
        paths: hooks.iter().map(|h| h.path.clone()).collect(),
        hooks: hooks
            .into_iter()
            .enumerate()
            .map(|(i, h)| (h.path, (i, h.secrets)))
            .collect(),
        well_known,
        deliveries: tx,
    });
    let (stop, mut stopped) = oneshot::channel();
    let task = tokio::spawn(async move {
        let graceful = GracefulShutdown::new();
        loop {
            tokio::select! {
                accepted = listener.accept() => {
                    let Ok((stream, _)) = accepted else { continue };
                    let server = server.clone();
                    let service = service_fn(move |req| respond(req, server.clone()));
                    let conn = http1::Builder::new().serve_connection(TokioIo::new(stream), service);
                    let conn = graceful.watch(conn);
                    tokio::spawn(async move {
                        let _ = conn.await;
                    });
                }
                _ = &mut stopped => break,
            }
        }
        drop(listener);
        graceful.shutdown().await;
    });
    Ok((
        Receiver {
            base_url: format!("http://{shown}:{port}"),
            port,
            stop,
            task,
        },
        rx,
    ))
}

fn reply(
    status: u16,
    body: Option<Value>,
    header: Option<(HeaderName, &'static str)>,
) -> Response<Full<Bytes>> {
    let mut response = Response::builder()
        .status(StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR));
    if let Some((name, value)) = header {
        response = response.header(name, value);
    }
    let body = match body {
        Some(body) => {
            response = response.header(CONTENT_TYPE, "application/json");
            Bytes::from(body.to_string())
        }
        None => Bytes::new(),
    };
    response.body(Full::new(body)).unwrap_or_default()
}

fn terminated_error(error: &Value) -> Value {
    let mut kept = Map::new();
    if let Some(code) = error.get("code").filter(|c| c.is_number()) {
        kept.insert("code".into(), code.clone());
    }
    if let Some(message) = error.get("message").filter(|m| m.is_string()) {
        kept.insert("message".into(), message.clone());
    }
    if let Some(data) = error.get("data") {
        kept.insert("data".into(), data.clone());
    }
    Value::Object(kept)
}

fn occurrence(body: &Map<String, Value>) -> Option<Value> {
    let text = |key: &str| {
        body.get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    };
    let (event_id, name) = (text("eventId")?, text("name")?);
    let mut event = Map::new();
    event.insert("eventId".into(), json!(event_id));
    event.insert("name".into(), json!(name));
    let timestamp = body
        .get("timestamp")
        .and_then(Value::as_str)
        .map_or_else(now_iso, str::to_owned);
    event.insert("timestamp".into(), json!(timestamp));
    let data = body.get("data").filter(|d| d.is_object()).cloned();
    event.insert("data".into(), data.unwrap_or_else(|| json!({})));
    if let Some(cursor @ (Value::String(_) | Value::Null)) = body.get("cursor") {
        event.insert("cursor".into(), cursor.clone());
    }
    Some(Value::Object(event))
}

async fn respond(
    req: Request<Incoming>,
    server: Arc<Server>,
) -> Result<Response<Full<Bytes>>, Infallible> {
    let path = req.uri().path().to_owned();
    if server.well_known && path == WELL_KNOWN {
        if req.method() != Method::GET {
            return Ok(reply(405, None, Some((ALLOW, "GET"))));
        }
        return Ok(reply(200, Some(json!({"receivers": server.paths})), None));
    }
    let Some((hook, secrets)) = server.hooks.get(&path).cloned() else {
        return Ok(reply(404, None, None));
    };
    if req.method() != Method::POST {
        return Ok(reply(405, None, Some((ALLOW, "POST"))));
    }
    let too_big = || reply(413, None, Some((CONNECTION, "close")));
    let declared = req
        .headers()
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok()?.parse::<usize>().ok());
    if declared.is_some_and(|n| n > MAX_BODY) {
        return Ok(too_big());
    }
    let (parts, body) = req.into_parts();
    let body = match Limited::new(body, MAX_BODY).collect().await {
        Ok(body) => body.to_bytes(),
        Err(e) if e.is::<http_body_util::LengthLimitError>() => return Ok(too_big()),
        Err(_) => return Ok(reply(400, None, None)),
    };
    let secrets = secrets.lock().map(|s| s.clone()).unwrap_or_default();
    let (id, timestamp) = match verify(&secrets, &parts.headers, &body, now_sec()) {
        Ok(verified) => verified,
        Err(status) => return Ok(reply(status, None, None)),
    };
    let Ok(Value::Object(body)) = serde_json::from_slice::<Value>(&body) else {
        return Ok(reply(400, None, None));
    };
    let envelope = match body.get("type") {
        // A signed challenge proves the receiver holds the secret; it is not a delivery.
        Some(Value::String(t)) if t == "verification" => {
            return Ok(match body.get("challenge").and_then(Value::as_str) {
                Some(challenge) if !challenge.is_empty() => {
                    reply(200, Some(json!({"challenge": challenge})), None)
                }
                _ => reply(400, None, None),
            });
        }
        Some(Value::String(t)) if t == "gap" => Envelope::Gap(
            body.get("cursor")
                .and_then(Value::as_str)
                .filter(|c| c.len() <= MAX_GAP_CURSOR)
                .map(str::to_owned),
        ),
        Some(Value::String(t)) if t == "terminated" => Envelope::Terminated(
            body.get("error")
                .filter(|e| e.is_object())
                .map(terminated_error),
        ),
        Some(Value::String(_)) => return Ok(reply(400, None, None)),
        _ => match occurrence(&body) {
            Some(event) => Envelope::Event(event),
            None => return Ok(reply(400, None, None)),
        },
    };
    let subscription = parts
        .headers
        .get("x-mcp-subscription-id")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let (done, verdict) = oneshot::channel();
    let delivery = Delivery {
        hook,
        id,
        timestamp,
        subscription,
        envelope,
        done,
    };
    if server.deliveries.send(delivery).is_err() {
        return Ok(reply(503, None, None));
    }
    // A handler that went away without answering is shutting down: the sender should retry.
    Ok(reply(verdict.await.unwrap_or(503), None, None))
}

pub struct ExecOutcome {
    pub status: i32,
    pub stdout: String,
    pub stderr: String,
    pub ms: u64,
}

/// Runs `command` in a shell for one event: the event's JSON on stdin and its IDs in the
/// environment. Dropping the future kills the command.
pub async fn exec(
    command: &str,
    event: &Value,
    subscription: Option<&str>,
    source: &str,
) -> std::io::Result<ExecOutcome> {
    let started = Instant::now();
    let payload = event.to_string();
    let mut cmd = if cfg!(windows) {
        let mut cmd = tokio::process::Command::new("cmd");
        cmd.arg("/C").arg(command);
        cmd
    } else {
        let mut cmd = tokio::process::Command::new("sh");
        cmd.arg("-c").arg(command);
        cmd
    };
    let text = |v: &Value| v.as_str().map(str::to_owned);
    cmd.env_remove("UPLINK_EVENT_JSON")
        .env_remove("UPLINK_EVENT_JSON_OMITTED")
        .env("UPLINK_EVENT_BYTES", payload.len().to_string())
        .env(
            "UPLINK_EVENT_ID",
            text(&event["eventId"]).unwrap_or_default(),
        )
        .env(
            "UPLINK_EVENT_NAME",
            text(&event["name"]).unwrap_or_default(),
        )
        .env("UPLINK_EVENT_SOURCE", source);
    if payload.len() <= MAX_ENV_JSON {
        cmd.env("UPLINK_EVENT_JSON", &payload);
    } else {
        cmd.env("UPLINK_EVENT_JSON_OMITTED", "1");
    }
    if let Some(cursor) = text(&event["cursor"]) {
        cmd.env("UPLINK_EVENT_CURSOR", cursor);
    }
    if let Some(subscription) = subscription {
        cmd.env("UPLINK_SUBSCRIPTION_ID", subscription);
    }
    for (key, var) in [
        ("messageId", "UPLINK_MESSAGE_ID"),
        ("channelId", "UPLINK_CHANNEL_ID"),
        ("runId", "UPLINK_RUN_ID"),
        ("taskId", "UPLINK_TASK_ID"),
        ("pairId", "UPLINK_PAIR_ID"),
    ] {
        if let Some(value) = text(&event["data"][key]) {
            cmd.env(var, value);
        }
    }
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let stdin = child.stdin.take();
    let feed = async move {
        if let Some(mut stdin) = stdin {
            // A command that never reads its input is fine.
            let _ = stdin.write_all(format!("{payload}\n").as_bytes()).await;
        }
    };
    let ((), output) = tokio::join!(feed, child.wait_with_output());
    let output = output?;
    Ok(ExecOutcome {
        status: output.status.code().unwrap_or(1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        ms: started.elapsed().as_millis() as u64,
    })
}

/// A positive whole number from the command line, for counts like `--max-events`.
pub fn positive(raw: &str, message: &str) -> Result<u64, Failure> {
    raw.trim()
        .parse::<u64>()
        .ok()
        .filter(|n| *n >= 1)
        .ok_or_else(|| usage(message))
}

pub fn parse_port(raw: Option<&str>) -> Result<u16, Failure> {
    match raw {
        None => Ok(0),
        Some(raw) => raw
            .trim()
            .parse()
            .map_err(|_| usage("--port must be an integer between 0 and 65535.")),
    }
}

async fn receiver_command(p: &Parsed<'_>) -> Result<(), Failure> {
    let host = p.value("host").unwrap_or("127.0.0.1");
    let port = parse_port(p.value("port"))?;
    let max_events = match p.value("max-events") {
        Some(raw) => Some(positive(raw, "--max-events must be a positive integer.")?),
        None => p.flag("once").then_some(1),
    };
    if p.value("secret").is_some() && p.value("secret-file").is_some() {
        return Err(usage("Pass either --secret or --secret-file, not both."));
    }
    let env_secret = std::env::var("UPLINK_WEBHOOK_SECRET")
        .ok()
        .filter(|s| !s.trim().is_empty());
    let mut generated = None;
    let primary = if let Some(file) = p.value("secret-file") {
        let text = tokio::fs::read_to_string(file)
            .await
            .map_err(|e| usage(format!("Could not read --secret-file {file}: {e}")))?;
        check_secret(&text, "--secret-file")?
    } else if let Some(secret) = p.value("secret") {
        check_secret(secret, "--secret")?
    } else if let Some(secret) = env_secret {
        check_secret(&secret, "UPLINK_WEBHOOK_SECRET")?
    } else {
        let secret = generate_secret();
        generated = Some(secret.clone());
        secret
    };
    let mut secrets = vec![primary];
    for old in p.values("old-secret") {
        secrets.push(check_secret(old, "--old-secret")?);
    }
    let well_known = p.flag("well-known");
    let path = match p.value("path") {
        Some(path) if path.starts_with('/') => path.to_owned(),
        Some(path) => format!("/{path}"),
        None => random_path(),
    };
    if well_known && path == WELL_KNOWN {
        return Err(usage(format!(
            "--path cannot be {WELL_KNOWN} when --well-known is enabled."
        )));
    }
    let state_file = p.value("state-file").map(PathBuf::from);
    let mut replay = match &state_file {
        Some(file) => Replay::load(file).await?,
        None => Replay::default(),
    };
    let hook = Hook {
        path: path.clone(),
        secrets: Arc::new(Mutex::new(secrets)),
    };
    let (receiver, mut deliveries) = listen(host, port, vec![hook], well_known).await?;
    let url = format!("{}{path}", receiver.base_url);
    let well_known_url = well_known.then(|| format!("{}{WELL_KNOWN}", receiver.base_url));
    if p.json {
        let mut ready = json!({"type": "ready", "url": url, "path": path, "port": receiver.port});
        if let Some(w) = &well_known_url {
            ready["wellKnownUrl"] = json!(w);
        }
        if let Some(g) = &generated {
            ready["generatedSecret"] = json!(g);
        }
        out(&format!("{ready}\n"));
    } else {
        out(&format!("Webhook receiver listening on {url}\n"));
        if let Some(w) = &well_known_url {
            out(&format!("Well-known discovery: {w}\n"));
        }
        if let Some(g) = &generated {
            out(&format!("Generated signing secret: {g}\n"));
        }
    }

    let command = p.value("exec");
    let mut handled = 0;
    let run = async {
        while let Some(delivery) = deliveries.recv().await {
            // A repeated delivery is answered 200 without running, and is not one more event.
            let mut ran = false;
            let status = replay
                .accept(state_file.as_deref(), &delivery, || {
                    ran = true;
                    report(&delivery, command, p.json)
                })
                .await;
            let event = matches!(delivery.envelope, Envelope::Event(_));
            let _ = delivery.done.send(status);
            if status == 200 && ran && event {
                handled += 1;
                if max_events.is_some_and(|max| handled >= max) {
                    break;
                }
            }
        }
    };
    tokio::select! {
        () = run => {}
        () = stop_signal() => {}
    }
    drop(deliveries);
    receiver.close().await;
    Ok(())
}

fn with_subscription(mut line: Value, subscription: Option<&str>) -> Value {
    if let Some(subscription) = subscription {
        line["subscriptionId"] = json!(subscription);
    }
    line
}

/// Shows (or with `--exec`, hands off) one delivery; an error means the sender should retry.
async fn report(delivery: &Delivery, command: Option<&str>, json: bool) -> Result<(), ()> {
    let sub = delivery.subscription.as_deref();
    let note = sub.map(|s| format!(" ({s})")).unwrap_or_default();
    match &delivery.envelope {
        Envelope::Event(event) => {
            let name = event["name"].as_str().unwrap_or_default();
            let id = event["eventId"].as_str().unwrap_or_default();
            let mut line = with_subscription(json!({"type": "event", "event": event}), sub);
            if let Some(command) = command {
                let ran = exec(command, event, sub, "webhook")
                    .await
                    .map_err(|e| err(&format!("--exec failed to start: {e}\n")))?;
                if ran.status != 0 {
                    err(&ran.stderr);
                    return Err(());
                }
                if json {
                    line["exec"] = json!({"exitCode": ran.status, "durationMs": ran.ms});
                    out(&format!("{line}\n"));
                } else {
                    out(&format!(
                        "[{name}] {id} (exec ok in {}ms)\n{}",
                        ran.ms, ran.stdout
                    ));
                }
            } else if json {
                out(&format!("{line}\n"));
            } else {
                out(&format!("[{name}] {id}{note}: {}\n", event["data"]));
            }
        }
        Envelope::Gap(cursor) => {
            if json {
                let line = with_subscription(json!({"type": "gap", "cursor": cursor}), sub);
                out(&format!("{line}\n"));
            } else {
                let cursor = cursor.as_deref().unwrap_or("none");
                err(&format!(
                    "[gap] events skipped{note}; catch-up cursor: {cursor}\n"
                ));
            }
        }
        Envelope::Terminated(error) => {
            if json {
                let mut line = json!({"type": "terminated"});
                if let Some(error) = error {
                    line["error"] = error.clone();
                }
                out(&format!("{}\n", with_subscription(line, sub)));
            } else {
                let message = error
                    .as_ref()
                    .and_then(|e| e["message"].as_str())
                    .unwrap_or("Subscription ended");
                err(&format!("[terminated]{note} {message}\n"));
            }
        }
    }
    Ok(())
}
