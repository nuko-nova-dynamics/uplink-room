//! `uplink events`: SEP-3415 (`io.modelcontextprotocol/events`) against a remote MCP endpoint,
//! usually the room's own `/mcp`. Discover and list what it offers, poll an event, or subscribe
//! with a local Standard Webhooks receiver that renews, rotates its secret and catches up after
//! a gap by itself.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Map, Value, json};
use tokio::time::{Duration, Instant, sleep_until};
use uplink_core::sign_in::room_credentials;

use super::command::{Action, Command, Parsed};
use super::event_state::{RemoteSaved, RemoteState, Seen, now_iso};
use super::room_events::{parse_duration_ms, stop_signal};
use super::webhooks::{
    Delivery, Envelope, Hook, Replay, WELL_KNOWN, exec, generate_secret, listen, now_sec,
    parse_port, positive, random_path,
};
use super::{BUILT_IN_URL, Failure, err, out};

const PROTOCOL_VERSION: &str = "2026-07-28";
const EVENTS_EXTENSION: &str = "io.modelcontextprotocol/events";
/// Renew this long before the server's deadline, or half the time left if that is shorter
/// (mcpRemoteEvents.ts:631).
const RENEW_LEAD: Duration = Duration::from_secs(60);
/// The shortest wait before a renewal (mcpRemoteEvents.ts:855).
const MIN_RENEW_DELAY: Duration = Duration::from_millis(250);
/// After a secret rotates, the old one is still accepted this long, for deliveries already
/// signed with it (mcpRemoteEvents.ts:632).
const ROTATION_GRACE: Duration = Duration::from_secs(300);
/// The longest wait between failed renewals (mcpRemoteEvents.ts:840).
const MAX_RENEW_BACKOFF: Duration = Duration::from_secs(60);
/// Pages `events poll --all` reads unless told otherwise (mcpRemoteEvents.ts:414).
const DEFAULT_MAX_PAGES: u64 = 50;

const URL_HELP: &str = "remote MCP endpoint URL (defaults to UPLINK_MCP_URL or <UPLINK_URL>/mcp)";
const TOKEN_HELP: &str = "Bearer token for the remote MCP endpoint (defaults to UPLINK_MCP_TOKEN)";

pub fn commands() -> Vec<Command> {
    let remote = |c: Command| {
        c.opt("url", Some("mcpUrl"), URL_HELP)
            .opt("token", Some("token"), TOKEN_HELP)
    };
    let mut events = Command::new(
        "events",
        "Discover, list, poll, and subscribe to remote SEP-3415 (io.modelcontextprotocol/events) MCP servers over Streamable HTTP and Standard Webhooks",
        Action::Group,
    );
    events.commands = vec![
        remote(Command::new(
            "discover",
            "Run SEP-3415 server/discover against a remote /mcp endpoint and report event capabilities",
            Action::Native(|p| Box::pin(discover(p))),
        )),
        remote(Command::new(
            "list",
            "Run SEP-3415 events/list against a remote /mcp endpoint (supports --cursor and --all pagination)",
            Action::Native(|p| Box::pin(list(p))),
        ))
        .opt("cursor", Some("cursor"), "continuation cursor from an earlier events/list page")
        .opt("all", None, "follow nextCursor until all event catalog pages are retrieved"),
        remote(Command::new(
            "poll",
            "Run SEP-3415 events/poll against a remote /mcp endpoint (or drain all pages with --all)",
            Action::Native(|p| Box::pin(poll(p))),
        ))
        .arg("eventName", true, false, "")
        .opt("args", Some("json"), "event arguments as a JSON object")
        .opt("cursor", Some("cursor"), "resume cursor from a previous poll (overrides saved cursor when combined with --state-file)")
        .opt("state-file", Some("path"), "JSON file for persisting cursor and deduplication state across polls (and sharing with events subscribe)")
        .opt("max-age", Some("duration"), "replay lookback window when starting without a cursor (e.g. 5m, 1h)")
        .opt("max-events", Some("n"), "maximum events per poll page")
        .opt("all", None, "drain paginated pages while hasMore is true")
        .opt("max-pages", Some("n"), "with --all, cap the number of poll pages fetched (default 50)"),
        remote(Command::new(
            "subscribe",
            "Start a local SEP-3415 Standard Webhooks receiver (sharing one HTTP server across 1..N event names), subscribe to a remote /mcp endpoint with live HMAC challenge, auto-renew/rotate secrets, auto-recover gaps via events/poll, and cleanly unsubscribe on exit",
            Action::Native(|p| Box::pin(subscribe(p))),
        ))
        .arg("eventNames", true, true, "")
        .opt("args", Some("json"), "event arguments as a JSON object (single event)")
        .opt("arg", Some("eventName=json"), "per-event JSON arguments object (repeatable, e.g. --arg room.message.addressed='{\"channelId\":\"c1\"}')")
        .opt("cursor", Some("cursor"), "initial cursor to resume from (for multiple events, repeatable <eventName>=<cursor>)")
        .opt("state-file", Some("path"), "JSON file for persisting cursor, seen eventIds, and Standard Webhooks replay protection across restarts (single event)")
        .opt("ttl", Some("duration"), "requested subscription TTL (e.g. 1h, 30m)")
        .opt("max-age", Some("duration"), "replay lookback window (e.g. 5m)")
        .opt("host", Some("host"), "local HTTP bind host (default 127.0.0.1)")
        .opt("port", Some("port"), "local HTTP bind port (default 0 for ephemeral)")
        .opt("path", Some("path"), "custom webhook callback path (or path prefix when subscribing to multiple events; must start with /)")
        .opt("public-url", Some("baseUrl"), "externally reachable base URL (for tunnels or reverse proxies)")
        .opt("well-known", None, "serve GET /.well-known/mcp-webhook-receiver.json")
        .opt("no-poll-on-gap", None, "do not automatically run events/poll on signed gap envelopes")
        .opt("no-rotate-secret", None, "keep the same Standard Webhooks signing secret across renewals")
        .opt("exec", Some("command"), "shell command to run sequentially per event (full JSON on stdin; UPLINK_EVENT_JSON env set for payloads <= 32 KiB)")
        .opt("fail-on-exec-error", None, "return HTTP 503 to trigger remote retry when --exec exits non-zero")
        .opt("once", None, "exit cleanly after handling one event")
        .opt("max-events", Some("n"), "exit cleanly after handling this many events"),
        remote(Command::new(
            "unsubscribe",
            "Run SEP-3415 events/unsubscribe against a remote /mcp endpoint to remove a webhook subscription",
            Action::Native(|p| Box::pin(unsubscribe(p))),
        ))
        .arg("eventName", true, false, "")
        .opt("callback-url", Some("url"), "exact webhook callback URL registered with events/subscribe")
        .opt("args", Some("json"), "event arguments JSON object matching the subscription"),
    ];
    vec![events]
}

