//! The Inbox (ADR 0004): one person's work in three sections, live from `inbox.get`. Needs you
//! holds runs waiting on you, Working what's running, and Done finished work until it's settled.
//! Working and Done fold into one line each until you open them. Settle and Snooze wait a few
//! seconds before they're sent, so Undo can take them back: the room has no unsettle.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use jiff::Timestamp;
use jiff::tz::TimeZone;
use rune::{Current, El, Icon, Transition, Tx, WakeKey, col, el, icon, row, text};
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::approve::{self, Ask, Attempt, LastAnswer, Prompt};
use crate::icons;
use crate::look::{
    BUTTON_HOVER, COLUMN_WIDTH, CURRENT, EVENT, EVENT_NUM, FAINT, HEAD_HEIGHT, HOVER, LINE, LIVE, MUTED, ON_PRIMARY,
    RAISED, SECTION, SMALL, SMALL_NUM, SPEAK, STRONG, TAG, TAG_NUM, TEXT, WAIT, badge_count, color, grouped, motion,
    press_row, pressable, rolling,
};
use crate::notes::{self, Proposal};
use crate::room::{Answer, Room, Watch};
use crate::shell::Shell;

/// How long Undo stays on a Settled or Snoozed toast before the action is sent.
const UNDO: f64 = 6.0;
/// How long a toast without Undo stays: every such Inbox toast is a problem (lib/session.tsx).
const PROBLEM: f64 = 7.0;
/// The Inbox's clock ticks every second, as the Electron Inbox's did (`createInboxClock`).
const TICK: WakeKey = WakeKey::new(1);
/// The next Undo or toast to run out.
const DUE: WakeKey = WakeKey::new(2);

#[derive(Default)]
pub struct Inbox {
    /// The team's latest `inbox.get`, none before its first answer.
    data: Option<Data>,
    /// Why the Inbox can't be shown: the room refused it.
    problem: Option<String>,
    pub working_open: bool,
    pub done_open: bool,
    /// The row whose Snooze choices are open.
    snoozing: Option<String>,
    /// Settles and snoozes waiting out their Undo, or on their way to the room. Their rows stay
    /// hidden meanwhile. Kept when you switch teams, so each is still sent.
    held: Vec<Held>,
    toast: Option<Toast>,
    /// The frame clock as `poll` last read it, in seconds: when Undo runs out.
    clock: f64,
    /// The wall clock in milliseconds, for "3m" and snooze times.
    now_ms: f64,
    watch: Option<Watch>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Data {
    #[serde(rename = "for")]
    whose: Option<Whose>,
    needs_you: Vec<Row>,
    working: Vec<Row>,
    done: Vec<Row>,
    /// Tasks proposed from calls, waiting for a yes or a no like any other decision.
    #[serde(default)]
    proposals: Vec<Proposal>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Whose {
    member_id: String,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    task_id: Option<String>,
    run_id: Option<String>,
    title: String,
    #[serde(default)]
    unfiled: bool,
    #[serde(default)]
    private: bool,
    state: String,
    owner: Option<Member>,
    #[serde(default)]
    waiting_on: Vec<Member>,
    changed_at: f64,
    #[serde(default)]
    runs: Vec<Run>,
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
    prompt: Option<Prompt>,
    approval_attempt: Option<Attempt>,
    last_answer: Option<LastAnswer>,
    driver: Option<Member>,
    machine: Option<Machine>,
    /// The agent a run was sent to over A2A (ADR 0012) or given to (ADR 0044).
    a2a: Option<Sent>,
    given: Option<Sent>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Machine {
    machine_id: String,
    name: String,
}

#[derive(Clone, Deserialize)]
struct Named {
    name: String,
}

#[derive(Clone, Deserialize)]
struct Sent {
    agent: Named,
}

#[derive(Clone, Copy, PartialEq)]
enum Section {
    NeedsYou,
    Working,
    Done,
}

impl Section {
    fn key(self) -> &'static str {
        match self {
            Section::NeedsYou => "needs-you",
            Section::Working => "working",
            Section::Done => "done",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Section::NeedsYou => "Needs you",
            Section::Working => "Working",
            Section::Done => "Done",
        }
    }
}

struct Held {
    /// The row's task, or its run when it has no task.
    id: String,
    /// `inbox.settle` or `inbox.snooze`, and its arguments.
    function: &'static str,
    args: Map<String, Value>,
    /// On the frame clock.
    deadline: f64,
    /// The row's `changedAt` when it was held: a row that changes meanwhile isn't the row you
    /// acted on, so the action is dropped and the change shows instead.
    changed_at: f64,
    sending: bool,
}

struct Toast {
    text: String,
    /// What Undo takes back; none for a toast without Undo.
    undo: Vec<String>,
    until: f64,
    /// When the pointer came to rest on the toast, on the frame clock. Its Undo waits while
    /// someone is reading it or reaching for the button.
    paused_at: Option<f64>,
}

impl Row {
    fn id(&self) -> &str {
        self.task_id
            .as_deref()
            .or(self.run_id.as_deref())
            .unwrap_or(&self.title)
    }
}

impl Data {
    fn rows(&self, section: Section) -> &[Row] {
        match section {
            Section::NeedsYou => &self.needs_you,
            Section::Working => &self.working,
            Section::Done => &self.done,
        }
    }

    fn row(&self, id: &str) -> Option<&Row> {
        [&self.needs_you, &self.working, &self.done]
            .into_iter()
            .flatten()
            .find(|row| row.id() == id)
    }
}

impl Inbox {
    /// Shows `team`'s Inbox, live, in place of whatever was shown.
    pub fn show_team(&mut self, room: Option<&Room>, team: Option<String>) {
        self.data = None;
        self.problem = None;
        self.snoozing = None;
        self.watch = None;
        let (Some(room), Some(team)) = (room, team) else { return };
        let mut args = Map::new();
        args.insert("teamId".into(), Value::String(team.clone()));
        self.watch = Some(room.watch_saying_late("inbox.get", args, move |s, _, answer| {
            // An answer already on its way when the team changed is the old team's.
            if s.team_id() == Some(team.as_str()) {
                let before = s.inbox.rows();
                s.inbox.apply(answer);
                // The first answer is what was already there: only what changes after it chimes.
                if let (Some(before), Some(after)) = (before, s.inbox.rows())
                    && let Some(sound) = crate::sounds::for_inbox(&before, &after)
                {
                    crate::sounds::play(s, sound);
                }
            }
        }));
    }

    /// The rows' ids by where they stand, for the sounds; None before the first answer.
    pub(crate) fn rows(&self) -> Option<crate::sounds::Rows> {
        let data = self.data.as_ref()?;
        let ids = |rows: &[Row]| rows.iter().map(|row| row.id().to_owned()).collect();
        Some(crate::sounds::Rows {
            needs_you: ids(&data.needs_you),
            working: ids(&data.working),
            done: ids(&data.done),
        })
    }

    /// Takes in a new `inbox.get` answer.
    pub fn apply(&mut self, answer: Answer) {
        let data = match answer.and_then(|value| {
            serde_json::from_value::<Data>(value).map_err(|e| e.to_string())
        }) {
            Ok(data) => data,
            Err(problem) => {
                self.problem = Some(problem);
                return;
            }
        };
        let clock = self.clock;
        let mut changed = Vec::new();
        self.held.retain(|held| {
            let row = data.row(&held.id);
            let stale = !held.sending && row.is_some_and(|row| row.changed_at != held.changed_at);
            if stale {
                changed.push((row.map(|r| r.title.clone()), held.function == "inbox.snooze"));
            }
            !stale
        });
        if let Some((title, snoozed)) = changed.pop() {
            let title = title.unwrap_or_else(|| "A row".into());
            let verb = if snoozed { "snoozed" } else { "settled" };
            self.toast = Some(Toast {
                text: format!("“{title}” changed, so it wasn't {verb}."),
                undo: Vec::new(),
                until: clock + PROBLEM,
                paused_at: None,
            });
        }
        self.problem = None;
        self.data = Some(data);
    }

    fn held(&self, id: &str) -> bool {
        self.held.iter().any(|held| held.id == id)
    }

    /// The section's rows that aren't held for a settle or snooze.
    fn shown(&self, section: Section) -> Vec<&Row> {
        self.data.as_ref().map_or_else(Vec::new, |data| {
            data.rows(section)
                .iter()
                .filter(|row| !self.held(row.id()))
                .collect()
        })
    }

    /// Holds a settle (`snooze_until` none) or a snooze of `id` for its Undo, and returns the
    /// row's title.
    fn hold(&mut self, team: &str, id: &str, snooze_until: Option<f64>) -> Option<String> {
        if self.held(id) {
            return None;
        }
        let row = self.data.as_ref()?.row(id)?;
        let mut args = Map::new();
        args.insert("teamId".into(), Value::String(team.into()));
        match (&row.task_id, &row.run_id) {
            (Some(task), _) => args.insert("taskId".into(), Value::String(task.clone())),
            (None, Some(run)) => args.insert("runId".into(), Value::String(run.clone())),
            (None, None) => return None,
        };
        if let Some(until) = snooze_until {
            args.insert("until".into(), Value::from(until as i64));
        }
        let title = row.title.clone();
        self.held.push(Held {
            id: id.into(),
            function: if snooze_until.is_some() { "inbox.snooze" } else { "inbox.settle" },
            args,
            deadline: self.clock + UNDO,
            changed_at: row.changed_at,
            sending: false,
        });
        Some(title)
    }

    fn undo(&mut self) {
        if let Some(toast) = self.toast.take() {
            self.held
                .retain(|held| held.sending || !toast.undo.contains(&held.id));
        }
    }

    fn sent(&mut self, id: &str, answer: Answer) {
        self.held.retain(|held| held.id != id);
        if let Err(problem) = answer {
            self.toast = Some(Toast {
                text: problem,
                undo: Vec::new(),
                until: self.clock + PROBLEM,
                paused_at: None,
            });
        }
    }
}

pub fn wall_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |since| since.as_millis() as f64)
}

