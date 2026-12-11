use reqwest::{Client, Url, header::CONTENT_TYPE};
use serde::Serialize;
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

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadedAttachment {
    pub upload_id: String,
    pub storage_id: String,
    pub name: String,
}

fn content_type_for(name: &str) -> &'static str {
    match name
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        Some("pdf") => "application/pdf",
        Some("txt" | "log") => "text/plain",
        Some("md") => "text/markdown",
        Some("csv") => "text/csv",
        Some("json") => "application/json",
        Some("html") => "text/html",
        Some("zip") => "application/zip",
        _ => "application/octet-stream",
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

    pub async fn upload(
        &self,
        bytes: Vec<u8>,
        name: &str,
        content_type: Option<&str>,
        team_id: Option<&str>,
        as_run: bool,
    ) -> Result<UploadedAttachment, RoomApiError> {
        let (function, args) = if as_run {
            ("joined.attachUrl", Map::new())
        } else {
            (
                "messages.attachUrl",
                team_id
                    .map(|id| Map::from_iter([("teamId".into(), json!(id))]))
                    .unwrap_or_default(),
            )
        };
        self.upload_to(function, args, bytes, name, content_type)
            .await
    }

    /// Uploads `bytes` to the upload URL that `function` grants, such as `files.uploadUrl` for a
    /// project's PDFs and images, and returns the ids the function that keeps them takes.
    pub async fn upload_to(
        &self,
        function: &str,
        args: Map<String, Value>,
        bytes: Vec<u8>,
        name: &str,
        content_type: Option<&str>,
    ) -> Result<UploadedAttachment, RoomApiError> {
        let target = self.call(function, args).await?;
        let (Some(url), Some(upload_id)) =
            (target["uploadUrl"].as_str(), target["uploadId"].as_str())
        else {
            return Err(RoomApiError::new(
                "bad_response",
                format!("{function} returned no upload URL."),
                200,
            ));
        };
        // The signed storage URL is the upload authorization. The Room bearer stays on Room.
        let response = self
            .http
            .post(url)
            .header(
                CONTENT_TYPE,
                content_type.unwrap_or_else(|| content_type_for(name)),
            )
            .body(bytes)
            .send()
            .await
            .map_err(|_| {
                RoomApiError::new(
                    "network_error",
                    format!("Could not upload {name}: fetch failed"),
                    0,
                )
            })?;
        let status = response.status();
        if status.is_success()
            && let Ok(bytes) = response.bytes().await
        {
            let text =
                String::from_utf8_lossy(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes));
            if let Ok(body) = serde_json::from_str::<Value>(&text)
                && let Some(storage_id) = body["storageId"].as_str()
            {
                return Ok(UploadedAttachment {
                    upload_id: upload_id.into(),
                    storage_id: storage_id.into(),
                    name: name.into(),
                });
            }
        }
        Err(RoomApiError::new(
            "bad_response",
            format!("The upload of {name} failed (HTTP {}).", status.as_u16()),
            status.as_u16(),
        ))
    }

    /// Downloads a file the room links to, such as a project file's `url` from `files.get`. The
    /// link is the grant, so the Room bearer isn't sent with it.
    pub async fn download(&self, url: &str) -> Result<Vec<u8>, RoomApiError> {
        let failed = |e: reqwest::Error| {
            RoomApiError::new("network_error", format!("Could not download {url}: {e}"), 0)
        };
        let response = self.http.get(url).send().await.map_err(failed)?;
        let status = response.status();
        if !status.is_success() {
            return Err(RoomApiError::new(
                "bad_response",
                format!("The download failed (HTTP {}).", status.as_u16()),
                status.as_u16(),
            ));
        }
        Ok(response.bytes().await.map_err(failed)?.to_vec())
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
        // Fetch returned headers, but a failed body read is neither a retryable
        // connection failure nor a verified Room refusal.
        let bytes = response
            .bytes()
            .await
            .map_err(|_| RoomApiError::new("error", "terminated", 0))?;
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
