//! The Vercel Blob store `uplink-room-updates`, through the HTTP API that `@vercel/blob` 2.8.2
//! (the Electron release script's client) calls: `PUT /?pathname=` to upload, `GET ?url=` for a
//! blob's metadata, and `POST /mpu?pathname=` for a multipart upload.

use std::io::Read as _;
use std::path::Path;
use std::time::Duration;

use reqwest::blocking::{Client, RequestBuilder};
use serde_json::Value;

const API: &str = "https://vercel.com/api/blob";
/// `BLOB_API_VERSION` in @vercel/blob 2.8.2.
const API_VERSION: &str = "13";
/// @vercel/blob retries a request that failed on the network or with one of the service's
/// transient errors up to 10 times (`VERCEL_BLOB_RETRIES`), waiting 1, 2, 4 ... seconds.
const RETRIES: u32 = 10;
/// release.ts uploads files this large in parts, and @vercel/blob cuts them into 8 MB parts.
const MULTIPART_FROM: u64 = 32 * 1024 * 1024;
const PART_BYTES: usize = 8 * 1024 * 1024;

pub struct Store {
    http: Client,
    token: String,
    store_id: String,
}

/// A stored blob: its public address and its ETag.
pub struct Stored {
    pub url: String,
    pub etag: String,
}

#[derive(Debug)]
pub enum BlobError {
    NotFound,
    /// A conditional write found the blob changed (`ifMatch`).
    PreconditionFailed,
    Other(String),
}

impl std::fmt::Display for BlobError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BlobError::NotFound => f.write_str("not found"),
            BlobError::PreconditionFailed => f.write_str("the blob changed (precondition failed)"),
            BlobError::Other(message) => f.write_str(message),
        }
    }
}

/// How a blob is written.
pub struct Put<'a> {
    pub overwrite: bool,
    /// Seconds the CDN may cache it; the store's default (a month) when none.
    pub max_age: Option<u32>,
    /// Write only if the stored blob still has this ETag.
    pub if_match: Option<&'a str>,
}

impl Store {
    pub fn new(http: Client, token: String) -> Store {
        // A read-write token is `vercel_blob_rw_<store id>_<secret>`.
        let store_id = token.split('_').nth(3).unwrap_or_default().to_string();
        Store {
            http,
            token,
            store_id,
        }
    }

