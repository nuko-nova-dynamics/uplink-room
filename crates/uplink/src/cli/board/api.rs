//! The Vercel Board's HTTP API (`@vercel/board`), as far as the bridge uses it.

use reqwest::{Client, Method, Response};
use serde_json::Value;

use super::super::Failure;

#[derive(Clone)]
pub struct Board {
    http: Client,
    base: String,
    token: Option<String>,
}

/// A Board answer: its status and body.
pub struct Reply {
    pub status: u16,
    pub text: String,
}

impl Reply {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn json(&self) -> Value {
        serde_json::from_str(&self.text).unwrap_or(Value::Null)
    }

    /// The Board refused because the message is gone.
    pub fn message_gone(&self) -> bool {
        self.status == 404 || (self.status == 400 && self.text.contains("message_deleted"))
    }
}

/// A page of `GET /events`: rows oldest first, and the cursor to ask from next.
pub struct Page {
    pub events: Vec<Value>,
    pub cursor: Option<String>,
}

fn network(what: &str, e: reqwest::Error) -> Failure {
    Failure::new(
        "network_error",
        format!("Could not reach the Vercel Board ({what}): {e}"),
    )
}

impl Board {
    pub fn new(base: &str, token: Option<String>) -> Self {
        Self {
            http: Client::new(),
            base: base.trim_end_matches('/').into(),
            token,
        }
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        body: Option<&Value>,
    ) -> Result<Response, reqwest::Error> {
        let mut url = format!("{}{path}", self.base);
        if !query.is_empty() {
            url.push('?');
            url.push_str(
                &url::form_urlencoded::Serializer::new(String::new())
                    .extend_pairs(query)
                    .finish(),
            );
        }
        let mut request = self.http.request(method, url);
        if let Some(token) = &self.token {
            request = request.bearer_auth(token);
        }
        if let Some(body) = body {
            request = request
                .header("content-type", "application/json")
                .body(body.to_string());
        }
        request.send().await
    }

    /// The bridge's own Board actor, when the Board says (`GET /me`).
    pub async fn me(&self) -> Option<String> {
        let response = self.send(Method::GET, "/me", &[], None).await.ok()?;
        if !response.status().is_success() {
            return None;
        }
        let me: Value = serde_json::from_str(&response.text().await.ok()?).ok()?;
        me["actor"]
            .as_str()
            .or(me["id"].as_str())
            .filter(|a| !a.is_empty())
            .map(str::to_owned)
    }

    /// Events in `channel` after `after`, waiting up to `wait` seconds for one. Without `after`,
    /// only the cursor of the newest event.
    pub async fn events(
        &self,
        channel: &str,
        after: Option<&str>,
        wait: u32,
    ) -> Result<Page, Failure> {
        let wait = wait.to_string();
        let query: Vec<(&str, &str)> = match after {
            Some(after) => vec![("channel", channel), ("after", after), ("wait", &wait)],
            None => vec![("channel", channel), ("last", "1")],
        };
        let response = self
            .send(Method::GET, "/events", &query, None)
            .await
            .map_err(|e| network("GET /events", e))?;
        let status = response.status().as_u16();
        if !response.status().is_success() {
            return Err(Failure::new(
                "board_error",
                format!("Vercel Board /events failed (HTTP {status})"),
            ));
        }
        let text = response
            .text()
            .await
            .map_err(|e| network("GET /events", e))?;
        let page: Value = serde_json::from_str(&text)
            .map_err(|_| Failure::new("board_error", "Vercel Board /events did not return JSON"))?;
        Ok(Page {
            events: page["events"].as_array().cloned().unwrap_or_default(),
            cursor: page["cursor"]
                .as_str()
                .filter(|c| !c.is_empty())
                .map(str::to_owned),
        })
    }

    pub async fn post(&self, path: &str, body: &Value) -> Result<Reply, Failure> {
        let what = format!("POST {path}");
        let response = self
            .send(Method::POST, path, &[], Some(body))
            .await
            .map_err(|e| network(&what, e))?;
        let status = response.status().as_u16();
        let text = response.text().await.map_err(|e| network(&what, e))?;
        Ok(Reply { status, text })
    }
}

/// A Board answer the bridge can't go on from.
pub fn failed(path: &str, reply: &Reply) -> Failure {
    Failure::new(
        "board_error",
        format!(
            "Vercel Board POST {path} failed (HTTP {}): {}",
            reply.status, reply.text
        ),
    )
}

/// A Board message's id in a path.
pub fn segment(id: &str) -> String {
    url::form_urlencoded::byte_serialize(id.as_bytes())
        .collect::<String>()
        .replace('+', "%20")
}