/// Fills the Inbox with sample data, for headless renders.
pub fn show_sample(s: &mut Shell) {
    s.inbox.now_ms = wall_ms();
    s.inbox.apply(Ok(crate::sample::inbox(s.inbox.now_ms)));
}

/// Runs at the start of every frame: sends what's past its Undo, ends toasts and ticks the clock.
pub fn poll(s: &mut Shell, t: f64, tx: &mut Tx) -> bool {
    let inbox = &mut s.inbox;
    inbox.clock = t;
    let now_ms = wall_ms();
    let mut changed = (now_ms / 1000.0).floor() != (inbox.now_ms / 1000.0).floor();
    inbox.now_ms = now_ms;
    if inbox.toast.as_ref().is_some_and(|toast| toast.paused_at.is_none() && toast.until <= t) {
        inbox.toast = None;
        changed = true;
        // Nobody pressed anything: the toast still leaves the way it came, not with a cut.
        tx.animated();
    }
    // What a toast under the pointer can still take back waits with it.
    let paused: Vec<String> = inbox
        .toast
        .as_ref()
        .filter(|toast| toast.paused_at.is_some())
        .map(|toast| toast.undo.clone())
        .unwrap_or_default();
    let due: Vec<_> = inbox
        .held
        .iter_mut()
        .filter(|held| !held.sending && held.deadline <= t && !paused.contains(&held.id))
        .map(|held| {
            held.sending = true;
            (held.id.clone(), held.function, held.args.clone())
        })
        .collect();
    changed |= !due.is_empty();
    let next = inbox
        .held
        .iter()
        .filter(|held| !held.sending && !paused.contains(&held.id))
        .map(|held| held.deadline)
        .chain(inbox.toast.as_ref().filter(|toast| toast.paused_at.is_none()).map(|toast| toast.until))
        .fold(f64::INFINITY, f64::min);
    if next.is_finite() {
        tx.wake_after_key(DUE, Duration::from_secs_f64((next - t).max(0.0)));
    }
    if inbox.data.is_some() {
        tx.wake_after_key(TICK, Duration::from_secs(1));
    }
    if let Some(room) = &s.room {
        for (id, function, args) in due {
            room.call(function, args, move |s, _, answer| s.inbox.sent(&id, answer));
        }
    }
    changed
}

/// A time as the Inbox says it: "4:12 PM" today, else "Dec 10, 9:00 AM" (lib/format.ts,
/// `formatTime`).
pub(crate) fn format_time(ms: f64, now_ms: f64) -> String {
    let (Some(at), Some(now)) = (local(ms), local(now_ms)) else {
        return String::new();
    };
    let time = at.strftime("%-I:%M %p").to_string();
    if at.date() == now.date() {
        time
    } else {
        format!("{}, {time}", at.strftime("%b %-d"))
    }
}

