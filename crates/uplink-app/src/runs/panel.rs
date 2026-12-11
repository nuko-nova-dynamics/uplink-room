//! The side panel with a run open, as the mockup's `.panel`: where the run stands, what it waits
//! on with Allow once and Deny, Open terminal and Stop, then what it is and who's in control.

use rune::{El, ScrollSpec, Span, col, el, icon, rich, row, text};

use super::{OpenRun, Run, close_run, me, open_terminal};
use crate::icons;
use crate::inbox::{button, format_time, harness_label, state_label, wall_ms};
use crate::look::{
    BODY, FAINT, HEAD_HEIGHT, HOVER, LINE, LIVE, MUTED, ON_PRIMARY, PANEL_WIDTH, PRIMARY,
    RAISED, SIDEBAR, SMALL, SPEAK, STRONG, TAG, TEXT, TITLE, WAIT, color,
};
use crate::shell::{Shell, icon_button};

/// `.decide .lbl`: 12 px at 600.
const NEEDS_YOU: rune::TextStyle = rune::TextStyle { weight: 600.0, ..SMALL };

/// The mockup's red, for what failed (`.kv` Changes, "−37").
pub(crate) const FAILED: u32 = 0xf2868b;

/// The side panel for the open run.
pub fn panel(s: &Shell) -> Option<El> {
    let open = s.runs.run.as_ref()?;
    let title = open.run.as_ref().map_or_else(|| "Run".to_owned(), title);
    let head = row()
        .key("run/head")
        .w_full()
        .h(HEAD_HEIGHT)
        .pl(20.0)
        .pr(12.0)
        .gap(8.0)
        .center_y()
        .child(icon(&icons::TERMINAL, 18.0).color(color(TEXT)))
        .child(text(title).key("run/title").font(TITLE).color(color(TEXT)).truncate().grow(1.0).min_w(0.0))
        .child(icon_button("run/close", "Close run", &icons::X, 28.0).on_press(close_run));
    let panel = col()
        .key("panel")
        .role("complementary")
        .label("Run")
        .w(PANEL_WIDTH)
        .h_full()
        .fill(color(SIDEBAR))
        .border_sides([0.0, 0.0, 0.0, 1.0], color(LINE))
        .child(head);
    let Some(run) = &open.run else {
        return Some(panel.children(open.problem.as_deref().map(problem)));
    };
    let offline = s.runs.machine_offline(run.machine.as_ref().map(|m| m.machine_id.as_str()));
    let mine = me(s).is_some_and(|me| run.driver.as_ref().is_some_and(|d| d.member_id == me));
    // `.pbody`.
    let mut body = col()
        .key("run/body")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(20.0)
        .pb(20.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(state_line(run, offline));
    if !stop_pending(run) && run.state == "waiting"
        && let Some(prompt) = decide(open, run, mine, offline)
    {
        body = body.child(prompt);
    }
    if run.state == "failed" && run.a2a.is_none()
        && let Some(why) = run.fail_reason.as_deref().and_then(fail_text)
    {
        body = body.child(text(why).key("run/failed").font(BODY).color(color(FAILED)).wrap().pt(12.0));
    }
    if let Some(detail) = stop_detail(run) {
        body = body.child(text(detail).key("run/stop-detail").font(SMALL).color(color(MUTED)).wrap().pt(10.0));
    }
    body = body.child(actions(open, run, offline));
    body = body.child(facts(s, run));
    Some(panel.child(body.children(open.problem.as_deref().map(problem))))
}

fn problem(said: &str) -> El {
    text(said).key("run/problem").font(SMALL).color(color(LIVE)).wrap().pt(12.0)
}

/// What to call a run: its title, else what runs it.
fn title(run: &Run) -> String {
    match &run.title {
        Some(title) if !title.is_empty() => title.clone(),
        _ => format!("{} run", label(run)),
    }
}

fn label(run: &Run) -> &str {
    run.a2a.as_ref().or(run.given.as_ref()).map_or_else(|| harness_label(&run.harness), |sent| sent.agent.name.as_str())
}

pub(super) fn stop_pending(run: &Run) -> bool {
    run.stop_confirmation.as_deref() == Some("pending")
}

fn finished(run: &Run) -> bool {
    matches!(run.state.as_str(), "done" | "failed" | "stopped")
}

/// Where the run stands, with how long it's been at it (lib/work.ts, `showRun`).
fn state_line(run: &Run, offline: bool) -> El {
    let now = wall_ms();
    let (said, time, tint) = if stop_pending(run) {
        let said = if offline { "Stop pending, machine offline" } else { "Stopping…" };
        (said.to_owned(), String::new(), MUTED)
    } else if offline && run.state == "waiting" {
        // Nobody can answer a run whose machine is offline, so it waits quietly, not in amber.
        ("Waiting, machine offline".into(), ago(run.state_changed_at, now), MUTED)
    } else if offline && run.state == "working" {
        ("Working, machine offline".into(), ago(run.state_changed_at, now), MUTED)
    } else {
        match run.state.as_str() {
            "working" => ("Working".into(), clock(run.started_at, now), TEXT),
            "waiting" => ("Waiting".into(), ago(run.state_changed_at, now), WAIT),
            state => {
                let tint = match state {
                    "done" => SPEAK,
                    "failed" => FAILED,
                    _ => MUTED,
                };
                (state_label(state).to_owned(), format_time(run.ended_at.unwrap_or(run.state_changed_at), now), tint)
            }
        }
    };
    let mut line = row()
        .key("run/state")
        .w_full()
        .pt(4.0)
        .gap(8.0)
        .center_y()
        .child(text(said).key("run/state/said").font(STRONG).color(color(tint)))
        .child(text(time).font(BODY).color(color(FAINT)));
    if run.task_id.is_none() {
        line = line.child(tag("Unfiled"));
    }
    line
}

fn tag(said: &str) -> El {
    row()
        .px(6.0)
        .py(1.0)
        .radius(6.0)
        .fill(color(HOVER))
        .child(text(said).font(TAG).color(color(MUTED)))
}

/// "3m" since then (lib/format.ts, `ago`).
fn ago(ms: f64, now: f64) -> String {
    crate::inbox::ago(ms, now)
}

/// A running run's timer: "04:12" under an hour, then "4h 51m" (lib/work.ts, `runClock`).
fn clock(since: f64, now: f64) -> String {
    let seconds = ((now - since).max(0.0) / 1000.0).floor() as u64;
    let minutes = seconds / 60;
    if minutes < 60 {
        format!("{minutes:02}:{:02}", seconds % 60)
    } else {
        format!("{}h {}m", minutes / 60, minutes % 60)
    }
}

/// `.decide`: what the run waits on, and for its driver, Allow once and Deny.
fn decide(open: &OpenRun, run: &Run, mine: bool, offline: bool) -> Option<El> {
    let prompt = run.prompt.as_ref()?;
    let approval = prompt.kind.as_deref() == Some("approval") && run.a2a.is_none();
    let question = match prompt.action.as_deref().filter(|a| !a.is_empty()) {
        Some(action) => {
            let rest = prompt.text.replace(action, "");
            let rest = match rest.trim() {
                "" => "Wants to run",
                rest => rest,
            };
            let said = format!("{rest} {action}");
            let code = Span { color: Some(color(TEXT)), ..Span::new(rest.len() + 1, said.len()) }.mono().bold();
            rich(said, vec![code])
        }
        None => text(prompt.text.as_str()),
    };
    let mut decide = col()
        .key("run/decide")
        .w_full()
        .mt(14.0)
        .px(16.0)
        .py(14.0)
        .radius(14.0)
        .fill(color(RAISED))
        .border(1.0, color(LINE));
    let answerable = approval && mine;
    if answerable && !offline {
        decide = decide.child(
            row()
                .mb(8.0)
                .gap(6.0)
                .center_y()
                .child(icon(&icons::HAND, 14.0).color(color(WAIT)))
                .child(text("Needs you").font(NEEDS_YOU).color(color(WAIT))),
        );
    }
    decide = decide.child(
        row()
            .w_full()
            .gap(12.0)
            .center_y()
            .child(
                el().size(32.0, 32.0)
                    .center()
                    .radius(8.0)
                    .fill(color(HOVER))
                    .child(icon(&icons::TERMINAL, 18.0).color(color(TEXT))),
            )
            .child(question.key("run/question").font(BODY).color(color(TEXT)).wrap().grow(1.0).min_w(0.0)),
    );
    if !answerable {
        return Some(decide);
    }
    let machine = run.machine.as_ref().map_or("Its machine", |m| m.name.as_str());
    let delivery = run
        .approval_attempt
        .as_ref()
        .filter(|attempt| Some(&attempt.prompt_id) == prompt.prompt_id.as_ref())
        .map(|attempt| attempt.status.as_str());
    let hint = |said: String, tint: u32| text(said).key("run/decide/hint").font(SMALL).color(color(tint)).wrap().mt(10.0).ml(44.0);
    if let Some(locked) = delivery.and_then(locked_detail) {
        return Some(decide.child(hint(locked.into(), MUTED)));
    }
    if offline {
        return Some(decide.child(hint(format!("{machine} is offline, so an answer can't reach it."), MUTED)));
    }
    if let (true, Some(last)) = (delivery == Some("pending") || open.answering, &run.last_answer) {
        let who = if last.by.member_id == run.driver.as_ref().map_or("", |d| d.member_id.as_str()) { "You" } else { last.by.name.as_str() };
        let verb = if last.answer == "allow" { "allowed" } else { "denied" };
        return Some(decide.child(hint(format!("{who} {verb} it. Waiting on {machine}."), MUTED)));
    }
    if let Some(failed) = delivery.and_then(failed_detail) {
        decide = decide.child(hint(failed.into(), FAILED));
    }
    let mut deny = button("run/deny".into(), "Deny");
    let mut allow = primary("run/allow", "Allow once");
    if !open.answering {
        deny = deny.on_press(|s: &mut Shell| super::answer(s, false));
        allow = allow.on_press(|s: &mut Shell| super::answer(s, true));
    }
    Some(decide.child(row().key("run/decide/buttons").w_full().mt(12.0).gap(8.0).justify_end().child(deny).child(allow)))
}

/// An answer that's on its way or settled elsewhere: no second answer can go (lib/work.ts,
/// `answerDetail` and `answerLocked`).
fn locked_detail(status: &str) -> Option<&'static str> {
    match status {
        "delivered" => Some("T3 Code accepted the answer. Room hasn't verified that the coding agent received it."),
        "unknown" => Some("Couldn't confirm delivery. Check it in T3 Code. Room can't take a second answer for this prompt."),
        "obsolete" => Some("This approval changed in T3 Code. Check the current prompt there."),
        _ => None,
    }
}

