//! A board as the mockup's views draw their lists: the Projects section in the sidebar, the
//! board's header, and its sections of task rows in the feed's column.

use rune::{Current, El, Icon, ScrollSpec, Tx, col, edit_access, el, icon, row, text, text_input};

use super::{Card, Naming, Run, Scope, Work, create_project, create_task, more_history, open_task,
    show_board, start_project, start_task, toggle_history, toggle_mine};
use crate::icons;
use crate::inbox::{button, count};
use crate::look::{
    BODY, COLUMN_WIDTH, CURRENT, EVENT_NUM, FAINT, FIELD_FOCUS, HOVER, LINE, LIVE, MUTED,
    ON_PRIMARY, PRIMARY, RAISED, SECTION, SMALL, SPEAK, STRONG, TEXT, WAIT, color, grouped,
    motion, press_row, pressable,
};
use crate::shell::{Place, Shell, icon_button, nav};

/// `.btn.pri:hover`.
const PRIMARY_HOVER: u32 = 0xd9d9de;

/// A board's sections, most urgent first, with what puts a task in each (ProjectView.tsx,
/// `COLUMNS`).
const SECTIONS: [(&str, &str, &str); 4] = [
    ("needs_someone", "Needs someone", "A run is waiting or failed."),
    ("working", "Working", "A run is in progress."),
    ("not_started", "Not started", "No runs started yet."),
    ("done", "Done", "All runs finished or task settled."),
];

/// Under Projects: a row for each project, then the tasks without one.
pub fn sidebar(work: &Work, place: Place) -> Vec<El> {
    let shown = |scope: &Scope| place == Place::Board && work.shown.as_ref() == Some(scope);
    let mut rows = vec![
        // `.sec`, with its + making a project.
        row()
            .key("section/projects")
            .w_full()
            .pt(14.0)
            .px(8.0)
            .pb(4.0)
            .center_y()
            .justify_between()
            .child(text("Projects").font(SECTION).color(color(FAINT)))
            .child(icon_button("section/projects/add", "New project", &icons::PLUS, 22.0).on_press(start_project)),
    ];
    if let Some(naming) = &work.new_project {
        rows.push(name_field(
            "projects/new",
            "Project name",
            naming,
            |work: &mut Work| &mut work.new_project,
            create_project,
        ));
    }
    let Some(projects) = &work.projects else { return rows };
    for project in projects {
        let scope = Scope::Project(project.project_id.clone());
        let on = shown(&scope);
        rows.push(
            nav_row(format!("project/{}", project.project_id), &project.name, &icons::FOLDER, on)
                .on_press_tx(nav(move |s| show_board(s, scope.clone()))),
        );
    }
    if projects.is_empty() {
        rows.push(
            text("No projects yet. Add one with +.")
                .key("projects/empty")
                .font(SMALL)
                .color(color(FAINT))
                .px(8.0)
                .py(4.0),
        );
    } else {
        rows.push(
            nav_row("project/none".into(), "No project", &icons::TASK, shown(&Scope::Unfiled))
                .on_press_tx(nav(|s| show_board(s, Scope::Unfiled))),
        );
    }
    rows
}

/// `.row`, and `.row.on` for the board the main view shows.
fn nav_row(key: String, label: &str, glyph: &'static Icon, on: bool) -> El {
    let tint = color(if on { TEXT } else { MUTED });
    let mut line = row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .w_full()
        .min_h(32.0)
        .px(8.0)
        .py(6.0)
        .gap(10.0)
        .center_y()
        .radius(8.0)
        .hover_group()
        .hover_fill(color(HOVER))
        .child(icon(glyph, 18.0).color(tint).group_color(color(TEXT)))
        .child(
            text(label)
                .font(BODY)
                .color(tint)
                .group_color(color(TEXT))
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .a11y_hidden(),
        );
    if on {
        line = line.current(Current::Page).fill(color(CURRENT));
    }
    press_row(line)
}

