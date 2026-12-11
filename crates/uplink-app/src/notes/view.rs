//! How a call shows: its start and end as quiet lines among its conversation's messages
//! (`.event`), its notes, its proposed tasks in a raised card with Dismiss and Accept (`.decide`),
//! and its transcript in the side panel. The Inbox shows proposals that wait on you the same way.

use std::collections::{HashMap, HashSet, VecDeque};

use rune::{El, ScrollSpec, Span, col, el, icon, rich, row, text};

use super::{Call, Notes, Proposal, Transcript, accept, dismiss, open_task, open_transcript, press_accept};
use crate::chat::face;
use crate::icons;
use crate::inbox::{button, local};
use crate::look::{
    BODY, EVENT, FAINT, HEAD_HEIGHT, HOVER, LINE, LIVE, MESSAGE, MUTED, PANEL_WIDTH, RAISED,
    SIDEBAR, SMALL, SPEAK, STRONG, TEXT, TITLE, color, motion, pressable,
};
use crate::runs::primary;
use crate::shell::{Shell, icon_button, nav};

/// `.decide`'s widest.
const CARD_WIDTH: f32 = 620.0;
/// What sits under a message lines up with its words: past the 40-point face and its gap.
const INDENT: f32 = 52.0;

/// A conversation's calls, laid among its messages: lines by time, and what goes under a call's
/// notes.
#[derive(Default)]
pub struct Timeline {
    /// Oldest first.
    events: VecDeque<Event>,
    under: HashMap<String, El>,
    notes: HashSet<String>,
}

pub struct Event {
    pub at: f64,
    pub key: String,
    pub el: El,
}

impl Timeline {
    /// The next call line, if it comes before a message posted at `at`. A message and a line at
    /// the same time keep the message first, as the room's order has it.
    pub fn next_before(&mut self, at: f64) -> Option<Event> {
        if self.events.front().is_some_and(|e| e.at < at) { self.events.pop_front() } else { None }
    }

