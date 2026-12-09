//! Sample data in the room's own shapes, for headless renders (`--scene`) and tests. The people,
//! agents and work are the mockup's.

use jiff::Timestamp;
use jiff::tz::TimeZone;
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

/// Today, or `days_ago` days before, at a local time, in milliseconds.
fn at(days_ago: i64, hour: i8, minute: i8) -> f64 {
    let zone = TimeZone::system();
    let today = Timestamp::now().to_zoned_datetime(zone.clone()).date();
    today
        .checked_sub(jiff::Span::new().days(days_ago))
        .and_then(|date| date.at(hour, minute, 0, 0).to_zoned_datetime(zone))
        .map_or(0.0, |at| at.timestamp().as_millisecond() as f64)
}

fn person(id: &str, name: &str) -> Value {
    json!({ "memberId": id, "name": name, "kind": "person" })
}

/// A `channels.list` answer: the mockup's channels, then direct messages.
pub fn channels() -> Value {
    let (julio, maria, sam) = (person("mjulio0001", "Julio"), person("mmaria0001", "Maria"), person("msam00001", "Sam"));
    json!([
        { "channelId": "ch-reef", "kind": "channel", "name": "reef-runner", "unread": 0, "mentions": 0, "notify": "all", "readSeq": 4, "lastSeq": 4 },
        { "channelId": "ch-general", "kind": "channel", "name": "general", "unread": 4, "mentions": 0, "notify": "all", "readSeq": 10, "lastSeq": 14 },
        { "channelId": "ch-website", "kind": "channel", "name": "website", "unread": 2, "mentions": 0, "notify": "none", "readSeq": 3, "lastSeq": 5 },
        { "channelId": "ch-maria", "kind": "direct", "name": "Maria", "members": [julio, maria], "unread": 2, "mentions": 2, "notify": "all", "readSeq": 2, "lastSeq": 4 },
        { "channelId": "ch-sam", "kind": "direct", "name": "Sam", "members": [julio, sam], "unread": 0, "mentions": 0, "notify": "all", "readSeq": 7, "lastSeq": 7 },
        { "channelId": "ch-priya", "kind": "direct", "name": "Priya", "members": [julio, person("mpriya0001", "Priya")], "unread": 0, "mentions": 0, "closed": true, "readSeq": 1, "lastSeq": 1 },
    ])
}

fn message(id: &str, seq: u32, author: &Value, posted_at: f64, body: &str) -> Value {
    json!({
        "messageId": id, "seq": seq, "author": author, "format": "markdown", "body": body,
        "replyCount": 0, "reactions": [], "postedAt": posted_at,
    })
}

/// A `messages.list` answer for one of the sample conversations, oldest first.
pub fn messages(channel_id: &str) -> Value {
    let (julio, maria) = (person("mjulio0001", "Julio"), person("mmaria0001", "Maria"));
    let codex = json!({ "memberId": "mcodex0001", "name": "Codex", "kind": "agent" });
    match channel_id {
        "ch-maria" => json!([
            message("dm-1", 1, &maria, at(1, 16, 40), "Did the new tile set land?"),
            message("dm-2", 2, &julio, at(1, 16, 42), "Yes, Codex swapped it in this afternoon."),
            message("dm-3", 3, &maria, at(0, 9, 58), "<@mjulio0001> can you read the 1.4 release notes before lunch?"),
            message("dm-4", 4, &maria, at(0, 9, 59), "The draft is in #general."),
        ]),
        _ => {
            let mut question = message("msg-maria", 1, &maria, at(0, 10, 21), "Can someone ship the new level loader?");
            question["replyCount"] = json!(2);
            question["lastReplyAt"] = json!(at(0, 10, 24));
            question["lastReplySeq"] = json!(3);
            let mut run = message("msg-run", 3, &codex, at(0, 10, 24), "");
            run["system"] = json!({ "kind": "run", "runId": "r-deploy", "tone": "info", "text": "Codex started a run in #reef-runner on build-linux" });
            let mut done = message("msg-codex", 4, &codex, at(0, 10, 26), "Tests pass: 214 of 214. The build is ready to deploy.");
            done["reactions"] = json!([{ "emoji": "👍", "count": 1, "mine": false, "names": ["Maria"] }]);
            json!([
                question,
                message("msg-julio", 2, &julio, at(0, 10, 23), "Can you take this one? Ship it after the test run."),
                run,
                done,
            ])
        }
    }
}

/// A `machines.list` answer: Julio's build machine, which lets teammates take control.
pub fn terminal_machines() -> Value {
    json!([{
        "machineId": "mc-1", "name": "build-linux", "online": true, "mostOpenAccess": "open",
        "belongsTo": { "kind": "person", "member": person(JULIO, "Julio") },
    }])
}