/// `.field`, one line: a name, made on Enter and dropped on Escape.
fn name_field(
    key: &str,
    label: &str,
    naming: &Naming,
    lens: fn(&mut Work) -> &mut Option<Naming>,
    made: fn(&mut Shell),
) -> El {
    let field = text_input(&naming.edit, BODY)
        .key(format!("{key}/field"))
        .label(label)
        .w_full()
        .color(color(TEXT))
        .placeholder(label, color(FAINT))
        .caret(color(TEXT), color(FIELD_FOCUS))
        .on_edit(edit_access(move |s: &mut Shell| {
            let work = &mut s.work;
            if lens(work).is_none() {
                return &mut work.dropped;
            }
            &mut lens(work).get_or_insert_with(super::focused_naming).edit
        }))
        // Keys land at once: Escape drops the field on the next frame.
        .on_submit(move |s: &mut Shell, tx: &mut Tx| {
            made(s);
            tx.instant();
        })
        .on_escape(move |s: &mut Shell, tx: &mut Tx| {
            *lens(&mut s.work) = None;
            tx.instant();
        });
    let mut lines = col().key(key.to_owned()).w_full().gap(4.0).py(4.0).child(
        row()
            .w_full()
            .min_h(32.0)
            .px(10.0)
            .center_y()
            .radius(8.0)
            .fill(color(RAISED))
            .border(1.0, color(if naming.edit.focused { FIELD_FOCUS } else { LINE }))
            .child(field),
    );
    if let Some(problem) = &naming.problem {
        lines = lines.child(text(problem.as_str()).key(format!("{key}/problem")).font(SMALL).color(color(LIVE)).wrap());
    }
    lines
}

/// The main view's header on a board: the project's name.
pub fn head(work: &Work) -> (Option<El>, Option<El>) {
    let name = match &work.shown {
        Some(Scope::Project(id)) => work.project_name(id).unwrap_or("Project"),
        _ => "No project",
    };
    let mut start = row()
        .key("board/title")
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .child(text(name).key("main/title").font(BODY).color(color(TEXT)).truncate());
    if work.shown == Some(Scope::Unfiled) {
        start = start.child(text("Tasks without a project").font(SMALL).color(color(FAINT)).truncate());
    }
    (Some(start), None)
}

/// The header's end on a board: My tasks, then New task.
pub fn actions(work: &Work) -> Vec<El> {
    let mut mine = button("board/mine".into(), "My tasks")
        .checked(work.mine)
        .motion(motion::STATE)
        .on_press(toggle_mine);
    if work.mine {
        mine = mine.fill(color(CURRENT));
    }
    vec![mine, pressable(primary("board/new-task".into(), "New task", Some(&icons::PLUS)).on_press(start_task), false)]
}

/// `.btn.pri`.
pub(super) fn primary(key: String, label: &str, glyph: Option<&'static Icon>) -> El {
    row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .h(32.0)
        .px(16.0)
        .gap(6.0)
        .center_y()
        .radius(99.0)
        .fill(color(PRIMARY))
        .hover_fill(color(PRIMARY_HOVER))
        .children(glyph.map(|glyph| icon(glyph, 16.0).color(color(ON_PRIMARY))))
        .child(text(label).font(STRONG).color(color(ON_PRIMARY)).a11y_hidden())
}

/// The main view's body on a board.
pub fn view(work: &Work) -> El {
    let body = col().key("board").w_full().grow(1.0).min_h(0.0);
    if let Some(problem) = &work.problem {
        return body.center().padding(24.0).child(
            text(problem.as_str()).key("board/problem").font(SMALL).color(color(FAINT)).wrap(),
        );
    }
    let Some(cards) = &work.cards else { return body };
    let me = work.me.as_deref();
    let history = &work.history;
    let mut column = col().key("board/column").w_full().max_w(COLUMN_WIDTH).child(
        row().key("board/tools").w_full().pb(4.0).gap(8.0).center_y().child(
            button(
                "board/history".into(),
                if history.is_some() { "Hide completed history" } else { "Show completed history" },
            )
            .expanded(history.is_some())
            .on_press(toggle_history),
        ),
    );
    if let Some(naming) = &work.new_task {
        column = column.child(name_field(
            "board/new",
            "Task title",
            naming,
            |work: &mut Work| &mut work.new_task,
            create_task,
        ));
    }
    if cards.is_empty() && history.is_none() {
        column = column.child(empty(work));
    }
    for (key, label, rule) in SECTIONS {
        let listed: Vec<&Card> = cards.iter().filter(|c| c.column() == key).collect();
        let with_history = key == "done" && history.is_some();
        if listed.is_empty() && !with_history {
            continue;
        }
        // A task whose live runs are all on offline machines can't be acted on: it sits at the
        // foot of its section, out of its count, under a quiet line that says why.
        let (away, here): (Vec<&Card>, Vec<&Card>) = listed.into_iter().partition(|c| work.away(c));
        let mut section = col()
            .key(format!("board/{key}"))
            .role("group")
            .label(label)
            .w_full()
            .child(section_head(key, label, rule, here.len()));
        for card in here {
            section = section.child(card_view(work, card, me, false));
        }
        if !away.is_empty() {
            section = section.child(divider(
                format!("board/{key}/offline"),
                Some(&icons::WIFI_OFF),
                &format!("Machine offline: {}", away.len()),
            ));
            for card in away {
                section = section.child(card_view(work, card, me, true));
            }
        }
        if with_history {
            section = section.child(history_view(work));
        }
        column = column.child(section);
    }
    // `.feed`: the column scrolls under the main view's header.
    body.child(
        col()
            .key("board/feed")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .pt(20.0)
            .px(24.0)
            .pb(8.0)
            .items_center()
            .scroll(ScrollSpec { stick_bottom: false })
            .child(column),
    )
}

