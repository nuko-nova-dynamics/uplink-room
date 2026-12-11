//! The side panel with a task open, as the mockup's `.panel`: what it is and where it stands,
//! who owns it and which project it's in, its plan, its handoffs and its runs, each run with Keep
//! this run once it's done.

use jiff::Timestamp;
use rune::{El, ScrollSpec, Tx, auto_grow, col, edit_access, el, icon, row, text, text_input};

use super::board::{primary, run_mark, waiting_names};
use super::{
    Card, Choice, Event, Open, Run, Work, choose, keep_run, save_edit, set_owner, set_project, settle,
    start_edit, toggle_handoffs, HANDOFF_LIMIT,
};
use crate::icons;
use crate::inbox::{button, format_time, state_label};
use crate::runs::with_icon;
use crate::look::{
    BODY, CURRENT, FAINT, FIELD_FOCUS, HEAD_HEIGHT, HOVER, LINE, LINK, LIVE, MUTED, PANEL_WIDTH,
    RAISED, SIDEBAR, SMALL, SPEAK, STRONG, TAG, TEXT, TITLE, WAIT, color, press_row, pressable,
};
use crate::shell::{Shell, icon_button, nav};

const STOPPING: &str = "Stopping…";
const OFFLINE_STOP: &str = "Stop pending, machine offline";
const CLOSED_IN_ROOM: &str = "Closed in Room";
const AWAY: &str = "Machine offline";

/// The side panel for the open task.
pub fn panel(work: &Work) -> El {
    let card = work.open_card();
    let title = card.map_or("Task", |card| card.title.as_str());
    let head = row()
        .key("task/head")
        .w_full()
        .h(HEAD_HEIGHT)
        .pl(20.0)
        .pr(12.0)
        .gap(8.0)
        .center_y()
        .child(icon(&icons::TASK, 18.0).color(color(TEXT)))
        .child(text(title).key("task/title").font(TITLE).color(color(TEXT)).truncate().grow(1.0).min_w(0.0))
        .child(
            // Closing answers the press, so the panel leaves on the next frame instead of sliding.
            icon_button("task/close", "Close task", &icons::X, 28.0).on_press_tx(|s: &mut Shell, tx: &mut Tx| {
                s.work.close_task();
                tx.instant();
            }),
        );
    let panel = col()
        .key("panel")
        .role("complementary")
        .label("Task")
        .w(PANEL_WIDTH)
        .h_full()
        .fill(color(SIDEBAR))
        .border_sides([0.0, 0.0, 0.0, 1.0], color(LINE))
        .child(head);
    let (Some(open), Some(card)) = (&work.task, card) else {
        let problem = work.task.as_ref().and_then(|open| open.problem.as_deref());
        return panel.children(problem.map(|problem| problem_line(problem).px(20.0)));
    };
    // `.pbody`.
    let mut body = col()
        .key("task/body")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(20.0)
        .pb(20.0)
        .scroll(ScrollSpec { stick_bottom: false });
    body = match &open.edit {
        Some(edit) => body.child(editing(edit)),
        None => body.child(task_actions(card)),
    };
    body = body.child(state_line(work, card)).child(facts(work, open, card));
    if let Some(description) = card.description.as_deref().filter(|d| !d.is_empty()) {
        body = body.child(text(description).key("task/description").font(BODY).color(color(MUTED)).wrap().pt(14.0));
    }
    body = body.children(plan(card));
    // A private task's activity isn't anyone else's to read.
    if !card.private {
        body = body.child(handoffs(open));
    }
    body = body.child(runs(work, card));
    if let Some(problem) = &open.problem {
        body = body.child(problem_line(problem));
    }
    panel.child(body)
}

fn problem_line(problem: &str) -> El {
    text(problem).key("task/problem").font(SMALL).color(color(LIVE)).wrap().pt(12.0)
}

/// `.ptitle`.
fn title(said: &str) -> El {
    text(said).font(STRONG).color(color(TEXT)).mt(22.0).mx(2.0).mb(8.0)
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
        .child(value)
}

