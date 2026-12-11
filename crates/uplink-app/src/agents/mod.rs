//! Agents: the sidebar's Agents section, and a one-to-one conversation with an agent. The section
//! lists the team's agents, most urgent first, each with its cat, its state in the cat's eyes and
//! what it's on, and pressing one opens your direct message with it. That conversation draws the
//! agent's cat in its header, with a dot in its color while its computer is on; says "Delivered"
//! under your newest message, then shows the agent's typing dots while it writes or works on what
//! you sent; shows what it's working on over the composer, with Stop; and its composer's send
//! button takes the agent's color. Beside it, while the agent drives a run on a machine, the side
//! panel shows the agent's computer: its terminal, Take over and what the run is. Live from
//! `teams.roster` (through the people), `runs.live`, `channels.whoIsTyping`, and for the computer
//! `runs.get` and `terminals.output`.

mod computer;
mod view;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::time::Duration;

use rune::{Tx, WakeKey};
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::inbox::wall_ms;
use crate::room::{Answer, Watch};
use crate::shell::Shell;

pub use computer::{panel as computer_panel, show_sample as show_sample_computer};
pub use view::{head, look, sidebar_rows};

/// How long after someone's last keystroke they show as typing (packages/backend/convex/channels.ts,
/// `TYPING_SHOWN_MS`).
const TYPING_SHOWN_MS: f64 = 6000.0;
/// A typing row already this old by this computer's clock when it arrives is past typing
/// (components/chat/Typing.tsx, `TYPING_FRESH_MS`).
const TYPING_FRESH_MS: f64 = 8000.0;
/// The roster's order, most urgent first (Shell.tsx, `ROSTER_ORDER`).
const ROSTER_ORDER: [&str; 7] = ["waiting", "failed", "working", "unknown", "done", "stopped", "idle"];
const TYPING_WAKE: WakeKey = WakeKey::new(9);

#[derive(Default)]
pub struct Agents {
    /// The team the live runs are watched for.
    team: Option<String>,
    /// The team's live runs (`runs.live`): an agent driving one has its computer on.
    live: Vec<LiveRun>,
    live_watch: Option<Watch>,
    /// Who is writing in the open conversation with an agent.
    typing: Option<Typing>,
    /// A stop on its way to the room.
    stopping: bool,
    /// What the room last refused: a stop.
    problem: Option<String>,
    /// The wall clock in milliseconds, for how long a typist shows.
    now_ms: f64,
    /// The open conversation's agent's computer, while it drives a run on a machine.
    computer: Option<computer::Computer>,
}