pub(crate) fn local(ms: f64) -> Option<jiff::ZonedDateTime> {
    Some(Timestamp::from_millisecond(ms as i64).ok()?.to_zoned_datetime(TimeZone::system()))
}

/// 9:00 the next morning, or the next Monday's for `next_week` (views/Inbox.tsx,
/// `tomorrowMorning` and `nextWeek`).
fn morning(now_ms: f64, next_week: bool) -> Option<f64> {
    let now = local(now_ms)?;
    let days = if next_week {
        match (8 - i64::from(now.date().weekday().to_sunday_zero_offset())) % 7 {
            0 => 7,
            days => days,
        }
    } else {
        1
    };
    let date = now.date().checked_add(jiff::Span::new().days(days)).ok()?;
    let at = date.at(9, 0, 0, 0).to_zoned_datetime(TimeZone::system()).ok()?;
    Some(at.timestamp().as_millisecond() as f64)
}

/// "now", "3m", "2h", "5d" (lib/format.ts, `ago`), and past a week the date itself: "40d" asks
/// the reader to do sums.
pub(crate) fn ago(ms: f64, now_ms: f64) -> String {
    const MINUTE: f64 = 60_000.0;
    const HOUR: f64 = 60.0 * MINUTE;
    const DAY: f64 = 24.0 * HOUR;
    let diff = (now_ms - ms).max(0.0);
    if diff < 45_000.0 {
        "now".into()
    } else if diff < HOUR {
        format!("{}m", (diff / MINUTE).round().max(1.0))
    } else if diff < DAY {
        format!("{}h", (diff / HOUR).round())
    } else if diff < 7.0 * DAY {
        format!("{}d", (diff / DAY).round())
    } else {
        format_time(ms, now_ms)
    }
}

/// `ago` in a sentence: "just now", "3m ago", and past a week "on Nov 28, 4:51 AM", since a date
/// read as "Nov 28, 4:51 AM ago" makes no sense.
pub(crate) fn ago_said(ms: f64, now_ms: f64) -> String {
    match ago(ms, now_ms) {
        now if now == "now" => "just now".into(),
        span if span.len() > 1 && span[..span.len() - 1].bytes().all(|b| b.is_ascii_digit()) => format!("{span} ago"),
        date => format!("on {date}"),
    }
}

/// What to call a harness (lib/format.ts, `HARNESS_LABELS`).
pub(crate) fn harness_label(harness: &str) -> &str {
    match harness {
        "claude-code" => "Claude Code",
        "codex" => "Codex",
        "grok-build" => "Grok Build",
        "opencode" => "OpenCode",
        "cursor" => "Cursor",
        "hermes-agent" => "Hermes Agent",
        "shell" => "Shell",
        "t3code" => "T3 Code",
        "space" => "Space",
        "rex" => "Rex",
        "a2a" => "A2A agent",
        other => other,
    }
}

impl Run {
    /// The agent's name for a run sent or given to one, else its harness.
    fn label(&self) -> &str {
        self.a2a
            .as_ref()
            .or(self.given.as_ref())
            .map_or_else(|| harness_label(&self.harness), |sent| sent.agent.name.as_str())
    }

    /// The agent doing the run, when it's an agent's.
    fn agent(&self) -> Option<&str> {
        self.given.as_ref().map(|sent| sent.agent.name.as_str()).or(self
            .driver
            .as_ref()
            .filter(|driver| driver.kind == "agent")
            .map(|driver| driver.name.as_str()))
    }

    /// Who's asking, as a decision starts: the agent, or the run.
    fn asker(&self) -> &str {
        self.agent().unwrap_or_else(|| self.label())
    }

    fn waiting(&self) -> bool {
        self.state == "waiting"
    }
}

impl Row {
    /// The approval the row shows, when you may answer it: its lead run's, as only the lead run's
    /// question shows (views/Inbox.tsx, `approvalRun`). Its driver and the task's owner may
    /// answer; the room also takes an admin's answer.
    fn ask<'a>(&'a self, s: &Shell, me: Option<&str>) -> Option<Ask<'a>> {
        let run = self.lead(me).filter(|run| run.waiting())?;
        let ask = Ask {
            run_id: &run.run_id,
            prompt: run.prompt.as_ref()?,
            attempt: run.approval_attempt.as_ref(),
            last: run.last_answer.as_ref(),
            machine: run.machine.as_ref().map(|m| m.name.as_str()),
            offline: s.runs.machine_offline(run.machine.as_ref().map(|m| m.machine_id.as_str())),
        };
        let whose = |member: Option<&Member>| member.is_some_and(|m| Some(m.member_id.as_str()) == me);
        (ask.is_approval() && (whose(run.driver.as_ref()) || whose(self.owner.as_ref()))).then_some(ask)
    }

    /// The run the row speaks for: a waiting approval first, then any waiting run, then the first
    /// working one. Waiting runs `me` drives come first, since they put the row in Needs you.
    fn lead(&self, me: Option<&str>) -> Option<&Run> {
        let waiting = |mine: bool| {
            let runs = || {
                self.runs.iter().filter(move |r| {
                    r.waiting()
                        && (!mine || r.driver.as_ref().map(|d| d.member_id.as_str()) == me)
                })
            };
            runs()
                .find(|r| r.prompt.as_ref().and_then(|p| p.kind.as_deref()) == Some("approval"))
                .or_else(|| runs().next())
        };
        me.and_then(|_| waiting(true))
            .or_else(|| waiting(false))
            .or_else(|| self.runs.iter().find(|r| r.state == "working"))
            .or(self.runs.first())
    }

    /// The row's second line: what it asks, or where its work is.
    fn reason(&self, section: Section, me: Option<&str>) -> String {
        if self.private {
            return "Private run".into();
        }
        let lead = self.lead(me);
        if section == Section::NeedsYou {
            let Some(run) = lead.filter(|r| r.waiting()) else {
                return "Waiting for you".into();
            };
            let Some(prompt) = &run.prompt else {
                return "Waiting for you".into();
            };
            let more = self.runs.iter().filter(|r| r.waiting()).count() - 1;
            let more = if more > 0 { format!("; {more} more waiting") } else { String::new() };
            let Some(action) = &prompt.action else {
                return format!("{}{more}", prompt.text);
            };
            // The row's first line names who's asking, so the request doesn't repeat it.
            let name = run.asker();
            let asked = prompt.text.replace(action.as_str(), "");
            let asked = asked.trim();
            let plain = match asked.strip_prefix(name).and_then(|rest| rest.strip_prefix(' ')) {
                Some(rest) => capitalized(rest),
                None => asked.to_owned(),
            };
            // An approval asks as Grok Bot's do: "Allow Codex to run deploy website --prod?"
            return if plain.is_empty() || plain.eq_ignore_ascii_case("wants to run") {
                format!("Allow {name} to run {action}?{more}")
            } else {
                format!("{plain} {action}{more}")
            };
        }
        let others: Vec<&str> = self
            .waiting_on
            .iter()
            .filter(|w| Some(w.member_id.as_str()) != me)
            .map(|w| w.name.as_str())
            .collect();
        if !others.is_empty() {
            return format!("Waiting on {}", others.join(", "));
        }
        let on = |run: &Run| match &run.machine {
            Some(machine) => format!(" on {}", machine.name),
            None => String::new(),
        };
        if section == Section::Done && self.state == "failed"
            && let Some(failed) = self.runs.iter().find(|r| r.state == "failed")
        {
            return format!("{} failed{}", failed.label(), on(failed));
        }
        let shown = match section {
            Section::Working => self
                .runs
                .iter()
                .find(|r| r.state == "working")
                .or_else(|| self.runs.iter().find(|r| r.state == "unknown")),
            _ => None,
        }
        .or(lead);
        let Some(run) = shown else { return String::new() };
        let failed = self.runs.iter().filter(|r| r.state == "failed").count();
        let note = if section == Section::Working && failed > 0 {
            format!("; {failed} of {} runs failed", self.runs.len())
        } else {
            String::new()
        };
        format!("{}{}{note}", run.label(), on(run))
    }
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// A run state's words (lib/states.ts, `STATE_META`).
pub(crate) fn state_label(state: &str) -> &str {
    match state {
        "waiting" => "Waiting",
        "working" => "Working",
        "done" => "Done",
        "failed" => "Failed",
        "stopped" => "Stopped",
        "unknown" => "Status unknown",
        "not_started" => "Not started",
        other => other,
    }
}

