//! How conversations look: the sidebar's rows, the open conversation's header, messages and
//! composer, and a thread in the side panel, as the mockup's conversation view draws them.

use std::collections::{HashMap, HashSet};

use rune::{
    Align, Current, El, Key, ScrollSpec, Transition, Tx, auto_grow, col, edit_access, el, icon, row, text,
    text_input,
};

use super::emoji::{self, Target};
use super::{Author, Channel, Chat, Delivery, Editing, Message, attach, mention, send};
use crate::cat::{self, Cat, Eyes};
use crate::icons;
use crate::inbox::count;
use crate::markdown;
use crate::look::{
    AUTHOR, BODY, COMPOSE, CURRENT, EVENT, EVENT_NUM, FACES, FAINT, FIELD_FOCUS, HEAD_HEIGHT, HOVER, LINE,
    LINK, LIVE, MESSAGE, MESSAGE_HOVER, MUTED, ON_PRIMARY, PANEL_WIDTH, PRIMARY, RAISED,
    REACTED, SIDEBAR, SMALL, TAG, TEXT, TITLE, UNREAD, WAIT, color, COLUMN_WIDTH, motion, press_row,
    pressable, rolling,
};
use crate::notes::{Notes, Timeline, notes_body, timeline};
use crate::shell::{Place, Shell, head_title, icon_button, initials, nav};

/// The team's channels under Channels: a private one (ADR 0016) with a lock where a team
/// channel has its #.
pub fn channel_rows(chat: &Chat, place: Place) -> Vec<El> {
    conversations(chat, |c| c.kind == "channel" || c.kind == "private")
        .map(|channel| {
            let private = channel.kind == "private";
            let on = place == Place::Conversation && chat.is_open(&channel.channel_id);
            // Set to nothing (notify::level): fainter, with a muted mark, until it's open.
            let muted = channel.muted();
            let tint = color(if on || channel.unread() { TEXT } else if muted { FAINT } else { MUTED });
            let id = channel.channel_id.clone();
            let mut label = if private { format!("{}, private", row_label(channel)) } else { row_label(channel) };
            if muted {
                label.push_str(", muted");
            }
            let mut row = row()
                .key(format!("channel/{}", channel.channel_id))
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
                .on_press_tx(nav(move |s: &mut Shell| super::open(s, &id)))
                .child(icon(if private { &icons::LOCK } else { &icons::HASH }, 18.0).color(tint).group_color(color(TEXT)))
                .child(
                    text(channel.name.as_str())
                        .font(if channel.unread() { UNREAD } else { BODY })
                        .color(tint)
                        .group_color(color(TEXT))
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                        .a11y_hidden(),
                );
            if muted {
                row = row.child(text("Muted").key(format!("channel/{}/muted", channel.channel_id)).font(TAG).color(tint).group_color(color(MUTED)).a11y_hidden());
            }
            if channel.mentions > 0 {
                row = row.child(count(channel.mentions));
            }
            if on {
                row = row.current(Current::Page).fill(color(CURRENT));
            }
            press_row(row)
        })
        .collect()
}

/// Your direct messages with more than one other member (or with a run), under People after the
/// people, newest first: `.person-row`. A direct message with one person is on their row instead
/// (people::sidebar_rows). One you closed stays out until something new is posted in it.
pub fn group_rows(chat: &Chat, place: Place) -> Vec<El> {
    let me = chat.me.as_deref();
    conversations(chat, |c| c.kind == "direct" && !c.closed && !c.one_to_one(me))
        .map(|dm| {
            let on = place == Place::Conversation && chat.is_open(&dm.channel_id);
            let id = dm.channel_id.clone();
            let mut row = row()
                .key(format!("direct/{}", dm.channel_id))
                .role("button")
                .label(row_label(dm))
                .focusable(true)
                .w_full()
                .min_h(32.0)
                .px(8.0)
                .py(5.0)
                .gap(10.0)
                .center_y()
                .radius(8.0)
                .hover_fill(color(HOVER))
                .on_press_tx(nav(move |s: &mut Shell| super::open(s, &id)))
                .child(face(dm.other(chat.me.as_deref()), &dm.name, 24.0))
                .child(
                    text(dm.name.as_str())
                        .font(if dm.unread() { UNREAD } else { BODY })
                        .color(color(TEXT))
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                        .a11y_hidden(),
                );
            if dm.mentions > 0 {
                row = row.child(count(dm.mentions));
            }
            if on {
                row = row.current(Current::Page).fill(color(CURRENT));
            }
            press_row(row)
        })
        .collect()
}

/// A row's name, with what's new in it for a screen reader.
fn row_label(channel: &Channel) -> String {
    match channel.news() {
        Some(news) => format!("{}, {news}", channel.name),
        None => channel.name.clone(),
    }
}

fn conversations(chat: &Chat, keep: impl Fn(&Channel) -> bool) -> impl Iterator<Item = &Channel> {
    chat.channels.iter().flatten().filter(move |c| keep(c))
}

impl Chat {
    /// Whether `id` is the conversation open in the main view.
    pub fn is_open(&self, id: &str) -> bool {
        self.open.as_ref().is_some_and(|open| open.channel_id == id)
    }
}

/// The main view's header for the open conversation: a channel's name at the start (a private
/// one's with its members), the person a direct message is with as `.pill` in the middle, or a
/// Pair's own header.
pub fn head(s: &Shell) -> (Option<El>, Option<El>) {
    let chat = &s.chat;
    let hint = |id: &str| s.people.others(chat).into_iter().find(|(member, ..)| member == id).and_then(|(.., hint)| hint);
    let Some(channel) = chat.open_channel() else {
        // A direct message on its way: who it's with, as it will show once open.
        let Some((id, name)) = chat.pending() else { return (None, None) };
        return (Some(head_title(face(id, name, 24.0), name, hint(id).as_deref())), None);
    };
    if channel.is_pair() {
        return crate::pairs::head(s);
    }
    if channel.kind == "direct" {
        // Who it's with, with what they're doing, where a channel has its # and name.
        let other = channel.other(chat.me.as_deref());
        let detail = channel.one_to_one(chat.me.as_deref()).then(|| hint(other)).flatten();
        return (Some(head_title(face(other, &channel.name, 24.0), &channel.name, detail.as_deref())), None);
    }
    let private = channel.kind == "private";
    let glyph = el().size(24.0, 24.0).center().child(icon(if private { &icons::LOCK } else { &icons::HASH }, 18.0).color(color(TEXT)));
    let mut name = head_title(glyph, &channel.name, None);
    if private {
        name = name.label(format!("Private channel {}", channel.name)).child(crate::private::members_button(s));
    }
    (Some(name), None)
}