    /// The blob at `pathname`, or None when there's none.
    pub fn head(&self, pathname: &str) -> Result<Option<Stored>, BlobError> {
        let url = format!("{API}/?{}", query("url", pathname));
        match self.request(|http| http.get(&url)) {
            Ok(body) => Ok(Some(stored(&body)?)),
            Err(BlobError::NotFound) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Uploads a file to `pathname`, publicly, under that exact name.
    pub fn put(&self, pathname: &str, file: &Path, put: &Put) -> Result<Stored, BlobError> {
        let size = std::fs::metadata(file)
            .map_err(|e| BlobError::Other(format!("couldn't read {}: {e}", file.display())))?
            .len();
        let headers = self.put_headers(pathname, put);
        if size >= MULTIPART_FROM {
            return self.put_parts(pathname, file, &headers);
        }
        let body = std::fs::read(file)
            .map_err(|e| BlobError::Other(format!("couldn't read {}: {e}", file.display())))?;
        let url = format!("{API}/?{}", query("pathname", pathname));
        let body = self.request(|http| with(http.put(&url), &headers).body(body.clone()))?;
        stored(&body)
    }

    fn put_parts(
        &self,
        pathname: &str,
        file: &Path,
        headers: &[(&'static str, String)],
    ) -> Result<Stored, BlobError> {
        let url = format!("{API}/mpu?{}", query("pathname", pathname));
        let created = self.request(|http| {
            with(http.post(&url), headers).header("x-mpu-action", "create")
        })?;
        let (Some(key), Some(upload_id)) = (
            created["key"].as_str().map(urlencoding),
            created["uploadId"].as_str(),
        ) else {
            return Err(BlobError::Other("the store started no multipart upload".into()));
        };
        let mut reader = std::fs::File::open(file)
            .map_err(|e| BlobError::Other(format!("couldn't read {}: {e}", file.display())))?;
        let mut parts = Vec::new();
        for number in 1.. {
            let mut part = Vec::with_capacity(PART_BYTES);
            (&mut reader)
                .take(PART_BYTES as u64)
                .read_to_end(&mut part)
                .map_err(|e| BlobError::Other(format!("couldn't read {}: {e}", file.display())))?;
            if part.is_empty() {
                break;
            }
            let uploaded = self.request(|http| {
                with(http.post(&url), headers)
                    .header("x-mpu-action", "upload")
                    .header("x-mpu-key", &key)
                    .header("x-mpu-upload-id", upload_id)
                    .header("x-mpu-part-number", number.to_string())
                    .body(part.clone())
            })?;
            let etag = uploaded["etag"].as_str().unwrap_or_default();
            parts.push(serde_json::json!({ "partNumber": number, "etag": etag }));
        }
        let parts = Value::Array(parts).to_string();
        let body = self.request(|http| {
            with(http.post(&url), headers)
                .header("content-type", "application/json")
                .header("x-mpu-action", "complete")
                .header("x-mpu-upload-id", upload_id)
                .header("x-mpu-key", &key)
                .body(parts.clone())
        })?;
        stored(&body)
    }

    fn put_headers(&self, pathname: &str, put: &Put) -> Vec<(&'static str, String)> {
        let mut headers = vec![
            ("x-vercel-blob-access", "public".to_string()),
            ("x-content-type", content_type(pathname).to_string()),
            ("x-add-random-suffix", "0".to_string()),
            (
                "x-allow-overwrite",
                if put.overwrite { "1" } else { "0" }.to_string(),
            ),
        ];
        if let Some(max_age) = put.max_age {
            headers.push(("x-cache-control-max-age", max_age.to_string()));
        }
        if let Some(etag) = put.if_match {
            headers.push(("x-if-match", etag.to_string()));
        }
        headers
    }

    /// Sends a request, again after a network failure or one of the service's transient errors.
    fn request(&self, build: impl Fn(&Client) -> RequestBuilder) -> Result<Value, BlobError> {
        let mut attempt = 0;
        loop {
            let sent = build(&self.http)
                .bearer_auth(&self.token)
                .header("x-api-version", API_VERSION)
                .header("x-vercel-blob-store-id", &self.store_id)
                .header("x-api-blob-request-attempt", attempt.to_string())
                .send();
            let transient = match sent {
                Ok(response) if response.status().is_success() => {
                    return response
                        .text()
                        .ok()
                        .and_then(|text| serde_json::from_str(&text).ok())
                        .ok_or_else(|| BlobError::Other("the store's answer isn't JSON".into()));
                }
                Ok(response) => {
                    let status = response.status();
                    let body: Value = response
                        .text()
                        .ok()
                        .and_then(|text| serde_json::from_str(&text).ok())
                        .unwrap_or_default();
                    let code = body["error"]["code"].as_str().unwrap_or("unknown_error");
                    let message = body["error"]["message"].as_str().unwrap_or_default();
                    match code {
                        "not_found" => return Err(BlobError::NotFound),
                        "precondition_failed" => return Err(BlobError::PreconditionFailed),
                        "unknown_error" | "service_unavailable" | "internal_server_error" => {
                            format!("{status} {code} {message}")
                        }
                        _ => {
                            return Err(BlobError::Other(format!(
                                "the store answered {status} ({code}) {message}"
                            )));
                        }
                    }
                }
                Err(error) => error.to_string(),
            };
            if attempt >= RETRIES {
                return Err(BlobError::Other(format!("the store failed: {transient}")));
            }
            std::thread::sleep(Duration::from_secs(1 << attempt));
            attempt += 1;
        }
    }
}

fn with(request: RequestBuilder, headers: &[(&'static str, String)]) -> RequestBuilder {
    headers
        .iter()
        .fold(request, |request, (name, value)| request.header(*name, value))
}

fn stored(body: &Value) -> Result<Stored, BlobError> {
    match (body["url"].as_str(), body["etag"].as_str()) {
        (Some(url), Some(etag)) => Ok(Stored {
            url: url.into(),
            etag: etag.into(),
        }),
        _ => Err(BlobError::Other(format!(
            "the store's answer has no url or etag: {body}"
        ))),
    }
}

fn query(name: &str, value: &str) -> String {
    format!("{name}={}", urlencoding(value))
}

/// Percent-encodes everything but unreserved characters, as `encodeURIComponent` does for the
/// names here.
fn urlencoding(value: &str) -> String {
    value
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

fn content_type(name: &str) -> &'static str {
    match name.rsplit_once('.').map(|(_, ext)| ext) {
        Some("yml") => "text/yaml; charset=utf-8",
        Some("dmg") => "application/x-apple-diskimage",
        Some("zip") => "application/zip",
        Some("exe") => "application/vnd.microsoft.portable-executable",
        Some("deb") => "application/vnd.debian.binary-package",
        _ => "application/octet-stream",
    }
}
