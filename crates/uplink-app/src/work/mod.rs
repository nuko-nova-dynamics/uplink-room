//! Projects, their task boards and the task panel. A board is one project's open tasks, or the
//! tasks that belong to no project, in sections from their runs' states, most urgent first; a
//! task opens in the side panel, with who owns it, where it belongs, what it waits for and which
//! run is kept. Everything is live from the room, as the Inbox is.

mod board;
mod panel;

pub use board::{actions, head, sidebar, view};
pub use panel::panel;

use rune::TextEdit;
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::room::{Answer, Room, Watch};
use crate::shell::{Place, Shell};

/// Completed tasks show this many at a time (views/ProjectView.tsx, `PROJECT_TASKS_PAGE`).
const PAGE: usize = 25;
/// The handoff history reads this many recent activity entries (TaskHandoffHistory.tsx,
/// `HANDOFF_LIMIT`).
const HANDOFF_LIMIT: usize = 30;

#[derive(Default)]
pub struct Work {
    team: Option<String>,
    /// You, as a member of the team.
    me: Option<String>,
    /// The team's projects (`projects.list`), none before the first answer.
    projects: Option<Vec<Project>>,
    projects_watch: Option<Watch>,
    /// The board the main view shows while its place is the board.
    shown: Option<Scope>,
    /// Only the tasks you own.
    mine: bool,
    /// The board's open tasks, oldest first.
    cards: Option<Vec<Card>>,
    /// Why the board can't be shown: the room refused it.
    problem: Option<String>,
    board_watch: Option<Watch>,
    /// Machines whose bridge is offline: runs on them can't be answered or stopped.
    offline: Vec<String>,
    machines_watch: Option<Watch>,
    /// The board's closed tasks, while Completed history is open.
    history: Option<History>,
    new_project: Option<Naming>,
    new_task: Option<Naming>,
    /// The task in the side panel.
    task: Option<Open>,
    /// The team's people, whom a task's owner can be.
    people: Vec<Member>,
    /// What a name field that was just dropped edits as it lets go of focus.
    dropped: TextEdit,
}

/// Which board: one project's, or the tasks without a project.
#[derive(Clone, PartialEq)]
pub enum Scope {
    Project(String),
    Unfiled,
}

struct History {
    /// Newest closed first.
    cards: Option<Result<Vec<Card>, String>>,
    shown: usize,
    /// Load more was pressed, so the control stays to say when all are loaded.
    asked_more: bool,
    // Held for its live answers.
    _watch: Option<Watch>,
}

/// A name being written for a new project or task.
struct Naming {
    edit: TextEdit,
    sending: bool,
    problem: Option<String>,
}

struct Open {
    task_id: String,
    /// The task's latest `tasks.get`; until it comes, the board's card stands in.
    card: Option<Card>,
    problem: Option<String>,
    choosing: Option<Choice>,
    /// The title and description being edited.
    edit: Option<(TextEdit, TextEdit)>,
    /// While a save of them waits on the room: one save at a time, so an older one can't land
    /// after a newer one.
    saving: bool,
    /// Recent handoffs, read only while their list is open.
    handoffs: Option<Handoffs>,
    _watch: Option<Watch>,
}

impl Open {
    /// The room took the title and description `sent`: the editor closes, unless more was
    /// written meanwhile.
    fn saved_edit(&mut self, sent: &(String, String)) {
        self.saving = false;
        if self.edit.as_ref().is_some_and(|(title, description)| (&title.text, &description.text) == (&sent.0, &sent.1)) {
            self.edit = None;
        }
    }
}

struct Handoffs {
    entries: Option<Result<Vec<Event>, String>>,
    _watch: Option<Watch>,
}