/// An empty board says so, and offers New task.
fn empty(work: &Work) -> El {
    let said = match (&work.shown, work.mine) {
        (Some(Scope::Project(id)), mine) => {
            let name = work.project_name(id).unwrap_or("Project");
            if mine { format!("No open tasks you own in {name}.") } else { format!("No open tasks in {name}.") }
        }
        (_, true) => "No open tasks you own without a project.".to_owned(),
        (_, false) => "No open tasks without a project.".to_owned(),
    };
    col()
        .key("board/empty")
        .w_full()
        .py(40.0)
        .gap(14.0)
        .items_center()
        .child(icon(&icons::TASK, 44.0).color(color(FAINT)))
        .child(text(said).key("board/empty/text").font(BODY).color(color(MUTED)))
        .child(pressable(primary("board/empty/new-task".into(), "New task", Some(&icons::PLUS)).on_press(start_task), false))
}

/// A section's heading, as the sidebar's `.sec`, with its count and, as its tooltip, its rule.
fn section_head(key: &str, label: &str, rule: &str, n: usize) -> El {
    let (glyph, tint) = section_mark(key);
    let mut head = row()
        .key(format!("board/{key}/head"))
        .w_full()
        .pt(14.0)
        .px(8.0)
        .pb(4.0)
        .gap(6.0)
        .center_y()
        .help(rule)
        .child(icon(glyph, 14.0).color(color(tint)))
        .child(text(label).font(SECTION).color(color(FAINT)));
    if n > 0 {
        head = head.child(count(n));
    }
    head
}

fn section_mark(key: &str) -> (&'static Icon, u32) {
    match key {
        "needs_someone" => (&icons::HAND, WAIT),
        "working" => (&icons::PLAY, MUTED),
        "done" => (&icons::CHECK, SPEAK),
        _ => (&icons::TASK, FAINT),
    }
}

/// A quiet line between a section's rows.
fn divider(key: String, glyph: Option<&'static Icon>, said: &str) -> El {
    row()
        .key(key)
        .w_full()
        .pt(10.0)
        .px(8.0)
        .pb(4.0)
        .gap(6.0)
        .center_y()
        .children(glyph.map(|glyph| icon(glyph, 14.0).color(color(FAINT))))
        .child(text(said).font(SMALL).color(color(FAINT)))
        .child(el().grow(1.0).h(1.0).fill(color(LINE)))
}