    /// The call lines after the last message.
    pub fn rest(&mut self) -> impl Iterator<Item = Event> + '_ {
        self.events.drain(..)
    }

    /// What goes under message `id` when it's a call's notes: the call's proposed tasks.
    pub fn under(&mut self, id: &str) -> Option<El> {
        self.under.remove(id)
    }

    /// Whether message `id` is a call's notes.
    pub fn is_notes(&self, id: &str) -> bool {
        self.notes.contains(id)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Item {
    Message,
    Start(usize),
    End(usize),
}

/// The open conversation's calls among `shown`, its messages (id and time, oldest first).
/// `all` says the oldest message is loaded, so older calls belong too; `around` that the messages
/// are a stretch around one message, so only calls within it do. `project` is where accepting
/// puts a task. A call with nothing said between its start and end is one line on its end, and
/// quiet calls back to back on one day fold into the first (views/ChannelView.tsx).
pub fn timeline(notes: &Notes, channel_id: &str, shown: &[(&str, f64)], all: bool, around: bool, project: Option<&str>) -> Timeline {
    let mut out = Timeline::default();
    let Some(calls) = notes.calls.as_ref().filter(|_| notes.channel.as_deref() == Some(channel_id)) else { return out };
    let oldest = shown.first().map(|m| m.1);
    let newest = shown.last().map(|m| m.1);
    let in_view = |at: f64| match (oldest, newest) {
        (Some(oldest), Some(newest)) if around => (oldest..=newest).contains(&at),
        (Some(oldest), _) => all || at >= oldest,
        (None, _) => true,
    };
    let mut items: Vec<(f64, Item)> = shown.iter().map(|m| (m.1, Item::Message)).collect();
    for (i, call) in calls.iter().enumerate() {
        if in_view(call.started_at) {
            items.push((call.started_at, Item::Start(i)));
        }
        if let Some(ended) = call.ended_at.filter(|at| in_view(*at)) {
            items.push((ended, Item::End(i)));
        }
    }
    items.sort_by(|a, b| a.0.total_cmp(&b.0));
    let whole: HashSet<usize> = items
        .windows(2)
        .filter_map(|pair| match (pair[0], pair[1]) {
            ((start, Item::Start(a)), (end, Item::End(b))) if a == b && same_day(start, end) => Some(a),
            _ => None,
        })
        .collect();
    let quiet = |i: usize| whole.contains(&i) && calls[i].proposals.is_empty() && !calls[i].has_transcript;
    let mut groups: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut folded = HashSet::new();
    let mut head: Option<(usize, f64)> = None;
    for &(at, item) in &items {
        match item {
            Item::Start(i) if whole.contains(&i) => {}
            Item::End(i) if quiet(i) => match head {
                Some((first, first_at)) if same_day(first_at, at) => {
                    groups.entry(first).or_default().push(i);
                    folded.insert(i);
                }
                _ => {
                    head = Some((i, at));
                    groups.insert(i, vec![i]);
                }
            },
            _ => head = None,
        }
    }
    let shown_ids: HashSet<&str> = shown.iter().map(|m| m.0).collect();
    let under_notes = |call: &Call| call.notes_message_id.as_deref().is_some_and(|id| shown_ids.contains(id));
    for (at, item) in items {
        let (i, ended) = match item {
            Item::Message => continue,
            Item::Start(i) if whole.contains(&i) => continue,
            Item::End(i) if folded.contains(&i) => continue,
            Item::Start(i) => (i, false),
            Item::End(i) => (i, true),
        };
        let call = &calls[i];
        let key = format!("chat/call/{}/{}", call.call_id, if ended { "ended" } else { "started" });
        let line = if !ended {
            started(&key, call)
        } else if whole.contains(&i) {
            let more: Vec<&Call> = groups.get(&i).into_iter().flatten().skip(1).map(|&j| &calls[j]).collect();
            lasting(&key, call, &more)
        } else {
            ended_after(&key, call)
        };
        let el = match (ended && !under_notes(call)).then(|| actions(notes, call, project)).flatten() {
            Some(actions) => col().key(format!("{key}/with")).w_full().child(line).child(actions),
            None => line,
        };
        out.events.push_back(Event { at, key, el });
    }
    for call in calls {
        if let Some(id) = call.notes_message_id.as_deref() {
            out.notes.insert(id.to_owned());
            if under_notes(call)
                && let Some(actions) = actions(notes, call, project)
            {
                out.under.insert(id.to_owned(), col().w_full().pl(INDENT).pb(6.0).child(actions));
            }
        }
    }
    out
}

fn same_day(a: f64, b: f64) -> bool {
    matches!((local(a), local(b)), (Some(a), Some(b)) if a.date() == b.date())
}

/// "under a minute", "12 min" or "1 h 5 min" (components/CallTimeline.tsx, `minutes`).
fn minutes(ms: f64) -> String {
    let m = (ms / 60_000.0).round() as i64;
    if m < 1 {
        "under a minute".into()
    } else if m < 60 {
        format!("{m} min")
    } else {
        format!("{} h {} min", m / 60, m % 60)
    }
}

fn names<'a>(people: impl Iterator<Item = &'a super::Person>) -> String {
    people.map(|p| p.name.as_str()).collect::<Vec<_>>().join(", ")
}

fn length(call: &Call) -> String {
    minutes(call.ended_at.unwrap_or(call.started_at) - call.started_at)
}

/// "Julio started a call", at the call's start.
fn started(key: &str, call: &Call) -> El {
    let name = call.started_by.name.as_str();
    event(key, format!("{name} started a call"), Some(name.len()), call.started_at)
}

/// "Call ended after 12 min with Julio, Maria", at its end.
fn ended_after(key: &str, call: &Call) -> El {
    let said = format!("Call ended after {} with {}", length(call), names(call.everyone.iter()));
    event(key, said, None, call.ended_at.unwrap_or(call.started_at))
}