/// Settle once every run is done, and Edit.
fn task_actions(card: &Card) -> El {
    let mut actions = row().key("task/actions").w_full().pt(12.0).gap(8.0).center_y();
    if card.all_finished() && !card.settled {
        actions = actions.child(pressable(primary("task/settle".into(), "Settle", None).help("Settle (S in the Inbox)").on_press(settle), false));
    }
    actions.child(button("task/edit".into(), "Edit").on_press(start_edit))
}

/// The title and description being edited, with Save and Cancel.
fn editing((title_edit, description_edit): &(rune::TextEdit, rune::TextEdit)) -> El {
    let field = |key: &str, label: &str, edit: &rune::TextEdit, description: bool| {
        let input = text_input(edit, BODY)
            .key(format!("task/edit/{key}"))
            .label(label)
            .w_full()
            .color(color(TEXT))
            .placeholder(label, color(FAINT))
            .caret(color(TEXT), color(FIELD_FOCUS))
            .on_edit(edit_access(move |s: &mut Shell| {
                let open = s.work.task.as_mut().and_then(|open| open.edit.as_mut());
                match open {
                    Some((title, description_edit)) => if description { description_edit } else { title },
                    None => &mut s.work.dropped,
                }
            }))
            .on_escape(|s: &mut Shell, _| {
                if let Some(open) = &mut s.work.task {
                    open.edit = None;
                }
            });
        let input = if description { auto_grow(input, 3, 10) } else { input.on_submit(|s: &mut Shell, _| save_edit(s)) };
        row()
            .w_full()
            .min_h(36.0)
            .px(12.0)
            .py(6.0)
            .radius(8.0)
            .fill(color(RAISED))
            .border(1.0, color(if edit.focused { FIELD_FOCUS } else { LINE }))
            .child(input)
    };
    col()
        .key("task/edit")
        .w_full()
        .pt(12.0)
        .gap(8.0)
        .child(field("title", "Title", title_edit, false))
        .child(field("description", "Description", description_edit, true))
        .child(
            row()
                .gap(8.0)
                .child(pressable(primary("task/edit/save".into(), "Save", None).on_press(save_edit), false))
                .child(button("task/edit/cancel".into(), "Cancel").on_press(|s: &mut Shell| {
                    if let Some(open) = &mut s.work.task {
                        open.edit = None;
                    }
                })),
        )
}

/// A run's state in words (lib/work.ts, `stateLabel`). A run in a terminal or a Space reports no
/// state, so while it lasts it's Live rather than Status unknown, which reads like a fault.
fn run_state(run: &Run) -> &str {
    if run.closed_in_room() {
        CLOSED_IN_ROOM
    } else if run.stop_pending() {
        STOPPING
    } else if run.state == "unknown" && (run.terminal_id.is_some() || run.space_id.is_some() || run.joined) && run.harness != "a2a" {
        "Live"
    } else {
        state_label(&run.state)
    }
}

/// How a run's state shows, and whether its machine being offline is why (lib/work.ts,
/// `showRun`).
fn shown(run: &Run, offline: bool) -> (String, bool) {
    if run.stop_pending() {
        return ((if offline { OFFLINE_STOP } else { STOPPING }).into(), offline);
    }
    match run.state.as_str() {
        "waiting" if offline => ("Waiting, machine offline".into(), true),
        "working" if offline => ("Working, machine offline".into(), true),
        "unknown" if offline => (format!("{}, machine offline", run_state(run)), true),
        _ => (run_state(run).into(), false),
    }
}