impl Work {
    /// The card's line under its title, and its color: the one thing to know about it now
    /// (ProjectView.tsx, `TaskCardView`).
    fn note(&self, card: &Card, me: Option<&str>) -> Option<(String, u32)> {
        if card.closed() {
            return Some(("Closed".into(), MUTED));
        }
        // Only a run someone can answer waits on them: one whose machine is offline waits quietly.
        let answerable = card
            .runs
            .iter()
            .filter(|r| r.state == "waiting" && !r.stop_pending() && !self.machine_offline(r));
        let mut names: Vec<&str> = Vec::new();
        for driver in answerable.clone().filter_map(|r| r.driver.as_ref()) {
            let name = if Some(driver.member_id.as_str()) == me { "you" } else { driver.name.as_str() };
            if !names.contains(&name) {
                names.push(name);
            }
        }
        if !names.is_empty() {
            let yours = names.contains(&"you");
            return Some((format!("Waiting on {}", waiting_names(names)), if yours { WAIT } else { MUTED }));
        }
        if answerable.count() == 0
            && let Some(machine) = card
                .runs
                .iter()
                .find(|r| r.state == "waiting" && !r.stop_pending() && self.machine_offline(r))
                .and_then(|r| r.machine.as_ref())
        {
            return Some((format!("Waiting, {} offline", machine.name), MUTED));
        }
        if card.settled {
            return Some(("Settled".into(), MUTED));
        }
        let failed = card.runs.iter().filter(|r| r.state == "failed").count();
        if failed > 0 && card.state == "failed" {
            let said = match (failed == card.runs.len(), failed) {
                (true, 1) => "Run failed".to_owned(),
                (true, _) => "All runs failed".to_owned(),
                (false, n) => format!("{n} of {} runs failed", card.runs.len()),
            };
            return Some((said, LIVE));
        }
        let working = card
            .runs
            .iter()
            .find(|r| r.state == "working" && !r.stop_pending() && !self.machine_offline(r))?;
        Some((
            working.machine.as_ref().map_or_else(|| "Working".into(), |m| format!("Working on {}", m.name)),
            MUTED,
        ))
    }
}

/// "you", "you and Hermes", "Ben, Sam and Hermes": you first (lib/work.ts, `waitingNames`).
pub(super) fn waiting_names(mut names: Vec<&str>) -> String {
    names.sort_by_key(|name| *name != "you");
    match names.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => names.join(""),
    }
}

/// A run's state as a small icon in its color.
pub(super) fn run_mark(run: &Run, away: bool) -> (&'static Icon, u32) {
    if away {
        return (&icons::WIFI_OFF, MUTED);
    }
    match run.state.as_str() {
        "waiting" if !run.stop_pending() => (&icons::HAND, WAIT),
        "done" => (&icons::CHECK, SPEAK),
        "failed" => (&icons::X, LIVE),
        "stopped" => (&icons::X, MUTED),
        _ => (&icons::PLAY, MUTED),
    }
}

/// `.bot` for a task: its mark, its title over its note, who owns it when that isn't you, and
/// its runs underneath. Pressing it opens the task.
fn card_view(work: &Work, card: &Card, me: Option<&str>, under_divider: bool) -> El {
    let key = format!("task/{}", card.task_id);
    let note = work.note(card, me);
    let (glyph, tint) = match (&note, card.column()) {
        _ if card.closed() => (&icons::CHECK, MUTED),
        (Some((_, WAIT)), _) => (&icons::HAND, WAIT),
        (Some((_, LIVE)), _) => (&icons::X, LIVE),
        _ if work.away(card) => (&icons::WIFI_OFF, MUTED),
        (_, column) => section_mark(column),
    };
    let mark = el()
        .size(36.0, 36.0)
        .center()
        .radius(18.0)
        .fill(color(RAISED))
        .child(icon(glyph, 18.0).color(color(tint)));
    let title_only = note.is_none() && card.runs.is_empty();
    let mut words = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(text(card.title.as_str()).font(STRONG).color(color(TEXT)).truncate());
    if let Some((said, tint)) = note {
        words = words.child(text(said).key(format!("{key}/note")).font(SMALL).color(color(tint)).wrap());
    }
    if !card.runs.is_empty() {
        words = words.child(chips(work, card, under_divider).key(format!("{key}/runs")));
    }
    let open = work.task.as_ref().is_some_and(|open| open.task_id == card.task_id);
    let id = card.task_id.clone();
    let mut line = row()
        .key(key.clone())
        .role("button")
        .label(card.title.as_str())
        .focusable(true)
        .w_full()
        .min_h(48.0)
        .px(8.0)
        .py(8.0)
        .gap(10.0)
        .radius(10.0)
        .hover_fill(color(HOVER))
        // The panel lands at once on a press: it answers the row, so it doesn't slide.
        .on_press_tx(move |s: &mut Shell, tx: &mut Tx| {
            open_task(s, &id);
            tx.instant();
        })
        .child(mark)
        .child(words);
    // Your own tasks need no owner; a teammate's names them.
    if Some(card.owner.member_id.as_str()) != me {
        // A long name gives way to the title rather than pushing the row wider.
        line = line.child(
            text(card.owner.name.as_str())
                .key(format!("{key}/owner"))
                .font(SMALL)
                .color(color(FAINT))
                .max_w(160.0)
                .truncate(),
        );
    }
    if title_only {
        line = line.center_y();
    }
    if open {
        line = line.current(Current::True).fill(color(CURRENT));
    }
    press_row(line)
}

