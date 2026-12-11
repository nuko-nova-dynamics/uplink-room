//! Runs and their shared terminals. A run opens in the side panel from its line in a conversation:
//! where it stands, its approval to answer, Stop, and Open terminal. The terminal opens in the
//! main view: one screen everyone in the team watches, one person in control of its keyboard at a
//! time (the wheel), and an access level that says what teammates may do there: View, Suggest, Ask
//! for control or Take control. Its side panel holds requests for control, suggested commands and
//! who typed what.

mod panel;
mod screen;
mod terminal;
#[cfg(test)]
mod tests;

use std::collections::VecDeque;
use std::time::Duration;

use rune::{KeyEvent, TextEdit};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::room::{Answer, Watch};
use crate::shell::{Place, Shell};
use screen::Screen;

pub use terminal::{head, view};
pub(crate) use terminal::{Level, Surface, access_control, access_line, cap, field, title, watching, with_icon};
pub(crate) use panel::{FAILED, primary};
pub(crate) use screen::BACKGROUND;

/// How often a watching screen tells the room it's still open (views/TerminalView.tsx,
/// `WATCH_EVERY_MS`).
const WATCH_EVERY: Duration = Duration::from_secs(15);
/// How long the driver's screen waits for the window to stop changing size before it sends the
/// new size (views/TerminalView.tsx, `RESIZE_DEBOUNCE_MS`).
const RESIZE_DEBOUNCE: Duration = Duration::from_millis(200);
/// Who typed what: the newest entries, as the Electron log read them (views/TerminalView.tsx,
/// `initialNumItems`).
const TYPED_PAGE: u64 = 60;
/// Keystrokes from one person this close together read as one line (lib/work.ts, `groupInput`).
const TYPED_GAP_MS: f64 = 4000.0;

#[derive(Default)]
pub struct Runs {
    /// The run in the side panel.
    run: Option<OpenRun>,
    /// The terminal in the main view.
    terminal: Option<OpenTerminal>,
    /// The team's machines (`machines.list`), for which are offline and whose they are.
    machines: Option<Vec<Machine>>,
    /// The team's members (`teams.members`), whom the wheel can be handed to.
    members: Vec<Member>,
    /// The team the machines and members are watched for, and those watches.
    watching: Option<(String, Vec<Watch>)>,
    /// A field that's been taken away still gets the edit on its way to it.
    dropped: TextEdit,
}

struct OpenRun {
    run_id: String,
    run: Option<Run>,
    problem: Option<String>,
    /// An answer or a stop on its way to the room: its buttons wait for it.
    answering: bool,
    stopping: bool,
    _watch: Option<Watch>,
}

