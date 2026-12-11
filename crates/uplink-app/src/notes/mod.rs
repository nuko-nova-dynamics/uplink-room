//! What the notetaker leaves after a call (crates/uplink-notetaker): the call's start and end as
//! quiet lines in its conversation, its notes, the tasks it proposes with Accept and Dismiss, and
//! its transcript in the side panel. Proposals that wait on you are in the Inbox too. Nothing
//! becomes a task until someone accepts it. Live from `calls.list` and `calls.transcript`.

pub mod sample;
#[cfg(test)]
mod tests;
mod view;

use serde::Deserialize;
use serde_json::{Map, Value};

use crate::room::{Answer, Watch};
use crate::shell::Shell;
use crate::work::{self, Scope};

pub use view::{Event, Timeline, from_calls, notes_body, timeline, transcript_panel};

/// The calls a conversation reads for its timeline (views/ChannelView.tsx, `api.calls.list`).
const CALLS: u64 = 30;

/// How many answered proposals are remembered until the room shows them answered.
const ANSWERED_KEPT: usize = 16;

#[derive(Default)]
pub struct Notes {
    team: Option<String>,
    /// The conversation whose calls are watched, and its calls, newest first.
    channel: Option<String>,
    calls: Option<Vec<Call>>,
    calls_watch: Option<Watch>,
    transcript: Option<OpenTranscript>,
    /// Proposals whose answer is on its way to the room: their buttons wait for it.
    answering: Vec<String>,
    /// Proposals the room took your answer to, until its watch says they're answered: their
    /// buttons keep waiting, and the answered row that replaces them moves in.
    answered: Vec<String>,
    /// The proposal whose Accept asks which project, with the team's projects to pick from.
    choosing: Option<(String, Vec<(String, String)>)>,
    /// What the room last refused, said under the proposal it was about.
    problem: Option<(String, String)>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Call {
    call_id: String,
    started_by: Person,
    started_at: f64,
    ended_at: Option<f64>,
    /// Everyone who was in it, in the order they joined.
    #[serde(default)]
    everyone: Vec<Person>,
    notes_message_id: Option<String>,
    #[serde(default)]
    has_transcript: bool,
    #[serde(default)]
    proposals: Vec<Proposal>,
}

/// A task the notetaker proposed from a call. In the Inbox it also says where the call was.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Proposal {
    proposal_id: String,
    title: String,
    description: Option<String>,
    owner: Option<Person>,
    /// "pending", "accepted" or "dismissed".
    status: String,
    task_id: Option<String>,
    answered_by: Option<Person>,
    call_id: Option<String>,
    channel_id: Option<String>,
    /// "#general" or "this direct message".
    #[serde(rename = "where")]
    place: Option<String>,
    /// Where accepting puts the task; absent, accepting asks.
    channel_project_id: Option<String>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Person {
    member_id: String,
    name: String,
}

struct OpenTranscript {
    call_id: String,
    transcript: Option<Result<Transcript, String>>,
    _watch: Option<Watch>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Transcript {
    lines: Vec<Line>,
    #[serde(default)]
    deleted: bool,
    kept_until: Option<f64>,
}

#[derive(Deserialize)]
struct Line {
    speaker: Person,
    text: String,
    at: f64,
}

impl Notes {
    /// Leaves the last team's calls and transcript behind.
    pub fn show_team(&mut self, team: Option<String>) {
        *self = Notes { team, ..Notes::default() };
    }

    /// Whether the side panel shows a transcript.
    pub fn transcript_open(&self) -> bool {
        self.transcript.is_some()
    }

    pub fn close_transcript(&mut self) {
        self.transcript = None;
    }

    /// Takes the conversation's calls. Says whether one of your answers landed with them, so
    /// that change moves like the press that caused it rather than cutting in.
    fn apply_calls(&mut self, channel_id: &str, answer: Answer) -> bool {
        if self.channel.as_deref() != Some(channel_id) {
            return false;
        }
        let Ok(calls) = parse::<Vec<Call>>(answer) else { return false };
        let settled: Vec<&str> = calls
            .iter()
            .flat_map(|call| &call.proposals)
            .filter(|p| p.status != "pending")
            .map(|p| p.proposal_id.as_str())
            .collect();
        let before = self.answered.len();
        self.answered.retain(|id| !settled.contains(&id.as_str()));
        let yours = self.answered.len() < before;
        self.calls = Some(calls);
        yours
    }

    /// Whether a proposal's answer is on its way, or taken and not yet shown.
    fn waiting(&self, proposal_id: &str) -> bool {
        self.answering.iter().chain(&self.answered).any(|id| id == proposal_id)
    }

