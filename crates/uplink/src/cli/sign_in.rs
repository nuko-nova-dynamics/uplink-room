//! `uplink login` without --key: a person signs in with Clerk (OAuth 2.0 with PKCE), in this
//! computer's browser or with a code on another device, and the room swaps the ID token for a
//! CLI sign-in (`urs_…`). Clerk's own tokens are revoked as soon as the swap is done.

use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use reqwest::Client;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use url::Url;

use super::Failure;

const BROWSER_TIMEOUT: Duration = Duration::from_secs(600);

pub enum Method {
    /// Sign in in this computer's browser; `open` says whether to open it, or only print the link.
    Browser { open: bool },
    /// Sign in on another device with a code.
    Device,
}

struct Start {
    issuer: String,
    client_id: String,
    scopes: String,
    nonce: String,
}

struct Endpoints {
    authorization: String,
    token: String,
    device: Option<String>,
    revocation: Option<String>,
}

/// Signs in and returns the room's answer: `{ token, signInId, expiresAt, person }`.
/// `say` prints instructions for the person, on standard error.
pub async fn sign_in(
    url: &str,
    name: &str,
    method: Method,
    say: impl Fn(&str),
) -> Result<Value, Failure> {
    let http = Client::builder()
        .build()
        .map_err(|e| Failure::new("network_error", format!("Could not reach {url}: {e}")))?;
    let started = room_post(&http, url, "cli-sign-in", json!({})).await?;
    let text = |key: &str| started[key].as_str().map(str::to_owned);
    let (Some(issuer), Some(client_id), Some(scopes), Some(nonce)) = (
        text("issuer"),
        text("clientId"),
        text("scopes"),
        text("nonce"),
    ) else {
        return Err(Failure::new(
            "bad_response",
            format!("{url} started a sign-in without saying where."),
        ));
    };
    let start = Start {
        issuer,
        client_id,
        scopes,
        nonce,
    };
    let endpoints = endpoints(&http, &start.issuer).await?;
    let tokens = match method {
        Method::Device => device_flow(&http, &start, &endpoints, &say).await?,
        Method::Browser { open } => browser_flow(&http, &start, &endpoints, open, &say).await?,
    };
    let answer = match tokens["id_token"].as_str() {
        Some(id_token) => {
            room_post(
                &http,
                url,
                "cli-sign-in/token",
                json!({ "idToken": id_token, "name": name }),
            )
            .await
        }
        None => Err(Failure::new(
            "bad_response",
            "Clerk returned no ID token. The command line's OAuth application needs the openid scope.",
        )),
    };
    revoke_clerk_tokens(&http, &start, &endpoints, &tokens).await;
    answer
}

async fn room_post(http: &Client, url: &str, path: &str, body: Value) -> Result<Value, Failure> {
    let full = format!("{url}/api/v1/{path}");
    let response = http
        .post(&full)
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .map_err(|e| Failure::new("network_error", format!("Could not reach {url}: {e}")))?;
    let status = response.status().as_u16();
    let answer: Value = response
        .bytes()
        .await
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    if answer["ok"] == true {
        return Ok(answer["result"].clone());
    }
    if let Some(code) = answer["error"]["code"].as_str() {
        let message = answer["error"]["message"].as_str().unwrap_or(code);
        return Err(Failure::new(code, message));
    }
    if status == 404 {
        return Err(Failure::new(
            "not_found",
            format!(
                "{url} doesn't offer command-line sign-in: update its deployment, or use an agent key (uplink login --key)."
            ),
        ));
    }
    Err(Failure::new(
        "bad_response",
        format!("HTTP {status} from {full}."),
    ))
}

