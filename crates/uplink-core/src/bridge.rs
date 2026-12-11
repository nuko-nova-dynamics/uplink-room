//! The room's functions for a machine's bridge (`packages/backend/convex/bridge.ts`). Unlike the
//! Room API, they take the bridge's own token, or for pairing a one-time code, never a room key.

use std::collections::BTreeMap;
use std::env;
use std::path::PathBuf;

use convex::{ConvexClient, QuerySubscription, Value};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

use crate::live::render;
use crate::room::RoomApiError;

/// The bridge's private folder, where `bridge.json` keeps this machine's pairing:
/// `UPLINK_BRIDGE_HOME` if set, else `~/.uplink-room`, or on Windows `%LOCALAPPDATA%\Uplink
/// Room\bridge`, inside the person's profile, whose permissions already admit only them, SYSTEM
/// and administrators.
pub fn home() -> Result<PathBuf, String> {
    if let Some(home) = env::var_os("UPLINK_BRIDGE_HOME").filter(|home| !home.is_empty()) {
        return Ok(home.into());
    }
    let user = env::home_dir().ok_or("Could not find this account's home folder.")?;
    if cfg!(windows) {
        let local = env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| user.join("AppData").join("Local"));
        return Ok(local.join("Uplink Room").join("bridge"));
    }
    Ok(user.join(".uplink-room"))
}

/// What the room gives a machine that pairs: the token the bridge acts with from then on, and
/// whose machine it is.
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Pairing {
    pub token: String,
    pub machine_id: String,
    pub team_id: String,
    /// The member the machine belongs to, or none for a team machine.
    pub belongs_to: Option<String>,
    pub linked_by: String,
}

/// Uses a machine pairing code made in the room. `url` is the deployment's Convex address.
pub async fn pair(
    url: &str,
    code: &str,
    hostname: &str,
    os: &str,
) -> Result<Pairing, RoomApiError> {
    let mut client = ConvexClient::new(url)
        .await
        .map_err(|e| RoomApiError::new("network_error", e.to_string(), 0))?;
    let result = client
        .mutation(
            "bridge:pair",
            BTreeMap::from([
                ("code".into(), code.into()),
                ("hostname".into(), hostname.into()),
                ("os".into(), os.into()),
                ("acceptsRefusals".into(), true.into()),
            ]),
        )
        .await
        // The client gives up on a call it couldn't send, with only "channel closed" to say why.
        .map_err(|_| RoomApiError::new("network_error", format!("Could not reach {url}."), 0))?;
    serde_json::from_value(render(&result)?).map_err(|_| {
        RoomApiError::new(
            "bad_response",
            "The room's answer to pairing had an unexpected shape.",
            0,
        )
    })
}

/// A running bridge's link to the room: the bridge's messages out, the room's queue for this
/// machine in, and the heartbeat that keeps the machine shown online. Every call carries the
/// machine's token, and takes the room's refusals answered (ADR 0046).
#[derive(Clone)]
pub struct Link {
    client: ConvexClient,
    token: String,
}

/// The room's queue for this machine, as a live query: each update is every waiting message after
/// the cursor it was opened with, oldest first, as `(seq, message)`.
pub struct Inbox(QuerySubscription);

impl Link {
    pub async fn connect(url: &str, token: &str) -> Result<Self, RoomApiError> {
        let client = ConvexClient::new(url)
            .await
            .map_err(|e| RoomApiError::new("network_error", e.to_string(), 0))?;
        Ok(Self {
            client,
            token: token.into(),
        })
    }

    /// `bridge:send`: one message. The room answers with the features it takes (ADR 0021).
    pub async fn send(&mut self, message: &Json) -> Result<Json, RoomApiError> {
        let message = Value::try_from(message.clone())
            .map_err(|e| RoomApiError::new("invalid", e.to_string(), 0))?;
        self.mutation("bridge:send", [("messages", Value::Array(vec![message]))])
            .await
    }

    pub async fn heartbeat(&mut self) -> Result<(), RoomApiError> {
        self.mutation("bridge:heartbeat", []).await.map(drop)
    }

    /// `bridge:ack`: the room may drop every message up to `seq`, which the bridge has handled.
    pub async fn ack(&mut self, seq: f64) -> Result<(), RoomApiError> {
        self.mutation("bridge:ack", [("upToSeq", seq.into())])
            .await
            .map(drop)
    }

    pub async fn inbox(&mut self, after_seq: f64) -> Result<Inbox, RoomApiError> {
        let mut args = self.args();
        args.insert("afterSeq".into(), after_seq.into());
        self.client
            .subscribe("bridge:inbox", args)
            .await
            .map(Inbox)
            .map_err(|e| RoomApiError::new("network_error", e.to_string(), 0))
    }

    fn args(&self) -> BTreeMap<String, Value> {
        BTreeMap::from([
            ("token".into(), self.token.clone().into()),
            ("acceptsRefusals".into(), true.into()),
        ])
    }

    async fn mutation<const N: usize>(
        &mut self,
        name: &str,
        fields: [(&str, Value); N],
    ) -> Result<Json, RoomApiError> {
        let mut args = self.args();
        args.extend(fields.map(|(field, value)| (field.to_owned(), value)));
        let result = self
            .client
            .mutation(name, args)
            .await
            .map_err(|e| RoomApiError::new("network_error", e.to_string(), 0))?;
        render(&result)
    }
}

impl Inbox {
    /// The next update, or a refusal (a token the room no longer takes). None once the link is gone.
    pub async fn next(&mut self) -> Option<Result<Vec<(f64, Json)>, RoomApiError>> {
        let result = self.0.next().await?;
        Some(render(&result).and_then(|inbox| {
            let mut messages: Vec<(f64, Json)> = inbox["messages"]
                .as_array()
                .ok_or_else(|| {
                    RoomApiError::new("bad_response", "The room's queue had an unexpected shape.", 0)
                })?
                .iter()
                .filter_map(|item| Some((item["seq"].as_f64()?, item["message"].clone())))
                .collect();
            messages.sort_by(|a, b| a.0.total_cmp(&b.0));
            Ok(messages)
        }))
    }
}