    fn call(&self, call_id: &str) -> Option<&Call> {
        self.calls.iter().flatten().find(|c| c.call_id == call_id)
    }
}

fn parse<T: for<'de> Deserialize<'de>>(answer: Answer) -> Result<T, String> {
    answer.and_then(|value| serde_json::from_value(value).map_err(|e| e.to_string()))
}

fn args(team: &str, pairs: &[(&str, Value)]) -> Map<String, Value> {
    let mut args = Map::new();
    args.insert("teamId".into(), Value::String(team.into()));
    for (name, value) in pairs {
        args.insert((*name).into(), value.clone());
    }
    args
}

/// Watches the calls of the conversation the main view opened, for its timeline.
pub fn watch_channel(s: &mut Shell, channel_id: &str) {
    if s.notes.channel.as_deref() == Some(channel_id) {
        return;
    }
    let notes = &mut s.notes;
    notes.channel = Some(channel_id.to_owned());
    notes.calls = None;
    notes.calls_watch = None;
    notes.transcript = None;
    notes.choosing = None;
    let (Some(room), Some(team)) = (&s.room, &notes.team) else { return };
    let pairs = [("channelId", Value::from(channel_id)), ("limit", Value::from(CALLS))];
    let id = channel_id.to_owned();
    notes.calls_watch = Some(room.watch("calls.list", args(team, &pairs), move |s, tx, answer| {
        if s.notes.apply_calls(&id, answer) {
            tx.animated();
        }
    }));
}

/// Opens a call's transcript in the side panel, in place of a thread, a run or the members.
fn open_transcript(s: &mut Shell, call_id: &str) {
    s.chat.close_thread();
    crate::runs::close_run(s);
    s.members_open = false;
    let mut open = OpenTranscript { call_id: call_id.to_owned(), transcript: None, _watch: None };
    if let (Some(room), Some(team)) = (&s.room, &s.notes.team) {
        let id = call_id.to_owned();
        open._watch = Some(room.watch("calls.transcript", args(team, &[("callId", Value::from(call_id))]), move |s, _, answer| {
            if let Some(open) = s.notes.transcript.as_mut().filter(|open| open.call_id == id) {
                open.transcript = Some(parse(answer));
            }
        }));
    }
    s.notes.transcript = Some(open);
}

/// Whether the side panel shows a transcript: only beside its conversation.
pub fn panel_open(s: &Shell) -> bool {
    s.place == crate::shell::Place::Conversation && s.notes.transcript_open()
}

/// Accepts a proposal. `project` is the one picked when its conversation has none: `Some(None)`
/// for no project. Without it the room puts the task in the conversation's project.
fn accept(s: &mut Shell, proposal_id: &str, project: Option<Option<String>>) {
    let mut pairs = vec![("proposalId", Value::from(proposal_id))];
    if let Some(project) = project {
        pairs.push(("projectId", project.map_or(Value::Null, Value::String)));
    }
    answer(s, "calls.acceptProposal", proposal_id, &pairs);
}

fn dismiss(s: &mut Shell, proposal_id: &str) {
    answer(s, "calls.dismissProposal", proposal_id, &[("proposalId", Value::from(proposal_id))]);
}

/// Sends an answer to a proposal. The live call and Inbox watches show it once the room has it.
fn answer(s: &mut Shell, function: &'static str, proposal_id: &str, pairs: &[(&str, Value)]) {
    let notes = &mut s.notes;
    notes.choosing = None;
    if notes.problem.as_ref().is_some_and(|(id, _)| id == proposal_id) {
        notes.problem = None;
    }
    let (Some(room), Some(team)) = (&s.room, &notes.team) else { return };
    if notes.waiting(proposal_id) {
        return;
    }
    notes.answering.push(proposal_id.to_owned());
    let id = proposal_id.to_owned();
    room.call(function, args(team, pairs), move |s, tx, answer| {
        // From your press: a refusal grows in under the row rather than cutting in.
        tx.animated();
        let notes = &mut s.notes;
        notes.answering.retain(|answering| *answering != id);
        match answer {
            Ok(_) => {
                notes.answered.push(id);
                // Each only bridges a moment; one the watch never settles (an Inbox row that
                // simply leaves) shouldn't stay forever.
                if notes.answered.len() > ANSWERED_KEPT {
                    notes.answered.remove(0);
                }
            }
            Err(problem) => notes.problem = Some((id, problem)),
        }
    });
}

/// Accept, for a proposal whose task goes to `project`; with none, it asks which project first.
fn press_accept(s: &mut Shell, proposal_id: &str, project: Option<&str>) {
    if project.is_some() {
        accept(s, proposal_id, None);
        return;
    }
    let open = s.notes.choosing.as_ref().is_some_and(|(id, _)| id == proposal_id);
    s.notes.choosing = (!open).then(|| (proposal_id.to_owned(), s.work.projects()));
}

/// Opens an accepted proposal's task beside its board.
fn open_task(s: &mut Shell, task_id: &str, project: Option<&str>) {
    work::show_board(s, project.map_or(Scope::Unfiled, |p| Scope::Project(p.to_owned())));
    work::open_task(s, task_id);
}
