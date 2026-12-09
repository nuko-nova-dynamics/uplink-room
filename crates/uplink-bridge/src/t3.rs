//! T3 Code's own client protocol: pairing (a one-time token exchanged for a bearer session), a
//! WebSocket ticket, and Effect RPC messages as JSON over `/ws`. T3 Code's typed contracts are
//! private packages, so the bridge speaks the wire format itself; the shapes are the ones the
//! TypeScript bridge checked against T3 Code (packages/bridge/src/adapters/t3client.ts).
//!
//! Frames (effect's RpcMessage.ts): the client sends `Request {id, tag, payload, headers}`, `Ack
//! {requestId}` after each stream `Chunk`, and `Ping`; the server sends `Chunk {requestId,
//! values}`, `Exit {requestId, exit}`, `Defect` and `Pong`. T3 Code streams with acks, so a stream
//! the client doesn't ack stalls.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::{SinkExt, StreamExt};
use reqwest::{StatusCode, Url};
use serde_json::{Map, Value, json};
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;
use tokio::process::Command;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use crate::shell::on_path;

/// T3 Code's local server, where `t3-pair` and the bridge's own pairing look by default.
pub const DEFAULT_URL: &str = "http://127.0.0.1:3773";
/// What the bridge asks for: reading threads, and launching, answering and stopping them.
const SCOPES: [&str; 2] = ["orchestration:read", "orchestration:operate"];
/// The orchestration protocol the bridge speaks (T3 Code's `ORCHESTRATION_PROTOCOL_VERSION`).
const PROTOCOL: &str = "2";
/// How long a pairing or ticket request may take (t3client.ts, `post`).
const HTTP_TIMEOUT: Duration = Duration::from_secs(15);
/// How long the `t3` CLI may take, and how much it may print (process.ts, `jsonCommand`).
const CLI_TIMEOUT: Duration = Duration::from_secs(10);
const CLI_MAX_OUTPUT: u64 = 4 * 1024 * 1024;

/// A paired bearer session with a T3 Code server, kept as `t3` in `bridge.json`. The token never
/// goes to the room.
#[derive(Clone, PartialEq)]
pub struct Session {
    pub url: String,
    pub token: String,
    /// When the session ends (ms since 1970). T3 Code gives no refresh, so after it the bridge
    /// pairs again.
    pub expires_at: Option<f64>,
}

impl Session {
    pub fn saved(config: &Map<String, Value>) -> Option<Self> {
        let t3 = config.get("t3")?;
        Some(Self {
            url: t3["url"].as_str()?.into(),
            token: t3["token"]
                .as_str()
                .filter(|token| !token.is_empty())?
                .into(),
            expires_at: t3["expiresAt"].as_f64(),
        })
    }

    pub fn json(&self) -> Value {
        let mut saved = json!({ "url": self.url, "token": self.token });
        if let Some(at) = self.expires_at {
            saved["expiresAt"] = crate::limits::js_number(at);
        }
        saved
    }
}

/// Why T3 Code didn't answer as asked. `refused`: it turned the session down (expired, revoked or
/// another server), so trying the same one again doesn't help.
pub struct Failure {
    pub refused: bool,
    pub message: String,
}

impl Failure {
    fn unavailable(message: String) -> Self {
        Self {
            refused: false,
            message,
        }
    }
}

pub fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |since| since.as_millis() as f64)
}

/// The `t3` CLI on this machine: `UPLINK_T3`, then PATH, then where T3 Code installs it
/// (`~/.t3/bin`), as the app's bridge has a GUI app's short PATH.
fn executable() -> Option<String> {
    if let Some(chosen) = std::env::var_os("UPLINK_T3").filter(|chosen| !chosen.is_empty()) {
        return on_path(&chosen.to_string_lossy());
    }
    on_path("t3").or_else(|| {
        let installed: PathBuf = std::env::home_dir()?.join(".t3").join("bin").join("t3");
        on_path(&installed.to_string_lossy())
    })
}

/// Whether `url` names this machine.
fn loopback(url: &str) -> bool {
    Url::parse(url).is_ok_and(|url| match url.host() {
        Some(url::Host::Domain(name)) => name == "localhost",
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    })
}