struct OpenTerminal {
    terminal_id: String,
    /// Where Back goes.
    from: Place,
    terminal: Option<Terminal>,
    screen: Screen,
    /// The last output chunk drawn; the output watch asks for what comes after it.
    after_seq: f64,
    suggestions: Vec<Suggestion>,
    requests: Vec<WheelRequest>,
    /// Who typed what, newest first.
    typed: Vec<Typed>,
    /// Keystrokes on their way to the terminal, sent one request at a time so they arrive in order.
    queue: VecDeque<String>,
    sending: bool,
    /// The side panel, as you last set it; until then it opens on its own while something waits.
    side: Option<bool>,
    hand_off: bool,
    /// You asked for control and nobody has answered yet.
    asked: bool,
    suggest: TextEdit,
    /// A suggestion being edited before it's sent, and its command so far.
    editing: Option<(String, TextEdit)>,
    /// A mono cell's width and height, measured from the drawn grid.
    cell: Option<[f32; 2]>,
    /// The screen's room for the grid.
    area: Option<[f32; 2]>,
    /// The size last sent to the room, and the number of the latest change waiting to be sent.
    sent_size: Option<(u16, u16)>,
    resizes: u64,
    problem: Option<String>,
    _watches: Vec<Watch>,
    _output: Option<Watch>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Run {
    run_id: String,
    task_id: Option<String>,
    harness: String,
    title: Option<String>,
    repo: Option<String>,
    state: String,
    stop_confirmation: Option<String>,
    stop_failure: Option<String>,
    fail_reason: Option<String>,
    prompt: Option<Prompt>,
    driver: Option<Member>,
    machine: Option<MachineRef>,
    terminal_id: Option<String>,
    space_id: Option<String>,
    thread_ref: Option<Value>,
    #[serde(default)]
    joined: bool,
    approval_attempt: Option<Attempt>,
    last_answer: Option<LastAnswer>,
    started_at: f64,
    state_changed_at: f64,
    ended_at: Option<f64>,
    a2a: Option<Sent>,
    given: Option<Sent>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Prompt {
    kind: Option<String>,
    text: String,
    action: Option<String>,
    prompt_id: Option<String>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Attempt {
    prompt_id: String,
    status: String,
}

#[derive(Clone, Deserialize)]
struct LastAnswer {
    answer: String,
    by: Member,
}

#[derive(Clone, Deserialize)]
struct Sent {
    agent: Named,
}

#[derive(Clone, Deserialize)]
struct Named {
    name: String,
}

#[derive(Clone, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Member {
    member_id: String,
    name: String,
    #[serde(default)]
    kind: String,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MachineRef {
    machine_id: String,
    name: String,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Terminal {
    title: Option<String>,
    tool: String,
    status: String,
    fail_reason: Option<String>,
    access: Access,
    lowered_from: Option<Access>,
    machine: Option<TerminalMachine>,
    started_by: Starter,
    driver: Option<Member>,
    #[serde(default)]
    watching: Vec<Member>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TerminalMachine {
    machine_id: String,
    name: String,
    most_open_access: Option<Access>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Starter {
    member_id: String,
    /// The person who added the agent that started it.
    added_by: Option<Id>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Id {
    member_id: String,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Machine {
    machine_id: String,
    belongs_to: BelongsTo,
    online: bool,
    most_open_access: Access,
    cloud: Option<Cloud>,
}

#[derive(Clone, Deserialize)]
struct BelongsTo {
    kind: String,
    member: Option<Member>,
}

#[derive(Clone, Deserialize)]
struct Cloud {
    state: String,
}

impl Machine {
    /// Its bridge isn't connected. A cloud machine that's asleep isn't offline: it wakes for work.
    fn offline(&self) -> bool {
        !self.online && self.cloud.as_ref().is_none_or(|cloud| cloud.state == "running")
    }

    /// The person who drives every terminal on it: theirs, set below Ask for control (ADR 0025).
    fn person_driving(&self) -> Option<&Member> {
        match &self.belongs_to.member {
            Some(member) if self.belongs_to.kind == "person" && self.most_open_access < Access::Drive => Some(member),
            _ => None,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Output {
    chunks: Vec<Chunk>,
}

#[derive(Deserialize)]
struct Chunk {
    seq: f64,
    data: String,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Suggestion {
    suggestion_id: String,
    command: String,
    from: Member,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WheelRequest {
    request_id: String,
    from: Member,
}

#[derive(Deserialize)]
struct Page {
    page: Vec<Typed>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Typed {
    data: String,
    at: f64,
    by: Member,
    suggested_by: Option<Member>,
    kind: Option<String>,
}

/// What teammates may do in a terminal (GLOSSARY.md, "Access"), least open first.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, PartialOrd)]
#[serde(rename_all = "lowercase")]
pub enum Access {
    Watch,
    Suggest,
    Drive,
    Open,
}

impl Access {
    pub(crate) const ALL: [Access; 4] = [Access::Watch, Access::Suggest, Access::Drive, Access::Open];

    /// lib/format.ts, `ACCESS_META`.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Access::Watch => "View",
            Access::Suggest => "Suggest",
            Access::Drive => "Ask for control",
            Access::Open => "Take control",
        }
    }

    pub(crate) fn word(self) -> &'static str {
        match self {
            Access::Watch => "watch",
            Access::Suggest => "suggest",
            Access::Drive => "drive",
            Access::Open => "open",
        }
    }
}

impl Runs {
    fn machine(&self, id: &str) -> Option<&Machine> {
        self.machines.as_ref()?.iter().find(|machine| machine.machine_id == id)
    }

    fn machine_offline(&self, id: Option<&str>) -> bool {
        id.and_then(|id| self.machine(id)).is_some_and(Machine::offline)
    }

}

/// The side panel: the open terminal's suggestions while it's in the main view, else the open run.
pub fn panel(s: &Shell) -> Option<rune::El> {
    if s.place == Place::Terminal { terminal::side(s) } else { panel::panel(s) }
}

/// Who you are in the team on screen.
fn me(s: &Shell) -> Option<String> {
    s.teams.get(s.team).and_then(|team| team.me.clone())
}

fn args(s: &Shell, pairs: &[(&str, Value)]) -> Option<Map<String, Value>> {
    let mut args = Map::new();
    args.insert("teamId".into(), Value::String(s.team_id()?.to_owned()));
    for (name, value) in pairs {
        args.insert((*name).into(), value.clone());
    }
    Some(args)
}

fn parse<T: DeserializeOwned>(answer: Answer) -> Result<T, String> {
    answer.and_then(|value| serde_json::from_value(value).map_err(|e| e.to_string()))
}

/// Watches the team's machines and members, once per team.
fn watch_team(s: &mut Shell) {
    let (Some(room), Some(team)) = (s.room.clone(), s.team_id().map(str::to_owned)) else { return };
    if s.runs.watching.as_ref().is_some_and(|(watched, _)| *watched == team) {
        return;
    }
    let Some(team_args) = args(s, &[]) else { return };
    let mine = team.clone();
    let machines = room.watch("machines.list", team_args.clone(), move |s, _, answer| {
        if s.team_id() == Some(mine.as_str()) {
            s.runs.machines = parse(answer).ok();
        }
    });
    let mine = team.clone();
    let members = room.watch("teams.members", team_args, move |s, _, answer| {
        if s.team_id() == Some(mine.as_str())
            && let Ok(members) = parse(answer)
        {
            s.runs.members = members;
        }
    });
    s.runs.watching = Some((team, vec![machines, members]));
}

/// Leaves the team's runs and terminal behind, for another team.
pub fn leave_team(s: &mut Shell) {
    s.runs = Runs::default();
    if s.place == Place::Terminal {
        s.place = Place::Inbox;
    }
}

/// Opens a run in the side panel, in place of a thread or the members.
pub fn open_run(s: &mut Shell, run_id: &str) {
    s.chat.close_thread();
    s.members_open = false;
    watch_team(s);
    let watch = s.room.clone().zip(args(s, &[("runId", run_id.into())])).map(|(room, args)| {
        let id = run_id.to_owned();
        room.watch("runs.get", args, move |s, _, answer| {
            if let Some(open) = s.runs.run.as_mut().filter(|open| open.run_id == id) {
                open.apply(answer);
            }
        })
    });
    s.runs.run = Some(OpenRun {
        run_id: run_id.into(),
        run: None,
        problem: None,
        answering: false,
        stopping: false,
        _watch: watch,
    });
}

pub fn close_run(s: &mut Shell) {
    s.runs.run = None;
}

impl OpenRun {
    fn apply(&mut self, answer: Answer) {
        match parse::<Option<Run>>(answer) {
            Ok(Some(run)) => {
                self.run = Some(run);
                self.problem = None;
            }
            Ok(None) => self.problem = Some("This run isn't in the room anymore.".into()),
            Err(problem) => self.problem = Some(problem),
        }
    }
}

/// Allows or denies what the open run waits on (`inbox.answer`).
fn answer(s: &mut Shell, allow: bool) {
    let Some(open) = &s.runs.run else { return };
    let Some(run) = &open.run else { return };
    let prompt = run.prompt.as_ref().and_then(|p| p.prompt_id.clone()).unwrap_or_default();
    let pairs = [
        ("runId", Value::from(run.run_id.as_str())),
        ("answer", Value::from(if allow { "allow" } else { "deny" })),
        ("promptId", Value::from(prompt)),
    ];
    let (Some(room), Some(args)) = (s.room.clone(), args(s, &pairs)) else { return };
    let id = run.run_id.clone();
    if let Some(open) = &mut s.runs.run {
        open.answering = true;
    }
    room.call("inbox.answer", args, move |s, _, answer| {
        if let Some(open) = s.runs.run.as_mut().filter(|open| open.run_id == id) {
            open.answering = false;
            open.problem = answer.err();
        }
    });
}

/// Asks the run's machine to stop it, or marks it stopped while the machine is offline
/// (`runs.stop`).
fn stop(s: &mut Shell) {
    let Some(id) = s.runs.run.as_ref().map(|open| open.run_id.clone()) else { return };
    let (Some(room), Some(args)) = (s.room.clone(), args(s, &[("runId", id.as_str().into())])) else { return };
    if let Some(open) = &mut s.runs.run {
        open.stopping = true;
    }
    room.call("runs.stop", args, move |s, _, answer| {
        if let Some(open) = s.runs.run.as_mut().filter(|open| open.run_id == id) {
            open.stopping = false;
            open.problem = answer.err();
        }
    });
}

/// Opens a terminal in the main view. Back returns to what was there.
pub fn open_terminal(s: &mut Shell, terminal_id: &str) {
    s.runs.run = None;
    watch_team(s);
    let from = if s.place == Place::Terminal {
        s.runs.terminal.as_ref().map_or(Place::Inbox, |open| open.from)
    } else {
        s.place
    };
    s.place = Place::Terminal;
    let mut watches = Vec::new();
    if let (Some(room), Some(base)) = (s.room.clone(), args(s, &[("terminalId", terminal_id.into())])) {
        let watch = |function: &'static str, args: Map<String, Value>, apply: fn(&mut OpenTerminal, Answer)| {
            let id = terminal_id.to_owned();
            room.watch(function, args, move |s, _, answer| {
                if let Some(open) = s.runs.terminal.as_mut().filter(|open| open.terminal_id == id) {
                    apply(open, answer);
                }
            })
        };
        watches.push(watch("terminals.get", base.clone(), |open, answer| open.apply_terminal(answer)));
        watches.push(watch("terminals.suggestions", base.clone(), |open, answer| {
            if let Ok(suggestions) = parse(answer) {
                open.suggestions = suggestions;
            }
        }));
        watches.push(watch("terminals.wheelRequests", base.clone(), |open, answer| {
            if let Ok(requests) = parse(answer) {
                open.requests = requests;
            }
        }));
        let mut log = base;
        log.insert(
            "paginationOpts".into(),
            serde_json::json!({ "numItems": TYPED_PAGE, "cursor": null }),
        );
        watches.push(watch("terminals.inputLog", log, |open, answer| {
            if let Ok(page) = parse::<Page>(answer) {
                open.typed = page.page;
            }
        }));
    }
    s.runs.terminal = Some(OpenTerminal {
        terminal_id: terminal_id.into(),
        from,
        terminal: None,
        screen: Screen::default(),
        after_seq: 0.0,
        suggestions: Vec::new(),
        requests: Vec::new(),
        typed: Vec::new(),
        queue: VecDeque::new(),
        sending: false,
        side: None,
        hand_off: false,
        asked: false,
        suggest: TextEdit::default(),
        editing: None,
        cell: None,
        area: None,
        sent_size: None,
        resizes: 0,
        problem: None,
        _watches: watches,
        _output: None,
    });
    watch_output(s);
    beat(s, terminal_id.to_owned());
}

/// Back to where the terminal was opened from.
fn close_terminal(s: &mut Shell) {
    if let Some(open) = s.runs.terminal.take() {
        s.place = open.from;
    }
}

/// Watches the terminal's output after the last chunk drawn. Each answer that draws more starts
/// the watch again from there.
fn watch_output(s: &mut Shell) {
    let Some(open) = &s.runs.terminal else { return };
    let id = open.terminal_id.clone();
    let pairs = [("terminalId", Value::from(id.as_str())), ("afterSeq", Value::from(open.after_seq))];
    let (Some(room), Some(args)) = (s.room.clone(), args(s, &pairs)) else { return };
    let watch = room.watch("terminals.output", args, move |s, _, answer| {
        let Some(open) = s.runs.terminal.as_mut().filter(|open| open.terminal_id == id) else { return };
        if open.apply_output(answer) {
            watch_output(s);
        }
    });
    if let Some(open) = &mut s.runs.terminal {
        open._output = Some(watch);
    }
}

/// Tells the room this screen is still watching, and again every so often while it's open.
fn beat(s: &mut Shell, id: String) {
    if s.runs.terminal.as_ref().is_none_or(|open| open.terminal_id != id) {
        return;
    }
    let (Some(room), Some(args)) = (s.room.clone(), args(s, &[("terminalId", id.as_str().into())])) else { return };
    // A missed beat needs no message: the next one comes soon.
    room.call("terminals.watch", args, |_, _, _| {});
    room.after(WATCH_EVERY, move |s, _| beat(s, id));
}

impl OpenTerminal {
    fn apply_terminal(&mut self, answer: Answer) {
        match parse::<Option<Terminal>>(answer) {
            Ok(Some(terminal)) => {
                // A new driver answers any ask for control.
                if self.terminal.as_ref().map(|t| t.driver.clone()) != Some(terminal.driver.clone()) {
                    self.asked = false;
                }
                self.terminal = Some(terminal);
            }
            Ok(None) => self.problem = Some("This terminal isn't in the room anymore.".into()),
            Err(problem) => self.problem = Some(problem),
        }
    }

    /// Draws the chunks it hasn't drawn; true when it drew any.
    fn apply_output(&mut self, answer: Answer) -> bool {
        let Ok(output) = parse::<Output>(answer) else { return false };
        let before = self.after_seq;
        for chunk in output.chunks {
            if chunk.seq > self.after_seq {
                self.screen.feed(&chunk.data);
                self.after_seq = chunk.seq;
            }
        }
        self.after_seq > before
    }
}

/// What you can do in the open terminal, worked out once for its view.
struct Seat<'a> {
    terminal: &'a Terminal,
    machine: Option<&'a Machine>,
    me: Option<String>,
    live: bool,
    driving: bool,
    offline: bool,
}

impl<'a> Seat<'a> {
    fn of(s: &'a Shell) -> Option<Seat<'a>> {
        let terminal = s.runs.terminal.as_ref()?.terminal.as_ref()?;
        let me = me(s);
        let machine = terminal.machine.as_ref().and_then(|m| s.runs.machine(&m.machine_id));
        Some(Seat {
            terminal,
            machine,
            live: terminal.status == "live" || terminal.status == "starting",
            driving: me.is_some() && terminal.driver.as_ref().map(|d| &d.member_id) == me.as_ref(),
            offline: machine.is_some_and(Machine::offline),
            me,
        })
    }

    fn keyboard_on(&self) -> bool {
        self.driving && self.live && !self.offline
    }

    fn is(&self, member: &str) -> bool {
        self.me.as_deref() == Some(member)
    }

    fn starter(&self) -> bool {
        self.is(&self.terminal.started_by.member_id)
    }

    /// Whoever the machine belongs to can lower its terminals' access.
    fn owns_machine(&self) -> bool {
        self.machine
            .and_then(|m| m.belongs_to.member.as_ref())
            .is_some_and(|member| self.is(&member.member_id))
    }

    /// Whether `member` may take back, or be handed, the wheel below Ask for control: whoever
    /// started it, or on a machine its person drives, that person or their agent that started it
    /// (lib/machinePick.ts, `mayDriveBelowDrive`).
    fn may_drive_below_drive(&self, member: &str) -> bool {
        let started = &self.terminal.started_by;
        match self.machine.and_then(Machine::person_driving) {
            None => member == started.member_id,
            Some(person) => {
                member == person.member_id
                    || (member == started.member_id
                        && started.added_by.as_ref().is_some_and(|by| by.member_id == person.member_id))
            }
        }
    }

    /// Whether you can take the wheel without asking.
    fn can_take(&self) -> bool {
        let access = self.terminal.access;
        let me = self.me.as_deref().unwrap_or_default();
        access == Access::Open || (access != Access::Drive && self.may_drive_below_drive(me))
    }

    /// Who you can hand the wheel to.
    fn heirs(&self, members: &'a [Member]) -> Vec<&'a Member> {
        members
            .iter()
            .filter(|m| !self.is(&m.member_id))
            .filter(|m| self.terminal.access >= Access::Drive || self.may_drive_below_drive(&m.member_id))
            .collect()
    }
}

/// Sends a call about the open terminal; a refusal shows under its header.
fn act(s: &mut Shell, function: &'static str, pairs: &[(&str, Value)]) {
    let Some(id) = s.runs.terminal.as_ref().map(|open| open.terminal_id.clone()) else { return };
    let mut pairs = pairs.to_vec();
    if !pairs.iter().any(|(name, _)| *name == "suggestionId" || *name == "requestId") {
        pairs.push(("terminalId", id.as_str().into()));
    }
    let (Some(room), Some(args)) = (s.room.clone(), args(s, &pairs)) else { return };
    room.call(function, args, move |s, _, answer| {
        if let Some(open) = s.runs.terminal.as_mut().filter(|open| open.terminal_id == id) {
            open.problem = answer.err();
        }
    });
}

fn set_access(s: &mut Shell, access: Access) {
    act(s, "terminals.setAccess", &[("access", access.word().into())]);
}

fn take_wheel(s: &mut Shell) {
    act(s, "terminals.takeWheel", &[]);
}

fn ask_for_wheel(s: &mut Shell) {
    if let Some(open) = &mut s.runs.terminal {
        open.asked = true;
    }
    act(s, "terminals.requestWheel", &[]);
}

fn pass_wheel(s: &mut Shell, to: &str) {
    if let Some(open) = &mut s.runs.terminal {
        open.hand_off = false;
    }
    act(s, "terminals.passWheel", &[("to", to.into())]);
}

fn answer_request(s: &mut Shell, request_id: &str, grant: bool) {
    act(s, "terminals.answerWheelRequest", &[("requestId", request_id.into()), ("grant", grant.into())]);
}

fn suggest(s: &mut Shell) {
    let Some(open) = &mut s.runs.terminal else { return };
    let command = open.suggest.text.trim().to_owned();
    if command.is_empty() {
        return;
    }
    open.suggest = TextEdit::default();
    act(s, "terminals.suggest", &[("command", command.into())]);
}

/// Sends a suggestion to the terminal as it was suggested, or as you edited it.
fn send_suggestion(s: &mut Shell, suggestion_id: &str) {
    let Some(open) = &mut s.runs.terminal else { return };
    let edited = match open.editing.take() {
        Some((id, edit)) if id == suggestion_id => Some(edit.text.clone()),
        other => {
            open.editing = other;
            None
        }
    };
    let mut pairs = vec![("suggestionId", Value::from(suggestion_id))];
    if let Some(command) = edited {
        pairs.push(("command", command.into()));
    }
    act(s, "terminals.sendSuggestion", &pairs);
}

fn edit_suggestion(s: &mut Shell, suggestion_id: &str) {
    let Some(open) = &mut s.runs.terminal else { return };
    let Some(command) = open.suggestions.iter().find(|x| x.suggestion_id == suggestion_id).map(|x| x.command.clone()) else {
        return;
    };
    open.editing = Some((suggestion_id.into(), TextEdit::new(command)));
}

fn dismiss_suggestion(s: &mut Shell, suggestion_id: &str) {
    act(s, "terminals.dismissSuggestion", &[("suggestionId", suggestion_id.into())]);
}

/// A key pressed on the screen: the driver's go to the terminal, in order. Anyone else's are
/// left to the app.
fn key(s: &mut Shell, key: &KeyEvent) -> bool {
    if !Seat::of(s).is_some_and(|seat| seat.keyboard_on()) {
        return false;
    }
    let Some(open) = &mut s.runs.terminal else { return false };
    let Some(data) = screen::key_input(key, open.screen.application_cursor()) else { return false };
    open.queue.push_back(data);
    send_input(s);
    true
}

/// Sends the next keystrokes waiting, once the ones before them have arrived.
fn send_input(s: &mut Shell) {
    let Some(open) = &mut s.runs.terminal else { return };
    if open.sending {
        return;
    }
    let Some(data) = open.queue.front().cloned() else { return };
    let id = open.terminal_id.clone();
    let pairs = [("terminalId", Value::from(id.as_str())), ("data", Value::from(data))];
    let (Some(room), Some(args)) = (s.room.clone(), args(s, &pairs)) else { return };
    if let Some(open) = &mut s.runs.terminal {
        open.sending = true;
    }
    room.call("terminals.input", args, move |s, _, answer| {
        let Some(open) = s.runs.terminal.as_mut().filter(|open| open.terminal_id == id) else { return };
        open.queue.pop_front();
        open.sending = false;
        if let Err(problem) = answer {
            open.problem = Some(problem);
        }
        send_input(s);
    });
}

/// The grid's cell size, measured from a line of the mono font as drawn.
fn measured(s: &mut Shell, [_, _, w, h]: [f32; 4], cells: f32) {
    if let Some(open) = &mut s.runs.terminal {
        open.cell = Some([w / cells, h]);
    }
    fit(s);
}

/// The room the screen has for its grid.
fn laid_out(s: &mut Shell, [_, _, w, h]: [f32; 4]) {
    if let Some(open) = &mut s.runs.terminal {
        open.area = Some([w, h]);
    }
    fit(s);
}

/// Fits the grid to the screen, and has the driver's size sent once it stops changing. The
/// terminal has one size for everyone, so only the driver sets it (`terminals.resize`).
fn fit(s: &mut Shell) {
    let Some(open) = &mut s.runs.terminal else { return };
    let (Some([cw, ch]), Some([w, h])) = (open.cell, open.area) else { return };
    if cw <= 0.0 || ch <= 0.0 {
        return;
    }
    let size = (((w / cw).floor() as u16).max(1), ((h / ch).floor() as u16).max(1));
    if open.screen.size() != size {
        open.screen.resize(size.0, size.1);
    }
    open.resizes += 1;
    let (id, number) = (open.terminal_id.clone(), open.resizes);
    if let Some(room) = s.room.clone() {
        room.after(RESIZE_DEBOUNCE, move |s, _| {
            if s.runs.terminal.as_ref().is_some_and(|o| o.terminal_id == id && o.resizes == number) {
                send_size(s);
            }
        });
    }
}

fn send_size(s: &mut Shell) {
    if !Seat::of(s).is_some_and(|seat| seat.keyboard_on()) {
        return;
    }
    let Some(open) = &mut s.runs.terminal else { return };
    let (cols, rows) = open.screen.size();
    if open.sent_size == Some((cols, rows)) {
        return;
    }
    open.sent_size = Some((cols, rows));
    let id = open.terminal_id.clone();
    let pairs = [("terminalId", Value::from(id.as_str())), ("cols", cols.into()), ("rows", rows.into())];
    let (Some(room), Some(args)) = (s.room.clone(), args(s, &pairs)) else { return };
    // A refusal needs no message: the wheel moved on or the terminal ended, and the next change
    // tries again.
    room.call("terminals.resize", args, move |s, _, answer| {
        if answer.is_err()
            && let Some(open) = s.runs.terminal.as_mut().filter(|open| open.terminal_id == id)
        {
            open.sent_size = None;
        }
    });
}

/// Keystrokes the same person sent close together, joined into one line, newest first; a sent
/// suggestion stands on its own line, and the screen's own replies join only each other
/// (lib/work.ts, `groupInput`).
fn group_typed(newest_first: &[Typed]) -> Vec<Typed> {
    let mut groups: Vec<Typed> = Vec::new();
    for entry in newest_first.iter().rev() {
        match groups.last_mut() {
            Some(last)
                if last.suggested_by.is_none()
                    && entry.suggested_by.is_none()
                    && last.kind == entry.kind
                    && last.by.member_id == entry.by.member_id
                    && (entry.kind.as_deref() == Some("reply")
                        || (entry.at - last.at <= TYPED_GAP_MS && !last.data.ends_with('\r'))) =>
            {
                last.at = entry.at;
                last.data.push_str(&entry.data);
            }
            _ => groups.push(entry.clone()),
        }
    }
    groups.reverse();
    groups
}

/// What typing looks like in the log: Enter as ↵, Tab as ⇥, Backspace as ⌫, the arrow keys as
/// arrows, Escape as ⎋ and Ctrl keys as ^C (lib/work.ts, `showTyped`).
fn show_typed(data: &str) -> String {
    let data = data.replace("\x1b[200~", "").replace("\x1b[201~", "");
    let mut shown = String::new();
    let mut chars = data.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' if chars.peek() == Some(&'[') || chars.peek() == Some(&'O') => {
                let mut ahead = chars.clone();
                ahead.next();
                match ahead.next() {
                    Some(arrow @ 'A'..='D') => {
                        shown.push(['↑', '↓', '→', '←'][(arrow as u8 - b'A') as usize]);
                        chars = ahead;
                    }
                    _ => shown.push('⎋'),
                }
            }
            '\x1b' => shown.push('⎋'),
            '\r' if chars.peek() == Some(&'\n') => {
                chars.next();
                shown.push('↵');
            }
            '\r' | '\n' => shown.push('↵'),
            '\t' => shown.push('⇥'),
            '\x7f' => shown.push('⌫'),
            '\x01'..='\x1a' => {
                shown.push('^');
                shown.push(char::from(c as u8 + 64));
            }
            c if c.is_control() => {}
            c => shown.push(c),
        }
    }
    shown
}

/// Fills a run and its terminal with sample data, for headless renders and tests.
pub fn show_sample_run(s: &mut Shell, run_id: &str) {
    open_run(s, run_id);
    s.runs.machines = parse(Ok(crate::sample::terminal_machines())).ok();
    if let Some(open) = &mut s.runs.run {
        open.apply(Ok(crate::sample::run(run_id, crate::inbox::wall_ms())));
    }
}

/// Opens the sample terminal, driven by `driver`, at `access`.
pub fn show_sample_terminal(s: &mut Shell, driver: &str, access: &str) {
    open_terminal(s, "term-deploy");
    s.runs.machines = parse(Ok(crate::sample::terminal_machines())).ok();
    s.runs.members = parse(Ok(crate::sample::terminal_members())).unwrap_or_default();
    let now = crate::inbox::wall_ms();
    let Some(open) = &mut s.runs.terminal else { return };
    open.apply_terminal(Ok(crate::sample::terminal(driver, access)));
    open.apply_output(Ok(crate::sample::terminal_output()));
    open.suggestions = parse(Ok(crate::sample::suggestions())).unwrap_or_default();
    open.requests = parse(Ok(crate::sample::wheel_requests())).unwrap_or_default();
    open.typed = parse::<Page>(Ok(crate::sample::input_log(now))).map(|p| p.page).unwrap_or_default();
}