/// An answer that didn't arrive, which can be tried again.
fn failed_detail(status: &str) -> Option<&'static str> {
    match status {
        "refused" => Some("T3 Code refused the answer."),
        "unavailable" => Some("Couldn't reach T3 Code with your answer."),
        _ => None,
    }
}

/// What the machine reported about a stop (lib/work.ts, `stopStatusDetail`).
fn stop_detail(run: &Run) -> Option<&'static str> {
    if run.state == "stopped" && run.stop_confirmation.as_deref() == Some("unverified") {
        return Some("The machine hasn’t confirmed this run ended.");
    }
    if stop_pending(run) {
        return Some("Waiting for the machine to confirm the stop.");
    }
    match run.stop_failure.as_deref()? {
        "refused" => Some("The harness refused to stop this run."),
        "unavailable" => Some("The bridge couldn’t send the stop to the harness."),
        "not_confirmed" => Some("The machine did not confirm the stop."),
        _ => None,
    }
}

/// Plain words for why a run didn't start (lib/work.ts, `START_FAIL_TEXT` and `failText`).
pub(super) fn fail_text(reason: &str) -> Option<String> {
    let reason = reason.trim();
    if reason.is_empty() {
        return None;
    }
    let (code, detail) = reason.split_once(": ").unwrap_or((reason, ""));
    let known = match code.trim() {
        "sharing_stopped" => "Sharing is stopped on its machine.",
        "owner_only" => "Its machine's own limit is below Ask for control, so it takes runs only from whoever it belongs to and their agents.",
        "t3_not_paired" => "T3 Code isn't paired with the bridge on its machine.",
        "t3_unavailable" => "T3 Code isn't running on its machine.",
        "t3_auth" => "T3 Code refused the bridge's sign-in.",
        "project_not_registered" => "The repo isn't a project in T3 Code on its machine.",
        "harness_disabled" => "That harness is turned off in T3 Code.",
        "mode_unsupported" => "T3 Code can't run that harness this way.",
        "launch_failed" => "T3 Code couldn't start the thread.",
        _ => return Some(reason.to_owned()),
    };
    Some(match detail.trim() {
        "" => known.to_owned(),
        detail => format!("{known} {detail}"),
    })
}