/// One line for a call with nothing said during it: "Julio started a call lasting 12 min with
/// Maria", or with quiet calls after it, "Julio started 3 calls lasting 1 min each".
fn lasting(key: &str, call: &Call, more: &[&Call]) -> El {
    let at = call.ended_at.unwrap_or(call.started_at);
    if more.is_empty() {
        let name = call.started_by.name.as_str();
        let others: Vec<_> = call.everyone.iter().filter(|p| p.member_id != call.started_by.member_id).collect();
        let mut said = format!("{name} started a call lasting {}", length(call));
        if !others.is_empty() {
            said.push_str(&format!(" with {}", names(others.into_iter())));
        }
        return event(key, said, Some(name.len()), at);
    }
    let all: Vec<&Call> = std::iter::once(call).chain(more.iter().copied()).collect();
    let mut starters: Vec<&super::Person> = Vec::new();
    for c in &all {
        if !starters.iter().any(|p| p.member_id == c.started_by.member_id) {
            starters.push(&c.started_by);
        }
    }
    let starters = names(starters.into_iter());
    let each: Vec<String> = all.iter().map(|c| length(c)).collect();
    let each = if each.iter().all(|m| *m == each[0]) { format!("{} each", each[0]) } else { each.join(", ") };
    event(key, format!("{starters} started {} calls lasting {each}", all.len()), Some(starters.len()), at)
}

/// `.event > span`: a quiet centered line with who in bold and the time.
fn event(key: &str, said: String, bold: Option<usize>, at: f64) -> El {
    let spans = bold.map(|end| Span { color: Some(color(TEXT)), ..Span::new(0, end) }.bold()).into_iter().collect();
    let time = local(at).map_or_else(String::new, |at| at.strftime("%-H:%M").to_string());
    row().key(key.to_owned()).w_full().my(14.0).justify_center().child(
        row()
            .role("note")
            .label(said.as_str())
            .px(12.0)
            .py(4.0)
            .gap(8.0)
            .center_y()
            .child(icon(&icons::VOLUME, 14.0).color(color(MUTED)))
            .child(rich(said.clone(), spans).font(EVENT).color(color(MUTED)).a11y_hidden())
            .child(text(time).font(EVENT).color(color(FAINT)).a11y_hidden()),
    )
}

/// A call's proposed tasks with its Transcript button, or the button alone; none for a call with
/// neither.
fn actions(notes: &Notes, call: &Call, project: Option<&str>) -> Option<El> {
    let key = format!("chat/call/{}", call.call_id);
    let transcript = call.has_transcript.then(|| transcript_button(&key, &call.call_id));
    if call.proposals.is_empty() {
        return transcript;
    }
    let pending = call.proposals.iter().filter(|p| p.status == "pending").count();
    let state = if pending > 0 { format!("{pending} pending") } else { "All reviewed".into() };
    let head = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(text("Proposed tasks").font(STRONG).color(color(TEXT)))
        .child(text(state).key(format!("{key}/pending")).font(SMALL).color(color(FAINT)).grow(1.0))
        .children(transcript);
    let rows = call.proposals.iter().map(|p| proposal_row("chat/proposal", notes, p, project));
    Some(card(format!("{key}/proposals"), "Proposed tasks").max_w(CARD_WIDTH).child(head).children(rows))
}

/// `.decide`: a raised card.
fn card(key: String, label: &str) -> El {
    col()
        .key(key)
        .role("group")
        .label(label)
        .w_full()
        .mt(10.0)
        .px(16.0)
        .pt(10.0)
        .pb(4.0)
        .radius(14.0)
        .fill(color(RAISED))
        .border(1.0, color(LINE))
}