fn usage(message: impl Into<String>) -> Failure {
    Failure::new("usage", message)
}

// --- The remote endpoint ----------------------------------------------------------------

/// A JSON-RPC error from the endpoint, or the HTTP failure standing in for one.
struct RpcError {
    code: i64,
    message: String,
}

impl From<RpcError> for Failure {
    fn from(e: RpcError) -> Self {
        Failure::new("error", e.message)
    }
}

struct Mcp {
    url: String,
    token: Option<String>,
    http: reqwest::Client,
    next_id: AtomicU64,
}

/// A routing header's value: plain when it is printable ASCII, else SEP-2243's base64 form.
fn routing(value: &str) -> String {
    let plain = !value.is_empty()
        && value.bytes().all(|b| (0x21..=0x7e).contains(&b))
        && !(value.starts_with("=?base64?") && value.ends_with("?="));
    if plain {
        value.to_owned()
    } else {
        format!("=?base64?{}?=", STANDARD.encode(value))
    }
}

/// The JSON-RPC response with `id` in a Server-Sent Events body, else the last response in it.
fn from_sse(body: &str, id: u64) -> Option<Map<String, Value>> {
    let mut last = None;
    for block in body.split("\n\n").flat_map(|b| b.split("\r\n\r\n")) {
        let data: Vec<&str> = block
            .lines()
            .filter_map(|l| l.strip_prefix("data:"))
            .map(str::trim_start)
            .collect();
        let Ok(Value::Object(message)) = serde_json::from_str(data.join("\n").trim()) else {
            continue;
        };
        if !(message.contains_key("result") || message.contains_key("error")) {
            continue;
        }
        if message.get("id").and_then(Value::as_u64) == Some(id) {
            return Some(message);
        }
        last = Some(message);
    }
    last
}

impl Mcp {
    /// The endpoint from `--url`, the environment, or the signed-in room's `/mcp`. The saved
    /// agent key is never sent to it: a token has to be given on purpose.
    fn new(p: &Parsed<'_>) -> Result<Self, Failure> {
        let env = |name| std::env::var(name).ok().filter(|v: &String| !v.is_empty());
        let raw = p
            .value("url")
            .map(str::to_owned)
            .or_else(|| env("UPLINK_MCP_URL"))
            .or_else(|| {
                let base = room_credentials(BUILT_IN_URL).ok()?.url?;
                Some(format!("{}/mcp", base.trim_end_matches('/')))
            })
            .ok_or_else(|| {
                usage("Pass --url <mcpUrl> (e.g. https://<deployment>.convex.site/mcp), set UPLINK_MCP_URL, or sign in with `uplink login`.")
            })?;
        let parsed = url::Url::parse(&raw)
            .map_err(|_| usage(format!("--url must be a valid HTTP(S) URL, got \"{raw}\".")))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(usage("--url must start with http:// or https://."));
        }
        let loopback = matches!(parsed.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
        if parsed.scheme() == "http" && !loopback {
            return Err(Failure::new(
                "insecure_url",
                format!(
                    "{} isn't HTTPS, so a sign-in or key sent there could be read on the network. Use the deployment's https:// address (plain http:// works only for 127.0.0.1, ::1 or localhost).",
                    parsed.origin().ascii_serialization()
                ),
            ));
        }
        Ok(Self {
            url: raw,
            token: p
                .value("token")
                .map(str::to_owned)
                .or_else(|| env("UPLINK_MCP_TOKEN")),
            http: reqwest::Client::new(),
            next_id: AtomicU64::new(1),
        })
    }

    async fn call(
        &self,
        method: &str,
        mut params: Map<String, Value>,
    ) -> Result<Map<String, Value>, RpcError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        params.insert(
            "_meta".into(),
            json!({
                "io.modelcontextprotocol/protocolVersion": PROTOCOL_VERSION,
                "io.modelcontextprotocol/clientInfo": {"name": "uplink-room-client", "version": "1.0.0"},
                "io.modelcontextprotocol/clientCapabilities": {"extensions": {EVENTS_EXTENSION: {}}},
            }),
        );
        let mut request = self
            .http
            .post(&self.url)
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("mcp-protocol-version", PROTOCOL_VERSION)
            .header("mcp-method", routing(method));
        if let Some(name) = params
            .get("name")
            .and_then(Value::as_str)
            .filter(|n| !n.is_empty())
            && method.starts_with("events/")
        {
            request = request.header("mcp-name", routing(name));
        }
        if let Some(token) = &self.token {
            request = request.bearer_auth(token);
        }
        let body = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let response = request
            .body(body.to_string())
            .send()
            .await
            .map_err(|e| RpcError {
                code: -32000,
                message: format!("MCP {method} failed: {e}"),
            })?;
        let status = response.status().as_u16();
        let ok = response.status().is_success();
        let sse = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|t| t.to_lowercase().contains("text/event-stream"));
        let text = response.text().await.unwrap_or_default();
        let rpc = if sse {
            from_sse(&text, id)
        } else {
            serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| match v {
                    Value::Object(m) => Some(m),
                    _ => None,
                })
        };
        if let Some(error) = rpc
            .as_ref()
            .and_then(|r| r.get("error"))
            .filter(|e| e.is_object())
        {
            let code = error["code"].as_i64().unwrap_or(-32000);
            let message = error["message"]
                .as_str()
                .filter(|m| !m.is_empty())
                .map_or_else(
                    || format!("MCP {method} failed (code {code})"),
                    str::to_owned,
                );
            return Err(RpcError { code, message });
        }
        if !ok {
            let detail: String = text.chars().take(200).collect();
            let detail = if detail.is_empty() {
                String::new()
            } else {
                format!(": {detail}")
            };
            return Err(RpcError {
                code: -32000,
                message: format!("MCP {method} failed with HTTP {status}{detail}"),
            });
        }
        match rpc.and_then(|mut r| r.remove("result")) {
            Some(Value::Object(result)) => Ok(result),
            _ => Err(RpcError {
                code: -32603,
                message: format!("MCP {method} returned malformed JSON-RPC result."),
            }),
        }
    }

    async fn poll(&self, q: &PollQuery<'_>, cursor: Option<&str>) -> Result<Page, RpcError> {
        let mut params = Map::new();
        params.insert("name".into(), json!(q.name));
        if let Some(args) = q.args {
            params.insert("arguments".into(), args.clone());
        }
        params.insert("cursor".into(), json!(cursor));
        if let Some(n) = q.max_events {
            params.insert("maxEvents".into(), json!(n));
        }
        if let Some(ms) = q.max_age {
            params.insert("maxAgeMs".into(), json!(ms));
        }
        let result = self.call("events/poll", params).await?;
        Ok(Page {
            events: result
                .get("events")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(occurrence)
                .collect(),
            cursor: result
                .get("cursor")
                .and_then(Value::as_str)
                .map(str::to_owned),
            truncated: result.get("truncated") == Some(&json!(true)),
            has_more: result.get("hasMore") == Some(&json!(true)),
            result,
        })
    }

    async fn subscribe(
        &self,
        sub: &Sub,
        secret: &str,
        ttl: Option<u64>,
        max_age: Option<u64>,
    ) -> Result<Map<String, Value>, RpcError> {
        let mut params = Map::new();
        params.insert("name".into(), json!(sub.name));
        if let Some(args) = &sub.args {
            params.insert("arguments".into(), args.clone());
        }
        params.insert(
            "delivery".into(),
            json!({"mode": "webhook", "url": sub.callback, "secret": secret}),
        );
        params.insert("cursor".into(), json!(sub.cursor));
        if let Some(ttl) = ttl {
            params.insert("ttlMs".into(), json!(ttl));
        }
        if let Some(ms) = max_age {
            params.insert("maxAgeMs".into(), json!(ms));
        }
        let result = self.call("events/subscribe", params).await?;
        match result.get("id").and_then(Value::as_str) {
            Some(id) if !id.is_empty() => Ok(result),
            _ => Err(RpcError {
                code: -32603,
                message: "events/subscribe response missing subscription id.".into(),
            }),
        }
    }

    async fn unsubscribe(
        &self,
        name: &str,
        args: Option<&Value>,
        callback: &str,
    ) -> Result<Map<String, Value>, RpcError> {
        let mut params = Map::new();
        params.insert("name".into(), json!(name));
        if let Some(args) = args {
            params.insert("arguments".into(), args.clone());
        }
        params.insert(
            "delivery".into(),
            json!({"mode": "webhook", "url": callback}),
        );
        self.call("events/unsubscribe", params).await
    }
}

