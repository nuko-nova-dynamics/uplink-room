//! The main view for Threads, Mentions and Direct messages, picked at the top of the sidebar:
//! what each has in it as rows that open it, or, with nothing in it yet, what goes there and the
//! one thing to do about it.

use rune::{El, ScrollSpec, col, el, icon, row, text};

use crate::cat::{self, Cat, Eyes};
use crate::empty;
use crate::icons;
use crate::inbox::count;
use crate::look::{BODY, COLUMN_WIDTH, FAINT, HOVER, MUTED, SMALL, TEXT, UNREAD, color, grouped, press_row};
use crate::people::button;
use crate::shell::{Shell, nav};

/// Threads: the room doesn't list the threads you're in yet, so this says where they are.
pub fn threads(s: &Shell) -> El {
    let _ = s;
    empty::state(
        "threads/empty",
        &icons::MESSAGES_SQUARE,
        "No threads yet",
        "Reply to a message to start a thread. Threads you're in show up here, and open beside the conversation.",
        Some(button("threads/empty/open", "Jump to a channel", true).on_press(crate::switcher::open)),
    )
}

/// Mentions: each channel with unread messages that mention you or reply to you.
pub fn mentions(s: &Shell) -> El {
    let mentioned = s.chat.mentioned();
    if mentioned.is_empty() {
        return empty::state(
            "mentions/empty",
            &icons::AT_SIGN,
            "No new mentions",
            "When someone @mentions you or replies to you, the channel shows up here until you read it.",
            None,
        );
    }
    let rows = mentioned.into_iter().map(|(id, name, kind, n)| {
        let channel = id.to_owned();
        let said = if n == 1 { "1 mention".to_owned() } else { format!("{} mentions", grouped(n)) };
        let with = (kind == "direct").then(|| s.chat.directs().find(|d| d.channel_id == id).map(|d| d.with)).flatten();
        let lead = match with {
            Some(with) => crate::chat::face(with, name, 28.0),
            None => el()
                .size(28.0, 28.0)
                .center()
                .child(icon(if kind == "private" { &icons::LOCK } else { &icons::HASH }, 18.0).color(color(MUTED))),
        };
        let name = if kind == "direct" { name.to_owned() } else { format!("#{name}") };
        list_row(&format!("mentions/{id}"), lead, &name, Some(Detail::Count(said.as_str())), true, n)
            .on_press_tx(nav(move |s: &mut Shell| crate::chat::open_conversation(s, &channel)))
    });
    list("mentions", rows.collect())
}

/// Direct messages: your conversations with one other member each, people and agents.
pub fn directs(s: &Shell) -> El {
    let directs: Vec<_> = s.chat.directs().collect();
    if directs.is_empty() {
        let (title, said) = if s.chat.listed() || s.room.is_none() {
            ("No direct messages yet", "Message a teammate or an agent one to one. Your conversations show up here.")
        } else {
            ("Loading your conversations\u{2026}", "")
        };
        if said.is_empty() {
            return empty::loading("directs/loading", title);
        }
        return empty::state(
            "directs/empty",
            &icons::MESSAGE_CIRCLE,
            title,
            said,
            Some(button("directs/empty/new", "New message", true).on_press(crate::switcher::open)),
        );
    }
    let agents = s.people.agents(&s.chat);
    let rows = directs.iter().map(|d| {
        let lead = match agents.iter().find(|a| a.member_id == d.with) {
            Some(agent) => cat::face(Cat::of(agent.member_id, agent.name), Eyes::of(agent.state), 28.0),
            None => crate::chat::face(d.with, d.name, 28.0),
        };
        let channel = d.channel_id.to_owned();
        list_row(&format!("directs/{}", d.channel_id), lead, d.name, d.news.as_deref().map(Detail::News), d.unread, d.mentions)
            .on_press_tx(nav(move |s: &mut Shell| crate::chat::open_conversation(s, &channel)))
    });
    list("directs", rows.collect())
}

/// The rows in the feed's column, scrolling under the header.
fn list(key: &str, rows: Vec<El>) -> El {
    col()
        .key(format!("{key}/feed"))
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .pt(16.0)
        .px(24.0)
        .pb(8.0)
        .items_center()
        .scroll(ScrollSpec { stick_bottom: false })
        .child(col().key(format!("{key}/list")).role("list").w_full().max_w(COLUMN_WIDTH).gap(2.0).children(rows))
}

/// The quiet words after a row's name.
enum Detail<'a> {
    /// How many mentions: short, and read whole, so the name gives way to it.
    Count(&'a str),
    /// The latest news: it gives way first, then the name.
    News(&'a str),
}

/// One conversation: its face or mark, its name, a quiet line after it, and its count. A long
/// name truncates before the count beside it moves; the face and the count keep their size.
fn list_row(key: &str, lead: El, name: &str, detail: Option<Detail>, unread: bool, mentions: usize) -> El {
    let label = match &detail {
        Some(Detail::Count(detail) | Detail::News(detail)) => format!("{name}, {detail}"),
        None => name.to_owned(),
    };
    let mut line = row()
        .key(key.to_owned())
        .role("button")
        .label(label)
        .focusable(true)
        .w_full()
        .min_h(44.0)
        .px(10.0)
        .py(6.0)
        .gap(12.0)
        .center_y()
        .radius(10.0)
        .hover_fill(color(HOVER))
        .child(lead)
        .child(
            text(name)
                .font(if unread { UNREAD } else { BODY })
                .color(color(if unread { TEXT } else { MUTED }))
                .truncate()
                .min_w(0.0)
                .shrink()
                .a11y_hidden(),
        );
    match detail {
        Some(Detail::Count(said)) => line = line.child(text(said).font(SMALL).color(color(FAINT)).a11y_hidden()),
        Some(Detail::News(said)) => {
            // Far more willing to give way than the name: the name says which row it is.
            line = line.child(text(said).font(SMALL).color(color(FAINT)).truncate().min_w(0.0).shrink_by(8.0).a11y_hidden());
        }
        None => {}
    }
    line = line.child(el().grow(1.0));
    if mentions > 0 {
        line = line.child(count(mentions));
    }
    press_row(line)
}