/// A quiet button that opens the call's transcript in the side panel.
fn transcript_button(key: &str, call_id: &str) -> El {
    let id = call_id.to_owned();
    let button = row()
        .key(format!("{key}/transcript"))
        .role("button")
        .label("Transcript")
        .focusable(true)
        .h(32.0)
        .px(12.0)
        .gap(6.0)
        .center_y()
        .radius(99.0)
        .hover_group()
        .hover_fill(color(HOVER))
        .on_press_tx(nav(move |s: &mut Shell| open_transcript(s, &id)))
        .child(icon(&icons::AUDIO_LINES, 16.0).color(color(MUTED)).group_color(color(TEXT)))
        .child(text("Transcript").font(STRONG).color(color(MUTED)).group_color(color(TEXT)).a11y_hidden());
    pressable(button, false)
}

/// One proposed task: Dismiss and Accept while it waits, with the projects to pick from when
/// accepting asks, or how it was answered with its task.
fn proposal_row(scope: &str, notes: &Notes, p: &Proposal, project: Option<&str>) -> El {
    let key = format!("{scope}/{}", p.proposal_id);
    let line = row().key(key.clone()).w_full().py(10.0).gap(12.0).center_y().border_sides([1.0, 0.0, 0.0, 0.0], color(LINE));
    if p.status != "pending" {
        let accepted = p.status == "accepted";
        let mut said = if accepted { "Accepted".to_owned() } else { "Dismissed".to_owned() };
        if let Some(by) = &p.answered_by {
            said.push_str(&format!(" by {}", by.name));
        }
        // The mark and the word fade in where the buttons were, so an answer reads as taken.
        let reveal = |e: El| e.transition(motion::reveal()).transition_motion(motion::REVEAL_IN, motion::REVEAL_OUT);
        let mark = icon(if accepted { &icons::CHECK } else { &icons::X }, 14.0).color(color(if accepted { SPEAK } else { MUTED }));
        let line = line
            .role("group")
            .label(format!("{}, {}", p.title, said.to_lowercase()))
            .child(reveal(el().key(format!("{key}/mark")).child(mark)))
            .child(text(p.title.as_str()).font(BODY).color(color(MUTED)).truncate().grow(1.0).min_w(0.0))
            .child(reveal(text(said).key(format!("{key}/answered")).font(SMALL).color(color(FAINT))));
        return match p.task_id.clone() {
            Some(task) => {
                let project = project.map(str::to_owned);
                line.child(reveal(
                    button(format!("{key}/open-task"), "Open task")
                        .on_press_tx(nav(move |s: &mut Shell| open_task(s, &task, project.as_deref()))),
                ))
            }
            None => line,
        };
    }
    let mut words = col().grow(1.0).min_w(0.0).child(text(p.title.as_str()).key(format!("{key}/title")).font(STRONG).color(color(TEXT)).wrap());
    if let Some(description) = &p.description {
        words = words.child(text(description.as_str()).font(SMALL).color(color(MUTED)).wrap().mt(2.0));
    }
    let mut line = line.role("group").label(p.title.as_str()).child(words);
    if let Some(owner) = &p.owner {
        line = line.child(
            row()
                .max_w(140.0)
                .gap(6.0)
                .center_y()
                .help(format!("Suggested owner: {}", owner.name))
                .child(face(&owner.member_id, &owner.name, 18.0))
                .child(text(owner.name.as_str()).font(SMALL).color(color(MUTED)).truncate()),
        );
    }
    let busy = notes.waiting(&p.proposal_id);
    let mut no = button(format!("{key}/dismiss"), "Dismiss").disabled(busy);
    let mut yes = primary(&format!("{key}/accept"), "Accept").disabled(busy);
    let choosing = notes.choosing.as_ref().filter(|(id, _)| *id == p.proposal_id);
    if !busy {
        let (id, to) = (p.proposal_id.clone(), project.map(str::to_owned));
        no = no.on_press(move |s: &mut Shell| dismiss(s, &id));
        let id = p.proposal_id.clone();
        yes = yes.expanded(choosing.is_some()).on_press(move |s: &mut Shell| press_accept(s, &id, to.as_deref()));
    }
    let mut item = col().w_full().child(line.child(no).child(yes));
    if let Some((_, projects)) = choosing {
        item = item.child(choices(&key, &p.proposal_id, projects));
    }
    if let Some((_, problem)) = notes.problem.as_ref().filter(|(id, _)| *id == p.proposal_id) {
        item = item.child(
            text(problem.as_str())
                .key(format!("{key}/problem"))
                .font(SMALL)
                .color(color(LIVE))
                .wrap()
                .pb(10.0)
                .transition(motion::reveal())
                .transition_motion(motion::REVEAL_IN, motion::REVEAL_OUT),
        );
    }
    item
}

