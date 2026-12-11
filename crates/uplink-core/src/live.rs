//! Room API live queries. The room key is an argument of `live:query`, not Convex auth.

use crate::room::{RoomApiError, RoomClient, secure_url};
use convex::{ConvexClient, FunctionResult, QuerySubscription, Value};
use futures_util::StreamExt;
use serde_json::{Map, Number, Value as Json, json};
use std::collections::BTreeMap;

// Mirror room-client's clientUrlFor: hosted HTTP-action and query hosts differ;
// a deployment with an explicit non-default port serves sync on the preceding port.
fn deployment_url(site: &str) -> Result<String, RoomApiError> {
    let mut url = secure_url(site)?;
    if let Some(stem) = url
        .host_str()
        .and_then(|host| host.strip_suffix(".convex.site"))
    {
        url.set_host(Some(&format!("{stem}.convex.cloud")))
            .map_err(|_| RoomApiError::new("invalid", "Invalid live query host.", 0))?;
    } else if let Some(port) = url.port().and_then(|n| n.checked_sub(1)) {
        url.set_port(Some(port))
            .map_err(|_| RoomApiError::new("invalid", "Invalid live query port.", 0))?;
    }
    Ok(url.into())
}

impl RoomClient {
    /// Subscribe to a Room API query with the same credentials and transport rules as HTTP.
    /// Dropping the returned watch releases the subscription and its connection.
    pub async fn watch(
        &self,
        function: &str,
        args: Map<String, Json>,
    ) -> Result<LiveWatch, RoomApiError> {
        self.live().await?.watch(function, args).await
    }

    /// The deployment's Convex address, which a machine's bridge pairs and runs against
    /// (`uplink-bridge pair <code> --url <url>`).
    pub fn deployment_url(&self) -> Result<String, RoomApiError> {
        deployment_url(&self.url)
    }

    /// One connection to carry many watches, for a caller that keeps several open at once.
    pub async fn live(&self) -> Result<LiveSession, RoomApiError> {
        let client = ConvexClient::new(&deployment_url(&self.url)?)
            .await
            .map_err(|e| RoomApiError::new("network_error", e.to_string(), 0))?;
        Ok(LiveSession {
            client,
            key: self.key.clone(),
        })
    }
}

/// A live connection to the room. The connection closes when the session and every watch made
/// from it are dropped.
#[derive(Clone)]
pub struct LiveSession {
    client: ConvexClient,
    key: String,
}

impl LiveSession {
    pub async fn watch(
        &self,
        function: &str,
        args: Map<String, Json>,
    ) -> Result<LiveWatch, RoomApiError> {
        let args = Value::try_from(Json::Object(args))
            .map_err(|e| RoomApiError::new("invalid", e.to_string(), 0))?;
        let mut client = self.client.clone();
        let subscription = client
            .subscribe(
                "live:query",
                BTreeMap::from([
                    ("key".into(), self.key.clone().into()),
                    ("fn".into(), function.into()),
                    ("args".into(), args),
                    ("acceptsRefusals".into(), true.into()),
                ]),
            )
            .await
            .map_err(|e| RoomApiError::new("watch_failed", e.to_string(), 0))?;
        Ok(LiveWatch {
            active: Some(ActiveWatch {
                subscription,
                _client: client,
                last: None,
            }),
        })
    }
}

/// A stream of current query results, not an event log. The SDK may coalesce
/// intermediate snapshots when the consumer is slower than the server.
pub struct LiveWatch {
    active: Option<ActiveWatch>,
}

struct ActiveWatch {
    subscription: QuerySubscription,
    _client: ConvexClient,
    last: Option<FunctionResult>,
}

impl LiveWatch {
    /// Wait for the first result or the next change, including refusals and recoveries.
    /// An unauthenticated refusal is delivered once and closes this watch.
    pub async fn next(&mut self) -> Option<Result<Json, RoomApiError>> {
        let active = self.active.as_mut()?;
        loop {
            let next = active.subscription.next().await?;
            // Unrelated server transitions can repeat this query's value. Compare
            // raw values first: e.g. +0 and -0 differ but both print as 0.
            if Some(&next) != active.last.as_ref() {
                let update = render(&next);
                if matches!(&update, Err(e) if e.code == "unauthenticated") {
                    self.active = None;
                } else {
                    active.last = Some(next);
                }
                return Some(update);
            }
        }
    }
}

pub(crate) fn render(result: &FunctionResult) -> Result<Json, RoomApiError> {
    match result {
        FunctionResult::Value(value) => {
            // Only the tagged ADR 0046 envelope is an error; untagged workflow
            // outcomes containing a "refused" field are regular query results.
            if let Value::Object(fields) = value
                && fields.get("thrown") == Some(&Value::Boolean(true))
                && let Some(Value::Object(refusal)) = fields.get("refused")
                && let (Some(Value::String(code)), Some(Value::String(message))) =
                    (refusal.get("code"), refusal.get("message"))
            {
                return Err(RoomApiError::new(code, message, 0));
            }
            Ok(as_json(value))
        }
        FunctionResult::ConvexError(e) => {
            let field = |name: &str| match &e.data {
                Value::Object(fields) => match fields.get(name) {
                    Some(Value::String(s)) => Some(s.as_str()),
                    _ => None,
                },
                _ => None,
            };
            Err(RoomApiError::new(
                field("code").unwrap_or("watch_failed"),
                field("message").unwrap_or(&e.message),
                0,
            ))
        }
        FunctionResult::ErrorMessage(message) => Err(RoomApiError::new("watch_failed", message, 0)),
    }
}

fn as_json(value: &Value) -> Json {
    match value {
        Value::Null => Json::Null,
        Value::Boolean(b) => Json::Bool(*b),
        Value::String(s) => Json::String(s.clone()),
        Value::Float64(n) if n.is_finite() => {
            // Preserve exactly JSON.stringify's number spelling, even when the
            // shortest decimal would normally be reserialized in exponent form.
            let mut buffer = ryu_js::Buffer::new();
            Json::Number(
                buffer
                    .format_finite(*n)
                    .parse::<Number>()
                    .expect("finite JS number"),
            )
        }
        Value::Float64(_) => Json::Null,
        // The spike keeps non-JSON Convex types inspectable. These two cases
        // are not JavaScript JSON.stringify semantics for bigint / ArrayBuffer.
        Value::Int64(n) => json!(n),
        Value::Bytes(bytes) => json!({ "$bytes": bytes.len() }),
        Value::Array(items) => Json::Array(items.iter().map(as_json).collect()),
        Value::Object(fields) => Json::Object(
            fields
                .iter()
                .map(|(key, v)| (key.clone(), as_json(v)))
                .collect(),
        ),
    }
}