/// What a one-to-one conversation with an agent adds to a plain one (agents::look): the send
/// button in the agent's color, what the composer says, what the agent is doing after the
/// messages, and its working line over the composer.
pub struct AgentLook {
    pub tint: u32,
    pub placeholder: String,
    pub after: Vec<El>,
    pub working: Option<El>,
}

/// `.send.ready` in an agent's color draws its arrow white.
const AGENT_ARROW: u32 = 0xffffff;

/// Each approval that waits on you in the open conversation, by the message it goes under: the
/// newest of its run's line and its driver's messages after it, as the mockup has it under the
/// agent's report.
pub fn approvals(s: &Shell) -> HashMap<String, El> {
    let mut under = HashMap::new();
    let Some(messages) = s.chat.open.as_ref().and_then(|open| open.shown()) else { return under };
    let mut seen = HashSet::new();
    for (i, line) in messages.iter().enumerate().rev() {
        let Some(run) = line.system.as_ref().filter(|system| system.kind == "run").and_then(|system| system.run_id.as_deref()) else {
            continue;
        };
        if !seen.insert(run) {
            continue;
        }
        let Some((card, driver)) = crate::inbox::approval_card(s, run, &format!("chat/approval/{run}")) else { continue };
        let last = messages[i..]
            .iter()
            .rev()
            .find(|m| m.system.is_none() && driver == Some(m.author.member_id.as_str()))
            .unwrap_or(line);
        under.insert(last.message_id.clone(), card);
    }
    under
}

/// The open conversation: its messages and calls over the composer, with `approvals` under theirs.
/// `copied` names the Copy button whose code was just copied, which shows a check for a moment.
pub fn conversation(chat: &Chat, notes: &Notes, approvals: HashMap<String, El>, mut agent: Option<AgentLook>, copied: Option<&str>) -> El {
    let mut body = col().key("chat").w_full().grow(1.0).min_h(0.0);
    let (Some(open), Some(channel)) = (&chat.open, chat.open_channel()) else {
        // A direct message the room is still opening, or couldn't.
        let Some((id, name)) = chat.pending() else { return body };
        let who = if name.is_empty() { "them" } else { name };
        let shown = match chat.problem() {
            Some(problem) => {
                let member = id.to_owned();
                let again = crate::people::button("chat/pending/again", "Try again", true)
                    .on_press_tx(nav(move |s: &mut Shell| super::message(s, &member)));
                crate::empty::state("chat/pending", &icons::ALERT, &format!("Couldn't open your conversation with {who}"), problem, Some(again))
            }
            // Most open well inside the delay: until then the place is simply empty.
            None if chat.loading.slow => crate::empty::loading("chat/pending", &format!("Opening your conversation with {who}\u{2026}")),
            None => waiting("chat/pending"),
        };
        return body.child(shown);
    };
    // Nothing written here yet: what the place is for, where the messages would be.
    let mut start = None;
    let agent_after = agent.as_ref().is_some_and(|a| !a.after.is_empty());
    let mut column = col().key("chat/column").w_full().max_w(COLUMN_WIDTH);
    // Opened at an older message: the ones around it, until you jump to the newest.
    let around = open.around_shown();
    if let Some(messages) = open.shown() {
        if !around {
            // Older messages load once the oldest one loaded comes into view.
            column = column.child(
                el().key("chat/older")
                    .w_full()
                    .h(1.0)
                    .on_visible(|s: &mut Shell, seen, _| {
                        if seen {
                            super::load_older(s);
                        }
                    }),
            );
        }
        let new_at = new_divider(messages, open.read_at_open, chat.me_here());
        let shown: Vec<(&str, f64)> = messages.iter().map(|m| (m.message_id.as_str(), m.posted_at)).collect();
        let all = open.messages.as_ref().is_some_and(|m| m.len() < open.limit);
        let calls = timeline(notes, &channel.channel_id, &shown, all, around, channel.project_id.as_deref());
        let sending = if around { Vec::new() } else { sending(chat, &channel.channel_id, messages) };
        let among = Among { calls, approvals, sending: &sending, copied };
        let items = feed(chat, "chat", messages, None, new_at, open.read_at_open, among);
        if items.is_empty() && !around {
            start = Some(first_words(channel, agent.is_some()));
        }
        column = column.children(items);
        // Your newest message to an agent says it arrived, under it as iMessage does, until the
        // agent answers. While one of yours is still on its way, that one hasn't arrived yet.
        if agent.is_some()
            && sending.is_empty()
            && let Some(last) = messages.last().filter(|m| m.wrote(chat.me_here()) && m.system.is_none())
        {
            column = column.children(sent_notes(&last.deliveries));
        }
        if around {
            column = column.child(
                row().w_full().my(14.0).justify_center().child(
                    row()
                        .key("chat/newest")
                        .role("button")
                        .label("Jump to the newest messages")
                        .focusable(true)
                        .px(12.0)
                        .py(4.0)
                        .gap(8.0)
                        .center_y()
                        .radius(99.0)
                        .hover_fill(color(HOVER))
                        .on_press_tx(|s: &mut Shell, tx| {
                            // Like scrolling: the newest are simply there.
                            tx.instant();
                            super::jump_to_newest(s, tx);
                        })
                        .child(icon(&icons::ARROW_DOWN, 14.0).color(color(LINK)))
                        .child(text("Jump to the newest messages").font(EVENT).color(color(LINK)).a11y_hidden()),
                ),
            );
        }
    }
    if let Some(agent) = &mut agent {
        column = column.children(std::mem::take(&mut agent.after));
    }
    let quiet = start.is_some() && !agent_after;
    body = if open.shown().is_none() {
        // The first page of messages is on its way: the loading line shows only when it's slow,
        // so a quick load goes straight from nothing to the messages.
        if chat.loading.slow {
            body.child(crate::empty::loading("chat/loading", "Loading messages\u{2026}"))
        } else {
            body.child(waiting("chat/loading"))
        }
    } else if let (true, Some(start)) = (quiet, start) {
        body.child(start)
    } else {
        body.child(
        col()
            .key("chat/feed")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .pt(20.0)
            .px(24.0)
            .pb(8.0)
            .items_center()
            .scroll(ScrollSpec { stick_bottom: true })
            .on_layout_tx(|s: &mut Shell, rect, tx: &mut Tx| attach::feed_laid_out(s, "chat/feed", rect, tx))
            .child(column),
        )
    };
    // An ended Pair can be read, not written in (lib/pairs.ts, `pairEndedLine`).
    if let Some(ended) = &channel.ended {
        return body.child(
            row().w_full().px(24.0).pb(20.0).justify_center().child(
                row()
                    .w_full()
                    .max_w(COLUMN_WIDTH)
                    .min_h(40.0)
                    .center_y()
                    .justify_center()
                    .child(text(ended.as_str()).key("composer/ended").font(BODY).color(color(MUTED)).wrap()),
            ),
        );
    }
    let placeholder = if channel.kind == "channel" {
        format!("Message #{}", channel.name)
    } else {
        format!("Message {}", channel.name)
    };
    let warnings: Vec<&str> = channel.runs.iter().filter_map(|r| r.warning.as_deref()).collect();
    // Files dropped anywhere on the conversation attach to its message; a Pair takes words only.
    if chat.open_pair().is_none() {
        body = drop_target(body, &channel.channel_id);
    }
    let Some(agent) = agent else {
        return body.child(composer(chat, "composer", &channel.channel_id, &placeholder, &warnings, false, PRIMARY));
    };
    let body = body.children(agent.working);
    body.child(composer(chat, "composer", &channel.channel_id, &agent.placeholder, &warnings, false, agent.tint))
}