/// "Choose a project": a conversation without one asks where the task goes, or no project.
fn choices(key: &str, proposal_id: &str, projects: &[(String, String)]) -> El {
    let mut line = row()
        .key(format!("{key}/projects"))
        .role("group")
        .label("Choose a project")
        .w_full()
        .pb(10.0)
        .gap(8.0)
        .flex_wrap()
        .center_y()
        .child(text("Choose a project").font(SMALL).color(color(FAINT)));
    let picks = projects
        .iter()
        .map(|(id, name)| (format!("{key}/project/{id}"), name.as_str(), Some(id.clone())))
        .chain(std::iter::once((format!("{key}/project/none"), "No project", None)));
    for (pick, name, project) in picks {
        let id = proposal_id.to_owned();
        line = line.child(button(pick, name).on_press(move |s: &mut Shell| accept(s, &id, Some(project.clone()))));
    }
    line
}

/// The Inbox's proposals, one card per call: "2 tasks from the call in #general", Open, and each
/// task to accept or dismiss there.
pub fn from_calls(notes: &Notes, proposals: &[Proposal]) -> Vec<El> {
    let mut calls: Vec<(&str, Vec<&Proposal>)> = Vec::new();
    for p in proposals {
        let call = p.call_id.as_deref().unwrap_or(&p.proposal_id);
        match calls.iter_mut().find(|(id, _)| *id == call) {
            Some((_, items)) => items.push(p),
            None => calls.push((call, vec![p])),
        }
    }
    calls
        .into_iter()
        .map(|(call, items)| {
            let first = items[0];
            let tasks = if items.len() == 1 { "A task".to_owned() } else { format!("{} tasks", items.len()) };
            let said = format!("{tasks} from the call in {}", first.place.as_deref().unwrap_or("a conversation"));
            let key = format!("inbox/call/{call}");
            let mut head = row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(icon(&icons::VOLUME, 14.0).color(color(MUTED)))
                .child(text(said.as_str()).key(format!("{key}/said")).font(SMALL).color(color(MUTED)).truncate().grow(1.0).min_w(0.0));
            if let Some(channel) = first.channel_id.clone() {
                head = head.child(
                    button(format!("{key}/open"), "Open").on_press_tx(nav(move |s: &mut Shell| crate::chat::open(s, &channel))),
                );
            }
            let rows = items.iter().map(|p| proposal_row("inbox/proposal", notes, p, p.channel_project_id.as_deref()));
            card(key, &said).child(head.pb(10.0)).children(rows)
        })
        .collect()
}

/// A call's notes as the notetaker writes them: a paragraph, then `## ` headings over `- ` points.
pub fn notes_body(key: &str, body: &str) -> El {
    let mut out = col().key(key.to_owned()).w_full().mt(2.0).gap(2.0);
    for line in body.lines().map(str::trim_end) {
        out = out.child(if let Some(heading) = line.strip_prefix("## ") {
            text(heading).font(STRONG).color(color(TEXT)).mt(8.0)
        } else if let Some(point) = line.strip_prefix("- ") {
            row()
                .w_full()
                .gap(8.0)
                .child(text("•").font(MESSAGE).color(color(MUTED)))
                .child(text(point).font(MESSAGE).color(color(TEXT)).wrap().grow(1.0).min_w(0.0))
        } else if line.is_empty() {
            el().h(4.0)
        } else {
            text(line).font(MESSAGE).color(color(TEXT)).wrap().w_full()
        });
    }
    out
}

