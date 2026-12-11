//! The room's functions for a machine's bridge (`packages/backend/convex/bridge.ts`). Unlike the
//! Room API, they take the bridge's own token, or for pairing a one-time code, never a room key.

use std::collections::BTreeMap;
use std::env;
use std::path::PathBuf;
use std::time::Duration;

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
    pair_within(url, code, hostname, os, PAIR_WAIT).await
}

/// How long pairing may wait for the room. The Convex client retries a connection it can't open
/// for as long as the call waits, so without a limit a room it can't reach is a wait without end.
pub const PAIR_WAIT: Duration = Duration::from_secs(30);

async fn pair_within(
    url: &str,
    code: &str,
    hostname: &str,
    os: &str,
    wait: Duration,
) -> Result<Pairing, RoomApiError> {
    crate::tls::install();
    let paired = async {
        let mut client = ConvexClient::new(url)
            .await
            .map_err(|e| RoomApiError::new("network_error", e.to_string(), 0))?;
        client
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
            // The client gives up on a call it couldn't send, with only "channel closed" to say
            // why.
            .map_err(|_| RoomApiError::new("network_error", format!("Could not reach {url}."), 0))
    };
    let result = tokio::time::timeout(wait, paired).await.map_err(|_| {
        RoomApiError::new(
            "network_error",
            format!(
                "The room at {url} didn't answer in {} seconds.",
                wait.as_secs()
            ),
            0,
        )
    })??;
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
        crate::tls::install();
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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::net::TcpListener;

    use super::pair_within;

    /// A room that takes the connection and never answers: pairing must end with why, with a TLS
    /// provider in place. In a build with both of rustls's providers (the release build), the
    /// handshake panicked in the Convex client's task and pairing waited forever (0.3.1 on macOS).
    #[tokio::test]
    async fn pairing_with_a_room_that_never_answers_ends_with_why() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a local port");
        let port = listener.local_addr().expect("its address").port();
        tokio::spawn(async move {
            let _held = listener.accept().await;
            std::future::pending::<()>().await;
        });
        let url = format!("https://127.0.0.1:{port}");
        let paired = tokio::time::timeout(
            Duration::from_secs(20),
            pair_within(
                &url,
                "TEST-CODE",
                "test-host",
                "macos",
                Duration::from_secs(2),
            ),
        )
        .await
        .expect("pairing ends instead of waiting for good");
        assert!(rustls::crypto::CryptoProvider::get_default().is_some());
        let refused = paired.expect_err("nothing paired");
        assert_eq!(refused.code, "network_error");
        assert_eq!(
            refused.message,
            format!("The room at {url} didn't answer in 2 seconds.")
        );
    }
}