/// Open terminal, and Stop (Mark stopped while the machine is offline) until the run is over.
fn actions(open: &OpenRun, run: &Run, offline: bool) -> El {
    let mut actions = row().key("run/actions").w_full().pt(14.0).gap(8.0).center_y();
    if let Some(terminal) = run.terminal_id.clone() {
        actions = actions.child(
            button("run/open-terminal".into(), "Open terminal")
                .grow(1.0)
                .justify_center()
                .on_press(move |s: &mut Shell| open_terminal(s, &terminal)),
        );
    }
    if let Some(space) = run.space_id.clone() {
        actions = actions.child(
            super::with_icon("run/open-space", "Open Space", &icons::COMPUTER, true)
                .grow(1.0)
                .justify_center()
                .on_press(move |s: &mut Shell| crate::spaces::open_space(s, &space)),
        );
    }
    if !finished(run) && run.a2a.is_none() && run.harness != "a2a" && !stop_pending(run) {
        let (said, why) = if offline {
            let machine = run.machine.as_ref().map_or("Its machine", |m| m.name.as_str());
            ("Mark stopped", format!("{machine} is offline. The run is marked stopped here, and the machine gets the stop when its bridge is back."))
        } else {
            ("Stop", "Asks the machine to stop this run.".to_owned())
        };
        let mut stop = button("run/stop".into(), said).help(why);
        if !open.stopping {
            stop = stop.on_press(super::stop);
        }
        actions = actions.child(stop);
    }
    actions
}