/// Where a loading line will show if the load turns out slow: the space it takes, empty.
fn waiting(key: &str) -> El {
    col().key(key.to_owned()).w_full().grow(1.0).min_h(0.0)
}

/// How far the room's clock may run behind this one, in ms, for a listed message to stand for
/// one you sent before the room's answer came.
const EARLY_MS: f64 = 60_000.0;

/// A message of yours on its way, drawn as the room will list it.
struct Sending {
    message: Message,
    id: u64,
    /// It has taken long enough to say it's still sending.
    slow: bool,
}

/// Your messages on their way from composer `draft`, in the order written: the ones the room
/// took but hasn't listed in `shown` yet, then the ones still waiting to go.
fn sending(chat: &Chat, draft: &str, shown: &[Message]) -> Vec<Sending> {
    let me = chat.me_here().unwrap_or_default();
    let name = chat.my_name();
    let posted = chat.sent.iter().filter(|out| !super::lists(shown, out));
    // Should the room's list come before its answer to the send, the message is there already:
    // your newest ones with the same words stand for it, so it never shows twice.
    let recent = shown.iter().rev().take(8).filter(|m| m.wrote(Some(me)));
    let mut listed: Vec<&Message> = recent.filter(|m| !chat.landed.contains_key(&m.message_id)).collect();
    let waiting = chat.outbox.iter().filter(move |out| {
        let early = listed.iter().position(|m| m.body == out.body && m.posted_at >= out.at - EARLY_MS);
        early.map(|i| listed.remove(i)).is_none()
    });
    posted
        .chain(waiting)
        .filter(|out| out.draft == draft)
        .map(|out| Sending {
            message: Message {
                message_id: format!("sending-{}", out.id),
                seq: None,
                author: Author { member_id: me.to_owned(), name: name.clone(), kind: "person".into() },
                body: out.body.clone(),
                format: None,
                reply_count: 0,
                last_reply_at: None,
                last_reply_seq: None,
                reactions: Vec::new(),
                as_run: None,
                addressed_runs: Vec::new(),
                pinned: None,
                system: None,
                deliveries: Vec::new(),
                edited_at: None,
                revision: None,
                deleted_at: None,
                posted_at: out.at,
                attachments: out.files.clone(),
            },
            id: out.id,
            slow: out.wait.slow,
        })
        .collect()
}

/// What an empty conversation says where its messages will be: whose start it is, and what to
/// write. `agent` says it's a conversation with an agent.
fn first_words(channel: &Channel, agent: bool) -> El {
    let key = "chat/empty";
    let (glyph, title, said) = match channel.kind.as_str() {
        "direct" if agent => (
            &icons::MESSAGE_CIRCLE,
            format!("This is the start of your conversation with {}", channel.name),
            format!("Ask {} for something, or hand it a task. It answers here.", channel.name),
        ),
        "direct" => (
            &icons::MESSAGE_CIRCLE,
            format!("This is the start of your conversation with {}", channel.name),
            format!("Only you and {} see what's written here. Say hello below.", channel.name),
        ),
        "pair" => (&icons::LINK, "Nothing written in this Pair yet".to_owned(), "What you and the others in it write shows up here.".to_owned()),
        "private" => (
            &icons::LOCK,
            format!("This is the start of #{}", channel.name),
            "Only the people in this channel see what's written here. Say hello below.".to_owned(),
        ),
        _ => (
            &icons::HASH,
            format!("This is the start of #{}", channel.name),
            "Everyone in the team can read and write here. Say hello, or share what you're working on.".to_owned(),
        ),
    };
    crate::empty::state(key, glyph, &title, &said, None)
}

/// `.sent-note`: "Delivered" under your newest message to an agent. An agent the room reaches by
/// a webhook or that checks in on its own schedule says instead what happened to the message
/// (components/chat/Deliveries.tsx, `deliveryLine`).
fn sent_notes(deliveries: &[Delivery]) -> Vec<El> {
    let note = |key: String, said: String, tint: u32| {
        text(said).key(key).font(SMALL).color(color(tint)).mt(2.0).ml(60.0).wrap()
    };
    if deliveries.is_empty() {
        return vec![note("chat/delivered".into(), "Delivered".into(), FAINT)];
    }
    deliveries
        .iter()
        .enumerate()
        .map(|(i, d)| {
            let name = &d.to.name;
            let (said, tint) = match d.status.as_str() {
                "sending" => (format!("Sending to {name}…"), FAINT),
                "sent" => (format!("Sent to {name}. It answers here when its run is done."), FAINT),
                "failed" => (
                    format!("Failed to send to {name}: {}", d.reason.as_deref().unwrap_or("webhook rejected it.")),
                    WAIT,
                ),
                "waiting" => (format!("{name} checks in on its own schedule and sees this when it next checks."), FAINT),
                _ => (format!("Seen by {name}"), FAINT),
            };
            note(format!("chat/delivered/{i}"), said, tint)
        })
        .collect()
}

/// Where the "new" divider goes: before the first message after what you had read when you
/// opened the conversation, unless you wrote it (lib/chat.ts, `unreadMark`).
fn new_divider(messages: &[Message], read: Option<f64>, me: Option<&str>) -> Option<usize> {
    let read = read?;
    messages
        .iter()
        .position(|m| m.seq.is_some_and(|seq| seq > read) && !m.wrote(me))
}

/// What sits among a conversation's messages: its calls, the approvals that wait on you under
/// the messages they go with, your messages on their way after them, and the Copy button that
/// just copied.
struct Among<'a> {
    calls: Timeline,
    approvals: HashMap<String, El>,
    sending: &'a [Sending],
    copied: Option<&'a str>,
}