/// A `teams.members` answer, for whom the wheel can be handed to.
pub fn terminal_members() -> Value {
    json!([
        person(JULIO, "Julio"),
        person("mmaria0001", "Maria"),
        person("msam00001", "Sam"),
        { "memberId": "mcodex0001", "name": "Codex", "kind": "agent" },
    ])
}

/// A `runs.get` answer: Codex's deploy, waiting on Julio's approval, or another of the inbox's runs.
pub fn run(run_id: &str, now_ms: f64) -> Value {
    let ago = |minutes: f64| now_ms - minutes * 60_000.0;
    let mut run = json!({
        "runId": run_id, "taskId": "t-deploy", "title": "Ship the level loader", "harness": "codex",
        "repo": "reef-runner", "state": "waiting", "driver": person(JULIO, "Julio"),
        "machine": { "machineId": "mc-1", "name": "build-linux" }, "terminalId": "term-deploy",
        "startedAt": ago(6.0), "stateChangedAt": ago(2.0),
        "prompt": { "kind": "approval", "text": "Codex wants to run deploy website --prod", "action": "deploy website --prod", "promptId": "p-1" },
    });
    if run_id == "r-tests" {
        run["state"] = json!("working");
        run["prompt"] = Value::Null;
        run["title"] = json!("Write level tests");
    }
    run
}

/// A `terminals.get` answer for the deploy run's terminal, driven by `driver` at `access`.
pub fn terminal(driver: &str, access: &str) -> Value {
    let name = |id: &str| match id {
        JULIO => "Julio",
        "mmaria0001" => "Maria",
        _ => "Sam",
    };
    json!({
        "title": "Ship the level loader", "tool": "codex", "status": "live", "access": access,
        "machine": { "machineId": "mc-1", "name": "build-linux", "mostOpenAccess": "open" },
        "startedBy": { "memberId": JULIO },
        "driver": person(driver, name(driver)),
        "watching": [person(JULIO, "Julio"), person("mmaria0001", "Maria"), person("msam00001", "Sam")],
    })
}

/// A `terminals.output` answer: the mockup's test, build and deploy, with the colors a shell sends.
pub fn terminal_output() -> Value {
    let data = concat!(
        "\x1b[1m$\x1b[0m pnpm test --filter levels\r\n",
        "\x1b[2m> reef-runner@1.3.2 test\x1b[0m\r\n",
        "\x1b[32m✓\x1b[0m levels/loader.test.ts \x1b[2m(38 tests)\x1b[0m\r\n",
        "\x1b[32m✓\x1b[0m levels/tiles.test.ts \x1b[2m(176 tests)\x1b[0m\r\n",
        "\x1b[32m✓ 214 passed\x1b[0m (7.6s)\r\n",
        "\x1b[1m$\x1b[0m pnpm build\r\n",
        "\x1b[32m✓ built\x1b[0m in 3.2s\r\n",
        "\x1b[1m$\x1b[0m deploy website --prod\r\n",
        "\x1b[33mpaused: waiting for approval\x1b[0m\r\n",
    );
    json!({ "chunks": [{ "seq": 1, "data": data }] })
}

/// A `terminals.suggestions` answer: Maria's command, waiting for whoever drives.
pub fn suggestions() -> Value {
    json!([{ "suggestionId": "sg-1", "command": "pnpm test --filter levels --coverage", "from": person("mmaria0001", "Maria") }])
}

/// A `terminals.wheelRequests` answer: Sam asks for control.
pub fn wheel_requests() -> Value {
    json!([{ "requestId": "wr-1", "from": person("msam00001", "Sam") }])
}

/// A `terminals.inputLog` page, newest first.
pub fn input_log(now_ms: f64) -> Value {
    let ago = |minutes: f64| now_ms - minutes * 60_000.0;
    json!({ "page": [
        { "data": "deploy website --prod\r", "at": ago(2.0), "by": person(JULIO, "Julio") },
        { "data": "pnpm build\r", "at": ago(4.0), "by": person(JULIO, "Julio") },
        { "data": "pnpm test --filter levels\r", "at": ago(5.0), "by": person(JULIO, "Julio"), "suggestedBy": person("mmaria0001", "Maria") },
    ]})
}

/// A `messages.replies` answer for the replies to Maria's question.
pub fn replies() -> Value {
    let julio = person("mjulio0001", "Julio");
    let codex = json!({ "memberId": "mcodex0001", "name": "Codex", "kind": "agent" });
    json!([
        message("reply-1", 5, &julio, at(0, 10, 22), "<@mcodex0001> can you take this after the test run?"),
        message("reply-2", 6, &codex, at(0, 10, 24), "On it. Starting a run on build-linux."),
    ])
}