pub fn settle(s: &mut Shell, id: &str) {
    let Some(team) = s.team_id().map(str::to_owned) else { return };
    let inbox = &mut s.inbox;
    if let Some(title) = inbox.hold(&team, id, None) {
        inbox.toast = Some(Toast {
            text: format!("Settled “{title}”"),
            undo: vec![id.into()],
            until: inbox.clock + UNDO,
            paused_at: None,
        });
    }
}

/// Every finished row at once, under one toast whose Undo takes them all back.
fn settle_all(s: &mut Shell) {
    let Some(team) = s.team_id().map(str::to_owned) else { return };
    let inbox = &mut s.inbox;
    let ids: Vec<String> = inbox
        .shown(Section::Done)
        .iter()
        .map(|row| row.id().to_owned())
        .collect();
    let held: Vec<String> = ids
        .into_iter()
        .filter(|id| inbox.hold(&team, id, None).is_some())
        .collect();
    if held.is_empty() {
        return;
    }
    inbox.toast = Some(Toast {
        text: settled_all(held.len()),
        undo: held,
        until: inbox.clock + UNDO,
        paused_at: None,
    });
}

/// What the toast says after Settle all.
fn settled_all(n: usize) -> String {
    if n == 1 { "Settled 1 finished task".to_owned() } else { format!("Settled {} finished tasks", grouped(n)) }
}

/// The pointer resting on the toast holds its Undo; leaving gives back the time it rested.
fn hover_toast(s: &mut Shell, inside: bool, tx: &mut Tx) {
    let now = tx.clock();
    let inbox = &mut s.inbox;
    let Some(toast) = inbox.toast.as_mut() else { return };
    if inside {
        toast.paused_at.get_or_insert(now);
    } else if let Some(at) = toast.paused_at.take() {
        let rested = (now - at).max(0.0);
        toast.until += rested;
        for held in inbox.held.iter_mut().filter(|held| toast.undo.contains(&held.id)) {
            held.deadline += rested;
        }
        tx.wake_at(toast.until);
    }
}

fn snooze(s: &mut Shell, id: &str, until: f64) {
    let Some(team) = s.team_id().map(str::to_owned) else { return };
    let inbox = &mut s.inbox;
    inbox.snoozing = None;
    if let Some(title) = inbox.hold(&team, id, Some(until)) {
        inbox.toast = Some(Toast {
            text: format!("Snoozed “{title}” until {}", format_time(until, inbox.now_ms)),
            undo: vec![id.into()],
            until: inbox.clock + UNDO,
            paused_at: None,
        });
    }
}

/// A run's approval that waits on you, as `.decide` in the conversation it reports to, with the
/// run's driver, whose messages it follows.
pub(crate) fn approval_card<'a>(s: &'a Shell, run_id: &str, key: &str) -> Option<(El, Option<&'a str>)> {
    let data = s.inbox.data.as_ref()?;
    let me = data.whose.as_ref().map(|w| w.member_id.as_str());
    data.needs_you.iter().find_map(|row| {
        let ask = row.ask(s, me).filter(|ask| ask.run_id == run_id)?;
        let run = row.runs.iter().find(|run| run.run_id == run_id)?;
        Some((approve::card(&s.approvals, key, &ask, true, me), run.driver.as_ref().map(|d| d.member_id.as_str())))
    })
}