/// An event occurrence as the server sent it, made whole; None if it has no ID or name.
fn occurrence(raw: &Value) -> Option<Value> {
    let event_id = raw["eventId"].as_str().filter(|s| !s.is_empty())?;
    let name = raw["name"].as_str().filter(|s| !s.is_empty())?;
    let mut event = Map::new();
    event.insert("eventId".into(), json!(event_id));
    event.insert("name".into(), json!(name));
    let timestamp = raw["timestamp"]
        .as_str()
        .map_or_else(now_iso, str::to_owned);
    event.insert("timestamp".into(), json!(timestamp));
    let data = raw.get("data").filter(|d| d.is_object()).cloned();
    event.insert("data".into(), data.unwrap_or_else(|| json!({})));
    if let Some(cursor @ (Value::String(_) | Value::Null)) = raw.get("cursor") {
        event.insert("cursor".into(), cursor.clone());
    }
    Some(Value::Object(event))
}

struct PollQuery<'a> {
    name: &'a str,
    args: Option<&'a Value>,
    max_events: Option<u64>,
    max_age: Option<u64>,
}

struct Page {
    events: Vec<Value>,
    cursor: Option<String>,
    truncated: bool,
    has_more: bool,
    result: Map<String, Value>,
}

/// Whether a remote place should move to `candidate`. The room's own `ev1:<seq>` cursors never
/// go backward; other servers' cursors are opaque, so they move only when `opaque` allows it.
fn advances(current: Option<&str>, candidate: &str, opaque: bool) -> bool {
    let seq = |c: &str| c.strip_prefix("ev1:")?.parse::<u64>().ok();
    let Some(current) = current else { return true };
    match (seq(current), seq(candidate)) {
        (Some(a), Some(b)) => b > a,
        _ => opaque && candidate != current,
    }
}

fn json_object(raw: &str, flag: &str) -> Result<Value, Failure> {
    match serde_json::from_str(raw) {
        Ok(v @ Value::Object(_)) => Ok(v),
        _ => Err(usage(format!("{flag} must be a JSON object."))),
    }
}

fn duration(raw: Option<&str>, flag: &str) -> Result<Option<u64>, Failure> {
    raw.map(|raw| {
        parse_duration_ms(raw).filter(|ms| *ms > 0).ok_or_else(|| {
            usage(format!(
                "{flag} must be a positive duration like \"30s\", \"5m\", or \"1h\"."
            ))
        })
    })
    .transpose()
}

fn http_url(raw: &str, flag: &str) -> Result<(), Failure> {
    let parsed = url::Url::parse(raw).map_err(|_| {
        usage(format!(
            "{flag} must be a valid HTTP(S) URL, got \"{raw}\"."
        ))
    })?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(usage(format!(
            "{flag} must start with http:// or https://."
        )));
    }
    Ok(())
}

fn state_path(p: &Parsed<'_>) -> Result<Option<PathBuf>, Failure> {
    match p.value("state-file") {
        None => Ok(None),
        Some(raw) if raw.trim().is_empty() => {
            Err(usage("--state-file must be a non-empty file path."))
        }
        Some(raw) => Ok(Some(PathBuf::from(raw.trim()))),
    }
}

/// One line per event, for people: when, where, what, and a short summary of it.
fn event_line(ev: &Value, gap: bool) -> String {
    let d = &ev["data"];
    let summary = ["preview", "body", "title", "state"]
        .iter()
        .find_map(|k| d[*k].as_str().map(str::to_owned))
        .unwrap_or_else(|| d.to_string());
    let summary = summary.split_whitespace().collect::<Vec<_>>().join(" ");
    let cursor = ev["cursor"]
        .as_str()
        .filter(|c| !c.is_empty())
        .map(|c| format!(" [{c}]"))
        .unwrap_or_default();
    let source = if gap { " (gap)" } else { "" };
    format!(
        "{}{cursor} {}{source} ({}): {summary}",
        ev["timestamp"].as_str().unwrap_or_default(),
        ev["name"].as_str().unwrap_or_default(),
        ev["eventId"].as_str().unwrap_or_default(),
    )
}

// --- discover, list, poll, unsubscribe ---------------------------------------------------

