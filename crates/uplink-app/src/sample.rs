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
    let julio = json!({ "memberId": JULIO, "name": "Julio", "kind": "person" });
    let codex = json!({ "memberId": "mcodex0001", "name": "Codex", "kind": "agent" });
    let hermes = json!({ "memberId": "m-hermes", "name": "Hermes", "kind": "agent" });
    let claude = json!({ "memberId": "m-claude", "name": "Claude Code", "kind": "agent" });
    let machine = json!({ "machineId": "mc-1", "name": "build-linux" });
    json!({
        "for": julio,
        "needsYou": [
            {
                "taskId": "t-deploy", "title": "Ship the level loader", "unfiled": false,
                "private": false, "owner": julio, "state": "waiting", "waitingOn": [julio], "changedAt": ago(2.0),
                "reason": "Codex wants to run deploy website --prod", "action": "deploy website --prod",
                "runs": [{
                    "runId": "r-deploy", "harness": "codex", "state": "waiting", "private": false,
                    "driver": codex, "machine": machine, "stateChangedAt": ago(2.0),
                    "prompt": { "kind": "approval", "text": "Codex wants to run deploy website --prod", "action": "deploy website --prod", "promptId": "p-1" },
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

/// Today, or `days_ago` days before, at a local time, in milliseconds.
pub(crate) fn at(days_ago: i64, hour: i8, minute: i8) -> f64 {
    let zone = TimeZone::system();
    let today = Timestamp::now().to_zoned_datetime(zone.clone()).date();
    today
        .checked_sub(jiff::Span::new().days(days_ago))
        .and_then(|date| date.at(hour, minute, 0, 0).to_zoned_datetime(zone))
        .map_or(0.0, |at| at.timestamp().as_millisecond() as f64)
}

pub(crate) fn person(id: &str, name: &str) -> Value {
    json!({ "memberId": id, "name": name, "kind": "person" })
}

/// A `channels.list` answer: the mockup's channels (Build holds the sample call), then direct
/// messages.
pub fn channels() -> Value {
    let (julio, maria, sam) = (person("mjulio0001", "Julio"), person("mmaria0001", "Maria"), person("msam00001", "Sam"));
    json!([
        { "channelId": "ch-reef", "kind": "channel", "name": "reef-runner", "unread": 0, "mentions": 0, "notify": "all", "readSeq": 4, "lastSeq": 4 },
        { "channelId": "ch-general", "kind": "channel", "name": "general", "unread": 4, "mentions": 0, "notify": "all", "readSeq": 10, "lastSeq": 14 },
        { "channelId": "ch-website", "kind": "channel", "name": "website", "unread": 2, "mentions": 0, "notify": "none", "readSeq": 3, "lastSeq": 5 },
        { "channelId": "ch-build", "kind": "channel", "name": "Build", "unread": 0, "mentions": 0, "notify": "all", "readSeq": 9, "lastSeq": 9 },
        { "channelId": "ch-design", "kind": "private", "name": "design-review", "members": [julio.clone(), maria.clone(), sam.clone()], "createdBy": "mmaria0001", "unread": 0, "mentions": 0, "notify": "all", "readSeq": 3, "lastSeq": 3 },
        { "channelId": "ch-maria", "kind": "direct", "name": "Maria", "members": [julio, maria], "unread": 2, "mentions": 2, "notify": "all", "readSeq": 2, "lastSeq": 4 },
        { "channelId": "ch-sam", "kind": "direct", "name": "Sam", "members": [julio, sam], "unread": 0, "mentions": 0, "notify": "all", "readSeq": 7, "lastSeq": 7 },
        { "channelId": "ch-priya", "kind": "direct", "name": "Priya", "members": [julio, person("mpriya0001", "Priya")], "unread": 0, "mentions": 0, "closed": true, "readSeq": 1, "lastSeq": 1 },
    ])
}

pub(crate) fn message(id: &str, seq: u32, author: &Value, posted_at: f64, body: &str) -> Value {
    json!({
        "messageId": id, "seq": seq, "author": author, "format": "markdown", "body": body,
        "replyCount": 0, "reactions": [], "postedAt": posted_at,
    })
}

/// #website's sample messages: Markdown of every kind a message uses, and one HTML message.
const WEBSITE_ASK: &str = "<@mcodex0001> can you check why the **pricing page** loads slowly on phones? It's *only* on the `/pricing` route.";
const WEBSITE_REPORT: &str = r#"## Pricing page on phones

Found it: the hero image ships at full size. Three fixes, in order:

1. Serve the hero as **AVIF** at 1280 px wide
2. Lazy load the plan cards below the fold
   - the comparison table
   - the FAQ
3. Drop the unused font weights

```ts
export const hero = { src: "/img/hero-1280.avif", width: 1280, height: 720, loading: "eager", fetchPriority: "high" };
```

Details are in [the Lighthouse report](https://example.com/reports/pricing) and `docs/perf.md`."#;
const WEBSITE_REPLY: &str = "Nice. Ship 1 and 3 today, leave 2 for Monday.\nAnd keep the <img> fallback for old browsers.";
const WEBSITE_QUOTE: &str = "> Lazy load the plan cards below the fold\n\nThe cards jump when they load. Can we reserve their height first?";
const WEBSITE_HTML: &str = r#"<h3>Deploy preview</h3><p>The preview is up with fixes <b>1</b> and <b>3</b>. <a href="https://example.com/preview/pricing">Open the preview</a>.</p><ul><li>Largest paint: 1.4 s (was 3.9 s)</li><li>Page weight: 610 KB</li></ul><script>alert("hi")</script>"#;

/// A `messages.list` answer for one of the sample conversations, oldest first.
pub fn messages(channel_id: &str) -> Value {
    let (julio, maria) = (person("mjulio0001", "Julio"), person("mmaria0001", "Maria"));
    let codex = json!({ "memberId": "mcodex0001", "name": "Codex", "kind": "agent" });
    match channel_id {
        "ch-website" => {
            let mut page = message("web-5", 5, &codex, at(0, 11, 2), WEBSITE_HTML);
            page["format"] = json!("html");
            json!([
                message("web-1", 1, &maria, at(0, 10, 40), WEBSITE_ASK),
                message("web-2", 2, &codex, at(0, 10, 52), WEBSITE_REPORT),
                message("web-3", 3, &julio, at(0, 10, 55), WEBSITE_REPLY),
                message("web-4", 4, &maria, at(0, 10, 58), WEBSITE_QUOTE),
                page,
            ])
        }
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
            done["attachments"] = json!([{ "index": 0, "name": "test-report.html", "kind": "file", "contentType": "text/html", "size": 48_213, "restricted": false }]);
            json!([
                question,
                message("msg-julio", 2, &julio, at(0, 10, 23), "Can you take this one? Ship it after the test run."),
                run,
                done,
            ])
        }
    }
}

/// #reef-runner's sample messages with a screenshot Maria attached after the test run.
pub fn messages_with_picture() -> Value {
    let maria = person("mmaria0001", "Maria");
    let mut shot = message("msg-shot", 5, &maria, at(0, 10, 31), "The new loader on the reef tiles, from my phone build.");
    shot["attachments"] = json!([{ "index": 0, "name": "reef-loader.png", "kind": "image", "contentType": "image/png", "size": 184_320, "restricted": false }]);
    let mut all = messages("ch-reef");
    if let Some(list) = all.as_array_mut() {
        list.push(shot);
    }
    all
}

/// A made-up screenshot of the reef level as PNG, `width` by `height` pixels: water fading
/// down to sand, coral blocks and the runner. Drawn here, so the samples carry no image file.
pub fn reef_picture(width: u32, height: u32) -> Vec<u8> {
    let (w, h) = (width as usize, height as usize);
    let mut rgba = vec![0u8; w * h * 4];
    let mix = |a: [u8; 3], b: [u8; 3], t: f32| -> [u8; 3] {
        let one = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
        [one(a[0], b[0]), one(a[1], b[1]), one(a[2], b[2])]
    };
    let sand_at = h * 4 / 5;
    for y in 0..h {
        let water = mix([0x12, 0x3a, 0x6b], [0x1f, 0x8a, 0x9e], y as f32 / sand_at as f32);
        for x in 0..w {
            let ripple = (y + x / 9) % 23 == 0 && y < sand_at;
            let at = if y >= sand_at {
                if (x / 6 + y / 6) % 7 == 0 { [0xc9, 0xa9, 0x6b] } else { [0xe0, 0xc2, 0x85] }
            } else if ripple {
                mix(water, [0xff, 0xff, 0xff], 0.18)
            } else {
                water
            };
            let i = (y * w + x) * 4;
            rgba[i..i + 4].copy_from_slice(&[at[0], at[1], at[2], 0xff]);
        }
    }
    let mut block = |x0: usize, y0: usize, bw: usize, bh: usize, fill: [u8; 3]| {
        for y in y0..(y0 + bh).min(h) {
            for x in x0..(x0 + bw).min(w) {
                let i = (y * w + x) * 4;
                rgba[i..i + 4].copy_from_slice(&[fill[0], fill[1], fill[2], 0xff]);
            }
        }
    };
    // Coral on the sand, a ledge, the runner on it, and the loader's bar along the top.
    let tile = (w / 16).max(4);
    for (i, fill) in [[0xf0, 0x6c, 0x5b], [0xf2, 0x99, 0x4a], [0xb5, 0x5c, 0xd6], [0xf0, 0x6c, 0x5b]].into_iter().enumerate() {
        let x = tile * (2 + i * 4);
        block(x, sand_at - tile * (1 + i % 2), tile, tile * (1 + i % 2), fill);
    }
    block(tile * 9, h / 2, tile * 4, tile / 2, [0x2e, 0x5e, 0x4e]);
    block(tile * 10, h / 2 - tile, tile, tile, [0xff, 0xd1, 0x4a]);
    block(0, 0, w, tile / 2, [0x0c, 0x24, 0x44]);
    block(tile / 4, tile / 8, w * 5 / 8, tile / 4, [0x3e, 0xcf, 0x8e]);
    rune::ClipboardImage::from_rgba(width, height, &rgba).map(|png| png.png().to_vec()).unwrap_or_default()
}

/// A `pairs.list` answer: a live Pair with someone from another company, one with three others,
/// one waiting for someone to join, and one that ended.
pub fn pairs() -> Value {
    let you = json!({ "id": "pp-julio", "name": "Julio", "you": true });
    json!([
        {
            "pairId": "pair-ana", "createdAt": at(1, 9, 0), "lastMessageAt": at(0, 10, 12), "seq": 4, "unread": 2,
            "people": [you, { "id": "pp-ana", "name": "Ana Ruiz" }],
            "runs": [{ "id": "pr-ana", "label": "ana/reef-art", "harness": "claude", "person": "pp-ana" }],
            "agents": [{ "id": "pa-ana", "name": "Ana's Claude", "person": "pp-ana" }],
        },
        {
            "pairId": "pair-crew", "createdAt": at(2, 14, 0), "seq": 0, "unread": 0,
            "people": [you, { "id": "pp-kim", "name": "Kim Ono" }, { "id": "pp-tom", "name": "Tom Berg" }, { "id": "pp-lea", "name": "Lea Moss" }],
            "runs": [], "agents": [],
        },
        { "pairId": "pair-new", "createdAt": at(0, 9, 30), "seq": 0, "unread": 0, "people": [you], "runs": [], "agents": [] },
        {
            "pairId": "pair-ended", "createdAt": at(3, 11, 0), "seq": 2, "unread": 0, "endedAt": at(2, 17, 0), "endReason": "too_few_people",
            "people": [you, { "id": "pp-sam", "name": "Sam Lee" }],
            "runs": [], "agents": [],
        },
    ])
}

/// A `pairs.messages` answer for the live sample Pair, oldest first: a person, their run and you.
pub fn pair_messages() -> Value {
    let ana = json!({ "kind": "person", "id": "pp-ana", "name": "Ana Ruiz" });
    let run = json!({ "kind": "run", "id": "pr-ana", "name": "ana/reef-art", "person": { "id": "pp-ana", "name": "Ana Ruiz" } });
    let julio = json!({ "kind": "person", "id": "pp-julio", "name": "Julio" });
    json!({ "pairId": "pair-ana", "seq": 4, "messages": [
        { "messageId": "pm-1", "seq": 1, "at": at(1, 9, 5), "from": ana, "body": "Hi! Our art run can hand you the new tile sheets here." },
        { "messageId": "pm-2", "seq": 2, "at": at(0, 10, 2), "from": run, "body": "Exported 48 tiles to tiles/reef-v2.png at 64 px. Want the 32 px set too?" },
        { "messageId": "pm-3", "seq": 3, "at": at(0, 10, 9), "from": julio, "body": "64 is enough for now, thanks." },
        { "messageId": "pm-4", "seq": 4, "at": at(0, 10, 12), "from": ana, "body": "Great. I'll leave the run in the Pair until Friday." },
    ] })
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
        run["spaceId"] = json!("sp-qa");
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

/// A `messages.mentions` answer: a reply in #reef-runner, an @mention in a direct message, and an
/// agent's @mention in #website, newest first.
pub fn mentioned() -> Value {
    let maria = person("mmaria0001", "Maria");
    let codex = json!({ "memberId": "mcodex0001", "name": "Codex", "kind": "agent" });
    let reef = json!({ "kind": "channel", "label": "#reef-runner" });
    json!([
        { "messageId": "msg-codex", "channelId": "ch-reef", "channel": reef, "author": codex, "asRun": null, "reason": "reply", "preview": "Tests pass: 214 of 214. The build is ready to deploy.", "at": at(0, 10, 26) },
        { "messageId": "dm-3", "channelId": "ch-maria", "channel": { "kind": "direct", "label": "Maria" }, "author": maria, "asRun": null, "reason": "mention", "preview": "@Julio can you read the 1.4 release notes before lunch?", "at": at(0, 9, 58) },
        { "messageId": "web-0", "channelId": "ch-website", "channel": { "kind": "channel", "label": "#website" }, "author": codex, "asRun": null, "reason": "mention", "preview": "@Julio the pricing page fix is ready for review.", "at": at(1, 15, 12) },
    ])
}

/// `messages.unreadThreads` answers, by conversation: a thread in #general with new replies, and
/// one in #website with more than a page of them.
pub fn unread_threads() -> Vec<(&'static str, Value)> {
    let (maria, sam) = (person("mmaria0001", "Maria"), person("msam00001", "Sam"));
    let codex = json!({ "memberId": "mcodex0001", "name": "Codex", "kind": "agent" });
    let mut notes = message("gen-9", 9, &sam, at(0, 8, 40), "Release notes for 1.4 are drafted. Comments welcome before noon.");
    notes["replyCount"] = json!(5);
    notes["lastReplyAt"] = json!(at(0, 11, 5));
    let mut perf = message("web-1", 1, &maria, at(0, 10, 40), WEBSITE_ASK);
    perf["replyCount"] = json!(31);
    perf["lastReplyAt"] = json!(at(0, 10, 58));
    let mut run = message("gen-11", 11, &codex, at(0, 9, 15), "Nightly build finished. 3 flaky tests retried, all green.");
    run["replyCount"] = json!(1);
    run["lastReplyAt"] = json!(at(0, 9, 30));
    vec![
        ("ch-general", json!({ "page": [{ "message": notes, "newReplies": 3, "moreNew": false }, { "message": run, "newReplies": 1, "moreNew": false }], "continueCursor": "", "isDone": true })),
        ("ch-website", json!({ "page": [{ "message": perf, "newReplies": 25, "moreNew": true }], "continueCursor": "", "isDone": true })),
    ]
}

/// A `messages.search` answer for "test run", best match first: a reply in a thread, messages in
/// #reef-runner, a direct message, and an older message in #general with a file.
pub fn search_results() -> Value {
    let (julio, sam) = (person("mjulio0001", "Julio"), person("msam00001", "Sam"));
    let codex = json!({ "memberId": "mcodex0001", "name": "Codex", "kind": "agent" });
    let place = |id: &str, kind: &str, name: &str| json!({ "channelId": id, "kind": kind, "name": name });
    let found = |mut message: Value, channel: Value| {
        message["channelId"] = channel["channelId"].clone();
        message["channel"] = channel;
        message
    };
    let reef = place("ch-reef", "channel", "reef-runner");
    let mut reply = message("reply-1", 5, &julio, at(0, 10, 22), "<@mcodex0001> can you take this after the test run?");
    reply["replyTo"] = json!("msg-maria");
    let mut notes = message("msg-notes", 2, &person("mmaria0001", "Maria"), at(6, 15, 5), NOTES);
    notes["attachments"] = json!([{ "attachmentId": "att-plan", "name": "planning.pdf", "contentType": "application/pdf", "size": 182_000 }]);
    json!({
        "results": [
            found(reply, reef.clone()),
            found(message("msg-julio", 2, &julio, at(0, 10, 23), "Can you take this one? Ship it after the test run."), reef.clone()),
            found(message("msg-codex", 4, &codex, at(0, 10, 26), "Tests pass: 214 of 214. The build is ready to deploy."), reef),
            found(message("dm-run", 8, &sam, at(1, 18, 12), "Is the test run on build-linux green yet? I want to tag 1.4 tonight."), place("ch-sam", "direct", "Sam")),
            found(notes, place("ch-general", "channel", "general")),
        ],
        "cursor": "5",
        "isDone": true,
    })
}

const NOTES: &str = "Notes from Thursday's planning: we move the level editor to the new tile format and keep \
    the old loader behind a flag for one more release. Before every merge to main we do a full test run on \
    build-linux and build-mac, so nothing ships without both green. Sam owns the checklist and <@mjulio0001> \
    owns the flag.";

/// A `messages.around` answer for one of the sample search results: the top-level messages
/// around it, or around the message it replies to.
pub fn around(message_id: &str) -> Value {
    let maria = person("mmaria0001", "Maria");
    match message_id {
        "msg-notes" => json!({
            "messages": [
                message("msg-plan", 1, &maria, at(6, 15, 1), "Planning starts in five minutes."),
                message("msg-notes", 2, &maria, at(6, 15, 5), NOTES),
                message("msg-thanks", 3, &person("msam00001", "Sam"), at(6, 15, 9), "Thanks, I'll start the checklist."),
            ],
            "anchorId": "msg-notes", "targetId": "msg-notes", "hasOlder": false, "hasNewer": true,
        }),
        _ => json!({
            "messages": messages("ch-reef"),
            "anchorId": "msg-maria", "targetId": message_id, "hasOlder": false, "hasNewer": false,
        }),
    }
}

/// A `projects.list` answer.
pub fn projects() -> Value {
    json!([
        { "projectId": "p-reef", "name": "Reef Runner", "repos": ["nuko/reef-runner"], "channelId": "ch-reef" },
        { "projectId": "p-site", "name": "Website", "repos": ["nuko/website"], "channelId": "ch-website" },
    ])
}

/// A `machines.list` answer: one machine online, one whose bridge is gone.
pub fn machines() -> Value {
    json!([
        { "machineId": "mc-linux", "name": "build-linux", "online": true },
        { "machineId": "mc-studio", "name": "studio-mac", "online": false },
    ])
}

/// A `teams.members` answer.
pub fn people() -> Value {
    json!([
        person(JULIO, "Julio"),
        person("mmaria0001", "Maria"),
        person("msam00001", "Sam"),
        person("mpriya0001", "Priya"),
        { "memberId": "mcodex0001", "name": "Codex", "kind": "agent" },
    ])
}

fn task_run(id: &str, harness: &str, state: &str, driver: &Value, machine: Option<(&str, &str)>) -> Value {
    let mut run = json!({
        "runId": id, "harness": harness, "state": state, "private": false, "driver": driver,
        "startedAt": at(0, 9, 0), "stateChangedAt": at(0, 10, 0),
    });
    if let Some((machine_id, name)) = machine {
        run["machine"] = json!({ "machineId": machine_id, "name": name });
    }
    run
}

fn card(id: &str, project: Option<&str>, title: &str, owner: &Value, column: &str, state: &str, runs: Value) -> Value {
    json!({
        "taskId": id, "projectId": project, "title": title, "private": false, "owner": owner,
        "createdAt": at(3, 9, 0), "state": state, "settled": false, "column": column,
        "waitingOn": [], "ready": true, "runs": runs, "needs": [], "pullRequests": [],
    })
}

/// A `tasks.board` answer: the open tasks of one project, or of none, oldest first. Between them
/// every section shows, with a task on an offline machine, a run waiting on Julio and one on Maria.
pub fn board(project: Option<&str>) -> Value {
    let (julio, maria, sam, priya) = (
        person(JULIO, "Julio"),
        person("mmaria0001", "Maria"),
        person("msam00001", "Sam"),
        person("mpriya0001", "Priya"),
    );
    let claude = json!({ "memberId": "mclaude0001", "name": "Claude Code", "kind": "agent" });
    let linux = Some(("mc-linux", "build-linux"));
    let studio = Some(("mc-studio", "studio-mac"));
    let reef = Some("p-reef");
    let mut deploy = card("t-deploy", reef, "Ship the level loader", &julio, "needs_someone", "waiting",
        json!([task_run("r-deploy", "codex", "waiting", &julio, linux)]));
    deploy["waitingOn"] = json!([julio]);
    let mut release = card("t-release", reef, "Plan the 1.4 release", &maria, "needs_someone", "waiting",
        json!([task_run("r-release", "hermes-agent", "waiting", &maria, linux)]));
    release["waitingOn"] = json!([maria]);
    let crash = card("t-crash", reef, "Fix the save crash", &julio, "needs_someone", "failed", json!([
        task_run("r-crash-1", "codex", "failed", &julio, linux),
        task_run("r-crash-2", "claude-code", "done", &julio, linux),
    ]));
    let tests = card("t-tests", reef, "Write level tests", &julio, "working", "working",
        json!([task_run("r-tests", "claude-code", "working", &claude, linux)]));
    let ambience = card("t-ambience", reef, "Mix the reef ambience", &sam, "working", "working",
        json!([task_run("r-ambience", "codex", "working", &sam, studio)]));
    let mut boss = card("t-boss", reef, "Design the boss fight", &priya, "not_started", "not_started", json!([]));
    boss["description"] = json!("A three-phase fight at the bottom of the trench. Start once the level tests pass.");
    boss["needs"] = json!([{ "taskId": "t-tests", "title": "Write level tests", "closed": false }]);
    boss["queued"] = json!({
        "machine": { "machineId": "mc-linux", "name": "build-linux" }, "harness": "claude-code",
        "via": "terminal", "queuedAt": at(0, 9, 30), "queuedBy": priya,
    });
    let mut tiles = card("t-tiles", reef, "Swap in the new tile set", &julio, "done", "done", json!([
        task_run("r-tiles-1", "codex", "done", &julio, linux),
        task_run("r-tiles-2", "claude-code", "done", &julio, linux),
    ]));
    tiles["description"] = json!("Two takes on the new tiles. Keep the one that reads better at small sizes.");
    tiles["pullRequests"] = json!([{
        "pullRequestId": "pr-1", "url": "https://github.com/nuko/reef-runner/pull/42",
        "repo": "nuko/reef-runner", "number": 42, "title": "New tile set", "state": "open",
        "review": "approved", "checks": "passing",
    }]);
    let mut splash = card("t-splash", reef, "Add splash sounds", &julio, "done", "stopped", json!([
        task_run("r-splash-1", "codex", "stopped", &julio, linux),
        task_run("r-splash-2", "codex", "stopped", &julio, linux),
        task_run("r-splash-3", "claude-code", "done", &julio, linux),
    ]));
    splash["settled"] = json!(true);
    let domain = card("t-domain", None, "Renew the domain", &julio, "not_started", "not_started", json!([]));
    let cards = [deploy, release, crash, tests, ambience, boss, tiles, splash, domain];
    Value::Array(cards.into_iter().filter(|c| c["projectId"].as_str() == project).collect())
}

/// A `tasks.board` answer with `includeClosed`: Reef Runner's closed tasks, oldest first.
pub fn closed_tasks() -> Value {
    let julio = person(JULIO, "Julio");
    let closed = |id: &str, title: &str, days_ago: i64| {
        let kept = format!("r-{id}");
        let mut task = card(id, Some("p-reef"), title, &julio, "done", "done",
            json!([task_run(&kept, "codex", "done", &julio, Some(("mc-linux", "build-linux")))]));
        task["closedAt"] = json!(at(days_ago, 17, 0));
        task["keptRunId"] = json!(kept);
        task
    };
    json!([
        closed("t-repo", "Set up the repo", 9),
        closed("t-art", "Pick the art style", 5),
        closed("t-proto", "Prototype the first level", 2),
    ])
}

/// An `activity.list` answer for one task, newest first: two handoffs among other entries.
pub fn activity(task_id: &str) -> Value {
    let julio = person(JULIO, "Julio");
    let entry = |action: &str, target: &str, at: f64| {
        json!({ "action": action, "target": target, "details": {}, "at": at, "actor": julio, "accountable": julio })
    };
    json!([
        entry("task.queue_started", task_id, at(0, 9, 45)),
        entry("task.updated", task_id, at(0, 9, 40)),
        entry("task.queued", task_id, at(0, 9, 30)),
        entry("task.created", task_id, at(1, 16, 0)),
    ])
}

/// The stress scenes' long team name: long enough to need truncating everywhere it shows.
pub const LONG_TEAM: &str = "Aleksandra Wiśniewska-Kowalczyk's Extremely Long Team";
/// A long person's name, a one-letter one and one that starts with an emoji.
const LONG_NAME: &str = "Aleksandra Wiśniewska-Kowalczyk";
/// An agent's name of 60 characters.
const LONG_AGENT: &str = "Codex the Remarkably Thorough Release and Deployment Checker";
/// A channel name of 80 characters.
const LONG_CHANNEL: &str = "release-planning-for-the-spring-launch-across-web-ios-android-and-the-docs-sites";

/// A `teams.members` answer of names that break layouts: long, one letter, an emoji first.
pub fn stress_members() -> Value {
    json!([
        member(JULIO, "Julio", "person"),
        member("maleks0001", LONG_NAME, "person"),
        member("mq0000001", "Q", "person"),
        member("mfox00001", "🦊 Fox", "person"),
        member("mola000001", "🇵🇱 Ola", "person"),
        member("mlong00001", LONG_AGENT, "agent"),
    ])
}

/// Everyone in `stress_members` around: two using the app, one idle.
pub fn stress_presence(now_ms: f64) -> Value {
    json!([
        { "memberId": "maleks0001", "lastSeenAt": now_ms - 20_000.0, "active": true },
        { "memberId": "mq0000001", "lastSeenAt": now_ms - 20_000.0, "active": true },
        { "memberId": "mfox00001", "lastSeenAt": now_ms - 40_000.0, "active": false },
    ])
}

/// The long-named agent, with a long line of what it's on.
pub fn stress_roster() -> Value {
    json!([{
        "kind": "agent", "memberId": "mlong00001", "name": LONG_AGENT, "state": "waiting", "runs": 1,
        "line": "approve a deploy of every site in the spring launch, one after another",
    }])
}

/// A `channels.list` answer whose names and counts break layouts: an 80-character channel, and
/// direct messages with the long, short and emoji names. `mentions` gives each conversation's
/// mention count in turn (the rest get none).
pub fn stress_channels(mentions: &[u32]) -> Value {
    let julio = person(JULIO, "Julio");
    let mut channels = vec![
        json!({ "channelId": "ch-long", "kind": "channel", "name": LONG_CHANNEL, "unread": 3, "notify": "all", "readSeq": 1, "lastSeq": 4 }),
        json!({ "channelId": "ch-general", "kind": "channel", "name": "general", "unread": 4, "notify": "all", "readSeq": 10, "lastSeq": 14 }),
        json!({ "channelId": "ch-web", "kind": "channel", "name": "web", "unread": 1, "notify": "all", "readSeq": 3, "lastSeq": 4 }),
        json!({ "channelId": "ch-ops", "kind": "channel", "name": "ops", "unread": 1, "notify": "all", "readSeq": 3, "lastSeq": 4 }),
    ];
    for (id, member, name) in [("ch-aleks", "maleks0001", LONG_NAME), ("ch-q", "mq0000001", "Q"), ("ch-fox", "mfox00001", "🦊 Fox")] {
        channels.push(json!({
            "channelId": id, "kind": "direct", "name": name, "members": [julio.clone(), person(member, name)],
            "unread": 1, "notify": "all", "readSeq": 1, "lastSeq": 2,
        }));
    }
    for (channel, n) in channels.iter_mut().zip(mentions.iter().copied().chain(std::iter::repeat(0))) {
        channel["mentions"] = json!(n);
    }
    Value::Array(channels)
}

/// An `inbox.get` answer with one decision waiting and `done` finished tasks.
pub fn stress_inbox(now_ms: f64, done: usize) -> Value {
    let mut inbox = self::inbox(now_ms);
    inbox["needsYou"].as_array_mut().expect("needsYou is a list").truncate(1);
    inbox["working"] = json!([]);
    let template = inbox["done"][0].clone();
    inbox["done"] = (0..done)
        .map(|i| {
            let mut row = template.clone();
            row["taskId"] = json!(format!("t-done-{i}"));
            row["title"] = json!(format!("Finished task {}", i + 1));
            row
        })
        .collect();
    inbox
}

/// An `inbox.get` answer with nothing in it.
pub fn empty_inbox() -> Value {
    json!({ "for": person(JULIO, "Julio"), "needsYou": [], "working": [], "done": [], "proposals": [] })
}

/// One message with a reaction of 1,284 and two small ones, for the counts scene.
pub fn stress_messages() -> Value {
    let mut busy = message("msg-busy", 1, &person("maleks0001", LONG_NAME), at(0, 9, 30), "The spring launch is live on every site.");
    busy["reactions"] = json!([
        { "emoji": "🎉", "count": 1284, "mine": true, "names": ["Julio"] },
        { "emoji": "👍", "count": 9, "mine": false, "names": ["Q"] },
        { "emoji": "🚀", "count": 1, "mine": false, "names": ["🦊 Fox"] },
    ]);
    json!([busy])
}