/// `.ptitle` "This run" over its `.kv` facts.
fn facts(s: &Shell, run: &Run) -> El {
    let tool = match (&run.a2a, &run.thread_ref, run.joined) {
        (Some(sent), _, _) => sent.agent.name.clone(),
        (None, Some(_), _) => format!("{} (T3 Code thread)", harness_label(&run.harness)),
        (None, None, true) => format!("{} (joined)", harness_label(&run.harness)),
        (None, None, false) => harness_label(&run.harness).to_owned(),
    };
    let me = me(s);
    let control = match &run.driver {
        Some(driver) if Some(&driver.member_id) == me.as_ref() => format!("{} (you)", driver.name),
        Some(driver) => driver.name.clone(),
        None => "Nobody".into(),
    };
    let mut facts = col()
        .key("run/facts")
        .w_full()
        .child(text("This run").font(STRONG).color(color(TEXT)).mt(22.0).mx(2.0).mb(8.0))
        .child(kv(if run.a2a.is_some() { "Agent" } else { "Coding tool" }, text(tool)));
    if let Some(machine) = &run.machine {
        facts = facts.child(kv("Machine", text(machine.name.as_str()).font(BODY.mono())));
    }
    if let Some(repo) = &run.repo {
        facts = facts.child(kv("Repo", text(repo.as_str())));
    }
    facts
        .child(kv("Started", text(format_time(run.started_at, wall_ms()))))
        .child(kv("In control", text(control)).key("run/in-control"))
}

/// `.kv`: a muted name on the left, its value on the right.
fn kv(name: &str, value: El) -> El {
    row()
        .w_full()
        .py(8.0)
        .px(2.0)
        .gap(10.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], color(LINE))
        .child(text(name).font(BODY).color(color(MUTED)).grow(1.0))
        .child(value.font(BODY).color(color(TEXT)).truncate())
}

/// `.btn.pri`.
pub(crate) fn primary(key: &str, label: &str) -> El {
    row()
        .key(key.to_owned())
        .role("button")
        .label(label)
        .focusable(true)
        .h(32.0)
        .px(16.0)
        .center_y()
        .radius(99.0)
        .fill(color(PRIMARY))
        .hover_fill(color(0xffffff))
        .child(text(label).font(STRONG).color(color(ON_PRIMARY)).a11y_hidden())
}