async fn discover(p: &Parsed<'_>) -> Result<(), Failure> {
    let mcp = Mcp::new(p)?;
    let result = mcp.call("server/discover", Map::new()).await?;
    let object = |v: Option<&Value>| v.filter(|v| v.is_object()).cloned();
    let capabilities = object(result.get("capabilities"));
    let extension = capabilities
        .as_ref()
        .and_then(|c| c["extensions"].get(EVENTS_EXTENSION))
        .cloned();
    let supported = extension
        .as_ref()
        .is_some_and(|e| !matches!(e, Value::Null | Value::Bool(false)));
    let mut disc = Map::new();
    disc.insert("url".into(), json!(mcp.url));
    if let Some(version) = result.get("protocolVersion").filter(|v| v.is_string()) {
        disc.insert("protocolVersion".into(), version.clone());
    }
    let server = object(result.get("serverInfo"));
    if let Some(server) = &server {
        disc.insert("serverInfo".into(), server.clone());
    }
    if let Some(capabilities) = capabilities {
        disc.insert("capabilities".into(), capabilities);
    }
    disc.insert("eventsSupported".into(), json!(supported));
    let extension = extension.filter(|e| e.is_object());
    if let Some(extension) = &extension {
        disc.insert("eventsExtension".into(), extension.clone());
    }
    if p.json {
        out(&format!("{}\n", Value::Object(disc)));
        return Ok(());
    }
    let name = match &server {
        Some(s) => {
            let version = s["version"]
                .as_str()
                .map(|v| format!(" {v}"))
                .unwrap_or_default();
            format!("{}{version}", s["name"].as_str().unwrap_or(&mcp.url))
        }
        None => mcp.url.clone(),
    };
    let modes = extension
        .as_ref()
        .and_then(|e| e["delivery"].as_array())
        .map_or_else(
            || "none".to_owned(),
            |d| {
                d.iter()
                    .map(|m| m.as_str().map_or_else(|| m.to_string(), str::to_owned))
                    .collect::<Vec<_>>()
                    .join(", ")
            },
        );
    out(&format!(
        "{name} (protocol {})\nMCP Events ({}): delivery={modes}\n",
        disc.get("protocolVersion")
            .and_then(Value::as_str)
            .unwrap_or("unknown"),
        if supported {
            "supported"
        } else {
            "not advertised"
        },
    ));
    Ok(())
}

async fn list_page(
    mcp: &Mcp,
    cursor: Option<&str>,
) -> Result<(Vec<Value>, Option<String>), Failure> {
    let mut params = Map::new();
    if let Some(cursor) = cursor {
        params.insert("cursor".into(), json!(cursor));
    }
    let result = mcp.call("events/list", params).await?;
    let events = result
        .get("events")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|e| e["name"].as_str().is_some_and(|n| !n.is_empty()))
        .map(|e| {
            let mut event = Map::new();
            event.insert("name".into(), e["name"].clone());
            if e["description"].is_string() {
                event.insert("description".into(), e["description"].clone());
            }
            if let Some(delivery) = e["delivery"].as_array() {
                let modes: Vec<&Value> = delivery.iter().filter(|d| d.is_string()).collect();
                event.insert("delivery".into(), json!(modes));
            }
            for key in ["inputSchema", "payloadSchema", "outputSchema"] {
                if e[key].is_object() {
                    event.insert(key.into(), e[key].clone());
                }
            }
            Value::Object(event)
        })
        .collect();
    let next = result
        .get("nextCursor")
        .and_then(Value::as_str)
        .map(str::to_owned);
    Ok((events, next))
}

