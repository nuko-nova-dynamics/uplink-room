//! The mockup's call, for headless renders and the tests: Julio, Maria and the Notetaker in Build.

use serde_json::{Value, json};

use super::{Status, joined, parse, start};
use crate::sample::JULIO;
use crate::shell::Shell;

/// A `calls.live` answer as the mockup draws Build: Julio, Maria on camera and sharing her
/// screen, and the Notetaker, muted.
pub fn live() -> Value {
    let joined = |id: &str, name: &str, kind: &str, muted: bool, on: bool| {
        json!({ "memberId": id, "name": name, "kind": kind, "muted": muted, "camera": on, "screen": on, "takesNotes": kind == "agent", "joinedAt": 0 })
    };
    json!([{
        "callId": "call-build", "channelId": "ch-build", "startedAt": 0,
        "participants": [
            joined(JULIO, "Julio", "person", false, false),
            joined("mmaria0001", "Maria", "person", false, true),
            joined("mnote00001", "Notetaker", "agent", true, false),
        ],
    }])
}

/// What `calls.join` answers for Julio in Build.
pub fn join_answer() -> Value {
    json!({ "callId": "call-build", "participationId": "p-julio", "callQuality": "standard", "url": "", "token": "" })
}

/// The team's conversations and calls, as the room would give them.
pub fn show_team(s: &mut Shell) {
    crate::chat::show_sample_channels(s);
    s.calls.team = s.team_id().map(str::to_owned);
    s.calls.me = Some(JULIO.into());
    s.calls.live = parse(Ok(live())).unwrap_or_default();
}

/// You in Build, talking, as the mockup shows it.
pub fn show(s: &mut Shell) {
    show_team(s);
    start(s, "ch-build", None, Status::Joining, true);
    joined(s, s.calls.generation, Ok(join_answer()));
    if let Some(call) = s.calls.call.as_mut() {
        call.status = Status::Connected;
    }
    s.calls.speaking = vec![JULIO.into()];
}

/// Maria asking you to join the call in #reef-runner.
pub fn show_ring(s: &mut Shell) {
    show_team(s);
    let invitations = json!([{
        "inviteId": "inv-reef", "callId": "call-reef", "channelId": "ch-reef",
        "invitedBy": { "memberId": "mmaria0001", "name": "Maria", "kind": "person" }, "at": 0,
    }]);
    s.calls.invitations = parse(Ok(invitations)).unwrap_or_default();
}