/// Messages with their day dividers, under one name while one author keeps writing, and the
/// conversation's calls among them. `after` is the message they follow, if it's shown above
/// them: a thread's first message.
fn feed(
    chat: &Chat,
    scope: &str,
    messages: &[Message],
    after: Option<&Message>,
    new_at: Option<usize>,
    read: Option<f64>,
    among: Among<'_>,
) -> Vec<El> {
    let Among { mut calls, mut approvals, sending, copied } = among;
    let mut items = Vec::new();
    let mut day = after.map(|m| m.posted_at);
    let mut prev: Option<&Message> = None;
    let call_line = |items: &mut Vec<El>, day: &mut Option<f64>, event: crate::notes::Event| {
        if day.is_none_or(|day| !super::same_day(day, event.at)) {
            items.push(divider(format!("{scope}/day/{}", event.key), &day_label(event.at), FAINT));
        }
        *day = Some(event.at);
        items.push(event.el);
    };
    // Yours on their way come last, and follow the same rules as the room's messages, so when
    // the room's copy takes a row's place nothing around it moves.
    let all = messages.iter().map(|m| (m, None)).chain(sending.iter().map(|s| (&s.message, Some(s))));
    for (i, (message, on_its_way)) in all.enumerate() {
        while let Some(event) = calls.next_before(message.posted_at) {
            call_line(&mut items, &mut day, event);
            prev = None;
        }
        if day.is_none_or(|day| !super::same_day(day, message.posted_at)) {
            items.push(divider(format!("{scope}/day/{}", message.message_id), &day_label(message.posted_at), FAINT));
            prev = None;
        }
        if new_at == Some(i) {
            items.push(divider(format!("{scope}/new"), "New", LIVE));
            prev = None;
        }
        let continues = prev.is_some_and(|p| message.continues(p));
        let shown = Shown { continues, read, notes: calls.is_notes(&message.message_id), sending: on_its_way, copied };
        items.push(message_view(chat, scope, message, shown));
        day = Some(message.posted_at);
        prev = Some(message);
        if let Some(card) = approvals.remove(&message.message_id) {
            // `.decide` sits in the message's column, past its face.
            items.push(col().w_full().pl(52.0).pb(6.0).child(card.mt(10.0).max_w(620.0)));
            prev = None;
        }
        // A call's proposed tasks sit under its notes, and what comes next starts its own group.
        if let Some(under) = calls.under(&message.message_id) {
            items.push(under);
            prev = None;
        }
    }
    for event in calls.rest() {
        call_line(&mut items, &mut day, event);
    }
    items
}

/// `.day`: a label between two lines.
fn divider(key: String, label: &str, tint: u32) -> El {
    let line = || el().grow(1.0).h(1.0).fill(color(if tint == FAINT { LINE } else { tint }));
    row()
        .key(key)
        .w_full()
        .mt(8.0)
        .mb(18.0)
        .gap(12.0)
        .center_y()
        .child(line())
        .child(text(label).font(SMALL).color(color(tint)))
        .child(line())
}

/// "Today", "Yesterday", or "Monday, November 2" with the year when it isn't this one
/// (lib/chat.ts, `dayLabel`).
fn day_label(ms: f64) -> String {
    let (Some(at), Some(now)) = (super::local(ms), super::local(super::now_ms())) else {
        return String::new();
    };
    let days = (now.date() - at.date()).get_days();
    if days == 0 {
        "Today".into()
    } else if days == 1 {
        "Yesterday".into()
    } else if at.year() == now.year() {
        at.strftime("%A, %B %-d").to_string()
    } else {
        at.strftime("%A, %B %-d, %Y").to_string()
    }
}

/// When a message in a list came: "10:23" today, and its day before that ("Yesterday, 15:12").
pub(crate) fn list_time(ms: f64) -> String {
    let (day, time) = (day_label(ms), time(ms));
    if day == "Today" || day.is_empty() { time } else { format!("{day}, {time}") }
}

/// A message's time, as the mockup writes it: "10:23".
fn time(ms: f64) -> String {
    super::local(ms).map_or_else(String::new, |at| at.strftime("%-H:%M").to_string())
}

/// How a message shows where it is: under the name before it, against what you had read, as a
/// call's notes, or as one of yours on its way.
#[derive(Clone, Copy, Default)]
struct Shown<'a> {
    continues: bool,
    read: Option<f64>,
    notes: bool,
    sending: Option<&'a Sending>,
    copied: Option<&'a str>,
}

/// `.msg`, or a room line (`.event`) for a pin or a run. A call's notes keep their headings and
/// points. One of yours on its way shows at once in faint words, and turns to the room's own
/// row in place when the room lists it.
fn message_view(chat: &Chat, scope: &str, message: &Message, shown: Shown<'_>) -> El {
    let Shown { continues, read, notes, sending, copied } = shown;
    // One of yours keeps the same key from the moment you send it, so the room's copy takes its
    // row's place without leaving and coming back.
    let key = match sending {
        Some(sending) => format!("{scope}/yours/{}", sending.id),
        None => chat.row_key(scope, &message.message_id),
    };
    if let Some(system) = &message.system {
        let (glyph, said, tint) = if system.kind == "run" {
            let warn = system.tone.as_deref() == Some("warn");
            (&icons::TERMINAL, system.text.clone().unwrap_or_default(), if warn { WAIT } else { MUTED })
        } else {
            (&icons::PIN, format!("{} pinned a message", message.author.name), MUTED)
        };
        let mut line = row()
            .px(12.0)
            .py(4.0)
            .gap(8.0)
            .center_y()
            .child(icon(glyph, 14.0).color(color(tint)))
            .child(text(said.as_str()).font(EVENT).color(color(tint)))
            .child(text(time(message.posted_at)).font(EVENT).color(color(FAINT)));
        if let Some(run) = system.run_id.clone().filter(|_| system.kind == "run") {
            line = press_row(
                line.key(format!("{key}/run"))
                    .role("button")
                    .label(said)
                    .focusable(true)
                    .radius(99.0)
                    .hover_fill(color(HOVER))
                    .on_press_tx(nav(move |s: &mut Shell| crate::runs::open_run(s, &run))),
            );
        }
        return row().key(key).w_full().my(14.0).justify_center().child(line);
    }
    let mut content = col().grow(1.0).min_w(0.0);
    if !continues {
        // A long name gives way before its tag and time do.
        let mut meta = row()
            .min_w(0.0)
            .gap(8.0)
            .center_y()
            .child(text(message.speaker()).font(AUTHOR).color(color(TEXT)).truncate().min_w(0.0).shrink());
        if message.as_run.is_some() {
            meta = meta.child(tag(&format!("Run, {} answers for it", message.author.name)));
        } else if message.author.kind == "agent" {
            meta = meta.child(tag("Agent"));
        }
        if message.pinned.is_some() {
            meta = meta.child(icon(&icons::PIN, 14.0).color(color(MUTED)));
        }
        content = content.child(meta.child(text(time(message.posted_at)).font(SMALL).color(color(FAINT))));
    }
    let editing = chat.editing.as_ref().filter(|e| e.message_id == message.message_id && sending.is_none());
    content = content.child(if let Some(editing) = editing {
        editor(&key, editing)
    } else if notes && message.deleted_at.is_none() {
        notes_body(&format!("{key}/body"), &message.body)
    } else {
        body_view(&format!("{key}/body"), chat, message, sending.is_some(), copied)
    });
    // Its files, from a person or an agent; one of yours on its way can't be opened yet.
    let opens = sending.is_none().then_some(message.message_id.as_str());
    if let Some(files) = attach::message_files(&key, opens, &message.attachments, &chat.pictures) {
        content = content.child(files);
    }
    // A message that's slow to reach the room says so, so it doesn't look stuck. Most get there
    // well before this shows.
    if sending.is_some_and(|sending| sending.slow) {
        content = content.child(text("Sending\u{2026}").key(format!("{key}/sending")).font(SMALL).color(color(FAINT)).mt(2.0));
    }
    if !message.reactions.is_empty() {
        content = content.child(reactions(&key, message));
    }
    if message.reply_count > 0 && scope == "chat" {
        content = content.child(replies_link(&key, message, read));
    }
    let face = if continues {
        el().w(40.0).h(1.0)
    } else if message.author.kind == "agent" && message.as_run.is_none() {
        // An agent's messages carry its cat, as the sidebar and the member list draw it.
        cat::face(Cat::of(&message.author.member_id, &message.author.name), Eyes::Idle, 40.0)
    } else {
        face(&message.author.member_id, message.speaker(), 40.0)
    };
    let mut item = row()
        .key(key.clone())
        .w_full()
        .mx(-8.0)
        .px(8.0)
        // A message under the same name sits close to the one before.
        .py(if continues { 2.0 } else { 6.0 })
        .gap(12.0)
        .radius(10.0)
        .hover_group()
        .hover_fill(color(MESSAGE_HOVER))
        .child(face)
        .child(content);
    if sending.is_some() {
        // Sending happens all day: the row is simply there, and leaves the same way when the
        // room's own row takes its place.
        return item.transition(Transition::none());
    }
    // The message the conversation was opened at, such as a search result.
    if chat.target() == Some(message.message_id.as_str()) {
        item = item.fill(color(REACTED));
    }
    // What you can do with it shows while the pointer is on it: react, reply in a thread, and
    // edit or delete it when it's yours to. One on its way, and a Pair's messages,
    // have none of these.
    if message.deleted_at.is_none() && editing.is_none() && sending.is_none() && chat.open_pair().is_none() {
        item = item.child(actions(chat, scope, &key, message));
    }
    item
}