async fn list(p: &Parsed<'_>) -> Result<(), Failure> {
    let mcp = Mcp::new(p)?;
    let (mut events, mut next) = list_page(&mcp, p.value("cursor")).await?;
    if p.flag("all") && next.is_some() {
        let mut seen: HashSet<String> = p.value("cursor").map(str::to_owned).into_iter().collect();
        while let Some(cursor) = next.take().filter(|c| seen.insert(c.clone())) {
            let (more, following) = list_page(&mcp, Some(&cursor)).await?;
            events.extend(more);
            next = following;
        }
        next = None;
    }
    if p.json {
        let mut result = json!({"events": events});
        if let Some(next) = &next {
            result["nextCursor"] = json!(next);
        }
        out(&format!("{result}\n"));
        return Ok(());
    }
    let more = next
        .as_ref()
        .map(|n| format!("(more events available; pass --cursor {n} or --all)\n"))
        .unwrap_or_default();
    if events.is_empty() {
        out(&format!("(no events advertised)\n{more}"));
        return Ok(());
    }
    let delivery = |e: &Value| {
        e["delivery"]
            .as_array()
            .map(|d| {
                d.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .unwrap_or_default()
    };
    let name_width = events
        .iter()
        .map(|e| e["name"].as_str().unwrap_or_default().chars().count())
        .max()
        .unwrap_or(0);
    let delivery_width = events
        .iter()
        .map(|e| delivery(e).chars().count())
        .max()
        .unwrap_or(0);
    let mut text = String::new();
    for e in &events {
        let description = e["description"]
            .as_str()
            .map(|d| format!("  {d}"))
            .unwrap_or_default();
        text.push_str(&format!(
            "{:name_width$}  {:delivery_width$}{description}\n",
            e["name"].as_str().unwrap_or_default(),
            delivery(e),
        ));
    }
    out(&format!("{text}{more}"));
    Ok(())
}

async fn poll(p: &Parsed<'_>) -> Result<(), Failure> {
    let name = p.positionals[0].as_str();
    let args = p
        .value("args")
        .map(|a| json_object(a, "--args"))
        .transpose()?;
    let max_age = duration(p.value("max-age"), "--max-age")?;
    let max_events = p
        .value("max-events")
        .map(|n| positive(n, "--max-events must be a positive integer."))
        .transpose()?;
    let max_pages = p
        .value("max-pages")
        .map(|n| positive(n, "--max-pages must be a positive integer."))
        .transpose()?;
    if max_pages.is_some() && !p.flag("all") {
        return Err(usage("--max-pages requires --all."));
    }
    let state_file = state_path(p)?;
    let mcp = Mcp::new(p)?;
    let (state, saved) = match &state_file {
        Some(path) => {
            let (state, saved) = RemoteState::open(path, &mcp.url, name, args.as_ref()).await?;
            (Some(state), saved)
        }
        None => (None, None),
    };
    let explicit = p.value("cursor").map(str::to_owned);
    let start = explicit
        .clone()
        .or_else(|| saved.as_ref().and_then(|s| s.cursor.clone()));
    let reuse_seen = saved
        .as_ref()
        .is_some_and(|s| explicit.is_none() || explicit == s.cursor);
    let query = PollQuery {
        name,
        args: args.as_ref(),
        max_events,
        max_age,
    };

    let mut result;
    let mut events;
    let cursor;
    if p.flag("all") {
        let max_pages = max_pages.unwrap_or(DEFAULT_MAX_PAGES);
        let (mut at, mut pages, mut truncated, mut has_more) = (start.clone(), 0, false, false);
        let mut seen_cursors = HashSet::new();
        events = Vec::new();
        while pages < max_pages {
            let page = mcp.poll(&query, at.as_deref()).await?;
            pages += 1;
            events.extend(page.events);
            truncated |= page.truncated;
            has_more = page.has_more;
            at = page.cursor;
            match &at {
                Some(c) if has_more && seen_cursors.insert(c.clone()) => {}
                _ => break,
            }
        }
        cursor = at;
        result = Map::new();
        result.insert("truncated".into(), json!(truncated));
        result.insert("hasMore".into(), json!(has_more));
        result.insert("pages".into(), json!(pages));
    } else {
        let page = mcp.poll(&query, start.as_deref()).await?;
        events = page.events;
        cursor = page.cursor;
        result = Map::new();
        if let Some(t) = page.result.get("resultType").filter(|t| t.is_string()) {
            result.insert("resultType".into(), t.clone());
        }
        result.insert("truncated".into(), json!(page.truncated));
        result.insert("hasMore".into(), json!(page.has_more));
        if let Some(n) = page.result.get("nextPollMs").filter(|n| n.is_number()) {
            result.insert("nextPollMs".into(), n.clone());
        }
    }
    let new_ids: Vec<String> = events
        .iter()
        .filter_map(|e| e["eventId"].as_str().map(str::to_owned))
        .collect();
    if reuse_seen && let Some(saved) = &saved {
        let skip: HashSet<&String> = saved.seen.iter().collect();
        events.retain(|e| {
            !e["eventId"]
                .as_str()
                .is_some_and(|id| skip.contains(&id.to_owned()))
        });
    }
    let output = if p.json {
        let mut shown = Map::new();
        shown.insert("events".into(), json!(events));
        shown.insert("cursor".into(), json!(cursor));
        shown.extend(result.clone());
        format!("{}\n", Value::Object(shown))
    } else {
        let lines: String = events
            .iter()
            .map(|e| format!("{}\n", event_line(e, false)))
            .collect();
        let s = if events.len() == 1 { "" } else { "s" };
        format!(
            "{lines}({} event{s}; cursor {}; hasMore={}; truncated={})\n",
            events.len(),
            cursor.as_deref().unwrap_or("null"),
            result["hasMore"],
            result["truncated"],
        )
    };
    // Printed before the place moves, so events that never reached the reader come again.
    out(&output);

    if let Some(state) = state {
        let saved_cursor = saved.as_ref().and_then(|s| s.cursor.clone());
        let mut keep = start.clone();
        if let Some(c) = &cursor
            && ((explicit.is_some() && Some(c) != saved_cursor.as_ref())
                || advances(keep.as_deref(), c, true))
        {
            keep = Some(c.clone());
        }
        let prior = saved
            .as_ref()
            .filter(|_| reuse_seen)
            .map(|s| s.seen.clone())
            .unwrap_or_default();
        let seen = Seen::from_ids(prior.into_iter().chain(new_ids));
        let replay = saved.map_or_else(|| json!({"recent": []}), |s| s.replay);
        state.save(keep.as_deref(), &seen, replay).await?;
    }
    Ok(())
}

async fn unsubscribe(p: &Parsed<'_>) -> Result<(), Failure> {
    let name = p.positionals[0].trim();
    if name.is_empty() {
        return Err(usage(
            "Event name for events unsubscribe must be non-empty.",
        ));
    }
    let callback = p
        .value("callback-url")
        .ok_or_else(|| usage("required option '--callback-url <url>' not specified"))?
        .trim();
    http_url(callback, "--callback-url")?;
    let args = p
        .value("args")
        .map(|a| json_object(a, "--args"))
        .transpose()?;
    let mcp = Mcp::new(p)?;
    let result = mcp.unsubscribe(name, args.as_ref(), callback).await?;
    if p.json {
        let mut shown = Map::new();
        shown.insert("url".into(), json!(mcp.url));
        shown.insert("name".into(), json!(name));
        shown.insert("callbackUrl".into(), json!(callback));
        for key in ["resultType", "unsubscribed"] {
            if let Some(v) = result.get(key).filter(|v| v.is_string() || v.is_boolean()) {
                shown.insert(key.into(), v.clone());
            }
        }
        out(&format!("{}\n", Value::Object(shown)));
    } else if result.get("unsubscribed") == Some(&json!(false)) {
        out(&format!(
            "No active subscription found for {name} ({callback})\n"
        ));
    } else {
        out(&format!("Unsubscribed from {name} ({callback})\n"));
    }
    Ok(())
}

// --- subscribe -----------------------------------------------------------------------------

/// One event's live subscription and everything it remembers.
struct Sub {
    name: String,
    args: Option<Value>,
    path: String,
    callback: String,
    id: String,
    refresh_before: Option<String>,
    cursor: Option<String>,
    seen: Seen,
    replay: Replay,
    secrets: Arc<Mutex<Vec<String>>>,
    secret: String,
    /// Secrets rotated out, accepted until their grace ends.
    retiring: Vec<(String, Instant)>,
    renew_at: Option<Instant>,
    failed_renewals: u32,
    terminated: bool,
}

impl Sub {
    /// Tells the receiver which secrets may sign this subscription's deliveries.
    fn publish(&self, pending: Option<&str>) {
        let mut list: Vec<String> = pending.map(str::to_owned).into_iter().collect();
        for s in std::iter::once(&self.secret).chain(self.retiring.iter().map(|(s, _)| s)) {
            if !list.contains(s) {
                list.push(s.clone());
            }
        }
        if let Ok(mut secrets) = self.secrets.lock() {
            *secrets = list;
        }
    }

    fn advance(&mut self, candidate: Option<&str>, opaque: bool) -> bool {
        match candidate {
            Some(c) if advances(self.cursor.as_deref(), c, opaque) => {
                self.cursor = Some(c.to_owned());
                true
            }
            _ => false,
        }
    }

    fn schedule(&mut self) {
        let deadline = self
            .refresh_before
            .as_deref()
            .and_then(|r| r.parse::<jiff::Timestamp>().ok());
        self.renew_at = deadline.map(|deadline| {
            let remaining = deadline.as_millisecond() - jiff::Timestamp::now().as_millisecond();
            let remaining = Duration::from_millis(remaining.max(0) as u64);
            let lead = RENEW_LEAD.min(remaining / 2);
            Instant::now() + remaining.saturating_sub(lead).max(MIN_RENEW_DELAY)
        });
    }

    fn update(&mut self, result: &Map<String, Value>) {
        self.id = result["id"].as_str().unwrap_or_default().to_owned();
        self.refresh_before = result
            .get("refreshBefore")
            .and_then(Value::as_str)
            .map(str::to_owned);
    }
}

/// How a subscribe run behaves, and what it has done so far.
struct Run<'a> {
    mcp: &'a Mcp,
    json: bool,
    multi: bool,
    command: Option<&'a str>,
    fail_on_exec: bool,
    poll_on_gap: bool,
    rotate: bool,
    ttl: Option<u64>,
    max_age: Option<u64>,
    max_events: Option<u64>,
    handled: u64,
    state: Option<RemoteState>,
    persist_error: Option<Failure>,
    terminated: Option<String>,
}

impl Run<'_> {
    fn full(&self) -> bool {
        self.max_events.is_some_and(|max| self.handled >= max)
    }

    /// A progress line: JSON on stdout with `--json`, else text on stderr.
    fn note(&self, sub: &Sub, kind: &str, fields: Value, text: Option<String>) {
        if self.json {
            let mut line = Map::new();
            line.insert("type".into(), json!(kind));
            if self.multi {
                line.insert("name".into(), json!(sub.name));
            }
            line.insert("at".into(), json!(now_iso()));
            if let Value::Object(fields) = fields {
                line.extend(fields);
            }
            out(&format!("{}\n", Value::Object(line)));
        } else if let Some(text) = text {
            let who = if self.multi {
                format!(" ({})", sub.name)
            } else {
                String::new()
            };
            err(&format!("events subscribe{who}: {text}\n"));
        }
    }

    async fn persist(&mut self, sub: &Sub) -> Result<(), Failure> {
        let Some(state) = &self.state else {
            return Ok(());
        };
        let saved = state
            .save(sub.cursor.as_deref(), &sub.seen, sub.replay.to_json())
            .await;
        self.persist_error = saved
            .as_ref()
            .err()
            .map(|e| Failure::new(&e.code, e.message.clone()));
        saved
    }

    /// Hands one event to the reader (and `--exec`) unless it was handled already.
    async fn dispatch(
        &mut self,
        sub: &mut Sub,
        ev: &Value,
        source: &str,
        subscription: Option<&str>,
    ) -> Result<(), ()> {
        let id = ev["eventId"].as_str().unwrap_or_default();
        let cursor = ev["cursor"].as_str();
        if sub.seen.contains(id) {
            // Already handled, but a replay may still carry a newer place.
            sub.advance(cursor, false);
            return Ok(());
        }
        // Past --max-events the subscription is closing; a late delivery must not be acknowledged.
        if self.full() {
            return Err(());
        }
        if self.json {
            let mut line = json!({"type": "event", "at": now_iso(), "source": source});
            if let Some(subscription) = subscription {
                line["subscriptionId"] = json!(subscription);
            }
            line["event"] = ev.clone();
            out(&format!("{line}\n"));
        } else {
            out(&format!("{}\n", event_line(ev, source == "gap_poll")));
        }
        if let Some(command) = self.command {
            let ran = exec(command, ev, subscription, source).await.map_err(|e| {
                err(&format!("events subscribe: --exec could not start: {e}\n"));
            })?;
            if self.json {
                let line = json!({
                    "type": "handled", "at": now_iso(), "source": source, "event": ev,
                    "exitCode": ran.status, "durationMs": ran.ms, "stdout": ran.stdout, "stderr": ran.stderr,
                });
                out(&format!("{line}\n"));
            } else {
                out(&ran.stdout);
                err(&ran.stderr);
            }
            if self.fail_on_exec && ran.status != 0 {
                return Err(());
            }
        }
        sub.seen.add(id.to_owned());
        sub.advance(cursor, true);
        self.handled += 1;
        Ok(())
    }

    /// After a gap, reads what was missed page by page, saving the place after each.
    async fn gap(
        &mut self,
        sub: &mut Sub,
        cursor: Option<String>,
        subscription: Option<&str>,
    ) -> Result<(), ()> {
        let from = cursor.or_else(|| sub.cursor.clone());
        let (mut recovered, mut truncated) = (0, false);
        if self.poll_on_gap {
            let args = sub.args.clone();
            let name = sub.name.clone();
            let query = PollQuery {
                name: &name,
                args: args.as_ref(),
                max_events: None,
                max_age: self.max_age,
            };
            let mut pages: HashSet<String> = from.iter().cloned().collect();
            let mut at = from.clone();
            loop {
                let page = self.mcp.poll(&query, at.as_deref()).await.map_err(|e| {
                    self.note(
                        sub,
                        "error",
                        json!({"message": e.message}),
                        Some(e.message.clone()),
                    );
                })?;
                truncated |= page.truncated;
                for ev in &page.events {
                    if sub
                        .seen
                        .contains(ev["eventId"].as_str().unwrap_or_default())
                    {
                        sub.advance(ev["cursor"].as_str(), false);
                        continue;
                    }
                    self.dispatch(sub, ev, "gap_poll", subscription).await?;
                    recovered += 1;
                    self.persist(sub).await.map_err(drop)?;
                }
                if sub.advance(page.cursor.as_deref(), true) {
                    self.persist(sub).await.map_err(drop)?;
                }
                if !page.has_more {
                    break;
                }
                // More is waiting but the place didn't move: retrying later beats looping now.
                match page.cursor {
                    Some(c) if pages.insert(c.clone()) => at = Some(c),
                    _ => return Err(()),
                }
            }
        }
        let mut fields = json!({"cursor": from, "recovered": recovered, "truncated": truncated});
        if let Some(subscription) = subscription {
            fields["subscriptionId"] = json!(subscription);
        }
        let text = format!(
            "gap from cursor {} (recovered {recovered}, truncated={truncated})",
            from.as_deref().unwrap_or("null")
        );
        self.note(sub, "gap", fields, Some(text));
        Ok(())
    }

    /// Answers one verified delivery; the result is its HTTP status.
    async fn deliver(&mut self, sub: &mut Sub, delivery: &Delivery) -> u16 {
        let now = now_sec();
        if let Some(status) = sub.replay.refuse(&delivery.id, delivery.timestamp, now) {
            return status;
        }
        let subscription = delivery.subscription.as_deref();
        let handled = match &delivery.envelope {
            Envelope::Event(ev) => self.dispatch(sub, ev, "webhook", subscription).await,
            Envelope::Gap(cursor) => self.gap(sub, cursor.clone(), subscription).await,
            Envelope::Terminated(error) => {
                sub.terminated = true;
                sub.renew_at = None;
                let mut fields = json!({});
                if let Some(subscription) = subscription {
                    fields["subscriptionId"] = json!(subscription);
                }
                if let Some(error) = error {
                    fields["error"] = error.clone();
                }
                let message = error.as_ref().and_then(|e| e["message"].as_str());
                let detail = message
                    .map(|m| {
                        let code = error
                            .as_ref()
                            .map(|e| e["code"].to_string())
                            .filter(|c| c != "null");
                        format!(" ({}: {m})", code.unwrap_or_default())
                    })
                    .unwrap_or_default();
                self.note(
                    sub,
                    "terminated",
                    fields,
                    Some(format!("terminated by server{detail}")),
                );
                self.terminated = Some(
                    message
                        .unwrap_or("Subscription terminated by remote MCP server.")
                        .to_owned(),
                );
                Ok(())
            }
        };
        if handled.is_err() {
            return 503;
        }
        let before = sub.replay.clone();
        sub.replay.commit(&delivery.id, delivery.timestamp, now);
        if self.persist(sub).await.is_err() {
            sub.replay = before;
            return 503;
        }
        200
    }

    async fn renew(&mut self, sub: &mut Sub) {
        let next = if self.rotate {
            generate_secret()
        } else {
            sub.secret.clone()
        };
        if self.rotate {
            sub.publish(Some(&next));
        }
        match self.mcp.subscribe(sub, &next, self.ttl, self.max_age).await {
            Ok(result) => {
                sub.update(&result);
                sub.failed_renewals = 0;
                if self.rotate {
                    let old = std::mem::replace(&mut sub.secret, next);
                    sub.retiring.push((old, Instant::now() + ROTATION_GRACE));
                }
                sub.publish(None);
                if sub.advance(result.get("cursor").and_then(Value::as_str), true)
                    && let Err(e) = self.persist(sub).await
                {
                    self.note(
                        sub,
                        "error",
                        json!({"message": e.message}),
                        Some(e.message.clone()),
                    );
                }
                let mut fields = json!({"id": sub.id});
                if let Some(r) = &sub.refresh_before {
                    fields["refreshBefore"] = json!(r);
                }
                fields["rotatedSecret"] = json!(self.rotate);
                self.note(sub, "renewed", fields, None);
                sub.schedule();
            }
            Err(e) => {
                sub.publish(None);
                self.note(
                    sub,
                    "error",
                    json!({"message": e.message}),
                    Some(e.message.clone()),
                );
                // Signed out or gone: retrying would never help.
                sub.renew_at = if matches!(e.code, -32024 | -32023) {
                    None
                } else {
                    let backoff = Duration::from_secs(1u64 << sub.failed_renewals.min(6))
                        .min(MAX_RENEW_BACKOFF);
                    sub.failed_renewals += 1;
                    Some(Instant::now() + backoff)
                };
            }
        }
    }
}