/// The main view's body while the Inbox is open.
pub fn view(s: &Shell) -> El {
    let inbox = &s.inbox;
    let calls = &s.notes;
    let mut body = col().key("inbox").w_full().grow(1.0).min_h(0.0);
    if let Some(problem) = &inbox.problem {
        return body
            .center()
            .padding(24.0)
            .gap(12.0)
            .child(
                text(problem.as_str())
                    .key("inbox/problem")
                    .font(SMALL)
                    .color(color(FAINT))
                    .wrap(),
            )
            .children(s.room.is_some().then(|| {
                button("inbox/retry".into(), "Try again").on_press(crate::shell::reconnect)
            }));
    }
    let Some(data) = &inbox.data else {
        // Before the room's first answer, or with no room to ask.
        return body.child(if s.room.is_some() {
            crate::empty::loading("inbox/loading", "Loading your Inbox\u{2026}")
        } else {
            crate::empty::state(
                "inbox/empty",
                &crate::icons::INBOX,
                "Nothing needs you yet",
                "What agents and teammates need from you lands here, with what's working and what's done. Start by messaging an agent.",
                Some(crate::people::button("inbox/empty/start", "Message an agent", true).on_press(crate::switcher::open)),
            )
        });
    };
    let me = data.whose.as_ref().map(|w| w.member_id.as_str());
    let needs = inbox.shown(Section::NeedsYou);
    let working = inbox.shown(Section::Working);
    let done = inbox.shown(Section::Done);
    let proposals = &data.proposals;
    let mut column = col()
        .key("inbox/column")
        .w_full()
        .max_w(COLUMN_WIDTH)
        // A row settled or snoozed closes up its space and the rows under it slide up.
        .motion(motion::LAYOUT)
        .child(summary(needs.len() + proposals.len(), working.len(), done.len()));
    if !needs.is_empty() || !proposals.is_empty() {
        column = column.child(
            section(s, Section::NeedsYou, &needs, me, proposals.len())
                .children(notes::from_calls(calls, proposals)),
        );
    }
    if !working.is_empty() {
        column = column.child(if inbox.working_open {
            section(s, Section::Working, &working, me, 0)
        } else {
            fold(Section::Working, &working, me)
        });
    }
    if !done.is_empty() {
        column = column.child(if inbox.done_open {
            section(s, Section::Done, &done, me, 0)
        } else {
            fold(Section::Done, &done, me)
        });
    }
    // `.feed`: the column scrolls under the main view's header.
    body = body.child(
        col()
            .key("inbox/feed")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .pt(20.0)
            .px(24.0)
            .pb(8.0)
            .items_center()
            .scroll(rune::ScrollSpec { stick_bottom: false })
            .child(column),
    );
    if let Some(toast) = &inbox.toast {
        body = body.child(
            row()
                .key("inbox/toasts")
                // At the window's top center (lib/session.tsx), over the header's empty middle.
                .pin(Some(0.0), Some(-(HEAD_HEIGHT + 32.0) / 2.0), Some(0.0), None)
                .justify_center()
                .transition(motion::toast())
                .transition_motion(motion::TOAST_IN, motion::TOAST_OUT)
                .child(toast_view(toast)),
        );
    }
    body
}

/// What needs you, in one quiet line over the sections (views/Inbox.tsx, `LinkSays`).
fn summary(needs: usize, working: usize, done: usize) -> El {
    let said = if needs == 0 && done == 0 {
        if working == 0 {
            "You're all caught up. Nothing running.".to_owned()
        } else {
            "You're all caught up.".to_owned()
        }
    } else if needs == 0 {
        let tasks = if done == 1 { "1 task".to_owned() } else { format!("{} tasks", grouped(done)) };
        format!("Nothing needs you. {tasks} ready to settle.")
    } else if needs == 1 {
        "1 thing needs you.".to_owned()
    } else {
        format!("{} things need you.", grouped(needs))
    };
    // `.event`: a quiet centered line.
    row()
        .key("inbox/summary")
        .w_full()
        .my(14.0)
        .justify_center()
        .child(
            text(said)
                .key("inbox/summary/text")
                .font(EVENT_NUM)
                .color(color(MUTED))
                .px(12.0)
                .py(4.0),
        )
}

/// `.row .count`: capped at 99+, so a big count doesn't push its row apart, and at least round,
/// so a single digit isn't a sliver. The real number is still what's read out.
pub(crate) fn count(n: usize) -> El {
    pill(n, text(badge_count(n)).font(TAG_NUM).color(color(ON_PRIMARY)))
}

/// A count the user changes by settling or snoozing: its digits roll, so the change is seen.
fn rolling_count(key: String, n: usize) -> El {
    pill(n, rolling(key, badge_count(n), TAG_NUM, color(ON_PRIMARY)))
}

fn pill(n: usize, said: El) -> El {
    el().label(grouped(n))
        .radius(99.0)
        .fill(color(TEXT))
        .min_w(18.0)
        .px(6.0)
        .py(1.0)
        .center()
        .child(said.a11y_hidden())
}

/// `.btn.sec2`.
pub(crate) fn button(key: String, label: &str) -> El {
    button_with(key, label, text(label).font(STRONG).color(color(TEXT)))
}

/// `.btn.sec2` with the face given: a label that changes, for one.
pub(crate) fn button_with(key: String, label: &str, face: El) -> El {
    let button = row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .h(32.0)
        .px(16.0)
        .center_y()
        .radius(99.0)
        .fill(color(HOVER))
        .hover_fill(color(BUTTON_HOVER))
        .child(face.a11y_hidden());
    pressable(button, false)
}

/// `.iconbtn`, at the size `.sec .iconbtn` gives it.
fn icon_button(key: String, label: &str, glyph: &'static Icon, size: f32) -> El {
    let button = el()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .size(size, size)
        .center()
        .radius(size / 2.0)
        .hover_group()
        .hover_fill(color(HOVER))
        .child(icon(glyph, 18.0).color(color(MUTED)).group_color(color(TEXT)));
    pressable(button, true)
}

/// A section's heading, as the sidebar's `.sec`, over its rows. `more` counts what's added under
/// them: Needs you's proposed tasks.
fn section(s: &Shell, section: Section, rows: &[&Row], me: Option<&str>, more: usize) -> El {
    let inbox = &s.inbox;
    let key = section.key();
    let mut head = row()
        .key(format!("inbox/{key}/head"))
        .w_full()
        .pt(14.0)
        .px(8.0)
        .pb(4.0)
        .gap(6.0)
        .center_y();
    head = if section == Section::NeedsYou {
        // `.decide .need`: what waits on you is in the wait color, with a raised hand.
        head.child(icon(&icons::HAND, 14.0).color(color(WAIT)))
            .child(text(section.label()).font(SECTION).color(color(WAIT)))
    } else {
        head.child(text(section.label()).font(SECTION).color(color(FAINT)))
    };
    head = head.child(rolling_count(format!("inbox/{key}/count"), rows.len() + more)).child(el().grow(1.0));
    if section == Section::Done && rows.len() > 1 {
        head = head.child(
            button("inbox/done/settle-all".into(), "Settle all").on_press(settle_all),
        );
    }
    if section != Section::NeedsYou {
        head = head.child(
            icon_button(format!("inbox/{key}/fold"), "Fold", &icons::CHEVRON_DOWN, 22.0)
                // Folding is at once: the section going while its line comes back would show both.
                .on_press_tx(move |s: &mut Shell, tx: &mut Tx| {
                    match section {
                        Section::Done => s.inbox.done_open = false,
                        _ => s.inbox.working_open = false,
                    }
                    tx.instant();
                }),
        );
    }
    let mut list = col()
        .key(format!("inbox/{key}"))
        .role("group")
        .label(section.label())
        .w_full()
        // Opened from its folded line, it unfolds in place.
        .transition(motion::reveal())
        .transition_motion(motion::REVEAL_IN, motion::REVEAL_OUT)
        .child(head);
    for item in rows {
        list = list.child(row_view(s, section, item, me));
        if inbox.snoozing.as_deref() == Some(item.id()) {
            list = list.child(snooze_choices(section, item, inbox.now_ms));
        }
    }
    list
}

