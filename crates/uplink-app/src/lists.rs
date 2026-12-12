//! The main view for Threads, Mentions and Direct messages, picked at the top of the sidebar:
//! what each has in it as rows that open it, or, with nothing in it yet, what goes there and the
//! one thing to do about it.

use rune::{El, ScrollSpec, col, el, row, text};

use crate::cat::{self, Cat, Eyes};
use crate::empty;
use crate::icons;
use crate::inbox::count;
use crate::look::{BODY, COLUMN_WIDTH, FAINT, HOVER, MUTED, SMALL, TEXT, UNREAD, color, grouped, press_row};
use crate::people::button;
use crate::shell::{Shell, nav};

/// Threads: each thread with replies you haven't read, in the conversations that have something
/// unread, newest reply first (`messages.unreadThreads`). A row opens the thread beside its
/// conversation.
pub fn threads(s: &Shell) -> El {
    let (threads, answered) = s.chat.thread_rows();
    if threads.is_empty() {
        if !answered && s.room.is_some() {
            return empty::loading("threads/loading", "Loading your threads\u{2026}");
        }
        return empty::state(
            "threads/empty",
            &icons::MESSAGES_SQUARE,
            "No threads yet",
            "Reply to a message to start a thread. Threads with replies you haven't read show up here, and open beside the conversation.",
            Some(button("threads/empty/open", "Jump to a channel", true).on_press(crate::switcher::open)),
        );
    }
    let rows = threads.into_iter().map(|thread| {
        let said = match (thread.new_replies, thread.more_new) {
            (n, true) => format!("{}+ new replies", grouped(n)),
            (1, false) => "1 new reply".to_owned(),
            (n, false) => format!("{} new replies", grouped(n)),
        };
        let lead = author_face(&thread.author_id, &thread.name, thread.agent);
        let key = format!("threads/{}", thread.root);
        let (channel, root) = (thread.channel_id, thread.root);
        message_row(&key, lead, &thread.name, &thread.where_, thread.at, &thread.words, Some(said.as_str()))
            .on_press_tx(nav(move |s: &mut Shell| crate::chat::open_thread_at(s, &channel, &root)))
    });
    list("threads", rows.collect())
}

/// Mentions: the messages that mention you or reply to you, newest first
/// (`messages.mentions`). A row opens its conversation at that message.
pub fn mentions(s: &Shell) -> El {
    let mentioned = match s.chat.mentioned_list() {
        Some(Ok(list)) => list,
        Some(Err(problem)) => return empty::state("mentions/problem", &icons::AT_SIGN, "Mentions didn't load", problem, None),
        None if s.room.is_some() => return empty::loading("mentions/loading", "Loading your mentions\u{2026}"),
        None => &[],
    };
    if mentioned.is_empty() {
        return empty::state(
            "mentions/empty",
            &icons::AT_SIGN,
            "No new mentions",
            "When someone @mentions you or replies to you, the message shows up here.",
            None,
        );
    }
    let rows = mentioned.iter().map(|m| {
        let name = m.as_run.as_ref().map_or(m.author.name.as_str(), |run| run.label.as_str());
        let lead = author_face(&m.author.member_id, name, m.author.kind == "agent" && m.as_run.is_none());
        let where_ = if m.channel.kind == "direct" { "Direct message".to_owned() } else { m.channel.label.clone() };
        let reason = (m.reason == "reply").then_some("Replied to you");
        let (channel, message) = (m.channel_id.clone(), m.message_id.clone());
        message_row(&format!("mentions/{}", m.message_id), lead, name, &where_, m.at, &m.preview, reason)
            .on_press_tx(nav(move |s: &mut Shell| crate::chat::open_at(s, &channel, &message)))
    });
    list("mentions", rows.collect())
}

/// Who wrote a message, as the feed draws them: an agent's cat, or a person's face.
fn author_face(id: &str, name: &str, agent: bool) -> El {
    if agent { cat::face(Cat::of(id, name), Eyes::Idle, 32.0) } else { crate::chat::face(id, name, 32.0) }
}

/// One message in a list: who wrote it, where, when, a line of its words, and a quiet note
/// (how many new replies, or that it replied to you).
fn message_row(key: &str, lead: El, name: &str, where_: &str, at: f64, words: &str, note: Option<&str>) -> El {
    let when = crate::chat::list_time(at);
    let mut label = format!("{name} in {where_}, {when}: {words}");
    if let Some(note) = note {
        label = format!("{label}, {note}");
    }
    let mut head = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(text(name).font(UNREAD).color(color(TEXT)).truncate().min_w(0.0).shrink().a11y_hidden())
        .child(text(where_).font(SMALL).color(color(MUTED)).truncate().min_w(0.0).shrink_by(4.0).a11y_hidden())
        .child(el().grow(1.0));
    if let Some(note) = note {
        head = head.child(text(note).font(SMALL).color(color(FAINT)).a11y_hidden());
    }
    head = head.child(text(when).font(SMALL).color(color(FAINT)).a11y_hidden());
    let line = row()
        .key(key.to_owned())
        .role("button")
        .label(label)
        .focusable(true)
        .w_full()
        .px(10.0)
        .py(8.0)
        .gap(12.0)
        .radius(10.0)
        .hover_fill(color(HOVER))
        .child(lead)
        .child(
            col().grow(1.0).min_w(0.0).gap(2.0).child(head).child(
                text(words).font(BODY).color(color(MUTED)).truncate().w_full().min_w(0.0).a11y_hidden(),
            ),
        );
    press_row(line)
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
    /// The latest news: it gives way first, then the name.
    News(&'a str),
}

/// One conversation: its face or mark, its name, a quiet line after it, and its count. A long
/// name truncates before the count beside it moves; the face and the count keep their size.
fn list_row(key: &str, lead: El, name: &str, detail: Option<Detail>, unread: bool, mentions: usize) -> El {
    let label = match &detail {
        Some(Detail::News(detail)) => format!("{name}, {detail}"),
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