/// Per-event values from `--arg name=json` or `--cursor name=value`, checked against the events.
fn per_event(
    entries: &[String],
    names: &[String],
    what: &str,
) -> Result<Vec<Option<String>>, Failure> {
    let mut values = vec![None; names.len()];
    for entry in entries {
        let Some((name, value)) = entry.split_once('=').filter(|(n, _)| !n.is_empty()) else {
            return Err(usage(if what == "--arg" {
                format!("--arg must use <eventName>=<json> format (got \"{entry}\").")
            } else {
                format!(
                    "With multiple events, prefix each --cursor with <eventName>=<cursor> (got \"{entry}\")."
                )
            }));
        };
        let name = name.trim();
        let i = names.iter().position(|n| n == name).ok_or_else(|| {
            usage(format!(
                "{what} targets \"{name}\", which is not in the subscribed events ({}).",
                names.join(", ")
            ))
        })?;
        if what == "--cursor" && value.is_empty() {
            return Err(usage(format!("--cursor for \"{name}\" must be non-empty.")));
        }
        if values[i].is_some() {
            return Err(usage(if what == "--arg" {
                format!("Duplicate --arg entry for event \"{name}\".")
            } else {
                format!("Duplicate --cursor for event \"{name}\".")
            }));
        }
        values[i] = Some(value.to_owned());
    }
    Ok(values)
}