/// A row's mark: its state, in a circle the size of the sidebar's faces (`.av`).
fn mark(section: Section, state: &str) -> El {
    let (glyph, tint) = match (section, state) {
        (Section::NeedsYou, _) => (&icons::HAND, WAIT),
        (_, "done") => (&icons::CHECK, SPEAK),
        (_, "failed") => (&icons::X, LIVE),
        (_, "stopped") => (&icons::X, MUTED),
        _ => (&icons::PLAY, MUTED),
    };
    el().size(36.0, 36.0)
        .center()
        .radius(18.0)
        .fill(color(RAISED))
        .child(icon(glyph, 18.0).color(color(tint)))
}

/// `.bot`: the mark, who or what over why, then its state and what you can do with it.
fn row_view(s: &Shell, section: Section, item: &Row, me: Option<&str>) -> El {
    let inbox = &s.inbox;
    let id = item.id().to_owned();
    let key = format!("inbox/{}/{id}", section.key());
    // A decision starts with who's asking; other work with its task.
    let lead = item.lead(me);
    let who = match (section, lead) {
        (Section::NeedsYou, Some(run)) => run.asker().to_owned(),
        _ => item.title.clone(),
    };
    let mut first = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(text(who).font(STRONG).color(color(TEXT)).truncate());
    if item.unfiled {
        // `.msg .tag`.
        first = first.child(
            el().radius(4.0)
                .fill(color(RAISED))
                .px(6.0)
                .py(1.0)
                .child(text("Unfiled").font(TAG).color(color(MUTED))),
        );
    }
    let reason = item.reason(section, me);
    let words = col()
        .grow(1.0)
        .min_w(0.0)
        .child(first)
        .child(
            text(reason)
                .key(format!("{key}/reason"))
                .font(SMALL)
                .color(color(if section == Section::NeedsYou { WAIT } else { MUTED }))
                .truncate(),
        );
    let state = format!("{} {}", state_label(&item.state), ago(item.changed_at, inbox.now_ms));
    let mut line = row()
        .key(key.clone())
        .role("group")
        .label(item.title.as_str())
        .w_full()
        .min_h(48.0)
        .px(8.0)
        .py(6.0)
        .gap(10.0)
        .center_y()
        .radius(10.0)
        .hover_fill(color(HOVER))
        .child(mark(section, &item.state))
        .child(words)
        .children(
            (section == Section::NeedsYou)
                .then(|| item.ask(s, me))
                .flatten()
                .and_then(|ask| approve::row_buttons(&s.approvals, &key, &ask)),
        )
        .child(text(state).font(SMALL_NUM).color(color(FAINT)))
        // Settled or snoozed, it fades as its space closes up.
        .transition(motion::reveal())
        .transition_motion(motion::REVEAL_IN, motion::REVEAL_OUT);
    if section == Section::NeedsYou {
        // On a decision the question is what to read; its task is the tooltip.
        line = line.help(item.title.as_str());
    }
    if section == Section::Done {
        let settled = id.clone();
        line = line.child(
            button(format!("{key}/settle"), "Settle")
                .on_press(move |s: &mut Shell| settle(s, &settled)),
        );
    }
    if section != Section::NeedsYou {
        let open = inbox.snoozing.as_deref() == Some(id.as_str());
        let mut snooze = icon_button(format!("{key}/snooze"), "Snooze", &icons::CALENDAR_CLOCK, 28.0)
            .checked(open)
            .on_press(move |s: &mut Shell| {
                s.inbox.snoozing = if s.inbox.snoozing.as_deref() == Some(id.as_str()) {
                    None
                } else {
                    Some(id.clone())
                };
            });
        if open {
            snooze = snooze.current(Current::True).fill(color(CURRENT));
        }
        line = line.child(snooze);
    }
    line
}

/// "Snooze until", under the row: in an hour, tomorrow morning or next week, each with its time.
fn snooze_choices(section: Section, item: &Row, now_ms: f64) -> El {
    let id = item.id().to_owned();
    let key = format!("inbox/{}/{id}/snooze", section.key());
    let choices = [
        ("hour", "In 1 hour", Some(now_ms + 60.0 * 60.0 * 1000.0)),
        ("tomorrow", "Tomorrow morning", morning(now_ms, false)),
        ("week", "Next week", morning(now_ms, true)),
    ];
    let mut line = row()
        .key(format!("{key}/choices"))
        .role("group")
        .label("Snooze until")
        .on_escape(|s: &mut Shell, _| s.inbox.snoozing = None)
        .w_full()
        // Under the row's words: past its padding, mark and gap.
        .pl(54.0)
        .pb(8.0)
        .gap(8.0)
        // A narrow window puts the later choices on a second line.
        .flex_wrap()
        .center_y()
        .transition(motion::reveal())
        .transition_motion(motion::REVEAL_IN, motion::REVEAL_OUT)
        .child(text("Snooze until").font(SMALL).color(color(FAINT)));
    for (name, label, until) in choices {
        let Some(until) = until else { continue };
        let id = id.clone();
        let choice = row()
            .key(format!("{key}/{name}"))
            .role("button")
            .label(label)
            .focusable(true)
            .h(32.0)
            .px(16.0)
            .gap(6.0)
            .center_y()
            .radius(99.0)
            .fill(color(HOVER))
            .hover_fill(color(BUTTON_HOVER))
            .on_press(move |s: &mut Shell| snooze(s, &id, until))
            .child(text(label).font(STRONG).color(color(TEXT)).a11y_hidden())
            .child(
                text(format_time(until, now_ms))
                    .font(SMALL_NUM)
                    .color(color(MUTED))
                    .a11y_hidden(),
            );
        line = line.child(pressable(choice, false));
    }
    line
}

