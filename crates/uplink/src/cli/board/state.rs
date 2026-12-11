//! What the bridge remembers: where it is in each side's stream and which message is which.
//! With `--state-file` it is kept on disk, so a restart picks up where the bridge stopped.
//!
//! Field names follow the TypeScript bridge's state file (boardSyncState.ts), so a file it wrote
//! still loads; what this bridge no longer needs from it is ignored.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::super::Failure;
use super::super::event_state::{now_iso, read_optional, write_atomic};

const VERSION: u32 = 2;
/// The TypeScript bridge's format, read on upgrade. It has no Room position.
const TYPESCRIPT_VERSION: u32 = 1;
/// Most message pairs kept, as the TypeScript bridge kept (boardSyncState.ts:13).
const MAX_RECORDS: usize = 5_000;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    Board,
    Room,
}

/// One message and its copy on the other side.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    pub board_message_id: String,
    pub uplink_message_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uplink_parent_id: Option<String>,
    /// The side it was written on. Only that side's edits and deletes are copied: the other side
    /// holds the bridge's own copy, which only the bridge changes.
    pub origin: Origin,
    pub author: String,
    pub last_room_body: String,
    pub last_board_text: String,
    pub deleted: bool,
    /// Board reactions the bridge added in the room for Board people.
    #[serde(default)]
    pub board_to_room_reactions: BTreeSet<String>,
    /// Room reactions the bridge added on the Board for Room people.
    #[serde(default)]
    pub room_to_board_reactions: BTreeSet<String>,
    /// Who holds each reaction on the Board, the bridge left out.
    #[serde(default, with = "actors")]
    pub board_actors_by_emoji: BTreeMap<String, BTreeSet<String>>,
}

impl Record {
    pub fn new(
        board_message_id: String,
        uplink_message_id: String,
        uplink_parent_id: Option<String>,
        origin: Origin,
        author: String,
        last_room_body: String,
        last_board_text: String,
    ) -> Self {
        Self {
            board_message_id,
            uplink_message_id,
            uplink_parent_id,
            origin,
            author,
            last_room_body,
            last_board_text,
            deleted: false,
            board_to_room_reactions: BTreeSet::new(),
            room_to_board_reactions: BTreeSet::new(),
            board_actors_by_emoji: BTreeMap::new(),
        }
    }
}

/// A Room message being posted to the Board, written down first: if the bridge stops before it
/// learns the Board's id, the Board's own event for the post is recognised on restart instead of
/// posting it twice.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pending {
    pub uplink_message_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uplink_parent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub board_parent_id: Option<String>,
    pub author: String,
    pub room_body: String,
    pub board_text: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct State {
    pub version: u32,
    pub board_base: String,
    pub board_channel: String,
    pub uplink_channel_id: String,
    pub board_cursor: String,
    /// The room channel's message seq the bridge has copied up to (`messages.feed`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room_seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bridge_board_actor: Option<String>,
    #[serde(default)]
    pub pending_room_creates: Vec<Pending>,
    pub records: Vec<Record>,
    #[serde(default)]
    pub updated_at: String,
}

impl State {
    pub fn new(board_base: &str, board_channel: &str, channel_id: &str) -> Self {
        Self {
            version: VERSION,
            board_base: board_base.into(),
            board_channel: board_channel.into(),
            uplink_channel_id: channel_id.into(),
            board_cursor: "0".into(),
            room_seq: None,
            bridge_board_actor: None,
            pending_room_creates: Vec::new(),
            records: Vec::new(),
            updated_at: String::new(),
        }
    }

    /// The saved state, or nothing when the file doesn't exist yet.
    pub async fn load(path: &Path, expected: &State) -> Result<Option<Self>, Failure> {
        let Some(text) = read_optional(path).await? else {
            return Ok(None);
        };
        let invalid = |why: String| {
            Failure::new(
                "usage",
                format!("Invalid bridge state file {}: {why}", path.display()),
            )
        };
        let raw: serde_json::Value =
            serde_json::from_str(&text).map_err(|e| invalid(format!("not valid JSON ({e}).")))?;
        let version = &raw["version"];
        if *version != VERSION && *version != TYPESCRIPT_VERSION {
            return Err(Failure::new(
                "usage",
                format!(
                    "Unsupported bridge state file version in {}: expected {VERSION}, found {version}.",
                    path.display()
                ),
            ));
        }
        let mut state: State = serde_json::from_value(raw).map_err(|e| invalid(format!("{e}.")))?;
        if (
            &state.board_base,
            &state.board_channel,
            &state.uplink_channel_id,
        ) != (
            &expected.board_base,
            &expected.board_channel,
            &expected.uplink_channel_id,
        ) {
            return Err(Failure::new(
                "usage",
                format!(
                    "Bridge state file {} belongs to ({} #{} <-> {}), not ({} #{} <-> {}). Use a separate --state-file per channel bridge.",
                    path.display(),
                    state.board_base,
                    state.board_channel,
                    state.uplink_channel_id,
                    expected.board_base,
                    expected.board_channel,
                    expected.uplink_channel_id
                ),
            ));
        }
        state.version = VERSION;
        Ok(Some(state))
    }

    pub async fn save(&mut self, path: &Path) -> Result<(), Failure> {
        if self.records.len() > MAX_RECORDS {
            // The oldest pairs go first, deleted ones before any still alive.
            let mut excess = self.records.len() - MAX_RECORDS;
            self.records.retain(|r| {
                let drop = excess > 0 && r.deleted;
                excess -= usize::from(drop);
                !drop
            });
            let excess = self.records.len().saturating_sub(MAX_RECORDS);
            self.records.drain(..excess);
        }
        self.updated_at = now_iso();
        let text = serde_json::to_string_pretty(self).expect("state serializes");
        write_atomic(path, &format!("{text}\n")).await
    }

    pub fn by_board(&mut self, id: &str) -> Option<&mut Record> {
        self.records.iter_mut().find(|r| r.board_message_id == id)
    }

    pub fn by_room(&mut self, id: &str) -> Option<&mut Record> {
        self.records.iter_mut().find(|r| r.uplink_message_id == id)
    }
}

/// Reactions by actor, kept as `[emoji, [actor, ...]]` pairs like the TypeScript state file.
mod actors {
    use std::collections::{BTreeMap, BTreeSet};

    use serde::{Deserialize, Deserializer, Serializer};

    type Actors = BTreeMap<String, BTreeSet<String>>;

    pub fn serialize<S: Serializer>(map: &Actors, s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(map.iter().filter(|(_, actors)| !actors.is_empty()))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Actors, D::Error> {
        let pairs = Vec::<(String, BTreeSet<String>)>::deserialize(d)?;
        Ok(pairs.into_iter().collect())
    }
}