/// The task's runs, a chip each. More than one stopped run folds into one chip, so live and
/// finished work stays readable; the kept run always shows.
fn chips(work: &Work, card: &Card, under_divider: bool) -> El {
    let stopped = |r: &&Run| {
        r.state == "stopped" && !r.closed_in_room() && card.kept_run_id.as_deref() != Some(r.run_id.as_str())
    };
    let folded = card.runs.iter().filter(stopped).count();
    let fold = folded > 1;
    let mut line = row().w_full().pt(4.0).gap(6.0).flex_wrap();
    for run in card.runs.iter().filter(|r| !fold || !stopped(r)) {
        let away = work.away_run(run);
        let kept = card.kept_run_id.as_deref() == Some(run.run_id.as_str());
        let (glyph, tint) = run_mark(run, false);
        let mut chip = chip(format!("task/{}/run/{}", card.task_id, run.run_id), glyph, if away { MUTED } else { tint }, run.name());
        // Once per card: under the divider, the divider says it.
        if away && !under_divider {
            chip = chip.child(icon(&icons::WIFI_OFF, 14.0).color(color(MUTED)));
        }
        if kept {
            chip = chip.border(1.0, color(SPEAK)).help("Kept");
        }
        line = line.child(chip);
    }
    if fold {
        line = line.child(chip(
            format!("task/{}/stopped", card.task_id),
            &icons::X,
            MUTED,
            &format!("+{folded} stopped"),
        ));
    }
    line
}

/// `.msg .tag`, rounded: a run's state and name.
fn chip(key: String, glyph: &'static Icon, tint: u32, said: &str) -> El {
    row()
        .key(key)
        .h(24.0)
        .px(8.0)
        .gap(4.0)
        .center_y()
        .radius(99.0)
        .fill(color(RAISED))
        .child(icon(glyph, 14.0).color(color(tint)))
        .child(text(said).font(SMALL).color(color(MUTED)).truncate())
}

/// Completed history, under Done: closed tasks, newest first, a page at a time.
fn history_view(work: &Work) -> El {
    let mut list = col()
        .key("board/history/list")
        .role("group")
        .label("Completed history")
        .w_full()
        .child(divider("board/history/head".into(), None, "Completed history"));
    let Some(history) = &work.history else { return list };
    let quiet = |key: &str, said: &str| {
        text(said).key(key.to_owned()).font(SMALL).color(color(FAINT)).px(8.0).py(6.0)
    };
    let cards = match &history.cards {
        None => return list.child(quiet("board/history/status", "Loading completed tasks…")),
        Some(Err(_)) => return list.child(quiet("board/history/status", "Couldn't load completed tasks.")),
        Some(Ok(cards)) => cards,
    };
    if cards.is_empty() {
        let said = if work.mine { "No completed tasks you own." } else { "No completed tasks." };
        return list.child(quiet("board/history/status", said));
    }
    let shown = history.shown.min(cards.len());
    for card in &cards[..shown] {
        list = list.child(card_view(work, card, work.me.as_deref(), false));
    }
    let noun = if shown == 1 { "completed task" } else { "completed tasks" };
    let mut pages = row()
        .key("board/history/pages")
        .w_full()
        .px(8.0)
        .py(8.0)
        .gap(10.0)
        .center_y()
        .child(text(format!("{} {noun} shown", grouped(shown))).key("board/history/shown").font(EVENT_NUM).color(color(MUTED)));
    if shown < cards.len() {
        pages = pages.child(button("board/history/more".into(), "Load more completed tasks").on_press(more_history));
    } else if history.asked_more {
        // The control stays where it was when the last page comes, so focus isn't lost.
        pages = pages.child(button("board/history/more".into(), "All completed tasks loaded").disabled(true));
    }
    list.child(pages)
}