/// Working or Done, folded: one line that says how many and whose, and opens the section.
fn fold(section: Section, rows: &[&Row], me: Option<&str>) -> El {
    let key = section.key();
    // Finished isn't always done: what failed or stopped says so, in the failed color.
    let (said, unwell, names) = if section == Section::Done {
        let failed = rows.iter().filter(|r| r.state == "failed").count();
        let stopped = rows.iter().filter(|r| r.state == "stopped").count();
        let word = if failed + stopped > 0 { "finished" } else { "done" };
        let unwell: Vec<String> = [(failed, "failed"), (stopped, "stopped")]
            .into_iter()
            .filter(|(n, _)| *n > 0)
            .map(|(n, word)| format!("{n} {word}"))
            .collect();
        let titles: Vec<&str> = rows.iter().map(|r| r.title.as_str()).collect();
        (format!("{} {word}", grouped(rows.len())), unwell.join(", "), titles.join(", "))
    } else {
        let mut names: Vec<&str> = Vec::new();
        for item in rows {
            let name = item.lead(me).map_or("A run", Run::asker);
            if !names.contains(&name) {
                names.push(name);
            }
        }
        let names = match names.len() {
            0..=2 => names.join(" and "),
            n => format!("{} and {} more", names[..2].join(", "), n - 2),
        };
        (format!("{} working", grouped(rows.len())), String::new(), names)
    };
    let opens = move |s: &mut Shell| match section {
        Section::Done => s.inbox.done_open = true,
        _ => s.inbox.working_open = true,
    };
    let mut line = row()
        .key(format!("inbox/{key}/folded"))
        .w_full()
        .mt(8.0)
        .gap(8.0)
        .center_y()
        // It gives way to its section at once; the section does the moving.
        .transition(Transition::none())
        .child(press_row(
            row()
                .key(format!("inbox/{key}/open"))
                .role("button")
                .label(if section == Section::Done {
                    "Show what's done"
                } else {
                    "Show what's working"
                })
                .expanded(false)
                .focusable(true)
                .grow(1.0)
                .min_w(0.0)
                .min_h(32.0)
                .px(8.0)
                .py(6.0)
                .gap(10.0)
                .center_y()
                .radius(8.0)
                .hover_group()
                .hover_fill(color(HOVER))
                .on_press(opens)
                .child(icon(&icons::CHEVRON_RIGHT, 18.0).color(color(MUTED)).group_color(color(TEXT)))
                .child(
                    row()
                        .child(text(said).font(STRONG).color(color(TEXT)))
                        .children((!unwell.is_empty()).then(|| {
                            text(format!(", {unwell}")).font(STRONG).color(color(LIVE))
                        })),
                )
                .child(text(names).font(SMALL).color(color(MUTED)).truncate().grow(1.0).min_w(0.0)),
        ));
    if section == Section::Done {
        line = line.child(button("inbox/done/settle-all".into(), "Settle all").on_press(settle_all));
    }
    line
}