/// The bar over a message under the pointer: Add a reaction, Reply in thread (in the
/// conversation, not in a thread), and Edit and Delete on what's yours to change. It stays shown
/// while the emoji picker or a delete's question it opened is up.
fn actions(chat: &Chat, scope: &str, key: &str, message: &Message) -> El {
    let id = message.message_id.clone();
    let react_key = format!("{key}/add-reaction");
    let (anchor, react_id) = (react_key.clone(), id.clone());
    let mut bar = row()
        .key(format!("{key}/actions"))
        .pin(None, Some(-12.0), Some(8.0), None)
        .radius(8.0)
        .fill(color(RAISED))
        .border(1.0, color(LINE))
        .child(
            icon_button(&react_key, "Add a reaction", &icons::SMILE, 28.0).on_press_tx(move |s: &mut Shell, tx: &mut Tx| {
                emoji::toggle(s, Target::React { message_id: react_id.clone(), anchor: anchor.clone() });
                tx.focus_when_shown("emoji/search", false);
                tx.instant();
            }),
        );
    if scope == "chat" {
        let root = id.clone();
        bar = bar.child(
            icon_button(&format!("{key}/reply"), "Reply in thread", &icons::MESSAGES_SQUARE, 28.0)
                .on_press_tx(nav(move |s: &mut Shell| super::open_thread(s, &root))),
        );
    }
    let (may_edit, may_delete) = chat.may(message);
    if may_edit {
        let (edit_id, field) = (id.clone(), format!("{key}/edit/field"));
        bar = bar.child(
            icon_button(&format!("{key}/edit"), "Edit message", &icons::SQUARE_PEN, 28.0).on_press_tx(move |s: &mut Shell, tx: &mut Tx| {
                super::start_edit(s, &edit_id);
                tx.focus_when_shown(field.clone(), false);
                tx.instant();
            }),
        );
    }
    let delete_key = format!("{key}/delete");
    if may_delete {
        let (delete_id, anchor) = (id.clone(), delete_key.clone());
        bar = bar.child(
            icon_button(&delete_key, "Delete message", &icons::TRASH, 28.0)
                .on_press(move |s: &mut Shell| super::ask_delete(s, &delete_id, &anchor)),
        );
    }
    let picking = chat.picker.as_ref().is_some_and(|p| matches!(&p.target, Target::React { message_id, .. } if *message_id == id));
    let asking = chat.deleting.as_ref().is_some_and(|(asked, _)| *asked == id);
    if picking || asking { bar } else { bar.group_opacity(0.0, 1.0) }
}

/// Your message edited in place: a field with its words, Return to save and Escape to cancel,
/// and why the room refused the last save.
fn editor(key: &str, editing: &Editing) -> El {
    let field = text_input(&editing.edit, COMPOSE)
        .key(format!("{key}/edit/field"))
        .label("Edit message")
        .w_full()
        .color(color(TEXT))
        .caret(color(TEXT), color(REACTED))
        .on_edit(edit_access(|s: &mut Shell| &mut s.chat.editing.as_mut().expect("a message is being edited").edit))
        .on_input_change(|s: &mut Shell, _| {
            if let Some(editing) = &mut s.chat.editing {
                editing.picked.follow(&editing.edit.text, Some(editing.edit.range().1));
            }
        })
        .on_submit(|s: &mut Shell, tx| {
            super::save_edit(s);
            tx.instant();
        });
    let field_box = row()
        .key(format!("{key}/edit/box"))
        .w_full()
        .min_h(40.0)
        .px(12.0)
        .py(5.0)
        .radius(10.0)
        .fill(color(RAISED))
        .border(1.0, color(if editing.edit.focused { FIELD_FOCUS } else { LINE }))
        .on_key_preview(|s: &mut Shell, ev: &rune::KeyEvent, tx: &mut Tx| {
            if ev.key != Key::Escape {
                return false;
            }
            super::cancel_edit(s);
            tx.instant();
            true
        })
        .child(col().grow(1.0).min_w(0.0).child(auto_grow(field, 1, 12)));
    let cancel = crate::people::button(&format!("{key}/edit/cancel"), "Cancel", false).on_press(super::cancel_edit);
    let save = crate::people::button(&format!("{key}/edit/save"), "Save", true).on_press(super::save_edit);
    let mut editor = col().key(format!("{key}/edit")).w_full().mt(4.0).gap(6.0).child(field_box).child(
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(text("Escape to cancel, Return to save").font(SMALL).color(color(FAINT)).grow(1.0).min_w(0.0))
            .child(cancel)
            .child(save),
    );
    if let Some(problem) = &editing.problem {
        editor = editor.child(text(problem.as_str()).key(format!("{key}/edit/problem")).font(SMALL).color(color(WAIT)).wrap());
    }
    editor
}

