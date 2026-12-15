//! An agent's computer, as the mockup's side panel draws it (`#computerView`): while the agent in
//! the open conversation drives a run on a machine, its terminal's screen, where the run stands
//! and on which machine, Take over (the run's shared terminal, in the main view) or Hand back once
//! you hold its keyboard, and what the run is. Shown beside the conversation when the window
//! leaves room for it, and from the header's dot at any size.

use std::f32::consts::PI;

use rune::{Color, El, ScrollSpec, TextStyle, col, el, icon, rich, row, text};
use serde::Deserialize;
use serde_json::Value;

use super::{Agents, LiveRun, team_args, view::open_agent};
use crate::cat::Cat;
use crate::icons;
use crate::inbox::{format_time, state_label, wall_ms};
use crate::look::{
    BUTTON_HOVER, HEAD_HEIGHT, HOVER, LINE, LIVE, MUTED, PANEL_WIDTH, SIDEBAR, SMALL, SPEAK, STRONG, TEXT, TITLE,
    color,
};
use crate::room::{Answer, Watch};
use crate::runs::{self, BACKGROUND, FOREGROUND, Screen, kv};
use crate::shell::{Shell, icon_button};

/// `.term pre`: 12 px mono at a 1.6 line height.
const PREVIEW: TextStyle = TextStyle::new(12.0, 400.0).lh(12.0 * 1.6).mono();
/// `.scap`: 12.5 px.
const CAPTION: TextStyle = TextStyle::new(12.5, 400.0).lh(12.5 * 1.45);
/// `.screen`: the panel's body width (`.pbody` pads 20 a side) at 16:10.
const SCREEN_WIDTH: f32 = PANEL_WIDTH - 40.0;
const SCREEN_HEIGHT: f32 = SCREEN_WIDTH * 10.0 / 16.0;
/// `.term pre`'s `min-height: 132px` holds six of its lines; the preview shows the newest that fit.
const PREVIEW_LINES: usize = 6;

pub(super) struct Computer {
    agent: String,
    run_id: String,
    /// The run's shared terminal (`runs.get`), which the preview draws and Take over opens.
    terminal_id: Option<String>,
    screen: Screen,
    /// The last output chunk drawn; the output watch asks for what comes after it.
    after_seq: f64,
    /// Shown or hidden from its Close or the header's dot; until then, shown when it fits beside.
    shown: Option<bool>,
    /// A hand back on its way to the room.
    handing_back: bool,
    /// What the room last refused.
    problem: Option<String>,
    _run: Option<Watch>,
    _output: Option<Watch>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RunView {
    terminal_id: Option<String>,
}

#[derive(Deserialize)]
struct Output {
    chunks: Vec<Chunk>,
}

#[derive(Deserialize)]
struct Chunk {
    seq: f64,
    data: String,
}

impl Agents {
    /// The live run that is `agent`'s computer: the one it drives on a machine, its working one
    /// first. Once you take the wheel the run is yours to drive, and it stays the agent's computer
    /// for as long as it's live.
    fn computer_run(&self, agent: &str) -> Option<&LiveRun> {
        let kept = self.computer.as_ref().filter(|c| c.agent == agent).map(|c| c.run_id.as_str());
        if let Some(run) = kept.and_then(|id| self.live.iter().find(|r| r.run_id == id)) {
            return Some(run);
        }
        let driven =
            || self.live.iter().filter(move |r| r.machine.is_some() && r.driver.as_ref().is_some_and(|d| d.member_id == agent));
        driven().find(|r| r.state == "working").or_else(|| driven().next())
    }