/// Every run counted by state, most urgent first: "2 runs: 1 failed, 1 working", or "2 runs done"
/// when they agree (lib/work.ts, `stateSummary`).
fn state_summary(work: &Work, runs: &[Run]) -> String {
    const ORDER: [&str; 11] = [
        "Waiting", "Failed", STOPPING, OFFLINE_STOP, "Working", "Live", AWAY, "Status unknown",
        CLOSED_IN_ROOM, "Done", "Stopped",
    ];
    let mut counts: Vec<(String, usize)> = Vec::new();
    for run in runs {
        let (label, away) = shown(run, work.machine_offline(run));
        let label = if away && label != OFFLINE_STOP { AWAY.to_owned() } else { label };
        match counts.iter_mut().find(|(seen, _)| *seen == label) {
            Some((_, n)) => *n += 1,
            None => counts.push((label, 1)),
        }
    }
    let words = |label: &str| match label {
        AWAY => "on an offline machine".to_owned(),
        STOPPING => "stopping".to_owned(),
        OFFLINE_STOP => "awaiting stop confirmation offline".to_owned(),
        CLOSED_IN_ROOM => "closed in Room".to_owned(),
        other => other.to_lowercase(),
    };
    if let [(label, _)] = counts.as_slice() {
        return format!("{} runs {}", runs.len(), words(label));
    }
    counts.sort_by_key(|(label, _)| ORDER.iter().position(|o| o == label).unwrap_or(ORDER.len()));
    let each: Vec<String> = counts.iter().map(|(label, n)| format!("{n} {}", words(label))).collect();
    format!("{} runs: {}", runs.len(), each.join(", "))
}

/// Where the task stands: closed and which run it kept, its one run's state, or its runs counted.
fn state_line(work: &Work, card: &Card) -> El {
    let me = work.me.as_deref();
    let mut line = row().key("task/state").w_full().pt(14.0).gap(8.0).center_y().flex_wrap();
    if card.closed() {
        let kept = card.runs.iter().find(|r| card.kept_run_id.as_deref() == Some(r.run_id.as_str()));
        let said = kept.map_or_else(|| "Closed".to_owned(), |run| format!("Closed: kept the {} run", run.label()));
        return line
            .child(icon(&icons::CHECK, 16.0).color(color(SPEAK)))
            .child(text(said).key("task/state/text").font(BODY).color(color(SPEAK)));
    }
    let mut waiting_on: Vec<&str> = Vec::new();
    for member in &card.waiting_on {
        let name = if Some(member.member_id.as_str()) == me { "you" } else { member.name.as_str() };
        if !waiting_on.contains(&name) {
            waiting_on.push(name);
        }
    }
    // Only a run someone can answer is waiting on them.
    let reachable = card.runs.iter().any(|r| r.state == "waiting" && !r.stop_pending() && !work.machine_offline(r));
    let waits = reachable && !waiting_on.is_empty();
    let tint = |run: Option<&Run>| match run.map(|r| (r.state.as_str(), work.away_run(r))) {
        Some(("waiting", false)) => WAIT,
        Some(("failed", _)) => LIVE,
        Some(("done", _)) => SPEAK,
        _ => MUTED,
    };
    if let [run] = card.runs.as_slice() {
        let (said, _) = shown(run, work.machine_offline(run));
        let said = if waits { format!("{said} on {}", waiting_names(waiting_on)) } else { said };
        let (glyph, mark) = run_mark(run, work.away_run(run));
        line = line
            .child(icon(glyph, 16.0).color(color(mark)))
            .child(text(said).key("task/state/text").font(BODY).color(color(tint(Some(run)))));
    } else if card.runs.is_empty() {
        line = line
            .child(icon(&icons::TASK, 16.0).color(color(FAINT)))
            .child(text(state_label(&card.state)).key("task/state/text").font(BODY).color(color(MUTED)));
    } else {
        line = line.child(text(state_summary(work, &card.runs)).key("task/state/text").font(BODY).color(color(TEXT)));
        if waits {
            line = line.child(
                text(format!("Waiting on {}", waiting_names(waiting_on))).key("task/state/waiting").font(BODY).color(color(WAIT)),
            );
        }
    }
    if card.settled {
        line = line
            .child(icon(&icons::CHECK, 14.0).color(color(MUTED)))
            .child(text("Settled").key("task/state/settled").font(SMALL).color(color(MUTED)));
    }
    line
}