/// The side panel with a call's transcript: who said what, and when it will be deleted.
pub fn transcript_panel(notes: &Notes) -> El {
    let call = notes.transcript.as_ref().and_then(|open| notes.call(&open.call_id));
    let mut title = row()
        .key("transcript/title")
        .grow(1.0)
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .child(icon(&icons::AUDIO_LINES, 18.0).color(color(TEXT)))
        .child(text("Transcript").font(TITLE).color(color(TEXT)));
    if let Some(at) = call.and_then(|c| local(c.started_at)) {
        title = title.child(text(format!("Call at {}", at.strftime("%-H:%M"))).font(SMALL).color(color(FAINT)).truncate());
    }
    let head = row()
        .key("transcript/head")
        .w_full()
        .h(HEAD_HEIGHT)
        .pl(20.0)
        .pr(12.0)
        .gap(8.0)
        .center_y()
        .child(title)
        .child(icon_button("transcript/close", "Close transcript", &icons::X, 28.0).on_press_tx(nav(|s: &mut Shell| s.notes.close_transcript())));
    let panel = col()
        .key("panel")
        .role("complementary")
        .label("Transcript")
        .w(PANEL_WIDTH)
        .h_full()
        .fill(color(SIDEBAR))
        .border_sides([0.0, 0.0, 0.0, 1.0], color(LINE))
        .child(head);
    let mut body = col().key("transcript/lines").w_full().grow(1.0).min_h(0.0).pt(8.0).px(20.0).pb(20.0).scroll(ScrollSpec { stick_bottom: false });
    let quiet = |said: &str| text(said).key("transcript/empty").font(BODY).color(color(FAINT)).wrap().py(12.0);
    match notes.transcript.as_ref().and_then(|open| open.transcript.as_ref()) {
        None => {}
        Some(Err(problem)) => body = body.child(text(problem.as_str()).key("transcript/problem").font(SMALL).color(color(LIVE)).wrap().py(12.0)),
        Some(Ok(Transcript { deleted: true, .. })) => body = body.child(quiet("Deleted 30 days after the call.")),
        Some(Ok(transcript)) => {
            if transcript.lines.is_empty() {
                body = body.child(quiet("Nothing was transcribed in this call."));
            }
            for (i, line) in transcript.lines.iter().enumerate() {
                let time = local(line.at).map_or_else(String::new, |at| at.strftime("%-H:%M:%S").to_string());
                body = body.child(
                    row()
                        .key(format!("transcript/line/{i}"))
                        .w_full()
                        .py(6.0)
                        .gap(10.0)
                        .items_start()
                        .child(face(&line.speaker.member_id, &line.speaker.name, 20.0).mt(2.0))
                        .child(
                            col()
                                .grow(1.0)
                                .min_w(0.0)
                                .child(
                                    row()
                                        .gap(8.0)
                                        .center_y()
                                        .child(text(line.speaker.name.as_str()).font(STRONG).color(color(TEXT)))
                                        .child(text(time).font(SMALL).color(color(FAINT))),
                                )
                                .child(text(line.text.as_str()).font(BODY).color(color(TEXT)).wrap()),
                        ),
                );
            }
            if let Some(until) = transcript.kept_until.and_then(local) {
                body = body.child(
                    text(format!("Kept until {}.", until.strftime("%B %-d")))
                        .key("transcript/kept")
                        .font(SMALL)
                        .color(color(FAINT))
                        .pt(12.0),
                );
            }
        }
    }
    panel.child(body)
}