/// Pairs with the T3 Code server at `url`: a one-time token with only the bridge's scopes, minted
/// with this machine's `t3` CLI unless `token` is given, exchanged for a bearer session. Returns
/// the session and the scopes T3 Code granted.
pub async fn pair(
    url: &str,
    token: Option<&str>,
    base_dir: Option<&str>,
) -> Result<(Session, String), String> {
    let token = match token {
        Some(token) => token.to_owned(),
        None => {
            // A token from the local CLI is this machine's T3 Code's: it never goes elsewhere.
            if !loopback(url) {
                return Err(format!(
                    "Only a T3 Code server on this machine can be paired by itself, not {url}. Run uplink-bridge t3-pair --url <url> --token <token>."
                ));
            }
            let program =
                executable().ok_or("T3 Code's t3 CLI isn't installed on this machine.")?;
            let mut args = vec!["auth", "pairing", "create"];
            for scope in SCOPES {
                args.extend(["--scope", scope]);
            }
            args.extend(["--ttl", "5m", "--label", "Uplink Room bridge", "--json"]);
            if let Some(dir) = base_dir {
                args.extend(["--base-dir", dir]);
            }
            let issued = json_command(&program, &args).await?;
            issued["credential"]
                .as_str()
                .filter(|credential| !credential.is_empty())
                .ok_or("t3 auth pairing create printed no credential.")?
                .to_owned()
        }
    };
    exchange(url, &token).await.map_err(|e| e.message)
}

/// Runs a tool once and reads its JSON output.
async fn json_command(program: &str, args: &[&str]) -> Result<Value, String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("Could not run {program}: {e}"))?;
    let mut output = Vec::new();
    let mut stdout = child.stdout.take().expect("piped").take(CLI_MAX_OUTPUT + 1);
    let ran = tokio::time::timeout(CLI_TIMEOUT, async {
        stdout.read_to_end(&mut output).await?;
        child.wait().await
    })
    .await
    .map_err(|_| format!("{program} timed out"))?
    .map_err(|e| format!("Could not run {program}: {e}"))?;
    if output.len() as u64 > CLI_MAX_OUTPUT {
        return Err(format!("{program} wrote too much output"));
    }
    if !ran.success() {
        return Err(format!(
            "{program} exited with {}",
            ran.code()
                .map_or("a signal".into(), |code| code.to_string())
        ));
    }
    serde_json::from_slice(&output).map_err(|e| format!("{program} printed no JSON: {e}"))
}

fn endpoint(base: &str, path: &str) -> Result<Url, Failure> {
    let base = if base.ends_with('/') {
        base.to_owned()
    } else {
        format!("{base}/")
    };
    Url::parse(&base)
        .and_then(|base| base.join(path))
        .map_err(|e| Failure::unavailable(format!("{base} isn't a T3 Code address: {e}")))
}

async fn post(
    url: Url,
    bearer: Option<&str>,
    form: Option<String>,
) -> Result<reqwest::Response, Failure> {
    let mut request = reqwest::Client::new()
        .post(url.clone())
        .timeout(HTTP_TIMEOUT);
    if let Some(token) = bearer {
        request = request.bearer_auth(token);
    }
    if let Some(body) = form {
        request = request
            .header("content-type", "application/x-www-form-urlencoded")
            .body(body);
    }
    request
        .send()
        .await
        .map_err(|e| Failure::unavailable(format!("T3 Code isn't reachable at {url}: {e}")))
}

async fn failure(response: reqwest::Response, what: &str) -> Failure {
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    let body: String = body.chars().take(300).collect();
    Failure {
        refused: status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN,
        message: format!(
            "{what} failed with HTTP {}{}",
            status.as_u16(),
            if body.is_empty() {
                String::new()
            } else {
                format!(": {body}")
            }
        ),
    }
}

