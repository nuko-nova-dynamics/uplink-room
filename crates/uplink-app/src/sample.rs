//! Sample data in the room's own shapes, for headless renders (`--scene`) and tests. The people,
//! agents and work are the mockup's.

use serde_json::{Value, json};

use crate::shell::Team;

pub fn teams(names: &[&str]) -> Vec<Team> {
    names
        .iter()
        .enumerate()
        .map(|(i, name)| Team {
            id: format!("team-{i}"),
            name: (*name).into(),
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