/// The question before a delete, by the Delete button `anchor` it came from.
pub(super) fn delete_pop(anchor: &str) -> [El; 2] {
    let children = vec![
        crate::pop::title("Delete this message?"),
        crate::pop::note("chat/delete/note", "It's gone for everyone, and can't be brought back."),
        crate::pop::foot(vec![
            crate::people::button("chat/delete/cancel", "Cancel", false).on_press(|s: &mut Shell| s.chat.deleting = None),
            crate::people::button("chat/delete/confirm", "Delete", true).on_press(super::delete),
        ]),
    ];
    crate::pop::pop("chat/delete", "Delete this message?", anchor, Align::End, |s| s.chat.deleting = None, children)
}

/// `.msg .tag`.
pub(crate) fn tag(label: &str) -> El {
    el().radius(4.0)
        .fill(color(RAISED))
        .px(6.0)
        .py(1.0)
        .child(text(label).font(TAG).color(color(MUTED)))
}

/// `.msg p`: the message's words as Markdown, with its mentions as names in the link color. An
/// HTML message reads as the Markdown it converts to, its mentions kept as written. `sending`
/// draws them faint, for a message on its way.
fn body_view(key: &str, chat: &Chat, message: &Message, sending: bool, copied: Option<&str>) -> El {
    if message.deleted_at.is_some() {
        return text("Message deleted").key(key.to_owned()).font(MESSAGE).color(color(FAINT)).mt(2.0);
    }
    let page;
    let body = if message.format.as_deref() == Some("html") {
        page = markdown::from_html(&message.body);
        &*page
    } else {
        message.body.as_str()
    };
    let (source, mentions) = markdown_mentions(body, &chat.names, &message.addressed_runs);
    let mentions: Vec<_> = mentions.into_iter().map(|(start, end)| start..end).collect();
    let look = markdown::Look { edited: message.edited_at.is_some(), faint: sending, copied };
    markdown::message(key, &source, &mentions, look).mt(2.0)
}

/// [`mentions`] in Markdown: each name escaped where Markdown reads it, and written as is in
/// code and raw HTML, which show it as written.
fn markdown_mentions(
    body: &str,
    names: &HashMap<String, String>,
    runs: &[super::AddressedRun],
) -> (String, Vec<(usize, usize)>) {
    let verbatim = if body.contains("<@") { markdown::verbatim(body) } else { Vec::new() };
    mentions_as(body, names, runs, |at, name| {
        if verbatim.iter().any(|range| range.contains(&at)) { name.to_owned() } else { markdown::escape(name) }
    })
}

/// The body with each `<@memberId>` and `<@run:runId>` written as the name it stands for, and
/// where each mention and `@everyone` is in it (lib/chat.ts, `TOKEN` and `encodeMentions`).
pub(crate) fn mentions(body: &str, names: &HashMap<String, String>, runs: &[super::AddressedRun]) -> (String, Vec<(usize, usize)>) {
    mentions_as(body, names, runs, |_, name| name.to_owned())
}

/// [`mentions`], with each name written by `write`, given where its mention starts in `body`.
fn mentions_as(
    body: &str,
    names: &HashMap<String, String>,
    runs: &[super::AddressedRun],
    write: impl Fn(usize, &str) -> String,
) -> (String, Vec<(usize, usize)>) {
    let mut out = String::with_capacity(body.len());
    let mut ranges = Vec::new();
    let mut rest = body;
    while let Some(at) = rest.find("<@") {
        out.push_str(&rest[..at]);
        let token = &rest[at..];
        let named = markdown::mention_token(token).and_then(|(id, run, len)| {
            let name = if run {
                runs.iter().find(|r| r.run_id == id).map(|r| r.label.clone())
            } else {
                names.get(id).cloned()
            };
            name.map(|name| (name, len))
        });
        match named {
            Some((name, len)) => {
                let start = out.len();
                out.push('@');
                out.push_str(&write(body.len() - token.len(), &name));
                ranges.push((start, out.len()));
                rest = &token[len..];
            }
            None => {
                out.push_str("<@");
                rest = &token[2..];
            }
        }
    }
    out.push_str(rest);
    let mut from = 0;
    while let Some(found) = out[from..].to_ascii_lowercase().find("@everyone") {
        let start = from + found;
        let end = start + "@everyone".len();
        let before = out[..start].chars().next_back();
        let after = out[end..].chars().next();
        let word = |c: char| c.is_alphanumeric() || c == '_';
        if before.is_none_or(|c| !word(c) && c != '@') && after.is_none_or(|c| !word(c)) {
            ranges.push((start, end));
        }
        from = end;
    }
    ranges.sort_unstable();
    (out, ranges)
}

/// `.reacts`: each reaction with its count; yours is pressed, and pressing toggles it. Each chip
/// is keyed by its emoji, so taking one away takes that chip and leaves the others be. Yours
/// colours in quickly, a chip you add grows in, and a count you change rolls; what others do
/// lands still (it comes from the room, not a press).
fn reactions(key: &str, message: &Message) -> El {
    let chips = message.reactions.iter().map(|reaction| {
        let (id, emoji) = (message.message_id.clone(), reaction.emoji.clone());
        let tint = color(if reaction.mine { TEXT } else { MUTED });
        let chip = format!("{key}/react/{}", reaction.emoji);
        let count = rolling(format!("{chip}/count"), reaction.count.to_string(), EVENT_NUM, tint);
        let chip = row()
            .key(chip)
            .role("button")
            .label(format!("{} {}", reaction.emoji, reaction.count))
            .focusable(true)
            .checked(reaction.mine)
            .px(10.0)
            .py(2.0)
            .gap(6.0)
            .center_y()
            .radius(99.0)
            .fill(color(if reaction.mine { REACTED } else { RAISED }))
            .motion(motion::STATE)
            .transition(motion::chip())
            .transition_motion(motion::REVEAL_IN, motion::REVEAL_OUT)
            .on_press(move |s: &mut Shell| super::react(s, &id, &emoji))
            .child(text(reaction.emoji.as_str()).font(EVENT).color(tint).a11y_hidden())
            .child(count.a11y_hidden());
        pressable(chip, false)
    });
    row().w_full().mt(6.0).gap(6.0).children(chips)
}

