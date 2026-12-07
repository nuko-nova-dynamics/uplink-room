//! The Room API client, as packages/room-client/src/client.ts does it:
//! - `GET /api/v1/functions` and `POST /api/v1/call` over HTTPS with `Authorization: Bearer <key>`;
//! - live watches through the public Convex query `live:query` over the WebSocket, with the key
//!   passed as an argument (`{ key, fn, args, acceptsRefusals: true }`), not through Convex auth.

use std::collections::BTreeMap;

use anyhow::{Result, anyhow, bail};
use convex::{ConvexClient, FunctionResult, QuerySubscription};
use futures::StreamExt;
use reqwest::Url;
use serde_json::{Map, Value as Json, json};

/// An error the Room API returned, or a failure to reach it (client.ts RoomApiError).
#[derive(Debug)]
pub struct RoomApiError {
    pub code: String,
    pub message: String,
}

impl std::fmt::Display for RoomApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for RoomApiError {}

fn api_error(code: impl Into<String>, message: impl Into<String>) -> anyhow::Error {
    RoomApiError { code: code.into(), message: message.into() }.into()
}

const LOOPBACK_HOSTS: [&str; 3] = ["127.0.0.1", "[::1]", "localhost"];

/// client.ts requireSecureUrl: HTTPS/WSS, or plain HTTP to this computer only.
fn require_secure_url(url: &Url) -> Result<()> {
    let host = url.host_str().unwrap_or("");
    match url.scheme() {
        "https" | "wss" => Ok(()),
        "http" | "ws" if LOOPBACK_HOSTS.contains(&host) => Ok(()),
        _ => Err(api_error(
            "insecure_url",
            format!(
                "{} isn't HTTPS, so a sign-in or key sent there could be read on the network. Use the deployment's https:// address (plain http:// works only for 127.0.0.1, ::1 or localhost).",
                url.origin().ascii_serialization()
            ),
        )),
    }
}