/// Owner and Project, each a value that opens its choices.
fn facts(work: &Work, open: &Open, card: &Card) -> El {
    let me = work.me.as_deref();
    let project = card.project_id.as_deref().map_or("No project", |id| work.project_name(id).unwrap_or("Project"));
    let mut list = col().key("task/facts").w_full().pt(8.0).child(kv(
        "Owner",
        picker("task/owner", "Owner", &card.owner.name, open.choosing == Some(Choice::Owner))
            .on_press(|s: &mut Shell| choose(s, Choice::Owner)),
    ));
    if open.choosing == Some(Choice::Owner) {
        let people = work.people.iter().map(|person| {
            let said = if Some(person.member_id.as_str()) == me { format!("{} (you)", person.name) } else { person.name.clone() };
            let id = person.member_id.clone();
            choice(format!("task/owner/{}", person.member_id), &said, person.member_id == card.owner.member_id)
                .on_press(move |s: &mut Shell| set_owner(s, id.clone()))
        });
        list = list.child(col().key("task/owner/choices").role("listbox").label("Owner").w_full().py(4.0).children(people));
    }
    list = list.child(kv(
        "Project",
        picker("task/project", "Project", project, open.choosing == Some(Choice::Project))
            .on_press(|s: &mut Shell| choose(s, Choice::Project)),
    ));
    if open.choosing == Some(Choice::Project) {
        let none = choice("task/project/none".into(), "No project", card.project_id.is_none())
            .on_press(|s: &mut Shell| set_project(s, None));
        let projects = work.projects.iter().flatten().map(|project| {
            let id = project.project_id.clone();
            choice(format!("task/project/{}", project.project_id), &project.name, card.project_id.as_deref() == Some(id.as_str()))
                .on_press(move |s: &mut Shell| set_project(s, Some(id.clone())))
        });
        list = list.child(
            col().key("task/project/choices").role("listbox").label("Project").w_full().py(4.0).child(none).children(projects),
        );
    }
    list
}

/// A fact's value, pressed to change it.
fn picker(key: &str, label: &str, value: &str, open: bool) -> El {
    let picker = row()
        .key(key.to_owned())
        .role("button")
        .label(format!("{label}: {value}"))
        .expanded(open)
        .focusable(true)
        .min_w(0.0)
        .h(28.0)
        .px(8.0)
        .gap(4.0)
        .center_y()
        .radius(8.0)
        .hover_group()
        .hover_fill(color(HOVER))
        .child(text(value).key(format!("{key}/value")).font(BODY).color(color(TEXT)).truncate().a11y_hidden())
        .child(icon(&icons::CHEVRON_DOWN, 16.0).color(color(MUTED)).group_color(color(TEXT)));
    press_row(picker)
}

/// One of a fact's choices, the current one checked.
fn choice(key: String, said: &str, on: bool) -> El {
    let mut line = row()
        .key(key)
        .role("option")
        .label(said)
        .checked(on)
        .focusable(true)
        .w_full()
        .min_h(32.0)
        .px(8.0)
        .gap(10.0)
        .center_y()
        .radius(8.0)
        .hover_fill(color(HOVER))
        .child(text(said).font(BODY).color(color(TEXT)).grow(1.0).min_w(0.0).truncate().a11y_hidden());
    if on {
        line = line.fill(color(CURRENT)).child(icon(&icons::CHECK, 16.0).color(color(TEXT)));
    }
    press_row(line)
}

/// Where the task stands in a plan: what it waits for, its place in a machine's queue and its
/// pull requests (TaskPanel.tsx, `TaskPlan`).
fn plan(card: &Card) -> Option<El> {
    if card.needs.is_empty() && card.queued.is_none() && card.pull_requests.is_empty() {
        return None;
    }
    let mut list = col().key("task/plan").role("group").label("Plan").w_full().child(title("Plan"));
    if !card.needs.is_empty() {
        let titles: Vec<String> = card
            .needs
            .iter()
            .map(|need| if need.closed { format!("{} (closed)", need.title) } else { need.title.clone() })
            .collect();
        list = list.child(plan_line("task/plan/needs", "Waits for", text(titles.join(", ")).font(BODY).color(color(TEXT)).wrap()));
    }
    if let Some(queued) = &card.queued {
        let waits = if card.needs.iter().any(|need| !need.closed) { " once the tasks it needs are closed" } else { "" };
        let refused = queued.last_refusal.as_deref().map_or_else(String::new, |why| format!(". Can't start yet: {why}"));
        list = list.child(plan_line(
            "task/plan/queued",
            "Queued",
            text(format!("Starts on {}{waits}{refused}", queued.machine.name)).font(BODY).color(color(TEXT)).wrap(),
        ));
    }
    for pull in &card.pull_requests {
        let url = pull.url.clone();
        let link = text(pull_line(pull))
            .key(format!("task/pull/{}", pull.pull_request_id))
            .role("link")
            .focusable(true)
            .font(BODY)
            .color(color(LINK))
            .wrap()
            .on_press_tx(move |_: &mut Shell, tx| {
                // A link the system can't open has nowhere better to go.
                let _ = tx.open_url(&url);
            });
        list = list.child(plan_line(&format!("task/plan/pull/{}", pull.pull_request_id), "Pull request", link));
    }
    Some(list)
}

