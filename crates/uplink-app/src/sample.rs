//! Sample data in the room's own shapes, for headless renders (`--scene`) and tests. The people,
//! agents and work are the mockup's.

use serde_json::{Value, json};

use crate::shell::Team;

/// Julio's member id in the sample teams, shaped like the room's ids so mentions of it read.
pub const JULIO: &str = "mjulio0001";

pub fn teams(names: &[&str]) -> Vec<Team> {
    names
        .iter()
        .enumerate()
        .map(|(i, name)| Team {
            id: format!("team-{i}"),
            name: (*name).into(),
            me: Some(JULIO.into()),
        })
        .collect()
}

/// An `inbox.get` answer for Julio, with `now_ms` as the time it's read.
pub fn inbox(now_ms: f64) -> Value {
    let ago = |minutes: f64| now_ms - minutes * 60_000.0;
    let julio = json!({ "memberId": "m-julio", "name": "Julio", "kind": "person" });
    let codex = json!({ "memberId": "m-codex", "name": "Codex", "kind": "agent" });
    let hermes = json!({ "memberId": "m-hermes", "name": "Hermes", "kind": "agent" });
    let claude = json!({ "memberId": "m-claude", "name": "Claude Code", "kind": "agent" });
    let machine = json!({ "machineId": "mc-1", "name": "build-linux" });
    json!({
        "for": julio,
        "needsYou": [
            {
                "taskId": "t-deploy", "title": "Ship the level loader", "unfiled": false,
                "private": false, "state": "waiting", "waitingOn": [julio], "changedAt": ago(2.0),
                "reason": "Codex wants to run deploy website --prod", "action": "deploy website --prod",
                "runs": [{
                    "runId": "r-deploy", "harness": "codex", "state": "waiting", "private": false,
                    "driver": codex, "machine": machine, "stateChangedAt": ago(2.0),
                    "prompt": { "kind": "approval", "text": "Codex wants to run deploy website --prod", "action": "deploy website --prod" },
                }],
            },
            {
                "taskId": "t-release", "title": "Plan the 1.4 release", "unfiled": false,
                "private": false, "state": "waiting", "waitingOn": [julio], "changedAt": ago(9.0),
                "runs": [{
                    "runId": "r-release", "harness": "hermes-agent", "state": "waiting", "private": false,
                    "driver": hermes, "stateChangedAt": ago(9.0),
                    "prompt": { "kind": "question", "text": "Which day should 1.4 go out?" },
                }],
            },
        ],
        "working": [
            {
                "taskId": "t-tests", "title": "Write level tests", "unfiled": false,
                "private": false, "state": "working", "waitingOn": [], "changedAt": ago(4.0),
                "runs": [{
                    "runId": "r-tests", "harness": "claude-code", "state": "working", "private": false,
                    "driver": claude, "machine": machine, "stateChangedAt": ago(4.0),
                }],
            },
            {
                "runId": "r-lint", "title": "Lint the website", "unfiled": true,
                "private": false, "state": "working", "waitingOn": [], "changedAt": ago(12.0),
                "runs": [{
                    "runId": "r-lint", "harness": "shell", "state": "working", "private": false,
                    "driver": julio, "machine": machine, "stateChangedAt": ago(12.0),
                }],
            },
        ],
        "done": [
            {
                "taskId": "t-tiles", "title": "Swap in the new tile set", "unfiled": false,
                "private": false, "state": "done", "waitingOn": [], "changedAt": ago(35.0),
                "runs": [{
                    "runId": "r-tiles", "harness": "codex", "state": "done", "private": false,
                    "driver": codex, "machine": machine, "stateChangedAt": ago(35.0),
                }],
            },
            {
                "taskId": "t-audio", "title": "Fix the audio pop on level start", "unfiled": false,
                "private": false, "state": "failed", "waitingOn": [], "changedAt": ago(80.0),
                "runs": [{
                    "runId": "r-audio", "harness": "claude-code", "state": "failed", "private": false,
                    "driver": claude, "machine": machine, "stateChangedAt": ago(80.0),
                }],
            },
        ],
        "proposals": [],
    })
}

fn member(id: &str, name: &str, kind: &str) -> Value {
    json!({ "memberId": id, "name": name, "kind": kind, "role": "member" })
}

/// A `teams.members` answer: the mockup's member list.
pub fn members() -> Value {
    json!([
        member(JULIO, "Julio", "person"),
        member("mmaria0001", "Maria", "person"),
        member("msam00001", "Sam", "person"),
        member("mpriya0001", "Priya", "person"),
        member("mleo00001", "Leo", "person"),
        member("mcodex0001", "Codex", "agent"),
        member("mclaude001", "Claude Code", "agent"),
        member("mhermes001", "Hermes", "agent"),
        member("mnote00001", "Notetaker", "agent"),
    ])
}

/// A `members.presence` answer at `now_ms`: Maria using the app, Sam with it open but idle, Priya
/// last here yesterday and Leo four days ago. Julio is this app, so the room's beat for him
/// doesn't matter.
pub fn presence(now_ms: f64) -> Value {
    let day = 24.0 * 60.0 * 60_000.0;
    json!([
        { "memberId": "mmaria0001", "lastSeenAt": now_ms - 20_000.0, "active": true },
        { "memberId": "msam00001", "lastSeenAt": now_ms - 40_000.0, "active": false },
        { "memberId": "mpriya0001", "lastSeenAt": now_ms - day, "active": false },
        { "memberId": "mleo00001", "lastSeenAt": now_ms - 4.0 * day, "active": false },
    ])
}

/// A `teams.roster` answer: what each agent is on.
pub fn roster() -> Value {
    let agent = |id: &str, name: &str, state: &str, line: Option<&str>| {
        json!({ "kind": "agent", "memberId": id, "name": name, "state": state, "runs": 1, "line": line })
    };
    json!([
        agent("mcodex0001", "Codex", "waiting", Some("approve a deploy")),
        agent("mclaude001", "Claude Code", "working", Some("Writing level tests")),
        agent("mhermes001", "Hermes", "waiting", Some("pick a release date")),
        agent("mnote00001", "Notetaker", "idle", None),
        { "kind": "harness", "name": "shell", "state": "working", "runs": 1, "joined": 0 },
    ])
}

/// A `calls.live` answer: Julio, Maria (sharing a screen) and the Notetaker in Build.
pub fn calls() -> Value {
    let joined = |id: &str, name: &str, kind: &str, screen: bool| {
        json!({ "memberId": id, "name": name, "kind": kind, "muted": false, "camera": false, "screen": screen, "takesNotes": kind == "agent", "joinedAt": 0 })
    };
    json!([{
        "callId": "call-build", "channelId": "ch-build", "startedAt": 0,
        "participants": [
            joined(JULIO, "Julio", "person", false),
            joined("mmaria0001", "Maria", "person", true),
            joined("mnote00001", "Notetaker", "agent", false),
        ],
    }])
}

/// A `channels.list` answer holding the channel the sample call is in.
pub fn call_rooms() -> Value {
    json!([
        { "channelId": "ch-reef", "kind": "channel", "name": "reef-runner" },
        { "channelId": "ch-build", "kind": "channel", "name": "Build" },
    ])
}