    /// Whether the header's dot shows the panel.
    pub(super) fn computer_shown(&self, agent: &str, docked: bool) -> bool {
        self.computer.as_ref().is_some_and(|c| c.agent == agent && c.shown.unwrap_or(docked))
    }
}

/// Follows the open conversation's agent's computer: its run's terminal and that terminal's output.
pub(super) fn follow(s: &mut Shell) {
    let want = s.chat.open_agent().and_then(|(agent, _)| {
        s.agents.computer_run(agent).map(|run| (agent.to_owned(), run.run_id.clone()))
    });
    let have = s.agents.computer.as_ref().map(|c| (c.agent.clone(), c.run_id.clone()));
    if want == have {
        return;
    }
    s.agents.computer = want.map(|(agent, run_id)| {
        let watch = s.room.as_ref().zip(s.team_id()).map(|(room, team)| {
            let mut args = team_args(team);
            args.insert("runId".into(), Value::String(run_id.clone()));
            let mine = run_id.clone();
            room.watch("runs.get", args, move |s, _, answer| {
                if s.agents.computer.as_ref().is_some_and(|c| c.run_id == mine) {
                    apply_run(s, answer);
                }
            })
        });
        Computer {
            agent,
            run_id,
            terminal_id: None,
            screen: Screen::default(),
            after_seq: 0.0,
            shown: None,
            handing_back: false,
            problem: None,
            _run: watch,
            _output: None,
        }
    });
}

/// Takes `runs.get`'s answer: a run that has its terminal now starts drawing it.
fn apply_run(s: &mut Shell, answer: Answer) {
    let terminal = answer
        .and_then(|v| serde_json::from_value::<Option<RunView>>(v).map_err(|e| e.to_string()))
        .ok()
        .flatten()
        .and_then(|run| run.terminal_id);
    let Some(computer) = &mut s.agents.computer else { return };
    if computer.terminal_id == terminal {
        return;
    }
    computer.terminal_id = terminal;
    computer.screen = Screen::default();
    computer.after_seq = 0.0;
    computer._output = None;
    watch_output(s);
}

/// Watches the terminal's output after the last chunk drawn, and again from there each time an
/// answer draws more, as the terminal view does.
fn watch_output(s: &mut Shell) {
    let Some(computer) = &s.agents.computer else { return };
    let Some(terminal) = computer.terminal_id.clone() else { return };
    let after = computer.after_seq;
    let (Some(room), Some(team)) = (&s.room, s.team_id()) else { return };
    let mut args = team_args(team);
    args.insert("terminalId".into(), Value::String(terminal.clone()));
    args.insert("afterSeq".into(), Value::from(after));
    let watch = room.watch("terminals.output", args, move |s, _, answer| {
        let Some(computer) = s.agents.computer.as_mut().filter(|c| c.terminal_id.as_deref() == Some(terminal.as_str()))
        else {
            return;
        };
        if computer.apply_output(answer) {
            watch_output(s);
        }
    });
    if let Some(computer) = &mut s.agents.computer {
        computer._output = Some(watch);
    }
}

impl Computer {
    /// Draws the chunks it hasn't drawn; true when it drew any.
    fn apply_output(&mut self, answer: Answer) -> bool {
        let Ok(output) = answer.and_then(|v| serde_json::from_value::<Output>(v).map_err(|e| e.to_string())) else {
            return false;
        };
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

/// Shows or hides the panel, from the header's dot.
pub(super) fn toggle(s: &mut Shell, docked: bool) {
    if let Some(computer) = &mut s.agents.computer {
        computer.shown = Some(!computer.shown.unwrap_or(docked));
    }
}

fn close(s: &mut Shell) {
    if let Some(computer) = &mut s.agents.computer {
        computer.shown = Some(false);
    }
}

/// The run's terminal in the main view, where you take control or ask for it as its access allows.
fn take_over(s: &mut Shell) {
    let Some(terminal) = s.agents.computer.as_ref().and_then(|c| c.terminal_id.clone()) else { return };
    runs::open_terminal(s, &terminal);
}

/// Passes the terminal's keyboard back to the agent (`terminals.passWheel`).
fn hand_back(s: &mut Shell) {
    let Some(computer) = &s.agents.computer else { return };
    let Some(terminal) = computer.terminal_id.clone() else { return };
    if computer.handing_back {
        return;
    }
    let agent = computer.agent.clone();
    let (Some(room), Some(team)) = (&s.room, s.team_id()) else { return };
    let mut args = team_args(team);
    args.insert("terminalId".into(), Value::String(terminal));
    args.insert("to".into(), Value::String(agent));
    room.call("terminals.passWheel", args, |s, _, answer| {
        if let Some(computer) = &mut s.agents.computer {
            computer.handing_back = false;
            computer.problem = answer.err();
        }
    });
    if let Some(computer) = &mut s.agents.computer {
        computer.handing_back = true;
        computer.problem = None;
    }
}

/// You, in the team on screen.
fn me(s: &Shell) -> Option<&str> {
    s.teams.get(s.team).and_then(|team| team.me.as_deref())
}

/// The side panel with the open conversation's agent's computer, when it's shown.
pub fn panel(s: &Shell, docked: bool) -> Option<El> {
    let agent = open_agent(s)?;
    // A task in the panel keeps it.
    if crate::work::panel_open(s) || !s.agents.computer_shown(agent.member_id, docked) {
        return None;
    }
    let computer = s.agents.computer.as_ref()?;
    let run = s.agents.computer_run(agent.member_id)?;
    let tint = Cat::of(agent.member_id, agent.name).color();
    let title = format!("{}'s computer", agent.name);
    let head = row()
        .key("computer/head")
        .w_full()
        .h(HEAD_HEIGHT)
        .pl(20.0)
        .pr(12.0)
        .gap(8.0)
        .center_y()
        .child(icon(&icons::MONITOR, 18.0).color(color(TEXT)))
        .child(text(title.as_str()).key("computer/title").font(TITLE).color(color(TEXT)).truncate().grow(1.0).min_w(0.0))
        .child(icon_button("computer/close", "Close panel", &icons::X, 28.0).on_press(close));
    let mut body = col()
        .key("computer/body")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(20.0)
        .pb(20.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(screen(computer))
        .child(caption(run, tint));
    if computer.terminal_id.is_some() {
        let yours = me(s).is_some_and(|me| run.driver.as_ref().is_some_and(|d| d.member_id == me));
        body = body.child(if yours { hand_back_button(agent.name, computer.handing_back) } else { take_over_button() });
    }
    if let Some(problem) = &computer.problem {
        body = body.child(text(problem.as_str()).key("computer/problem").font(SMALL).color(color(LIVE)).wrap().pt(10.0));
    }
    body = body.child(facts(run));
    Some(
        col()
            .key("panel")
            .role("complementary")
            .label(title)
            .w(PANEL_WIDTH)
            .h_full()
            .fill(color(SIDEBAR))
            .border_sides([0.0, 0.0, 0.0, 1.0], color(LINE))
            // Escape closes it, as it does the other side panels.
            .on_escape(|s: &mut Shell, _| close(s))
            .child(head)
            .child(body),
    )
}

/// `.screen` with its `.term`: the terminal's newest lines in a window over a dark gradient.
fn screen(computer: &Computer) -> El {
    let mut lines = computer.screen.lines(false);
    while lines.last().is_some_and(|line| line.text.trim().is_empty()) {
        lines.pop();
    }
    let newest = lines.split_off(lines.len().saturating_sub(PREVIEW_LINES));
    let dots = (0..3).map(|_| el().size(8.0, 8.0).radius(4.0).fill(color(0x3a3a40)));
    let bar = row()
        .w_full()
        .h(22.0)
        .px(10.0)
        .gap(6.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], color(0x1d1d22))
        .children(dots);
    let pre = col().key("computer/screen/lines").w_full().px(12.0).py(10.0).min_h(132.0).children(
        newest.into_iter().enumerate().map(|(i, line)| {
            rich(line.text, line.spans)
                .key(format!("computer/screen/{i}"))
                .font(PREVIEW)
                .color(color(FOREGROUND))
                .truncate()
        }),
    );
    let term = col()
        .w(SCREEN_WIDTH * 0.84)
        .radius(8.0)
        .fill(color(BACKGROUND))
        .shadow(8.0, 24.0, Color { a: 0.45, ..color(0x000000) })
        .child(bar)
        .child(pre);
    el().key("computer/screen")
        .role("img")
        .label("The agent's terminal")
        .w(SCREEN_WIDTH)
        .h(SCREEN_HEIGHT)
        .radius(12.0)
        .center()
        .fill(color(0x141418))
        // `linear-gradient(160deg, #26262e 0%, #141418 55%, #1d1d24 100%)`.
        .linear_gradient(160.0 * PI / 180.0, [(0.0, color(0x26262e)), (0.55, color(0x141418)), (1.0, color(0x1d1d24))])
        .child(term)
}

/// `.scap`: where the run stands, with a dot in the agent's color (the speak color once done), and
/// the machine it runs on.
fn caption(run: &LiveRun, tint: u32) -> El {
    let dot = if run.state == "done" { SPEAK } else { tint };
    row()
        .key("computer/caption")
        .w_full()
        .mt(10.0)
        .px(2.0)
        .mb(14.0)
        .gap(6.0)
        .center_y()
        .child(el().size(8.0, 8.0).radius(4.0).fill(color(dot)))
        .child(text(state_label(&run.state)).key("computer/state").font(CAPTION).color(color(TEXT)))
        .child(el().grow(1.0))
        .children(run.machine.as_ref().map(|machine| {
            text(machine.name.as_str()).key("computer/machine").font(CAPTION).color(color(MUTED)).truncate().min_w(0.0)
        }))
}

/// `.btn.sec2.wide`: the full width, its icon before its words.
fn wide_button(key: &str, label: &str, glyph: &'static rune::Icon) -> El {
    row()
        .key(key.to_owned())
        .role("button")
        .label(label)
        .focusable(true)
        .w_full()
        .h(32.0)
        .px(16.0)
        .gap(6.0)
        .center()
        .radius(99.0)
        .fill(color(HOVER))
        .hover_fill(color(BUTTON_HOVER))
        .child(icon(glyph, 16.0).color(color(TEXT)))
        .child(text(label).font(STRONG).color(color(TEXT)).a11y_hidden())
}

fn take_over_button() -> El {
    wide_button("computer/take", "Take over", &icons::MOUSE_POINTER).on_press(take_over)
}

fn hand_back_button(name: &str, pending: bool) -> El {
    let button = wide_button("computer/hand-back", &format!("Hand back to {name}"), &icons::UNDO);
    if pending { button.disabled(true) } else { button.on_press(hand_back) }
}

/// `.ptitle` "This run" over its `.kv` facts: the task, and when it started and for whom.
fn facts(run: &LiveRun) -> El {
    let task = run.task.as_ref().map(|t| t.title.as_str()).or(run.title.as_deref());
    let mut started = format_time(run.started_at, wall_ms());
    if let Some(person) = &run.accountable {
        started = format!("{started} by {}", person.name);
    }
    col()
        .key("computer/facts")
        .w_full()
        .child(text("This run").font(STRONG).color(color(TEXT)).mt(22.0).mx(2.0).mb(8.0))
        .children(task.map(|task| kv("Task", text(task).key("computer/task"))))
        .child(kv("Started", text(started).key("computer/started")))
}

/// Opens the sample conversation with Codex with its computer drawing the sample terminal, for
/// headless renders and tests.
pub fn show_sample(s: &mut Shell) {
    super::show_sample(s);
    follow(s);
    if let Some(computer) = &mut s.agents.computer {
        computer.terminal_id = Some("term-deploy".into());
        computer.apply_output(Ok(crate::sample::terminal_output()));
    }
}