/// A plan's line: what it is over what it says.
fn plan_line(key: &str, name: &str, said: El) -> El {
    col()
        .key(key.to_owned())
        .w_full()
        .py(8.0)
        .px(2.0)
        .gap(2.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], color(LINE))
        .child(text(name).font(SMALL).color(color(MUTED)))
        .child(said)
}

/// "nuko/reef-runner#42 New tile set: open, approved, checks passing" (TaskPanel.tsx,
/// `pullRequestLine`).
fn pull_line(pull: &super::Pull) -> String {
    let title = pull.title.as_deref().map_or_else(String::new, |title| format!(" {title}"));
    let name = format!("{}#{}{title}", pull.repo, pull.number);
    let Some(state) = &pull.state else {
        return format!("{name}: {}", pull.error.as_deref().unwrap_or("loading from GitHub…"));
    };
    let review = match pull.review.as_str() {
        "approved" => Some("approved".to_owned()),
        "changes_requested" => Some("changes requested".to_owned()),
        _ => None,
    };
    let checks = (pull.checks != "none").then(|| format!("checks {}", pull.checks));
    [Some(format!("{name}: {state}")), review, checks].into_iter().flatten().collect::<Vec<_>>().join(", ")
}

/// What a handoff entry says, for the entries that are handoffs (TaskHandoffHistory.tsx,
/// `handoffLabel`). Other entries may name other runs or hold raw data, so they aren't shown.
fn handoff_label(action: &str) -> Option<&'static str> {
    match action {
        "task.queued" => Some("Queued for a machine"),
        "task.unqueued" => Some("Removed from the queue"),
        "task.queue_started" => Some("Run launch requested"),
        "task.run_kept" => Some("Task closed, run kept"),
        _ => None,
    }
}

/// Task handoff history, folded until it's opened.
fn handoffs(open: &Open) -> El {
    let shown = open.handoffs.is_some();
    let toggle = row()
        .key("task/handoffs")
        .role("button")
        .label("Task handoff history")
        .expanded(shown)
        .focusable(true)
        .w_full()
        .mt(14.0)
        .min_h(32.0)
        .px(2.0)
        .gap(8.0)
        .center_y()
        .radius(8.0)
        .hover_group()
        .hover_fill(color(HOVER))
        .on_press(toggle_handoffs)
        .child(icon(if shown { &icons::CHEVRON_DOWN } else { &icons::CHEVRON_RIGHT }, 16.0).color(color(MUTED)).group_color(color(TEXT)))
        .child(text("Task handoff history").font(STRONG).color(color(TEXT)).a11y_hidden());
    let mut list = col().key("task/handoffs/list").w_full().child(toggle);
    let Some(handoffs) = &open.handoffs else { return list };
    let hint = |said: String| text(said).key("task/handoffs/status").font(SMALL).color(color(FAINT)).px(2.0).py(6.0).wrap();
    let events: &[Event] = match &handoffs.entries {
        None => return list.child(hint("Loading handoff history…".into())),
        // This is optional: a history that can't be read leaves the rest of the task as it is.
        Some(Err(_)) => return list.child(hint("Couldn't load handoff history.".into())),
        Some(Ok(events)) => events,
    };
    let now = Timestamp::now().as_millisecond() as f64;
    let entries: Vec<El> = events
        .iter()
        .filter(|event| event.target.as_deref() == Some(open.task_id.as_str()))
        .filter_map(|event| Some((handoff_label(&event.action)?, event.at)))
        .enumerate()
        .map(|(i, (said, at))| {
            row()
                .key(format!("task/handoffs/{i}"))
                .w_full()
                .py(6.0)
                .px(2.0)
                .gap(10.0)
                .child(text(format_time(at, now)).font(SMALL).color(color(MUTED)).w(110.0))
                .child(text(said).font(BODY).color(color(TEXT)).grow(1.0).min_w(0.0).wrap())
        })
        .collect();
    if entries.is_empty() {
        list = list.child(hint("No recent handoff events.".into()));
    } else {
        list = list.child(col().key("task/handoffs/entries").role("list").label("Recent handoffs").w_full().children(entries));
    }
    list.child(hint(format!("Showing up to {HANDOFF_LIMIT} recent activity entries.")))
}