/// A GET, or a form POST, to Clerk: its status and JSON body (empty when it sent none).
async fn clerk(
    http: &Client,
    url: &str,
    form: Option<&[(&str, &str)]>,
) -> Result<(u16, Map<String, Value>), Failure> {
    let request = match form {
        None => http.get(url),
        Some(fields) => {
            let body = url::form_urlencoded::Serializer::new(String::new())
                .extend_pairs(fields)
                .finish();
            http.post(url)
                .header("content-type", "application/x-www-form-urlencoded")
                .body(body)
        }
    };
    let response = request.send().await.map_err(|e| {
        let origin =
            Url::parse(url).map_or_else(|_| url.to_owned(), |u| u.origin().ascii_serialization());
        Failure::new("network_error", format!("Could not reach {origin}: {e}"))
    })?;
    let status = response.status().as_u16();
    let body = match response
        .bytes()
        .await
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
    {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    };
    Ok((status, body))
}

fn oauth_failure(body: &Map<String, Value>, what: &str) -> Failure {
    let code = body
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or("bad_response");
    let description = body
        .get("error_description")
        .and_then(Value::as_str)
        .map(|d| format!(": {d}"))
        .unwrap_or_default();
    Failure::new(code, format!("{what} failed ({code}{description})."))
}

async fn endpoints(http: &Client, issuer: &str) -> Result<Endpoints, Failure> {
    let (status, body) = clerk(
        http,
        &format!("{issuer}/.well-known/oauth-authorization-server"),
        None,
    )
    .await?;
    let text = |key: &str| body.get(key).and_then(Value::as_str).map(str::to_owned);
    let described = status == 200 && text("issuer").as_deref() == Some(issuer);
    let (true, Some(authorization), Some(token)) = (
        described,
        text("authorization_endpoint"),
        text("token_endpoint"),
    ) else {
        return Err(Failure::new(
            "bad_response",
            format!("{issuer} didn't describe its sign-in endpoints."),
        ));
    };
    let endpoints = Endpoints {
        authorization,
        token,
        device: text("device_authorization_endpoint"),
        revocation: text("revocation_endpoint"),
    };
    let named = [
        Some(&endpoints.authorization),
        Some(&endpoints.token),
        endpoints.device.as_ref(),
        endpoints.revocation.as_ref(),
    ];
    for endpoint in named.into_iter().flatten() {
        if Url::parse(endpoint).map_or(true, |u| u.scheme() != "https") {
            return Err(Failure::new(
                "bad_response",
                format!("{issuer} named an endpoint that isn't HTTPS: {endpoint}"),
            ));
        }
    }
    Ok(endpoints)
}

fn random_value() -> Result<String, Failure> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes)
        .map_err(|e| Failure::new("error", format!("No randomness for the sign-in: {e}")))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn page(text: &str) -> String {
    let escaped = text.replace('&', "&amp;").replace('<', "&lt;");
    format!(
        "<!doctype html><meta charset=\"utf-8\"><title>Uplink Room</title><body style=\"font:16px system-ui;margin:4rem auto;max-width:32rem\"><p>{escaped}</p></body>"
    )
}

async fn respond(stream: &mut TcpStream, status: u16, text: Option<&str>) {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        _ => "Not Found",
    };
    let body = text.map(page).unwrap_or_default();
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\ncontent-type: text/html; charset=utf-8\r\ncache-control: no-store\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(body.as_bytes()).await;
    let _ = stream.shutdown().await;
}

/// The path and query of the request on `stream`, as a URL under `base`.
async fn request_url(stream: &mut TcpStream, base: &Url) -> Option<Url> {
    let mut head = Vec::new();
    let mut chunk = [0u8; 2048];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") && head.len() < 16 * 1024 {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            break;
        }
        head.extend_from_slice(&chunk[..n]);
    }
    let line = String::from_utf8_lossy(&head);
    let target = line.lines().next()?.split_whitespace().nth(1)?;
    base.join(target).ok()
}

/// What the browser's redirect back to this computer said.
enum Callback {
    Code(String),
    Failed(Failure),
    /// Not the redirect being waited for; keep waiting.
    Ignore,
}