/// Exchanges a one-time pairing token for a bearer session with the bridge's scopes.
async fn exchange(url: &str, credential: &str) -> Result<(Session, String), Failure> {
    let form = url::form_urlencoded::Serializer::new(String::new())
        .append_pair(
            "grant_type",
            "urn:ietf:params:oauth:grant-type:token-exchange",
        )
        .append_pair("subject_token", credential)
        .append_pair(
            "subject_token_type",
            "urn:t3:params:oauth:token-type:environment-bootstrap",
        )
        .append_pair(
            "requested_token_type",
            "urn:ietf:params:oauth:token-type:access_token",
        )
        .append_pair("scope", &SCOPES.join(" "))
        .append_pair("client_label", "Uplink Room bridge")
        .append_pair("client_device_type", "bot")
        .finish();
    let response = post(endpoint(url, "oauth/token")?, None, Some(form)).await?;
    if !response.status().is_success() {
        return Err(failure(response, "Pairing with T3 Code").await);
    }
    let body = response.bytes().await.unwrap_or_default();
    let result: Value = serde_json::from_slice(&body)
        .map_err(|e| Failure::unavailable(format!("T3 Code's pairing answer wasn't JSON: {e}")))?;
    if result["token_type"] != "Bearer" {
        return Err(Failure {
            refused: true,
            message: format!(
                "T3 Code issued a {} token; the bridge needs a Bearer one.",
                result["token_type"].as_str().unwrap_or("different")
            ),
        });
    }
    let (Some(token), Some(expires_in)) = (
        result["access_token"].as_str(),
        result["expires_in"].as_f64(),
    ) else {
        return Err(Failure::unavailable(
            "T3 Code's pairing answer had no token.".into(),
        ));
    };
    let session = Session {
        url: url.into(),
        token: token.into(),
        expires_at: Some(now_ms() + expires_in * 1000.0),
    };
    Ok((session, result["scope"].as_str().unwrap_or_default().into()))
}

async fn socket_ticket(session: &Session) -> Result<String, Failure> {
    let bearer = Some(session.token.as_str());
    let mut response = post(
        endpoint(&session.url, "api/auth/websocket-ticket/rpc")?,
        bearer,
        None,
    )
    .await?;
    // A server older than ticket audiences has only the bare path.
    if response.status() == StatusCode::NOT_FOUND {
        response = post(
            endpoint(&session.url, "api/auth/websocket-ticket")?,
            bearer,
            None,
        )
        .await?;
    }
    if !response.status().is_success() {
        return Err(failure(response, "Getting a T3 Code socket ticket").await);
    }
    let body = response.bytes().await.unwrap_or_default();
    let answer: Value = serde_json::from_slice(&body).unwrap_or_default();
    answer["ticket"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| Failure::unavailable("T3 Code gave no socket ticket.".into()))
}

/// What T3 Code sent on the socket.
pub enum Frame {
    /// Values of the stream that request `id` opened.
    Chunk(String, Vec<Value>),
    /// Request `id` ended, with its result.
    Exit(String, Result<Value, Failure>),
}

/// One WebSocket connection to a T3 Code server.
pub struct Rpc {
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
    next_id: u64,
}

impl Rpc {
    pub async fn connect(session: &Session) -> Result<Self, Failure> {
        let ticket = socket_ticket(session).await?;
        let mut url = endpoint(&session.url, "ws")?;
        let scheme = if url.scheme() == "https" { "wss" } else { "ws" };
        let _ = url.set_scheme(scheme);
        url.query_pairs_mut()
            .append_pair("wsTicket", &ticket)
            .append_pair("orchestrationProtocol", PROTOCOL);
        let (socket, _) = tokio_tungstenite::connect_async(url.as_str())
            .await
            .map_err(|e| {
                Failure::unavailable(format!(
                    "Couldn't open T3 Code's socket at {}: {e}",
                    session.url
                ))
            })?;
        Ok(Self { socket, next_id: 0 })
    }

    async fn write(&mut self, frame: Value) -> bool {
        self.socket
            .send(Message::Text(frame.to_string().into()))
            .await
            .is_ok()
    }

    /// Sends a request (or opens a stream) and returns its id, or None once the socket is gone.
    pub async fn request(&mut self, tag: &str, payload: Value) -> Option<String> {
        let id = self.next_id.to_string();
        self.next_id += 1;
        let sent = self
            .write(json!({ "_tag": "Request", "id": id, "tag": tag, "payload": payload, "headers": [] }))
            .await;
        sent.then_some(id)
    }

    pub async fn ping(&mut self) -> bool {
        self.write(json!({ "_tag": "Ping" })).await
    }

