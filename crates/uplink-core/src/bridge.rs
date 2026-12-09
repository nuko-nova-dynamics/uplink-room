//! The room's functions for a machine's bridge (`packages/backend/convex/bridge.ts`). Unlike the
//! Room API, they take the bridge's own token, or for pairing a one-time code, never a room key.

use std::collections::BTreeMap;

use convex::ConvexClient;
use serde::{Deserialize, Serialize};

use crate::live::render;
use crate::room::RoomApiError;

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
