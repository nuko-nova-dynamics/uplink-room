use reqwest::{Client, Url, header::CONTENT_TYPE};
use serde_json::{Map, Value, json};
use std::fmt;

#[derive(Debug)]
pub struct RoomApiError {
    pub code: String,
    pub message: String,
    pub status: u16,
}

impl RoomApiError {
    pub(crate) fn new(code: &str, message: impl Into<String>, status: u16) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            status,
        }
    }
}

impl fmt::Display for RoomApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for RoomApiError {}

pub(crate) fn secure_url(raw: &str) -> Result<Url, RoomApiError> {
    let url = Url::parse(raw)
        .map_err(|_| RoomApiError::new("invalid", format!("Not a URL: \"{raw}\"."), 0))?;
    match (url.scheme(), url.host_str()) {
        ("https" | "wss", _) | ("http" | "ws", Some("localhost" | "127.0.0.1" | "[::1]")) => {
            Ok(url)
        }
        _ => Err(RoomApiError::new(
            "insecure_url",
            format!(
                "{} isn't HTTPS, so a sign-in or key sent there could be read on the network. Use the deployment's https:// address (plain http:// works only for 127.0.0.1, ::1 or localhost).",
                url.origin().ascii_serialization()
            ),
            0,
        )),
    }
}

pub struct RoomClient {
    pub(crate) url: String,
    pub(crate) key: String,
    http: Client,
}

impl RoomClient {
    pub fn new(url: &str, key: &str) -> Result<Self, RoomApiError> {
        let url = url.trim_end_matches('/');
        secure_url(url)?;
        // client.ts #request uses global Fetch: 20 hops, no implicit referrer in Node.
        let http = Client::builder()
            .redirect(reqwest::redirect::Policy::limited(20))
            .referer(false)
            .build()
            .map_err(|e| {
                RoomApiError::new("network_error", format!("Could not reach {url}: {e}"), 0)
            })?;
        Ok(Self {
            url: url.into(),
            key: key.into(),
            http,
        })
    }

    /// Returns the whole catalog, including the scopes and JSON Schemas supplied by the deployment.
    pub async fn functions(&self) -> Result<Value, RoomApiError> {
        let body = self.request("/api/v1/functions", None).await?;
        if !body["functions"].is_array() {
            return Err(RoomApiError::new(
                "bad_response",
                "The function list had an unexpected shape.",
                200,
            ));
        }
        Ok(body)
    }

    pub async fn call(&self, name: &str, args: Map<String, Value>) -> Result<Value, RoomApiError> {
        let mut body = self
            .request("/api/v1/call", Some(json!({ "fn": name, "args": args })))
            .await?;
        if body["ok"] != true {
            return Err(RoomApiError::new(
                "bad_response",
                "The response was not a Room API result.",
                200,
            ));
        }
        Ok(body.get_mut("result").map_or(Value::Null, Value::take))
    }

    async fn request(&self, path: &str, payload: Option<Value>) -> Result<Value, RoomApiError> {
        let url = format!("{}{path}", self.url);
        let req = match payload {
            None => self.http.get(&url),
            Some(data) => self
                .http
                .post(&url)
                .header(CONTENT_TYPE, "application/json")
                .body(data.to_string()),
        };
        let network_error = |e: reqwest::Error| {
            RoomApiError::new(
                "network_error",
                format!("Could not reach {}: {e}", self.url),
                0,
            )
        };
        let response = req
            .bearer_auth(&self.key)
            .send()
            .await
            .map_err(network_error)?;
        let status = response.status();
        let bytes = response.bytes().await.map_err(network_error)?;
        let text = String::from_utf8_lossy(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes));
        let body = serde_json::from_str::<Value>(&text).ok();
        if !status.is_success() {
            if let Some(e) = body.as_ref().and_then(|v| v.get("error"))
                && let Some(code) = e["code"].as_str()
            {
                let message = match &e["message"] {
                    Value::Null => code.into(),
                    v => message_string(v),
                };
                return Err(RoomApiError::new(code, message, status.as_u16()));
            }
            // The existing client previews 200 UTF-16 units, not 200 bytes or Unicode scalars.
            let preview =
                String::from_utf16_lossy(&text.encode_utf16().take(200).collect::<Vec<_>>());
            return Err(RoomApiError::new(
                "bad_response",
                format!("HTTP {} from {url}: {preview}", status.as_u16()),
                status.as_u16(),
            ));
        }
        body.ok_or_else(|| {
            RoomApiError::new(
                "bad_response",
                format!("{url} did not return JSON."),
                status.as_u16(),
            )
        })
    }
}

// The HTTP client exposes String(error.message), even when a server returns a non-string.
fn message_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .map(|v| {
                if v.is_null() {
                    String::new()
                } else {
                    message_string(v)
                }
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".into(),
        Value::Number(n) => ryu_js::Buffer::new()
            .format(n.to_string().parse::<f64>().expect("valid JSON number"))
            .to_owned(),
        _ => v.to_string(),
    }
}