async fn subscribe(p: &Parsed<'_>) -> Result<(), Failure> {
    let mut names: Vec<String> = Vec::new();
    for raw in &p.positionals {
        let name = raw.trim();
        if name.is_empty() {
            return Err(usage("Event names in events subscribe must be non-empty."));
        }
        if names.iter().any(|n| n == name) {
            return Err(usage(format!(
                "Duplicate event name \"{name}\" in events subscribe."
            )));
        }
        names.push(name.to_owned());
    }
    let multi = names.len() > 1;
    let args: Vec<Option<Value>> = match p.value("args") {
        Some(_) if !p.values("arg").is_empty() => {
            return Err(usage("Pass either --args or --arg, not both."));
        }
        Some(_) if multi => {
            return Err(usage(
                "Use repeatable --arg <eventName>=<json> instead of --args when subscribing to multiple events.",
            ));
        }
        Some(raw) => vec![Some(json_object(raw, "--args")?)],
        None => per_event(p.values("arg"), &names, "--arg")?
            .into_iter()
            .zip(&names)
            .map(|(raw, name)| {
                raw.map(|raw| json_object(&raw, &format!("--arg {name}")))
                    .transpose()
            })
            .collect::<Result<_, _>>()?,
    };
    let cursors: Vec<Option<String>> = match p.values("cursor") {
        [] => vec![None; names.len()],
        [_, _, ..] if !multi => {
            return Err(usage(
                "Pass at most one --cursor when subscribing to a single event.",
            ));
        }
        [only] if !multi => {
            let prefix = format!("{}=", names[0]);
            vec![Some(only.strip_prefix(&prefix).unwrap_or(only).to_owned())]
        }
        entries => per_event(entries, &names, "--cursor")?,
    };
    let ttl = duration(p.value("ttl"), "--ttl")?;
    let max_age = duration(p.value("max-age"), "--max-age")?;
    let port = parse_port(p.value("port"))?;
    if p.value("path").is_some_and(|path| !path.starts_with('/')) {
        return Err(usage("--path must start with '/'."));
    }
    if let Some(public) = p.value("public-url") {
        http_url(public, "--public-url")?;
    }
    if p.flag("fail-on-exec-error") && p.value("exec").is_none() {
        return Err(usage("--fail-on-exec-error requires --exec."));
    }
    let max_events = match p.value("max-events") {
        Some(raw) => Some(positive(raw, "--max-events must be a positive integer.")?),
        None => p.flag("once").then_some(1),
    };
    let state_file = state_path(p)?;
    if multi && state_file.is_some() {
        return Err(usage(
            "--state-file currently supports a single event in events subscribe; pass repeatable --cursor <eventName>=<cursor> when subscribing to multiple events.",
        ));
    }
    let mcp = Mcp::new(p)?;
    let (state, saved) = match &state_file {
        Some(path) => {
            let (state, saved) =
                RemoteState::open(path, &mcp.url, &names[0], args[0].as_ref()).await?;
            (Some(state), saved)
        }
        None => (None, None),
    };

    let well_known = p.flag("well-known");
    let paths: Vec<String> = match p.value("path") {
        Some(path) if multi => {
            let prefix = path.trim_end_matches('/');
            (1..=names.len()).map(|i| format!("{prefix}/{i}")).collect()
        }
        Some(path) => vec![path.to_owned()],
        None => names.iter().map(|_| random_path()).collect(),
    };
    if well_known && paths.iter().any(|path| path == WELL_KNOWN) {
        return Err(usage(format!(
            "--path cannot be {WELL_KNOWN} when --well-known is enabled."
        )));
    }
    let mut subs: Vec<Sub> = Vec::new();
    for (i, name) in names.iter().enumerate() {
        let secret = generate_secret();
        let mut sub = Sub {
            name: name.clone(),
            args: args.get(i).cloned().flatten(),
            path: paths[i].clone(),
            callback: String::new(),
            id: String::new(),
            refresh_before: None,
            cursor: cursors[i].clone(),
            seen: Seen::default(),
            replay: Replay::default(),
            secrets: Arc::new(Mutex::new(vec![secret.clone()])),
            secret,
            retiring: Vec::new(),
            renew_at: None,
            failed_renewals: 0,
            terminated: false,
        };
        if let Some(RemoteSaved {
            cursor,
            seen,
            replay,
        }) = &saved
        {
            let explicit = sub.cursor.is_some();
            if !explicit || sub.cursor == *cursor {
                sub.seen = Seen::from_ids(seen.clone());
            }
            if !explicit {
                sub.cursor.clone_from(cursor);
            }
            sub.replay = Replay::from_json(replay);
        }
        subs.push(sub);
    }
    let hooks = subs
        .iter()
        .map(|s| Hook {
            path: s.path.clone(),
            secrets: s.secrets.clone(),
        })
        .collect();
    let host = p.value("host").unwrap_or("127.0.0.1");
    let (receiver, mut deliveries) = listen(host, port, hooks, well_known).await?;
    for sub in &mut subs {
        sub.callback = match p.value("public-url") {
            Some(public) => format!("{}{}", public.trim_end_matches('/'), sub.path),
            None => format!("{}{}", receiver.base_url, sub.path),
        };
    }

    let mut run = Run {
        mcp: &mcp,
        json: p.json,
        multi,
        command: p.value("exec"),
        fail_on_exec: p.flag("fail-on-exec-error"),
        poll_on_gap: !p.flag("no-poll-on-gap"),
        rotate: !p.flag("no-rotate-secret"),
        ttl,
        max_age,
        max_events,
        handled: 0,
        state,
        persist_error: None,
        terminated: None,
    };

    // The server checks each callback with a signed challenge before it answers, which the
    // receiver already running above replies to.
    let mut started = 0;
    let mut failure = None;
    for sub in &mut subs {
        match mcp.subscribe(sub, &sub.secret.clone(), ttl, max_age).await {
            Ok(result) => {
                sub.update(&result);
                if let Some(cursor) = result.get("cursor").and_then(Value::as_str) {
                    sub.cursor = Some(cursor.to_owned());
                }
                started += 1;
                if let Err(e) = run.persist(sub).await {
                    failure = Some(e);
                    break;
                }
                sub.schedule();
                let mut fields = json!({
                    "url": mcp.url, "id": sub.id, "callbackUrl": sub.callback, "path": sub.path, "cursor": sub.cursor,
                });
                if let Some(r) = &sub.refresh_before {
                    fields["refreshBefore"] = json!(r);
                }
                if run.json {
                    run.note(sub, "subscribed", fields, None);
                } else {
                    out(&format!(
                        "Subscribed to {} (id {}) at {}\n",
                        sub.name, sub.id, sub.callback
                    ));
                }
            }
            Err(e) => {
                failure = Some(e.into());
                break;
            }
        }
    }

    if failure.is_none() {
        let work = async {
            loop {
                let next = subs
                    .iter()
                    .flat_map(|s| {
                        s.renew_at
                            .into_iter()
                            .chain(s.retiring.iter().map(|(_, t)| *t))
                    })
                    .min();
                let wake = async {
                    match next {
                        Some(at) => sleep_until(at).await,
                        None => std::future::pending().await,
                    }
                };
                tokio::select! {
                    delivery = deliveries.recv() => {
                        let Some(delivery) = delivery else { break };
                        let sub = &mut subs[delivery.hook];
                        let status = run.deliver(sub, &delivery).await;
                        let _ = delivery.done.send(status);
                        if run.full() || run.terminated.is_some() {
                            break;
                        }
                    }
                    () = wake => {
                        let now = Instant::now();
                        for sub in &mut subs {
                            let before = sub.retiring.len();
                            sub.retiring.retain(|(_, until)| *until > now);
                            if sub.retiring.len() != before {
                                sub.publish(None);
                            }
                            if sub.renew_at.is_some_and(|at| at <= now) && !sub.terminated {
                                sub.renew_at = None;
                                run.renew(sub).await;
                            }
                        }
                    }
                }
            }
        };
        tokio::select! {
            () = work => {}
            () = stop_signal() => {}
        }
    }

    // Leaving: unsubscribe what is still live, then let the receiver finish what is in flight.
    for sub in subs.iter().take(started).filter(|s| !s.terminated) {
        if let Err(e) = mcp
            .unsubscribe(&sub.name, sub.args.as_ref(), &sub.callback)
            .await
        {
            run.note(
                sub,
                "error",
                json!({"message": e.message}),
                Some(e.message.clone()),
            );
        }
    }
    drop(deliveries);
    receiver.close().await;
    if let Some(failure) = failure {
        return Err(failure);
    }
    if run.persist_error.is_some()
        && let Some(sub) = subs.first()
    {
        run.persist(sub).await?;
    }
    if let Some(message) = run.terminated {
        return Err(Failure::new("terminated", message));
    }
    Ok(())
}