    /// The frames of the next message T3 Code sent (none for a `Pong`), with each stream chunk
    /// acknowledged. None once the socket closed, or T3 Code reported a protocol defect.
    pub async fn next(&mut self) -> Option<Vec<Frame>> {
        loop {
            let text = match self.socket.next().await? {
                Ok(Message::Text(text)) => text,
                Ok(Message::Close(_)) | Err(_) => return None,
                Ok(_) => continue,
            };
            let Ok(decoded) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            let messages = match decoded {
                Value::Array(messages) => messages,
                single => vec![single],
            };
            let mut frames = Vec::new();
            for mut message in messages {
                let id = match &message["requestId"] {
                    Value::String(id) => id.clone(),
                    Value::Number(id) => id.to_string(),
                    _ => String::new(),
                };
                match message["_tag"].as_str() {
                    Some("Chunk") => {
                        let values = match message["values"].take() {
                            Value::Array(values) => values,
                            _ => Vec::new(),
                        };
                        frames.push(Frame::Chunk(id.clone(), values));
                        if !self.write(json!({ "_tag": "Ack", "requestId": id })).await {
                            return None;
                        }
                    }
                    Some("Exit") => frames.push(Frame::Exit(id, exit(message["exit"].take()))),
                    Some("Defect") => return None,
                    _ => {}
                }
            }
            return Some(frames);
        }
    }
}

fn exit(exit: Value) -> Result<Value, Failure> {
    if exit["_tag"] == "Success" {
        return Ok(exit["value"].clone());
    }
    let causes = exit["cause"].as_array().cloned().unwrap_or_default();
    let failed = causes.iter().find(|cause| cause["_tag"] == "Fail");
    if let Some(error) = failed.map(|cause| &cause["error"]) {
        return Err(Failure {
            refused: error["_tag"] == "EnvironmentAuthorizationError",
            message: error["message"]
                .as_str()
                .or(error["_tag"].as_str())
                .unwrap_or("T3 Code refused the request")
                .into(),
        });
    }
    let defect = causes.iter().find(|cause| cause["_tag"] == "Die");
    Err(Failure::unavailable(
        defect
            .and_then(|cause| cause["defect"].as_str())
            .unwrap_or("T3 Code's request ended without a result")
            .into(),
    ))
}

/// A session to use instead of `current`: one saved since (`t3-pair`), or, when `may_pair`, a new
/// one from pairing with this machine's T3 Code by itself, saved for next time. Only T3 Code's own
/// local address is paired this way: a session `t3-pair` pointed elsewhere is never replaced by
/// one from this machine.
pub async fn fresh_session(
    home: &Path,
    current: Option<&Session>,
    may_pair: bool,
) -> Option<Session> {
    let before = crate::config::load(home)
        .ok()
        .and_then(|config| Session::saved(&config));
    if let Some(saved) = before.as_ref()
        && current.is_none_or(|current| current != saved)
    {
        return Some(saved.clone());
    }
    let url = before
        .as_ref()
        .map_or(DEFAULT_URL, |saved| saved.url.as_str());
    if !may_pair || url != DEFAULT_URL {
        return None;
    }
    let session = match pair(DEFAULT_URL, None, None).await {
        Ok((session, _)) => session,
        Err(reason) => {
            println!("Couldn't pair with T3 Code by itself: {reason}");
            return None;
        }
    };
    // A `t3-pair` that saved its own session meanwhile wins: the bridge uses that one instead.
    let mut kept = None;
    let _ = crate::config::update(home, |config| {
        let now = Session::saved(config);
        if now.as_ref().map(|s| &s.token) == before.as_ref().map(|s| &s.token) {
            config.insert("t3".into(), session.json());
        } else {
            kept = now;
        }
    });
    if kept.is_some() {
        return kept;
    }
    println!("Paired with T3 Code at {}{}.", session.url, until(&session));
    Some(session)
}

/// " until <when>", for a session that ends.
pub fn until(session: &Session) -> String {
    session
        .expires_at
        .and_then(|ms| jiff::Timestamp::from_millisecond(ms as i64).ok())
        .map(|at| format!(" until {}", at.strftime("%Y-%m-%d %H:%M UTC")))
        .unwrap_or_default()
}