struct Typing {
    channel_id: String,
    rows: Vec<TypingRow>,
    /// Each typist's newest keystroke, and when it reached this computer (`noteTyping`).
    seen: HashMap<String, (f64, f64)>,
    _watch: Option<Watch>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TypingRow {
    member: Typist,
    at: f64,
    reply_to: Option<String>,
    /// An agent working on a message sent to it, shown for as long as the row is there.
    #[serde(default)]
    working: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Typist {
    member_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LiveRun {
    run_id: String,
    state: String,
    title: Option<String>,
    task: Option<Titled>,
    driver: Option<Driver>,
    /// The person the run is for.
    accountable: Option<Named>,
    machine: Option<Named>,
    #[serde(default)]
    started_at: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Driver {
    member_id: String,
}

#[derive(Deserialize)]
struct Titled {
    title: String,
}

#[derive(Deserialize)]
struct Named {
    name: String,
}

impl Agents {
    /// The run `agent` drives that Stop stops: its working one, else its other live one.
    fn run_of(&self, agent: &str) -> Option<&LiveRun> {
        let driven = || self.live.iter().filter(move |r| r.driver.as_ref().is_some_and(|d| d.member_id == agent));
        driven().find(|r| r.state == "working").or_else(|| driven().next())
    }

    /// Whether `agent`'s computer is on: it drives a live run on a machine.
    fn computer_on(&self, agent: &str) -> bool {
        self.live
            .iter()
            .any(|r| r.machine.is_some() && r.driver.as_ref().is_some_and(|d| d.member_id == agent))
    }

    /// Whether `agent` is writing in the open conversation, or working on what was sent to it,
    /// and when that can next change without another answer from the room.
    fn typing(&self, agent: &str) -> (bool, Option<f64>) {
        let Some(typing) = &self.typing else { return (false, None) };
        let mut shown = false;
        let mut next = None::<f64>;
        for row in typing.rows.iter().filter(|r| r.member.member_id == agent && r.reply_to.is_none()) {
            if row.working {
                shown = true;
                continue;
            }
            let Some(&(at, seen_at)) = typing.seen.get(agent) else { continue };
            let expiry = seen_at + TYPING_SHOWN_MS;
            if at == row.at && expiry > self.now_ms {
                shown = true;
                next = Some(next.map_or(expiry, |n| n.min(expiry)));
            }
        }
        (shown, next)
    }

    /// Takes `channels.whoIsTyping`'s answer for `channel_id`, noting when each typist's newest
    /// keystroke reached this computer. One already past fresh when it arrives never shows, so a
    /// draft abandoned long ago doesn't come back as typing (Typing.tsx, `noteTyping`).
    pub(crate) fn apply_typing(&mut self, channel_id: &str, answer: Answer) {
        // A refused answer shows nobody typing.
        let rows: Vec<TypingRow> = answer.and_then(|v| serde_json::from_value(v).map_err(|e| e.to_string())).unwrap_or_default();
        let typing = match &mut self.typing {
            Some(typing) if typing.channel_id == channel_id => typing,
            _ => self.typing.insert(Typing {
                channel_id: channel_id.to_owned(),
                rows: Vec::new(),
                seen: HashMap::new(),
                _watch: None,
            }),
        };
        let now = wall_ms();
        self.now_ms = now;
        for row in &rows {
            let id = &row.member.member_id;
            if typing.seen.get(id).is_some_and(|&(at, _)| at == row.at) {
                continue;
            }
            let seen_at = if now - row.at > TYPING_FRESH_MS { f64::NEG_INFINITY } else { now };
            typing.seen.insert(id.clone(), (row.at, seen_at));
        }
        typing.rows = rows;
    }

    /// Takes `runs.live`'s answer.
    pub(crate) fn apply_live(&mut self, answer: Answer) {
        if let Ok(live) = answer.and_then(|v| serde_json::from_value(v).map_err(|e| e.to_string())) {
            self.live = live;
        }
    }
}

fn team_args(team: &str) -> Map<String, Value> {
    let mut args = Map::new();
    args.insert("teamId".into(), Value::String(team.to_owned()));
    args
}

/// Runs at the start of every frame: follows the team's live runs and who is writing in the open
/// conversation with an agent, and wakes when a typist stops showing.
pub fn poll(s: &mut Shell, _t: f64, tx: &mut Tx) -> bool {
    let team = s.team_id().map(str::to_owned);
    if s.agents.team != team {
        s.agents = Agents { team: team.clone(), ..Agents::default() };
        if let (Some(room), Some(team)) = (&s.room, &team) {
            let mine = team.clone();
            s.agents.live_watch = Some(room.watch("runs.live", team_args(team), move |s, _, answer| {
                if s.agents.team.as_deref() == Some(mine.as_str()) {
                    s.agents.apply_live(answer);
                }
            }));
        }
    }
    let open = s.chat.open_agent().and(s.chat.open_id()).map(str::to_owned);
    if open.as_deref() != s.agents.typing.as_ref().map(|t| t.channel_id.as_str()) {
        s.agents.typing = None;
        s.agents.problem = None;
        if let (Some(room), Some(team), Some(channel)) = (&s.room, &team, &open) {
            let mut args = team_args(team);
            args.insert("channelId".into(), Value::String(channel.clone()));
            let mine = channel.clone();
            let watch = room.watch("channels.whoIsTyping", args, move |s, _, answer| {
                if s.agents.typing.as_ref().is_some_and(|t| t.channel_id == mine) {
                    s.agents.apply_typing(&mine, answer);
                }
            });
            s.agents.typing = Some(Typing { channel_id: channel.clone(), rows: Vec::new(), seen: HashMap::new(), _watch: Some(watch) });
        }
    }
    computer::follow(s);
    let Some(agent) = s.chat.open_agent().map(|(id, _)| id.to_owned()) else { return false };
    let (before, _) = s.agents.typing(&agent);
    s.agents.now_ms = wall_ms();
    let (shown, next) = s.agents.typing(&agent);
    if let Some(next) = next {
        tx.wake_after_key(TYPING_WAKE, Duration::from_secs_f64(((next - s.agents.now_ms) / 1000.0).max(0.0)));
    }
    before != shown
}

/// Stops the run the open conversation's agent is driving (`runs.stop`).
fn stop(s: &mut Shell) {
    let Some((agent, _)) = s.chat.open_agent() else { return };
    let Some(run) = s.agents.run_of(agent).map(|r| r.run_id.clone()) else { return };
    if s.agents.stopping {
        return;
    }
    let (Some(room), Some(team)) = (&s.room, s.team_id()) else { return };
    let mut args = team_args(team);
    args.insert("runId".into(), Value::String(run));
    s.agents.stopping = true;
    s.agents.problem = None;
    room.call("runs.stop", args, |s, _, answer| {
        s.agents.stopping = false;
        s.agents.problem = answer.err();
    });
}

/// The rank Stop and the sidebar order an agent by.
fn urgency(state: &str) -> usize {
    ROSTER_ORDER.iter().position(|s| *s == state).unwrap_or(ROSTER_ORDER.len())
}

/// Adds a direct message with Codex to the sample conversations and opens it, with what the room
/// says Codex is doing, for headless renders and tests.
pub fn show_sample(s: &mut Shell) {
    crate::people::show_sample(s);
    let mut channels = crate::sample::channels();
    if let Some(list) = channels.as_array_mut() {
        list.push(sample_channel());
    }
    s.chat.apply_channels(Ok(channels));
    crate::chat::message(s, "mcodex0001");
    s.chat.apply_messages("ch-codex", Ok(sample_messages()));
    s.agents.team = s.team_id().map(str::to_owned);
    s.agents.apply_live(Ok(sample_live()));
}

/// The sample conversation with Codex while Codex works on what it was sent and writes back.
pub fn show_sample_typing(s: &mut Shell) {
    show_sample(s);
    let mut roster = crate::sample::roster();
    roster[0]["state"] = "working".into();
    roster[0]["line"] = "Deploying the website".into();
    let now = wall_ms();
    let sample = (crate::sample::members(), crate::sample::presence(now), crate::sample::calls());
    s.people.apply(sample.0, sample.1, roster, sample.2);
    crate::chat::write_sample(s, "Ship it after lunch");
    s.agents.apply_typing("ch-codex", Ok(serde_json::json!([{ "member": { "memberId": "mcodex0001", "name": "Codex", "kind": "agent" }, "at": wall_ms() }])));
}

fn sample_channel() -> Value {
    serde_json::json!({
        "channelId": "ch-codex", "kind": "direct", "name": "Codex",
        "members": [
            { "memberId": crate::sample::JULIO, "name": "Julio", "kind": "person" },
            { "memberId": "mcodex0001", "name": "Codex", "kind": "agent" },
        ],
        "unread": 0, "mentions": 0, "notify": "all", "readSeq": 3, "lastSeq": 3,
    })
}

fn sample_messages() -> Value {
    let julio = serde_json::json!({ "memberId": crate::sample::JULIO, "name": "Julio", "kind": "person" });
    let codex = serde_json::json!({ "memberId": "mcodex0001", "name": "Codex", "kind": "agent" });
    let now = wall_ms();
    let message = |id: &str, seq: u32, author: &Value, ago_min: f64, body: &str| {
        serde_json::json!({
            "messageId": id, "seq": seq, "author": author, "body": body, "replyCount": 0,
            "reactions": [], "postedAt": now - ago_min * 60_000.0,
        })
    };
    serde_json::json!([
        message("cx-1", 1, &julio, 6.0, "Can you take this one? Ship it after the test run."),
        message("cx-2", 2, &codex, 3.0, "Tests pass: 214 of 214. The build is ready to deploy."),
        message("cx-3", 3, &julio, 1.0, "Go ahead and deploy."),
    ])
}

fn sample_live() -> Value {
    serde_json::json!([{
        "runId": "r-deploy", "label": "Codex (Julio)", "harness": "codex", "state": "working",
        "title": "Deploying the website",
        "driver": { "memberId": "mcodex0001", "name": "Codex", "kind": "agent" },
        "accountable": { "memberId": crate::sample::JULIO, "name": "Julio", "kind": "person" },
        "task": { "taskId": "t-deploy", "title": "Ship the level loader" },
        "machine": { "machineId": "m-linux", "name": "build-linux" }, "via": "terminal",
        "startedAt": wall_ms() - 7.0 * 60_000.0,
    }])
}