/// client.ts clientUrlFor: `x.convex.site` becomes `x.convex.cloud`; a local port N becomes N-1.
pub fn client_url_for(site_url: &str) -> Result<String> {
    let mut url = Url::parse(site_url)?;
    let host = url.host_str().unwrap_or("").to_owned();
    if let Some(stem) = host.strip_suffix(".convex.site") {
        url.set_host(Some(&format!("{stem}.convex.cloud")))?;
    } else if let Some(port) = url.port() {
        url.set_port(Some(port - 1)).map_err(|_| anyhow!("bad port"))?;
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

pub fn is_cli_sign_in_token(key: &str) -> bool {
    key.starts_with("urs_")
}

pub struct RoomClient {
    pub url: String,
    pub key: String,
    http: reqwest::Client,
}

impl RoomClient {
    pub fn new(url: &str, key: &str) -> Result<Self> {
        let url = url.trim_end_matches('/').to_owned();
        let parsed = Url::parse(&url).map_err(|_| api_error("invalid", format!("Not a URL: \"{url}\".")))?;
        require_secure_url(&parsed)?;
        require_secure_url(&Url::parse(&client_url_for(&url)?)?)?;
        Ok(Self { url, key: key.to_owned(), http: reqwest::Client::new() })
    }

    async fn request(&self, path: &str, body: Option<Json>) -> Result<Json> {
        let full = format!("{}{path}", self.url);
        let mut req = match &body {
            None => self.http.get(&full),
            Some(_) => self.http.post(&full),
        }
        .header("authorization", format!("Bearer {}", self.key));
        if let Some(body) = body {
            req = req.header("content-type", "application/json").body(body.to_string());
        }
        let response = req
            .send()
            .await
            .map_err(|e| api_error("network_error", format!("Could not reach {}: {e}", self.url)))?;
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        let parsed: Option<Json> = serde_json::from_str(&text).ok();
        if !status.is_success() {
            if let Some(err) = parsed.as_ref().and_then(|b| b.get("error")) {
                if let Some(code) = err.get("code").and_then(Json::as_str) {
                    let message = err.get("message").and_then(Json::as_str).unwrap_or(code);
                    bail!(api_error(code, message));
                }
            }
            let head: String = text.chars().take(200).collect();
            bail!(api_error("bad_response", format!("HTTP {} from {full}: {head}", status.as_u16())));
        }
        parsed.ok_or_else(|| api_error("bad_response", format!("{full} did not return JSON.")))
    }

    /// `GET /api/v1/functions`: the catalog's `functions` array.
    pub async fn functions(&self) -> Result<Vec<Json>> {
        let body = self.request("/api/v1/functions", None).await?;
        match body.get("functions") {
            Some(Json::Array(fns)) => Ok(fns.clone()),
            _ => Err(api_error("bad_response", "The function list had an unexpected shape.")),
        }
    }

    /// `POST /api/v1/call` with `{ fn, args }`; returns `result` (null when absent).
    pub async fn call(&self, function: &str, args: Map<String, Json>) -> Result<Json> {
        let body = self.request("/api/v1/call", Some(json!({ "fn": function, "args": args }))).await?;
        if body.get("ok") != Some(&Json::Bool(true)) {
            bail!(api_error("bad_response", "The response was not a Room API result."));
        }
        Ok(body.get("result").cloned().unwrap_or(Json::Null))
    }

    /// Opens a Convex WebSocket and subscribes to `live:query` for one Room API query.
    /// The connection uses no Convex auth at all: the key rides in the arguments.
    pub async fn watch(&self, function: &str, args: Map<String, Json>) -> Result<LiveWatch> {
        let mut convex = ConvexClient::new(&client_url_for(&self.url)?).await?;
        let mut live_args: BTreeMap<String, convex::Value> = BTreeMap::new();
        live_args.insert("key".into(), self.key.clone().into());
        live_args.insert("fn".into(), function.into());
        live_args.insert("args".into(), convex::Value::try_from(Json::Object(args))?);
        // ADR 0046: a refusal comes back as a value instead of a thrown ConvexError.
        live_args.insert("acceptsRefusals".into(), true.into());
        let subscription = convex.subscribe("live:query", live_args).await?;
        Ok(LiveWatch { _client: convex, subscription, last: None })
    }
}

pub struct LiveWatch {
    // Dropping the client closes the WebSocket, so keep it alive with the subscription.
    _client: ConvexClient,
    subscription: QuerySubscription,
    /// convex-rs yields this query's current result on every server Transition, changed or not
    /// (QuerySubscription::poll_next doesn't compare), so repeats are dropped here, as the JS client does.
    last: Option<FunctionResult>,
}

impl LiveWatch {
    /// The next result: `Ok(json)`, or the refusal / error as a RoomApiError.
    pub async fn next(&mut self) -> Option<Result<Json>> {
        let result = loop {
            let result = self.subscription.next().await?;
            if self.last.as_ref() != Some(&result) {
                self.last = Some(result.clone());
                break result;
            }
        };
        Some(match result {
            FunctionResult::Value(value) => {
                let json = convex_to_json(value);
                match refusal(&json) {
                    Some(err) => Err(err),
                    None => Ok(json),
                }
            },
            FunctionResult::ConvexError(err) => {
                let data = convex_to_json(err.data);
                let code = data.get("code").and_then(Json::as_str).unwrap_or("watch_failed").to_owned();
                let message = data.get("message").and_then(Json::as_str).map(str::to_owned).unwrap_or(err.message);
                Err(api_error(code, message))
            },
            FunctionResult::ErrorMessage(message) => Err(api_error("watch_failed", message)),
        })
    }
}

/// refusals.ts isThrownRefusal: `{ refused: { code, message }, thrown: true }`.
fn refusal(value: &Json) -> Option<anyhow::Error> {
    if value.get("thrown") != Some(&Json::Bool(true)) {
        return None;
    }
    let refused = value.get("refused")?;
    let code = refused.get("code")?.as_str()?;
    let message = refused.get("message")?.as_str()?;
    Some(api_error(code, message))
}

/// A Convex value as the JSON the TS CLI would print. Two differences from `JsonValue::from`:
/// whole floats print as integers (JS has one number type, so `3` not `3.0`), and int64 prints as
/// a plain number (the JS client gives a bigint, which JSON.stringify can't print at all).
/// Object keys come out sorted: convex::Value stores objects in a BTreeMap, so the server's
/// field order is lost (JS keeps it).
pub fn convex_to_json(value: convex::Value) -> Json {
    use convex::Value as V;
    match value {
        V::Null => Json::Null,
        V::Int64(n) => json!(n),
        V::Float64(n) if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 && !(n == 0.0 && n.is_sign_negative()) => {
            json!(n as i64)
        },
        V::Float64(n) => serde_json::Number::from_f64(n).map(Json::Number).unwrap_or(Json::Null),
        V::Boolean(b) => Json::Bool(b),
        V::String(s) => Json::String(s),
        V::Bytes(b) => json!({ "$bytes": b.len() }),
        V::Array(items) => Json::Array(items.into_iter().map(convex_to_json).collect()),
        V::Object(map) => Json::Object(map.into_iter().map(|(k, v)| (k, convex_to_json(v))).collect()),
    }
}