/// `.receipt`: a raised pill with what was done and, while it can be taken back, Undo.
fn toast_view(toast: &Toast) -> El {
    let mut pill = row()
        .key("inbox/toast")
        .role("status")
        .min_h(32.0)
        .pl(14.0)
        .pr(if toast.undo.is_empty() { 14.0 } else { 4.0 })
        .py(4.0)
        .gap(10.0)
        .center_y()
        .radius(99.0)
        .fill(color(RAISED))
        .border(1.0, color(LINE))
        .on_hover_change(hover_toast)
        .child(text(toast.text.as_str()).key("inbox/toast/text").font(EVENT).color(color(TEXT)));
    if !toast.undo.is_empty() {
        pill = pill.child(pressable(
            row()
                .key("inbox/toast/undo")
                .role("button")
                .label("Undo")
                .focusable(true)
                .h(26.0)
                .px(12.0)
                .center_y()
                .radius(99.0)
                .fill(color(HOVER))
                .hover_fill(color(BUTTON_HOVER))
                .on_press(|s: &mut Shell| s.inbox.undo())
                .child(text("Undo").font(STRONG).color(color(TEXT)).a11y_hidden()),
            false,
        ));
    }
    pill
}

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime};
    use serde_json::Value;

    use super::{poll, show_sample};
    use crate::sample;
    use crate::shell::{Shell, view};

    #[test]
    fn settle_all_counts_its_tasks_in_words_that_fit() {
        assert_eq!(super::settled_all(1), "Settled 1 finished task");
        assert_eq!(super::settled_all(2), "Settled 2 finished tasks");
        assert_eq!(super::settled_all(1284), "Settled 1,284 finished tasks");
    }

    #[test]
    fn ago_gives_the_date_past_a_week() {
        const DAY: f64 = 24.0 * 60.0 * 60.0 * 1000.0;
        let now = super::wall_ms();
        assert_eq!(super::ago(now - 6.0 * DAY, now), "6d");
        assert_eq!(super::ago(now - 40.0 * DAY, now), super::format_time(now - 40.0 * DAY, now));
    }

    #[test]
    fn ago_in_a_sentence_puts_on_before_a_date_rather_than_ago_after_it() {
        const DAY: f64 = 24.0 * 60.0 * 60.0 * 1000.0;
        let now = super::wall_ms();
        assert_eq!(super::ago_said(now, now), "just now");
        assert_eq!(super::ago_said(now - 3.0 * 60_000.0, now), "3m ago");
        assert_eq!(super::ago_said(now - 6.0 * DAY, now), "6d ago");
        assert_eq!(super::ago_said(now - 14.0 * DAY, now), format!("on {}", super::format_time(now - 14.0 * DAY, now)));
    }

    fn inbox() -> Runtime<Shell> {
        let mut state = Shell::default();
        state.teams = sample::teams(&["Nuko Nova"]);
        show_sample(&mut state);
        let mut rt = Runtime::new(state, view, (1920.0, 1080.0), Env::new(true, 1.0));
        rt.poll = Some(poll);
        wait(&mut rt, 0.5);
        rt
    }

    fn wait(rt: &mut Runtime<Shell>, seconds: f64) {
        for _ in 0..(seconds * 60.0).round() as usize {
            rt.frame(1.0 / 60.0);
        }
    }

    fn shown(rt: &Runtime<Shell>, key: &str) -> bool {
        rt.presented(key).is_some()
    }

    fn shown_text(rt: &Runtime<Shell>, key: &str) -> String {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .and_then(|e| e.text)
            .unwrap_or_else(|| panic!("{key} shows no text"))
    }

    #[test]
    fn rows_are_grouped_by_what_they_need_and_working_and_done_open_from_their_line() {
        let mut rt = inbox();
        assert_eq!(shown_text(&rt, "inbox/summary/text"), "2 things need you.");
        assert!(shown(&rt, "inbox/needs-you/t-deploy"));
        assert!(shown(&rt, "inbox/needs-you/t-release"));
        assert_eq!(
            shown_text(&rt, "inbox/needs-you/t-deploy/reason"),
            "Allow Codex to run deploy website --prod?"
        );
        // Working and Done start folded, each one line.
        assert!(shown(&rt, "inbox/working/folded"));
        assert!(shown(&rt, "inbox/done/folded"));
        assert!(!shown(&rt, "inbox/working/t-tests"));
        rt.click("inbox/working/open");
        rt.click("inbox/done/open");
        wait(&mut rt, 0.5);
        assert!(shown(&rt, "inbox/working/t-tests"));
        assert!(shown(&rt, "inbox/working/r-lint"));
        assert!(shown(&rt, "inbox/done/t-tiles"));
        assert!(shown(&rt, "inbox/done/t-audio"));
        rt.click("inbox/working/fold");
        wait(&mut rt, 0.5);
        assert!(!shown(&rt, "inbox/working/t-tests"));
        assert!(shown(&rt, "inbox/working/folded"));
    }

    #[test]
    fn settle_hides_the_row_until_undo_and_sends_once_undo_runs_out() {
        let mut rt = inbox();
        rt.click("inbox/done/open");
        wait(&mut rt, 0.5);
        rt.click("inbox/done/t-tiles/settle");
        wait(&mut rt, 0.5);
        assert!(!shown(&rt, "inbox/done/t-tiles"));
        assert_eq!(shown_text(&rt, "inbox/toast/text"), "Settled “Swap in the new tile set”");
        rt.click("inbox/toast/undo");
        wait(&mut rt, 0.5);
        assert!(shown(&rt, "inbox/done/t-tiles"));
        assert!(!shown(&rt, "inbox/toast"));

        rt.click("inbox/done/t-tiles/settle");
        wait(&mut rt, 6.5);
        // Past its Undo the settle is on its way: the toast is gone and the row stays hidden.
        assert!(!shown(&rt, "inbox/toast"));
        assert!(!shown(&rt, "inbox/done/t-tiles"));
        assert!(rt.state.inbox.held.iter().all(|held| held.sending));
    }

    #[test]
    fn a_toast_under_the_pointer_holds_its_undo() {
        let mut rt = inbox();
        rt.click("inbox/done/open");
        wait(&mut rt, 0.5);
        rt.click("inbox/done/t-tiles/settle");
        wait(&mut rt, 0.5);
        let ([x, y, w, h], _) = rt.presented("inbox/toast").expect("the toast is shown");
        rt.pointer_move(x + w / 4.0, y + h / 2.0);
        wait(&mut rt, 8.0);
        // Long past its six seconds, it waits while someone reads it.
        assert!(shown(&rt, "inbox/toast"));
        assert!(rt.state.inbox.held.iter().all(|held| !held.sending));
        rt.pointer_leave();
        wait(&mut rt, 3.0);
        assert!(shown(&rt, "inbox/toast"));
        wait(&mut rt, 3.5);
        assert!(!shown(&rt, "inbox/toast"));
        assert!(rt.state.inbox.held.iter().all(|held| held.sending));
    }

    #[test]
    fn settle_all_takes_every_finished_row_under_one_undo() {
        let mut rt = inbox();
        rt.click("inbox/done/settle-all");
        wait(&mut rt, 0.5);
        assert!(!shown(&rt, "inbox/done/folded"));
        assert_eq!(shown_text(&rt, "inbox/toast/text"), "Settled 2 finished tasks");
        assert_eq!(
            shown_text(&rt, "inbox/summary/text"),
            "2 things need you."
        );
        rt.click("inbox/toast/undo");
        wait(&mut rt, 0.5);
        assert!(shown(&rt, "inbox/done/folded"));
    }

    #[test]
    fn snooze_offers_three_times_and_hides_the_row_until_then() {
        let mut rt = inbox();
        rt.click("inbox/working/open");
        wait(&mut rt, 0.5);
        rt.click("inbox/working/t-tests/snooze");
        wait(&mut rt, 0.5);
        for choice in ["hour", "tomorrow", "week"] {
            assert!(shown(&rt, &format!("inbox/working/t-tests/snooze/{choice}")));
        }
        rt.click("inbox/working/t-tests/snooze/hour");
        wait(&mut rt, 0.5);
        assert!(!shown(&rt, "inbox/working/t-tests"));
        assert!(!shown(&rt, "inbox/working/t-tests/snooze/hour"));
        let said = shown_text(&rt, "inbox/toast/text");
        assert!(said.starts_with("Snoozed “Write level tests” until "), "{said}");
        let held = &rt.state.inbox.held[0];
        assert_eq!(held.function, "inbox.snooze");
        let until = held.args["until"].as_f64().unwrap();
        let hour = until - rt.state.inbox.now_ms;
        assert!((3_590_000.0..=3_600_000.0).contains(&hour), "{hour}");
    }

    #[test]
    fn a_row_that_changes_while_its_settle_waits_comes_back_and_says_so() {
        let mut rt = inbox();
        rt.click("inbox/done/open");
        wait(&mut rt, 0.5);
        rt.click("inbox/done/t-tiles/settle");
        wait(&mut rt, 0.5);
        let mut changed = sample::inbox(rt.state.inbox.now_ms);
        changed["done"][0]["changedAt"] = Value::from(rt.state.inbox.now_ms);
        // As the room's live answer arrives.
        rt.update(|s, _| s.inbox.apply(Ok(changed)));
        wait(&mut rt, 0.5);
        assert!(shown(&rt, "inbox/done/t-tiles"));
        assert_eq!(
            shown_text(&rt, "inbox/toast/text"),
            "“Swap in the new tile set” changed, so it wasn't settled."
        );
    }
}