#[derive(Clone, Copy, PartialEq)]
enum Choice {
    Owner,
    Project,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Project {
    project_id: String,
    name: String,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Card {
    task_id: String,
    project_id: Option<String>,
    title: String,
    description: Option<String>,
    #[serde(default)]
    private: bool,
    owner: Member,
    state: String,
    #[serde(default)]
    settled: bool,
    column: String,
    /// Who the task's waiting runs wait on.
    #[serde(default)]
    waiting_on: Vec<Member>,
    kept_run_id: Option<String>,
    closed_at: Option<f64>,
    #[serde(default)]
    runs: Vec<Run>,
    #[serde(default)]
    needs: Vec<Need>,
    queued: Option<Queued>,
    #[serde(default)]
    pull_requests: Vec<Pull>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Member {
    member_id: String,
    name: String,
    #[serde(default)]
    kind: String,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Run {
    run_id: String,
    harness: String,
    state: String,
    /// "pending" while a stop waits for its machine; "unverified" when the room closed the run
    /// without its machine confirming.
    stop_confirmation: Option<String>,
    driver: Option<Member>,
    machine: Option<Machine>,
    a2a: Option<Sent>,
    given: Option<Sent>,
    terminal_id: Option<String>,
    space_id: Option<String>,
    /// A session that joined by itself (`uplink join`): it reports no state.
    #[serde(default)]
    joined: bool,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Machine {
    machine_id: String,
    name: String,
}

#[derive(Clone, Deserialize)]
struct Sent {
    agent: Named,
}

#[derive(Clone, Deserialize)]
struct Named {
    name: String,
}

#[derive(Clone, Deserialize)]
struct Need {
    title: String,
    closed: bool,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Queued {
    machine: Named,
    last_refusal: Option<String>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pull {
    pull_request_id: String,
    url: String,
    repo: String,
    number: u64,
    title: Option<String>,
    state: Option<String>,
    review: String,
    checks: String,
    error: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Presence {
    machine_id: String,
    online: bool,
    cloud: Option<Cloud>,
}

#[derive(Deserialize)]
struct Cloud {
    state: String,
}

#[derive(Clone, Deserialize)]
struct Event {
    action: String,
    target: Option<String>,
    at: f64,
}

impl Run {
    /// Still going: the run can yet need someone or finish.
    fn going(&self) -> bool {
        matches!(self.state.as_str(), "waiting" | "working" | "unknown")
    }

    fn stop_pending(&self) -> bool {
        self.stop_confirmation.as_deref() == Some("pending")
    }

    /// Stopped by the room without its machine confirming the run ended.
    fn closed_in_room(&self) -> bool {
        self.state == "stopped" && self.stop_confirmation.as_deref() == Some("unverified")
    }

    /// The agent's name for a run sent or given to one, else its harness (lib/format.ts,
    /// `runLabel`).
    fn label(&self) -> &str {
        self.a2a
            .as_ref()
            .or(self.given.as_ref())
            .map_or_else(|| crate::inbox::harness_label(&self.harness), |sent| sent.agent.name.as_str())
    }

    /// What its chip says: the agent driving it, else its label.
    fn name(&self) -> &str {
        match &self.driver {
            Some(driver) if driver.kind == "agent" => &driver.name,
            _ => self.label(),
        }
    }
}

impl Card {
    fn closed(&self) -> bool {
        self.closed_at.is_some()
    }

    /// Its board section: a closed task is done, whatever else ran (lib/work.ts, `boardColumn`).
    fn column(&self) -> &str {
        if self.closed() { "done" } else { &self.column }
    }

    /// Every run finished and the task still open: settling or keeping one is what's left.
    fn all_finished(&self) -> bool {
        !self.closed()
            && !self.runs.is_empty()
            && self.runs.iter().all(|r| matches!(r.state.as_str(), "done" | "failed" | "stopped"))
    }
}

impl Work {
    /// Shows `team`'s projects, live, in place of whatever was shown.
    pub fn show_team(&mut self, room: Option<&Room>, team: Option<String>, me: Option<String>) {
        *self = Work { team: team.clone(), me, ..Work::default() };
        let (Some(room), Some(team)) = (room, team) else { return };
        let mine = team.clone();
        self.projects_watch = Some(room.watch("projects.list", team_args(&team), move |s, _, answer| {
            if s.work.team.as_deref() == Some(mine.as_str()) {
                s.work.apply_projects(answer);
            }
        }));
        self.machines_watch = Some(room.watch("machines.list", team_args(&team), move |s, _, answer| {
            if s.work.team.as_deref() == Some(team.as_str()) {
                s.work.apply_machines(answer);
            }
        }));
    }

    fn apply_projects(&mut self, answer: Answer) {
        match parse(answer) {
            Ok(projects) => self.projects = Some(projects),
            Err(problem) => self.problem = Some(problem),
        }
    }

    /// A machine is offline when its bridge isn't connected and no run would wake it: a stopped
    /// cloud machine wakes (lib/work.ts, `offlineMachines`).
    fn apply_machines(&mut self, answer: Answer) {
        if let Ok(machines) = parse::<Vec<Presence>>(answer) {
            self.offline = machines
                .into_iter()
                .filter(|m| !m.online && m.cloud.as_ref().is_none_or(|cloud| cloud.state == "running"))
                .map(|m| m.machine_id)
                .collect();
        }
    }

    /// Whether the board shown now is the one an answer was asked for.
    fn showing(&self, team: &str, scope: &Scope, mine: bool) -> bool {
        self.team.as_deref() == Some(team) && self.shown.as_ref() == Some(scope) && self.mine == mine
    }

    /// The board's arguments: a project's, or the whole team's for the tasks without a project,
    /// which `tasks.board` can't pick out.
    fn board_args(&self, team: &str, scope: &Scope) -> Map<String, Value> {
        let mut args = team_args(team);
        if let Scope::Project(project) = scope {
            args.insert("projectId".into(), Value::String(project.clone()));
        }
        if self.mine {
            args.insert("mine".into(), Value::Bool(true));
        }
        args
    }

    /// Watches the shown board's open tasks.
    fn watch_board(&mut self, room: Option<&Room>) {
        self.cards = None;
        self.problem = None;
        self.board_watch = None;
        let (Some(room), Some(team), Some(scope)) = (room, self.team.clone(), self.shown.clone()) else {
            return;
        };
        let args = self.board_args(&team, &scope);
        let mine = self.mine;
        self.board_watch = Some(room.watch("tasks.board", args, move |s, _, answer| {
            if s.work.showing(&team, &scope, mine) {
                s.work.apply_board(answer);
            }
        }));
    }

    fn apply_board(&mut self, answer: Answer) {
        match parse::<Vec<Card>>(answer) {
            Ok(cards) => {
                self.problem = None;
                self.cards = Some(self.in_scope(cards));
            }
            Err(problem) => self.problem = Some(problem),
        }
    }

    fn in_scope(&self, cards: Vec<Card>) -> Vec<Card> {
        match self.shown {
            Some(Scope::Unfiled) => cards.into_iter().filter(|c| c.project_id.is_none()).collect(),
            _ => cards,
        }
    }

    /// Watches the shown board's closed tasks, for Completed history.
    fn watch_history(&mut self, room: Option<&Room>) {
        let mut history = History { cards: None, shown: PAGE, asked_more: false, _watch: None };
        if let (Some(room), Some(team), Some(scope)) = (room, self.team.clone(), self.shown.clone()) {
            let mut args = self.board_args(&team, &scope);
            args.insert("includeClosed".into(), Value::Bool(true));
            let mine = self.mine;
            history._watch = Some(room.watch("tasks.board", args, move |s, _, answer| {
                if s.work.showing(&team, &scope, mine) {
                    s.work.apply_history(answer);
                }
            }));
        }
        self.history = Some(history);
    }

    fn apply_history(&mut self, answer: Answer) {
        let cards = parse::<Vec<Card>>(answer).map(|cards| {
            let mut closed: Vec<Card> = self.in_scope(cards).into_iter().filter(Card::closed).collect();
            closed.sort_by(|a, b| b.closed_at.unwrap_or(0.0).total_cmp(&a.closed_at.unwrap_or(0.0)));
            closed
        });
        if let Some(history) = &mut self.history {
            history.cards = Some(cards);
        }
    }

    /// The open or closed task with this id on the board.
    fn board_card(&self, task_id: &str) -> Option<&Card> {
        let closed = self.history.iter().flat_map(|h| h.cards.iter().flatten().flatten());
        self.cards.iter().flatten().chain(closed).find(|c| c.task_id == task_id)
    }

    /// The task in the side panel, as last read.
    fn open_card(&self) -> Option<&Card> {
        let open = self.task.as_ref()?;
        open.card.as_ref().or_else(|| self.board_card(&open.task_id))
    }

    fn apply_task(&mut self, task_id: &str, answer: Answer) {
        let Some(open) = self.task.as_mut().filter(|open| open.task_id == task_id) else { return };
        match parse(answer) {
            Ok(card) => open.card = Some(card),
            Err(problem) => open.problem = Some(problem),
        }
    }

    fn apply_handoffs(&mut self, task_id: &str, answer: Answer) {
        let Some(open) = self.task.as_mut().filter(|open| open.task_id == task_id) else { return };
        if let Some(handoffs) = &mut open.handoffs {
            handoffs.entries = Some(parse(answer));
        }
    }

    /// Whether the side panel shows a task.
    pub fn task_open(&self) -> bool {
        self.task.is_some()
    }

    pub fn close_task(&mut self) {
        self.task = None;
    }

    /// Whether the run's machine is offline.
    fn machine_offline(&self, run: &Run) -> bool {
        run.machine.as_ref().is_some_and(|m| self.offline.contains(&m.machine_id))
    }

    /// Whether a run's machine being offline changes what it shows: a finished run shows its
    /// result.
    fn away_run(&self, run: &Run) -> bool {
        run.going() && self.machine_offline(run)
    }

    /// Every going run of the task is on an offline machine, so nobody can act on it.
    fn away(&self, card: &Card) -> bool {
        let mut going = card.runs.iter().filter(|r| r.going()).peekable();
        going.peek().is_some() && going.all(|r| self.machine_offline(r))
    }

    /// The project whose board is shown, if a project's is.
    pub fn shown_project(&self) -> Option<&str> {
        match &self.shown {
            Some(Scope::Project(id)) => Some(id),
            _ => None,
        }
    }

    /// The team's projects, by id and name.
    pub fn projects(&self) -> Vec<(String, String)> {
        self.projects.iter().flatten().map(|p| (p.project_id.clone(), p.name.clone())).collect()
    }

    pub(crate) fn project_name(&self, id: &str) -> Option<&str> {
        self.projects.iter().flatten().find(|p| p.project_id == id).map(|p| p.name.as_str())
    }
}

fn parse<T: for<'de> Deserialize<'de>>(answer: Answer) -> Result<T, String> {
    answer.and_then(|value| serde_json::from_value(value).map_err(|e| e.to_string()))
}

fn team_args(team: &str) -> Map<String, Value> {
    let mut args = Map::new();
    args.insert("teamId".into(), Value::String(team.into()));
    args
}

/// Whether the side panel shows a task: only beside its board.
pub fn panel_open(s: &Shell) -> bool {
    s.place == Place::Board && s.work.task_open()
}

/// Shows a board in the main view.
pub fn show_board(s: &mut Shell, scope: Scope) {
    s.place = Place::Board;
    s.chat.close();
    if s.work.shown.as_ref() == Some(&scope) {
        return;
    }
    let room = s.room.clone();
    let work = &mut s.work;
    work.shown = Some(scope);
    work.mine = false;
    work.history = None;
    work.new_task = None;
    work.task = None;
    work.watch_board(room.as_ref());
}

fn toggle_mine(s: &mut Shell) {
    let room = s.room.clone();
    let work = &mut s.work;
    work.mine = !work.mine;
    work.watch_board(room.as_ref());
    if work.history.is_some() {
        work.watch_history(room.as_ref());
    }
}

fn toggle_history(s: &mut Shell) {
    let room = s.room.clone();
    if s.work.history.take().is_none() {
        s.work.watch_history(room.as_ref());
    }
}

fn more_history(s: &mut Shell) {
    if let Some(history) = &mut s.work.history {
        history.shown += PAGE;
        history.asked_more = true;
    }
}

/// Opens a task in the side panel, in place of a thread.
pub fn open_task(s: &mut Shell, task_id: &str) {
    s.chat.close_thread();
    let mut open = Open {
        task_id: task_id.to_owned(),
        card: None,
        problem: None,
        choosing: None,
        edit: None,
        saving: false,
        handoffs: None,
        _watch: None,
    };
    if let (Some(room), Some(team)) = (&s.room, &s.work.team) {
        let mut args = team_args(team);
        args.insert("taskId".into(), Value::String(task_id.into()));
        let id = task_id.to_owned();
        open._watch = Some(room.watch("tasks.get", args, move |s, _, answer| s.work.apply_task(&id, answer)));
    }
    s.work.task = Some(open);
}

/// Opens or folds the open task's handoff history, which is read only while it's open.
fn toggle_handoffs(s: &mut Shell) {
    let (room, team) = (s.room.clone(), s.work.team.clone());
    let Some(open) = &mut s.work.task else { return };
    if open.handoffs.take().is_some() {
        return;
    }
    let mut handoffs = Handoffs { entries: None, _watch: None };
    if let (Some(room), Some(team)) = (room, team) {
        let mut args = team_args(&team);
        args.insert("target".into(), Value::String(open.task_id.clone()));
        args.insert("limit".into(), Value::from(HANDOFF_LIMIT));
        let id = open.task_id.clone();
        handoffs._watch = Some(room.watch("activity.list", args, move |s, _, answer| {
            s.work.apply_handoffs(&id, answer);
        }));
    }
    open.handoffs = Some(handoffs);
}

/// Opens the owner or project choices, or closes them. The owner's need the team's people.
fn choose(s: &mut Shell, choice: Choice) {
    let Some(open) = &mut s.work.task else { return };
    open.choosing = (open.choosing != Some(choice)).then_some(choice);
    if choice != Choice::Owner || !s.work.people.is_empty() {
        return;
    }
    let (Some(room), Some(team)) = (&s.room, &s.work.team) else { return };
    let mine = team.clone();
    room.call("teams.members", team_args(team), move |s, _, answer| {
        if s.work.team.as_deref() == Some(mine.as_str())
            && let Ok(members) = parse::<Vec<Member>>(answer)
        {
            s.work.people = members.into_iter().filter(|m| m.kind == "person").collect();
        }
    });
}

/// Calls a task function with the team and the open task, and shows the room's answer if it
/// refuses.
fn act(s: &mut Shell, function: &'static str, fields: Map<String, Value>) {
    act_then(s, function, fields, |_, _| {});
}

/// [`act`], and `done` gets the open task and whether the room took the call, once it answers.
fn act_then(
    s: &mut Shell,
    function: &'static str,
    fields: Map<String, Value>,
    done: impl FnOnce(&mut Open, bool) + Send + 'static,
) {
    let (Some(room), Some(team)) = (&s.room, &s.work.team) else { return };
    let Some(open) = &s.work.task else { return };
    let mut args = team_args(team);
    args.insert("taskId".into(), Value::String(open.task_id.clone()));
    args.extend(fields);
    let id = open.task_id.clone();
    room.call(function, args, move |s, _, answer| {
        let Some(open) = s.work.task.as_mut().filter(|open| open.task_id == id) else { return };
        if let Err(problem) = &answer {
            open.problem = Some(problem.clone());
        }
        done(open, answer.is_ok());
    });
}

fn set_owner(s: &mut Shell, member_id: String) {
    if let Some(open) = &mut s.work.task {
        open.choosing = None;
    }
    act(s, "tasks.update", Map::from_iter([("ownerId".into(), Value::String(member_id))]));
}

fn set_project(s: &mut Shell, project_id: Option<String>) {
    if let Some(open) = &mut s.work.task {
        open.choosing = None;
    }
    let project = project_id.map_or(Value::Null, Value::String);
    act(s, "tasks.update", Map::from_iter([("projectId".into(), project)]));
}

fn start_edit(s: &mut Shell) {
    let Some(card) = s.work.open_card() else { return };
    let mut title = TextEdit::new(&card.title);
    title.focused = true;
    let description = TextEdit::new(card.description.as_deref().unwrap_or(""));
    if let Some(open) = &mut s.work.task {
        open.edit = Some((title, description));
    }
}

/// Saves the edited title and description. The editor stays open, with what was written, until
/// the room takes them, so a refused save loses nothing.
fn save_edit(s: &mut Shell) {
    let Some(open) = &mut s.work.task else { return };
    let Some((title, description)) = &open.edit else { return };
    let sent = (title.text.clone(), description.text.clone());
    let title = title.text.trim().to_owned();
    if title.is_empty() || open.saving || s.room.is_none() || s.work.team.is_none() {
        return;
    }
    open.saving = true;
    open.problem = None;
    let fields = Map::from_iter([
        ("title".into(), Value::String(title)),
        ("description".into(), Value::String(description.text.trim().to_owned())),
    ]);
    act_then(s, "tasks.update", fields, move |open, taken| {
        if taken {
            open.saved_edit(&sent);
        } else {
            open.saving = false;
        }
    });
}

fn keep_run(s: &mut Shell, run_id: String) {
    act(s, "tasks.keepRun", Map::from_iter([("runId".into(), Value::String(run_id))]));
}

fn settle(s: &mut Shell) {
    act(s, "inbox.settle", Map::new());
}

fn focused_naming() -> Naming {
    let mut edit = TextEdit::new("");
    edit.focused = true;
    Naming { edit, sending: false, problem: None }
}

fn start_project(s: &mut Shell) {
    s.work.new_project = match s.work.new_project {
        Some(_) => None,
        None => Some(focused_naming()),
    };
}

fn start_task(s: &mut Shell) {
    s.work.new_task = Some(focused_naming());
}

/// Makes the project named in the sidebar and opens its board.
fn create_project(s: &mut Shell) {
    let (Some(room), Some(team)) = (s.room.clone(), s.work.team.clone()) else { return };
    let Some(naming) = s.work.new_project.as_mut().filter(|n| !n.sending) else { return };
    let name = naming.edit.text.trim().to_owned();
    if name.is_empty() {
        return;
    }
    naming.sending = true;
    let mut args = team_args(&team);
    args.insert("name".into(), Value::String(name));
    room.call("projects.create", args, |s, _, answer| match answer {
        Ok(Value::String(project)) => {
            s.work.new_project = None;
            show_board(s, Scope::Project(project));
        }
        Ok(_) => s.work.new_project = None,
        Err(problem) => {
            if let Some(naming) = &mut s.work.new_project {
                naming.sending = false;
                naming.problem = Some(problem);
            }
        }
    });
}

/// Makes the task named on the board, in the board's project, and opens it.
fn create_task(s: &mut Shell) {
    let (Some(room), Some(team)) = (s.room.clone(), s.work.team.clone()) else { return };
    let Some(naming) = s.work.new_task.as_mut().filter(|n| !n.sending) else { return };
    let title = naming.edit.text.trim().to_owned();
    if title.is_empty() {
        return;
    }
    naming.sending = true;
    let mut args = team_args(&team);
    args.insert("title".into(), Value::String(title));
    if let Some(Scope::Project(project)) = &s.work.shown {
        args.insert("projectId".into(), Value::String(project.clone()));
    }
    room.call("tasks.create", args, |s, _, answer| match answer {
        Ok(Value::String(task)) => {
            s.work.new_task = None;
            open_task(s, &task);
        }
        Ok(_) => s.work.new_task = None,
        Err(problem) => {
            if let Some(naming) = &mut s.work.new_task {
                naming.sending = false;
                naming.problem = Some(problem);
            }
        }
    });
}

/// Fills the projects and a board with sample data, for headless renders.
pub fn show_sample(s: &mut Shell, scope: Scope) {
    let me = s.teams.get(s.team).and_then(|team| team.me.clone());
    s.work.show_team(None, s.team_id().map(str::to_owned), me);
    s.work.apply_projects(Ok(crate::sample::projects()));
    s.work.apply_machines(Ok(crate::sample::machines()));
    s.work.people = parse(Ok(crate::sample::people())).unwrap_or_default();
    let project = match &scope {
        Scope::Project(id) => Some(id.clone()),
        Scope::Unfiled => None,
    };
    show_board(s, scope);
    s.work.apply_board(Ok(crate::sample::board(project.as_deref())));
}

/// Opens Completed history with the sample's closed tasks.
pub fn show_sample_history(s: &mut Shell) {
    toggle_history(s);
    s.work.apply_history(Ok(crate::sample::closed_tasks()));
}

/// Opens the sample task's handoff history.
pub fn show_sample_handoffs(s: &mut Shell) {
    toggle_handoffs(s);
    let id = s.work.task.as_ref().map(|open| open.task_id.clone()).unwrap_or_default();
    s.work.apply_handoffs(&id, Ok(crate::sample::activity(&id)));
}

#[cfg(test)]
mod tests;