async fn handle_callback(
    mut stream: TcpStream,
    redirect: &Url,
    start: &Start,
    state: &str,
) -> Callback {
    let Some(url) = request_url(&mut stream, redirect).await else {
        return Callback::Ignore;
    };
    if url.path() != "/callback" {
        respond(&mut stream, 404, None).await;
        return Callback::Ignore;
    }
    let param = |name: &str| {
        url.query_pairs()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.into_owned())
    };
    if param("state").as_deref() != Some(state) {
        respond(
            &mut stream,
            400,
            Some("This sign-in link isn't the one uplink login is waiting for."),
        )
        .await;
        return Callback::Ignore;
    }
    if let Some(iss) = param("iss").filter(|iss| *iss != start.issuer) {
        respond(
            &mut stream,
            400,
            Some("This sign-in came from the wrong server."),
        )
        .await;
        return Callback::Failed(Failure::new(
            "invalid",
            format!("The sign-in came from {iss}, not {}.", start.issuer),
        ));
    }
    if let Some(error) = param("error").filter(|e| !e.is_empty()) {
        respond(
            &mut stream,
            200,
            Some("Sign-in canceled. You can close this tab."),
        )
        .await;
        let message = if error == "access_denied" {
            "Sign-in canceled.".to_owned()
        } else {
            format!("Clerk refused the sign-in ({error}).")
        };
        return Callback::Failed(Failure::new(&error, message));
    }
    match param("code").filter(|c| !c.is_empty()) {
        Some(code) => {
            respond(
                &mut stream,
                200,
                Some("Signed in to Uplink Room. You can close this tab."),
            )
            .await;
            Callback::Code(code)
        }
        None => {
            respond(&mut stream, 400, Some("This sign-in link has no code.")).await;
            Callback::Ignore
        }
    }
}

async fn browser_flow(
    http: &Client,
    start: &Start,
    endpoints: &Endpoints,
    open: bool,
    say: &impl Fn(&str),
) -> Result<Value, Failure> {
    let verifier = random_value()?;
    let state = random_value()?;
    let listener = TcpListener::bind("127.0.0.1:0").await.map_err(|e| {
        Failure::new(
            "error",
            format!("Couldn't listen for the sign-in on this computer: {e}"),
        )
    })?;
    let port = listener
        .local_addr()
        .map_err(|e| Failure::new("error", e.to_string()))?
        .port();
    let redirect_uri = format!("http://127.0.0.1:{port}/callback");
    let redirect = Url::parse(&redirect_uri).expect("a loopback URL");
    let mut authorize = Url::parse(&endpoints.authorization).map_err(|_| {
        Failure::new(
            "bad_response",
            format!(
                "{} named an authorization endpoint that isn't a URL.",
                start.issuer
            ),
        )
    })?;
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    authorize
        .query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", &start.client_id)
        .append_pair("redirect_uri", &redirect_uri)
        .append_pair("scope", &start.scopes)
        .append_pair("state", &state)
        .append_pair("nonce", &start.nonce)
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256");
    let link = authorize.to_string();
    if open {
        say(&format!(
            "Opening your browser to sign in to Uplink Room. If it doesn't open, go to:\n  {link}\n"
        ));
        open_in_browser(&link);
    } else {
        say(&format!(
            "Open this link in a browser on this computer to sign in to Uplink Room:\n  {link}\n"
        ));
    }
    let wait = async {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                continue;
            };
            match handle_callback(stream, &redirect, start, &state).await {
                Callback::Code(code) => return Ok(code),
                Callback::Failed(failure) => return Err(failure),
                Callback::Ignore => {}
            }
        }
    };
    let code = tokio::time::timeout(BROWSER_TIMEOUT, wait)
        .await
        .map_err(|_| {
            Failure::new(
                "timeout",
                "Sign-in timed out after 10 minutes. Run `uplink login` again.",
            )
        })??;
    drop(listener);
    let form = [
        ("grant_type", "authorization_code"),
        ("code", code.as_str()),
        ("redirect_uri", redirect_uri.as_str()),
        ("client_id", start.client_id.as_str()),
        ("code_verifier", verifier.as_str()),
    ];
    let (status, body) = clerk(http, &endpoints.token, Some(&form)).await?;
    if status != 200 {
        return Err(oauth_failure(&body, "Getting the sign-in from Clerk"));
    }
    Ok(Value::Object(body))
}

