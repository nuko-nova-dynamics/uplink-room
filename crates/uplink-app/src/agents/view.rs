//! How agents look: the sidebar's `.bot` rows, and the header, typing dots and working line of a
//! one-to-one conversation with an agent (design/rune-mockup/index.html).

use rune::{Beat, Current, El, Sequence, col, el, row, text};

use super::{Agents, computer, stop, urgency};
use crate::cat::{self, Cat, Eyes};
use crate::chat::{self, AgentLook};
use crate::look::{
    AUTHOR, BODY, COLUMN_WIDTH, CURRENT, DOING, EVENT, FAINT, HOVER, MUTED, NAME, RAISED, SIDEBAR,
    SPEAK, TEXT, WAIT, color, press_row, pressable,
};
use crate::people::Agent;
use crate::shell::{Place, Shell, head_title, nav};

/// `@keyframes dots`: each typing dot brightens in turn.
const DOTS: &[Beat] = &[
    Beat::new(0.0).opacity(0.35),
    Beat::new(0.36).opacity(1.0),
    Beat::new(0.72).opacity(0.35),
    Beat::new(1.2).opacity(0.35),
];

/// `@keyframes breathe`: what a working agent is on fades a little and back.
const BREATHE: &[Beat] = &[Beat::new(0.0), Beat::new(0.8).opacity(0.55), Beat::new(1.6)];

/// The agent the open conversation is with alone, as the people list it.
pub(super) fn open_agent(s: &Shell) -> Option<Agent<'_>> {
    if s.place != Place::Conversation {
        return None;
    }
    // An agent whose direct message the room is still opening shows as open already.
    let pending = || s.chat.pending().filter(|(id, _)| s.people.agents(&s.chat).iter().any(|a| a.member_id == *id));
    let (id, name) = s.chat.open_agent().or_else(pending)?;
    let agent = s.people.agents(&s.chat).into_iter().find(|a| a.member_id == id);
    // Before the member list answers, the conversation still knows who it's with.
    Some(agent.unwrap_or(Agent { member_id: id, name, state: "idle", line: None, doing: String::new() }))
}

/// The sidebar's Agents section: the team's agents, most urgent first (Shell.tsx, `ROSTER_ORDER`).
pub fn sidebar_rows(s: &Shell) -> Vec<El> {
    let mut agents = s.people.agents(&s.chat);
    agents.sort_by_key(|a| urgency(a.state));
    let open = open_agent(s).map(|a| a.member_id.to_owned());
    agents.iter().map(|agent| bot_row(agent, open.as_deref() == Some(agent.member_id))).collect()
}

/// `.bot`: the agent's cat, its name and what it's on; waiting on someone in the wait color.
fn bot_row(agent: &Agent<'_>, on: bool) -> El {
    let id = agent.member_id.to_owned();
    let waiting = agent.state == "waiting";
    let mut avatar = el().size(36.0, 36.0).child(cat::face(Cat::of(agent.member_id, agent.name), Eyes::of(agent.state), 36.0));
    if agent.state == "working" {
        // `.av .dot`: 12 points with a 3-point ring in the sidebar's color.
        avatar = avatar.child(
            el().absolute(25.0, 25.0)
                .size(12.0, 12.0)
                .radius(6.0)
                .center()
                .fill(color(SIDEBAR))
                .child(el().size(6.0, 6.0).radius(3.0).fill(color(SPEAK))),
        );
    }
    let mut lines = col()
        .grow(1.0)
        .min_w(0.0)
        .child(text(agent.name).font(NAME).color(color(TEXT)).truncate().a11y_hidden());
    if !agent.doing.is_empty() {
        lines = lines.child(
            text(agent.doing.as_str())
                .key(format!("agents/{id}/doing"))
                .font(DOING)
                .color(color(if waiting { WAIT } else { MUTED }))
                .truncate()
                .a11y_hidden(),
        );
    }
    let label = if agent.doing.is_empty() { agent.name.to_owned() } else { format!("{}, {}", agent.name, agent.doing) };
    let mut row = row()
        .key(format!("agents/{id}"))
        .role("button")
        .label(label)
        .focusable(true)
        .w_full()
        .px(8.0)
        .py(6.0)
        .gap(10.0)
        .center_y()
        .radius(10.0)
        .hover_fill(color(HOVER))
        // Picking an agent goes there at once, like any place in the sidebar.
        .on_press_tx(nav(move |s: &mut Shell| chat::message(s, &id)))
        .child(avatar)
        .child(lines);
    if on {
        row = row.current(Current::Page).fill(color(CURRENT));
    }
    press_row(row)
}