/// "2 replies" under a message that has them, with "New" when one came after what you had read,
/// and when the last one came (MessageItem.tsx, `repliesButton`).
fn replies_link(key: &str, message: &Message, read: Option<f64>) -> El {
    let said = if message.reply_count == 1 {
        "1 reply".to_owned()
    } else {
        format!("{} replies", message.reply_count)
    };
    let root = message.message_id.clone();
    let mut link = row()
        .key(format!("{key}/replies"))
        .role("button")
        .label(said.as_str())
        .focusable(true)
        .mt(4.0)
        .gap(8.0)
        .center_y()
        .on_press_tx(nav(move |s: &mut Shell| super::open_thread(s, &root)))
        .child(text(said.as_str()).font(EVENT).color(color(LINK)).a11y_hidden());
    let new = matches!((message.last_reply_seq, read), (Some(last), Some(read)) if last > read);
    if new {
        link = link.child(tag("New"));
    }
    if let Some(at) = message.last_reply_at {
        link = link.child(text(format!("Last reply {}", time(at))).font(SMALL).color(color(FAINT)));
    }
    link
}

/// A person's or agent's face: their initials on one of the mockup's backgrounds, picked by id
/// so a face keeps its color.
pub(crate) fn face(id: &str, name: &str, size: f32) -> El {
    let shade = FACES[id.bytes().map(usize::from).sum::<usize>() % FACES.len()];
    el().size(size, size)
        .radius(size / 2.0)
        .center()
        .fill(color(shade))
        .child(text(initials(name)).font(if size >= 40.0 { TITLE } else { TAG }).color(color(TEXT)))
        .a11y_hidden()
}

/// `.composer`: the + button, then the field with its emoji and send buttons. The mic turns into
/// send once something is written. `reply` sends to the open thread.
/// `tint` fills the send button: the agent's color in a one-to-one conversation with one.
fn composer(chat: &Chat, key: &str, draft: &str, placeholder: &str, notes: &[&str], reply: bool, tint: u32) -> El {
    let edit = chat.drafts.get(draft);
    let written = edit.is_some_and(|e| !e.text.trim().is_empty());
    let focused = edit.is_some_and(|e| e.focused);
    let owner = draft.to_owned();
    let empty = rune::TextEdit::new("");
    let field = text_input(edit.unwrap_or(&empty), COMPOSE)
        .key(format!("{key}/field"))
        .label(placeholder)
        .w_full()
        .py(5.0)
        .color(color(TEXT))
        .placeholder(placeholder, color(FAINT))
        .caret(color(TEXT), color(REACTED))
        .on_edit(edit_access({
            let owner = owner.clone();
            move |s: &mut Shell| s.chat.draft(&owner)
        }))
        .on_input_change(move |s: &mut Shell, _| s.chat.follow_mentions(&owner))
        .on_submit(move |s: &mut Shell, tx| send_now(s, reply, tx));
    // A Pair takes words only; elsewhere a pasted picture or copied file is attached.
    let pair = chat.open_pair().is_some();
    let field = if pair {
        field
    } else {
        let owner = draft.to_owned();
        field.on_input_paste(move |s: &mut Shell, content, _| attach::paste(s, &owner, content))
    };
    // Send shows once there's something to send: words, or files that finished uploading. A
    // file still on its way holds it back.
    let files = chat.attached.get(draft).map(Vec::as_slice).unwrap_or_default();
    let uploads = attach::ready(files);
    let sendable = uploads.as_ref().is_some_and(|u| written || !u.is_empty());
    let send_button = el()
        .key(format!("{key}/send"))
        .role("button")
        .label("Send")
        .focusable(sendable)
        .disabled(!sendable)
        .size(30.0, 30.0)
        .center()
        .radius(15.0);
    let send_button = if sendable {
        let button = send_button
            .fill(color(tint))
            .on_press_tx(move |s: &mut Shell, tx| send_now(s, reply, tx))
            .child(icon(&icons::ARROW_UP, 20.0).color(color(if tint == PRIMARY { ON_PRIMARY } else { AGENT_ARROW })));
        // The button answers the press; what it sends simply appears.
        pressable(button, true)
    } else {
        send_button.child(icon(&icons::ARROW_UP, 20.0).color(color(FAINT)))
    };
    let target = Target::Composer { draft: draft.to_owned(), key: key.to_owned() };
    let emoji_button = icon_button(&format!("{key}/emoji"), "Add an emoji", &icons::SMILE, 30.0).on_press_tx(move |s: &mut Shell, tx: &mut Tx| {
        emoji::toggle(s, target.clone());
        tx.focus_when_shown("emoji/search", false);
        tx.instant();
    });
    let field_box = row()
        .key(format!("{key}/box"))
        .grow(1.0)
        .min_w(0.0)
        .min_h(40.0)
        .pl(16.0)
        .pr(5.0)
        .py(4.0)
        .gap(2.0)
        .items_end()
        .radius(20.0)
        .fill(color(RAISED))
        .border(1.0, color(if focused || chat.dropping.as_deref() == Some(draft) { FIELD_FOCUS } else { LINE }))
        // The @-mention list under the caret takes the arrows, Return, Tab and Escape first.
        .on_key_preview(mention::steer)
        .child(col().grow(1.0).min_w(0.0).child(auto_grow(field, 1, 8)))
        .child(emoji_button)
        .child(send_button);
    let plus = if pair { attach::no_plus() } else { attach::plus(key, draft) };
    let mut lines = col().key(key.to_owned()).w_full().max_w(COLUMN_WIDTH).gap(6.0);
    for note in notes {
        lines = lines.child(text(*note).font(SMALL).color(color(WAIT)).wrap());
    }
    if let Some(problem) = &chat.problem {
        // It grows open above the field rather than shoving the field down in one frame.
        lines = lines.child(
            text(problem.as_str())
                .key(format!("{key}/problem"))
                .font(SMALL)
                .color(color(FAINT))
                .wrap()
                .transition(motion::reveal())
                .transition_motion(motion::REVEAL_IN, motion::REVEAL_OUT),
        );
    }
    if let Some(files) = attach::composer_files(key, draft, files) {
        lines = lines.child(files);
    }
    if chat.dropping.as_deref() == Some(draft) {
        lines = lines.child(text("Drop to attach to this message").key(format!("{key}/drop")).font(SMALL).color(color(MUTED)));
    }
    lines = lines.child(row().w_full().gap(10.0).items_end().child(plus).child(field_box));
    row().w_full().px(24.0).pb(20.0).justify_center().child(lines)
}

/// Sends what's written, from Return or the send button. Sending happens all day, so nothing
/// animates: the message is simply in the feed on the next frame, and the field is empty.
fn send_now(s: &mut Shell, reply: bool, tx: &mut Tx) {
    send(s, reply);
    tx.instant();
}

