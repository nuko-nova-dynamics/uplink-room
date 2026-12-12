//! What Mentions and Threads list, live from the room while they're shown: the messages that
//! mention you or reply to you (`messages.mentions`), and each conversation's threads with
//! replies you haven't read (`messages.unreadThreads`).

use serde::Deserialize;
use serde_json::Value;

use super::{Message, team_args};
use crate::room::Answer;
use crate::shell::{Place, Shell};

/// A message that mentions you or replies to you, as `messages.mentions` gives it.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Mentioned {
    pub message_id: String,
    pub channel_id: String,
    pub channel: Where,
    pub author: Who,
    /// A run posting as itself: its name, which the row shows as who wrote it.
    pub as_run: Option<RunName>,
    /// "mention", "everyone" or "reply".
    pub reason: String,
    /// Its words as plain text, mentions as names.
    #[serde(default)]
    pub preview: String,
    /// When it reached you, in ms.
    pub at: f64,
}

#[derive(Clone, Deserialize)]
pub(crate) struct Where {
    /// "channel", "private" or "direct".
    pub kind: String,
    /// `#name`, or the other people in a direct message.
    pub label: String,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Who {
    pub member_id: String,
    pub name: String,
    #[serde(default)]
    pub kind: String,
}

#[derive(Clone, Deserialize)]
pub(crate) struct RunName {
    pub label: String,
}

/// A thread with replies you haven't read: its first message, where it is, and how many are new.
#[derive(Clone)]
pub(super) struct UnreadThread {
    pub channel_id: String,
    pub message: Message,
    pub new_replies: usize,
    pub more_new: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ThreadPage {
    page: Vec<ThreadItem>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ThreadItem {
    message: Message,
    #[serde(default)]
    new_replies: usize,
    #[serde(default)]
    more_new: bool,
}

/// A thread as Threads draws it: who started it, where, its newest reply's time, a line of its
/// first message, and how many replies are new.
pub(crate) struct ThreadRow {
    pub channel_id: String,
    pub root: String,
    pub author_id: String,
    pub name: String,
    pub agent: bool,
    pub where_: String,
    pub at: f64,
    pub words: String,
    pub new_replies: usize,
    pub more_new: bool,
}

/// The most threads a conversation lists at once (`messages.unreadThreads` takes at most 25).
const THREADS_PAGE: usize = 25;

/// Watches the messages that mention you while Mentions is shown, and stops when it isn't.
pub(super) fn watch_mentions(s: &mut Shell) {
    // Sample data, with no room, stays as it was filled.
    if s.room.is_none() {
        return;
    }
    if s.place != Place::Mentions {
        s.chat.mentioned_watch = None;
        s.chat.mentioned_list = None;
        return;
    }
    if s.chat.mentioned_watch.is_some() {
        return;
    }
    let (Some(room), Some(team)) = (&s.room, &s.chat.team) else { return };
    let mine = team.clone();
    s.chat.mentioned_watch = Some(room.watch_saying_late("messages.mentions", team_args(team), move |s, _, answer| {
        if s.chat.team.as_deref() == Some(mine.as_str()) {
            s.chat.apply_mentioned(answer);
        }
    }));
}

/// Watches the threads with new replies in each conversation that has something unread, while
/// Threads is shown; a conversation read since stops being watched.
pub(super) fn watch_threads(s: &mut Shell) {
    if s.room.is_none() {
        return;
    }
    if s.place != Place::Threads {
        s.chat.threads.clear();
        return;
    }
    let unread: Vec<String> = s
        .chat
        .channels
        .iter()
        .flatten()
        .filter(|c| c.unread > 0 && !c.closed && matches!(c.kind.as_str(), "channel" | "private" | "direct"))
        .map(|c| c.channel_id.clone())
        .collect();
    s.chat.threads.retain(|id, _| unread.contains(id));
    let (Some(room), Some(team)) = (&s.room, &s.chat.team) else { return };
    for id in unread {
        if s.chat.threads.contains_key(&id) {
            continue;
        }
        let mut args = team_args(team);
        args.insert("channelId".into(), Value::String(id.clone()));
        args.insert("cursor".into(), Value::Null);
        args.insert("limit".into(), Value::from(THREADS_PAGE));
        let channel = id.clone();
        let watch = room.watch("messages.unreadThreads", args, move |s, _, answer| s.chat.apply_threads(&channel, answer));
        s.chat.threads.insert(id, (Some(watch), None));
    }
}

impl super::Chat {
    pub(super) fn apply_mentioned(&mut self, answer: Answer) {
        self.mentioned_list = Some(answer.and_then(|v| serde_json::from_value::<Vec<Mentioned>>(v).map_err(|e| e.to_string())));
    }

    pub(super) fn apply_threads(&mut self, channel_id: &str, answer: Answer) {
        let Some((_, shown)) = self.threads.get_mut(channel_id) else { return };
        match answer.and_then(|v| serde_json::from_value::<ThreadPage>(v).map_err(|e| e.to_string())) {
            Ok(page) => {
                *shown = Some(
                    page.page
                        .into_iter()
                        .map(|t| UnreadThread { channel_id: channel_id.to_owned(), message: t.message, new_replies: t.new_replies, more_new: t.more_new })
                        .collect(),
                );
            }
            Err(problem) => self.problem = Some(problem),
        }
    }

    /// The messages that mention you or reply to you, newest first; None before the room's
    /// first answer, and why not when it refused.
    pub(crate) fn mentioned_list(&self) -> Option<Result<&[Mentioned], &str>> {
        self.mentioned_list.as_ref().map(|list| list.as_deref().map_err(String::as_str))
    }

    /// The threads with replies you haven't read, newest reply first, and whether every
    /// conversation watched has answered.
    pub(super) fn unread_threads(&self) -> (Vec<&UnreadThread>, bool) {
        let answered = self.threads.values().all(|(_, shown)| shown.is_some());
        let mut all: Vec<&UnreadThread> = self.threads.values().filter_map(|(_, shown)| shown.as_ref()).flatten().collect();
        all.sort_by(|a, b| b.message.last_reply_at.unwrap_or(0.0).total_cmp(&a.message.last_reply_at.unwrap_or(0.0)));
        (all, answered)
    }

    /// Threads' rows: `unread_threads` drawn as rows, and whether every conversation answered.
    pub(crate) fn thread_rows(&self) -> (Vec<ThreadRow>, bool) {
        let (threads, answered) = self.unread_threads();
        let rows = threads
            .into_iter()
            .map(|t| {
                let m = &t.message;
                ThreadRow {
                    channel_id: t.channel_id.clone(),
                    root: m.message_id.clone(),
                    author_id: m.author.member_id.clone(),
                    name: m.speaker().to_owned(),
                    agent: m.author.kind == "agent" && m.as_run.is_none(),
                    where_: self.where_label(&t.channel_id),
                    at: m.last_reply_at.unwrap_or(m.posted_at),
                    words: self.excerpt(m),
                    new_replies: t.new_replies,
                    more_new: t.more_new,
                }
            })
            .collect();
        (rows, answered)
    }

    /// A conversation's name as the lists write it: `#name`, or a direct message's own name.
    pub(super) fn where_label(&self, id: &str) -> String {
        match self.channel(id) {
            Some(c) if c.kind == "channel" || c.kind == "private" => format!("#{}", c.name),
            Some(c) => c.name.clone(),
            None => String::new(),
        }
    }

    /// A message's words on one line, its mentions as names and without Markdown's marks or
    /// HTML's tags, for a list row.
    fn excerpt(&self, message: &Message) -> String {
        let (text, _) = super::mentions(&message.body, &self.names, &message.addressed_runs);
        let line = plain_line(&text, message.format.as_deref() == Some("html"));
        if line.is_empty() && !message.attachments.is_empty() {
            return message.attachments.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ");
        }
        line
    }
}

/// `text` on one line as a list shows it: no heading, quote or list marks, no emphasis or code
/// marks, and, for an HTML message, no tags.
fn plain_line(text: &str, html: bool) -> String {
    let mut words = String::new();
    if html {
        // A block's tag parts words; an inline one (b, i, a, code) doesn't.
        const BLOCKS: [&str; 13] = ["p", "br", "div", "li", "ul", "ol", "h1", "h2", "h3", "h4", "h5", "h6", "blockquote"];
        let mut tag: Option<String> = None;
        for c in text.chars() {
            match (&mut tag, c) {
                (None, '<') => tag = Some(String::new()),
                (Some(name), '>') => {
                    let name = name.trim_start_matches('/').split([' ', '/']).next().unwrap_or("").to_ascii_lowercase();
                    if BLOCKS.contains(&name.as_str()) {
                        words.push(' ');
                    }
                    tag = None;
                }
                (Some(name), c) => name.push(c),
                (None, c) => words.push(c),
            }
        }
    } else {
        for line in text.lines() {
            let line = line.trim_start().trim_start_matches(['#', '>']).trim_start();
            let line = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")).unwrap_or(line);
            words.push_str(&line.replace("**", "").replace("__", "").replace("~~", "").replace(['`', '*'], ""));
            words.push(' ');
        }
    }
    words.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Opens a thread from Threads: its conversation at its first message, with the replies beside.
pub(crate) fn open_thread_at(s: &mut Shell, channel_id: &str, message_id: &str) {
    super::open_at(s, channel_id, message_id);
    super::open_thread(s, message_id);
}

/// Fills Mentions with sample data, for headless renders.
pub(crate) fn show_sample_mentions(s: &mut Shell) {
    s.place = Place::Mentions;
    s.chat.apply_mentioned(Ok(crate::sample::mentioned()));
}

/// Fills Threads with sample data, for headless renders.
pub(crate) fn show_sample_threads(s: &mut Shell) {
    s.place = Place::Threads;
    for (channel, answer) in crate::sample::unread_threads() {
        s.chat.threads.insert(channel.to_owned(), (None, None));
        s.chat.apply_threads(channel, Ok(answer));
    }
}

#[cfg(test)]
mod tests {
    use super::plain_line;

    #[test]
    fn a_list_row_shows_a_message_without_its_marks() {
        assert_eq!(plain_line("## Pricing\n\nThe **hero** loads `slowly`, *only* on phones.\n- one\n> quoted", false), "Pricing The hero loads slowly, only on phones. one quoted");
        assert_eq!(plain_line("<h3>Deploy preview</h3><p>Fixes <b>1</b> and <b>3</b>.</p>", true), "Deploy preview Fixes 1 and 3.");
        assert_eq!(plain_line("keep snake_case names", false), "keep snake_case names");
    }
}