/// The task's runs, each with its state, machine and who's in control, and Keep this run for the
/// owner once it's done: keeping a run closes the task.
fn runs(work: &Work, card: &Card) -> El {
    let me = work.me.as_deref();
    let mut list = col().key("task/runs").role("group").label("Runs").w_full().child(title("Runs"));
    if card.runs.is_empty() {
        return list.child(text("No runs yet.").key("task/runs/empty").font(BODY).color(color(MUTED)).px(2.0));
    }
    let owner = Some(card.owner.member_id.as_str()) == me;
    for run in &card.runs {
        let key = format!("task/run/{}", run.run_id);
        let away = work.away_run(run);
        let (said, _) = shown(run, work.machine_offline(run));
        let (glyph, tint) = run_mark(run, away);
        let mut meta: Vec<String> = Vec::new();
        if let Some(machine) = &run.machine {
            meta.push(machine.name.clone());
        }
        // Your own control goes without saying; someone else's, or nobody's, is worth a line.
        match &run.driver {
            Some(driver) if Some(driver.member_id.as_str()) == me => {}
            Some(driver) => meta.push(format!("Controlled by {}", driver.name)),
            None => meta.push("Nobody is in control".into()),
        }
        let kept = card.kept_run_id.as_deref() == Some(run.run_id.as_str());
        let mut line = row()
            .key(key.clone())
            .role("group")
            .label(run.label())
            .w_full()
            .py(10.0)
            .px(2.0)
            .gap(10.0)
            .center_y()
            .border_sides([0.0, 0.0, 1.0, 0.0], color(LINE))
            .child(
                el().size(32.0, 32.0).center().radius(16.0).fill(color(RAISED)).child(icon(glyph, 16.0).color(color(tint))),
            )
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .child(text(run.label()).font(STRONG).color(color(TEXT)).truncate())
                    .child(text(said).key(format!("{key}/state")).font(SMALL).color(color(tint)).truncate())
                    .child(text(meta.join(" · ")).font(SMALL).color(color(FAINT)).truncate()),
            );
        if kept {
            // `.msg .tag`.
            line = line.child(
                el().key(format!("{key}/kept")).radius(4.0).fill(color(RAISED)).px(6.0).py(1.0)
                    .child(text("Kept").font(TAG).color(color(SPEAK))),
            );
        } else if owner && !card.closed() && matches!(run.state.as_str(), "done" | "stopped") {
            let id = run.run_id.clone();
            line = line.child(
                button(format!("{key}/keep"), "Keep this run")
                    .help("Keep this run as the result and close the task.")
                    .on_press(move |s: &mut Shell| keep_run(s, id.clone())),
            );
        }
        if let Some(space) = run.space_id.clone().filter(|_| !card.private) {
            line = line.child(
                with_icon(&format!("{key}/space"), "Open Space", &icons::COMPUTER, true)
                    .on_press_tx(nav(move |s| crate::spaces::open_space(s, &space))),
            );
        }
        list = list.child(line);
    }
    list
}