/// The side panel while a thread is open: its first message, its replies, and a composer that
/// replies to it. `copied` names the Copy button that just copied.
pub fn thread_panel(chat: &Chat, copied: Option<&str>) -> El {
    let channel = chat.open_channel();
    let where_ = channel.map(|c| if c.kind == "channel" { format!("#{}", c.name) } else { c.name.clone() });
    let mut title = row()
        .key("thread/title")
        .grow(1.0)
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .child(icon(&icons::MESSAGES_SQUARE, 18.0).color(color(TEXT)))
        .child(text("Thread").font(TITLE).color(color(TEXT)));
    if let Some(where_) = where_ {
        title = title.child(text(where_).font(SMALL).color(color(FAINT)).truncate());
    }
    let head = row()
        .key("thread/head")
        .w_full()
        .h(HEAD_HEIGHT)
        .pl(20.0)
        .pr(12.0)
        .gap(8.0)
        .center_y()
        .child(title)
        .child(
            icon_button("thread/close", "Close thread", &icons::X, 28.0)
                .on_press_tx(nav(|s: &mut Shell| s.chat.close_thread())),
        );
    let mut panel = col()
        .key("panel")
        .role("complementary")
        .label("Thread")
        .w(PANEL_WIDTH)
        .h_full()
        .fill(color(SIDEBAR))
        .border_sides([0.0, 0.0, 0.0, 1.0], color(LINE))
        .child(head);
    let (Some(thread), Some(root)) = (&chat.thread, chat.thread_root()) else { return panel };
    let mut items = vec![message_view(chat, "thread", root, Shown { copied, ..Shown::default() })];
    let replies = thread.replies.as_deref().unwrap_or_default();
    if thread.replies.is_some() {
        let said = if replies.len() == 1 { "1 reply".to_owned() } else { format!("{} replies", replies.len()) };
        items.push(divider("thread/count".into(), &said, FAINT));
    }
    let sending = sending(chat, &thread.root, replies);
    let among = Among { calls: Timeline::default(), approvals: HashMap::new(), sending: &sending, copied };
    items.extend(feed(chat, "thread", replies, Some(root), None, None, among));
    panel = panel.child(
        col()
            .key("thread/feed")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .pt(12.0)
            .px(20.0)
            .pb(8.0)
            .scroll(ScrollSpec { stick_bottom: true })
            .on_layout_tx(|s: &mut Shell, rect, tx: &mut Tx| attach::feed_laid_out(s, "thread/feed", rect, tx))
            .children(items),
    );
    drop_target(panel, &thread.root).child(composer(chat, "thread/composer", &thread.root, "Reply", &[], true, PRIMARY))
}

/// Makes `area` take files dropped on it from another app, attaching them to composer
/// `draft`'s message; while they're over it, that composer says so.
fn drop_target(area: El, draft: &str) -> El {
    let (owner, over) = (draft.to_owned(), draft.to_owned());
    area.on_drop_files(move |s: &mut Shell, files, _| {
        s.chat.dropping = None;
        attach::drop_files(s, &owner, files);
    })
    .on_drop_hover(move |s: &mut Shell, hovering, _| {
        if hovering {
            s.chat.dropping = Some(over.clone());
        } else if s.chat.dropping.as_deref() == Some(over.as_str()) {
            s.chat.dropping = None;
        }
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use rune_kit::markdown::{Block, parse};

    use super::markdown_mentions;
    use crate::chat::AddressedRun;
    use crate::markdown;

    const MEMBER: &str = "mreef00001";
    const RUN: &str = "rrun000001";

    fn names() -> HashMap<String, String> {
        HashMap::from([(MEMBER.to_owned(), "Reef_bot".to_owned())])
    }

    fn runs() -> Vec<AddressedRun> {
        vec![AddressedRun { run_id: RUN.to_owned(), label: "Deploy *fix*".to_owned() }]
    }

    /// The source with each mention, and what it reads as, a line per block.
    fn read(body: &str) -> (String, Vec<String>, Vec<String>) {
        let (source, ranges) = markdown_mentions(body, &names(), &runs());
        let marked = ranges.iter().map(|&(start, end)| source[start..end].to_owned()).collect();
        let shown = parse(&source)
            .iter()
            .map(|block| match block {
                Block::Para(inline) | Block::Heading(_, inline) => inline.text.clone(),
                Block::Code(code) => code.trim_end().to_owned(),
                other => format!("{other:?}"),
            })
            .collect();
        (source, marked, shown)
    }

    /// Text without the thin spaces and direction marks a code span is drawn with.
    fn plain(text: &str) -> String {
        text.chars().filter(|c| !matches!(c, '\u{202f}' | '\u{2066}' | '\u{2069}')).collect()
    }

    #[test]
    fn a_mention_reads_as_its_name_in_text_code_spans_and_code_blocks() {
        let body = format!("Ask <@{MEMBER}> about `<@{MEMBER}>`\n\n```\nping <@{MEMBER}> and <@run:{RUN}>\n```");
        let (source, marked, shown) = read(&body);
        assert_eq!(marked, ["@Reef\\_bot", "@Reef_bot", "@Reef_bot", "@Deploy *fix*"], "{source}");
        assert_eq!(plain(&shown[0]), "Ask @Reef_bot about @Reef_bot");
        assert_eq!(shown[1], "ping @Reef_bot and @Deploy *fix*");
    }

    #[test]
    fn a_mention_in_raw_html_reads_as_its_name() {
        // A message's raw HTML draws as the text it is, so the name isn't escaped there.
        let (source, marked, _) = read(&format!("<div>\nfrom <@{MEMBER}>\n</div>\n\nand <span><@{MEMBER}></span>"));
        assert_eq!(source, "<div>\nfrom @Reef_bot\n</div>\n\nand <span>@Reef\\_bot</span>");
        assert_eq!(marked, ["@Reef_bot", "@Reef\\_bot"]);
    }

    #[test]
    fn an_html_messages_mentions_read_as_names_in_the_link_color() {
        let page = format!(
            "<p>Hi <@{MEMBER}> &amp; &lt;@run:{RUN}&gt;, <b>see</b> <code>&lt;@{MEMBER}&gt;</code></p>\
             <p>Not one: <@nobody0001> and @everyone</p>"
        );
        let (source, marked, shown) = read(&markdown::from_html(&page));
        assert_eq!(marked, ["@Reef\\_bot", "@Deploy \\*fix\\*", "@Reef_bot", "@everyone"], "{source}");
        assert_eq!(plain(&shown[0]), "Hi @Reef_bot & @Deploy *fix*, see @Reef_bot");
        assert_eq!(shown[1], "Not one: <@nobody0001> and @everyone");
    }
}