/// The main view's header for a conversation with an agent, laid out as a channel's: its cat,
/// its name and what it's on, then `.cdot` in its color while its computer is on, which shows and
/// hides the computer's panel. `docked` says whether the side panel fits beside the conversation.
pub fn head(s: &Shell, docked: bool) -> Option<(Option<El>, Option<El>)> {
    let agent = open_agent(s)?;
    let kind = Cat::of(agent.member_id, agent.name);
    // What it's on, in the wait color while it waits on someone, as its sidebar row says it.
    let waiting = agent.state == "waiting";
    let detail = (!agent.doing.is_empty() && !waiting).then_some(agent.doing.as_str());
    let mut title = head_title(cat::face(kind, Eyes::of(agent.state), 24.0), agent.name, detail);
    if waiting && !agent.doing.is_empty() {
        title = title.child(text(agent.doing.as_str()).key("main/head/detail").font(DOING).color(color(WAIT)).truncate().min_w(0.0));
    }
    if s.agents.computer_on(agent.member_id) {
        let shown = s.agents.computer_shown(agent.member_id, docked);
        title = title.child(
            el().key("main/pill/computer")
                .role("button")
                .label(format!("{} {}'s computer", if shown { "Hide" } else { "Show" }, agent.name))
                .help(format!("{} {}'s computer", if shown { "Hide" } else { "Show" }, agent.name))
                .focusable(true)
                .checked(shown)
                .size(16.0, 16.0)
                .center()
                .on_press(move |s: &mut Shell| computer::toggle(s, docked))
                .child(el().size(8.0, 8.0).radius(4.0).fill(color(kind.color()))),
        );
    }
    Some((Some(title), None))
}

/// What a conversation with an agent adds to a plain one, while one is open.
pub fn look(s: &Shell) -> Option<AgentLook> {
    let agent = open_agent(s)?;
    let kind = Cat::of(agent.member_id, agent.name);
    let working = agent.state == "working";
    let (typing, _) = s.agents.typing(agent.member_id);
    Some(AgentLook {
        tint: kind.color(),
        // A working agent takes what you write at its next turn.
        placeholder: if working { format!("Queue a message for {}", agent.name) } else { format!("Message {}", agent.name) },
        after: typing.then(|| typing_row(&agent, kind)).into_iter().collect(),
        working: working.then(|| working_line(&s.agents, &agent, kind)),
    })
}

/// The agent writing back: its thinking cat, its name and `.typing`'s three dots.
fn typing_row(agent: &Agent<'_>, kind: Cat) -> El {
    let dots = [0.0, 0.15, 0.3].map(|delay| {
        el().size(7.0, 7.0)
            .radius(3.5)
            .fill(color(FAINT))
            .sequence(Sequence::new(DOTS).delay(delay).repeating())
    });
    let bubble = row()
        .key("chat/typing/dots")
        .role("status")
        .label(format!("{} is typing", agent.name))
        .self_start()
        .mt(4.0)
        .px(14.0)
        .py(10.0)
        .gap(4.0)
        .center_y()
        .radius(18.0)
        .fill(color(RAISED))
        .children(dots);
    let meta = row()
        .gap(8.0)
        .center_y()
        .child(text(agent.name).font(AUTHOR).color(color(TEXT)))
        .child(chat::tag("Agent"));
    row()
        .key("chat/typing")
        .w_full()
        .mx(-8.0)
        .px(8.0)
        .py(6.0)
        .gap(12.0)
        .child(cat::face(kind, Eyes::Thinking, 40.0))
        .child(col().grow(1.0).min_w(0.0).child(meta).child(bubble))
}

/// `.working`: over the composer while the agent works, what it's on, breathing, and Stop when
/// it drives a run the room can stop.
fn working_line(agents: &Agents, agent: &Agent<'_>, kind: Cat) -> El {
    let phrase = agent.line.unwrap_or("Working");
    let mut line = row()
        .key("agent/working")
        .w_full()
        .max_w(COLUMN_WIDTH)
        .px(24.0)
        .pb(6.0)
        .min_h(28.0)
        .gap(10.0)
        .center_y()
        .child(cat::face(kind, Eyes::Working, 20.0))
        .child(
            text(phrase)
                .key("agent/working/phrase")
                .font(BODY)
                .color(color(TEXT))
                .truncate()
                .min_w(0.0)
                .sequence(Sequence::new(BREATHE).repeating()),
        );
    if let Some(problem) = &agents.problem {
        line = line.child(text(problem.as_str()).key("agent/working/problem").font(DOING).color(color(WAIT)).truncate().min_w(0.0));
    }
    line = line.child(el().grow(1.0));
    if agents.run_of(agent.member_id).is_some() {
        let button = el()
            .key("agent/working/stop")
            .role("button")
            .label(format!("Stop {}", agent.name))
            .focusable(true)
            .px(10.0)
            .py(2.0)
            .radius(99.0)
            .hover_group()
            .hover_fill(color(RAISED))
            .on_press(stop)
            .child(text("Stop").font(EVENT).color(color(MUTED)).group_color(color(TEXT)).a11y_hidden());
        line = line.child(pressable(button, false));
    }
    row().w_full().justify_center().child(line)
}