async fn device_flow(
    http: &Client,
    start: &Start,
    endpoints: &Endpoints,
    say: &impl Fn(&str),
) -> Result<Value, Failure> {
    let Some(device_endpoint) = &endpoints.device else {
        return Err(Failure::new(
            "not_configured",
            format!(
                "{} doesn't offer sign-in with a code. Run `uplink login` without --device.",
                start.issuer
            ),
        ));
    };
    let form = [
        ("client_id", start.client_id.as_str()),
        ("scope", start.scopes.as_str()),
        ("nonce", start.nonce.as_str()),
    ];
    let (status, device) = clerk(http, device_endpoint, Some(&form)).await?;
    let text = |key: &str| {
        device
            .get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let (200, Some(device_code), Some(user_code), Some(verification_uri)) = (
        status,
        text("device_code"),
        text("user_code"),
        text("verification_uri"),
    ) else {
        return Err(oauth_failure(&device, "Asking Clerk for a sign-in code"));
    };
    let complete = text("verification_uri_complete")
        .map(|u| format!("\n(or open {u})"))
        .unwrap_or_default();
    say(&format!(
        "To sign in to Uplink Room, open {verification_uri} in a browser on any device and enter the code {user_code}{complete}.\nWaiting for you to approve it...\n"
    ));
    let seconds = |key: &str, default: f64| {
        device
            .get(key)
            .and_then(Value::as_f64)
            .unwrap_or(default)
            .max(0.0)
    };
    let mut interval = Duration::from_secs_f64(seconds("interval", 5.0));
    let deadline = Instant::now() + Duration::from_secs_f64(seconds("expires_in", 600.0));
    let expired = || {
        Failure::new(
            "expired_token",
            "The sign-in code expired. Run `uplink login --device` again.",
        )
    };
    loop {
        if Instant::now() >= deadline {
            return Err(expired());
        }
        tokio::time::sleep(interval).await;
        let form = [
            ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ("device_code", device_code.as_str()),
            ("client_id", start.client_id.as_str()),
        ];
        let Ok((status, body)) = clerk(http, &endpoints.token, Some(&form)).await else {
            interval = (interval * 2).max(Duration::from_secs(1));
            continue;
        };
        if status == 200 {
            return Ok(Value::Object(body));
        }
        match body.get("error").and_then(Value::as_str) {
            Some("authorization_pending") => {}
            Some("slow_down") => interval += Duration::from_secs(5),
            Some("access_denied") => return Err(Failure::new("access_denied", "Sign-in denied.")),
            Some("expired_token") => return Err(expired()),
            _ => return Err(oauth_failure(&body, "Signing in with a code")),
        }
    }
}

async fn revoke_clerk_tokens(http: &Client, start: &Start, endpoints: &Endpoints, tokens: &Value) {
    let Some(revocation) = &endpoints.revocation else {
        return;
    };
    for hint in ["refresh_token", "access_token"] {
        if let Some(token) = tokens[hint].as_str() {
            let form = [
                ("token", token),
                ("token_type_hint", hint),
                ("client_id", start.client_id.as_str()),
            ];
            let _ = clerk(http, revocation, Some(&form)).await;
        }
    }
}

/// Opens `url` in the default browser, ignoring failure: the link is printed too.
fn open_in_browser(url: &str) {
    let (program, args): (&str, Vec<&str>) = if cfg!(target_os = "macos") {
        ("open", vec![url])
    } else if cfg!(windows) {
        ("rundll32", vec!["url.dll,FileProtocolHandler", url])
    } else {
        ("xdg-open", vec![url])
    };
    let _ = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

/// What to call this computer's sign-in by default: its host name.
pub fn host_name() -> String {
    let from_file = std::fs::read_to_string("/proc/sys/kernel/hostname").ok();
    let from_env = || {
        std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .ok()
    };
    let from_command = || {
        std::process::Command::new("hostname")
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
    };
    from_file
        .or_else(from_env)
        .or_else(from_command)
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "this computer".into())
}
