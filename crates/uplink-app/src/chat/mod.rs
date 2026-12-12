//! Channels and direct messages: the sidebar's conversations with their unread state, an open
//! conversation's messages, a thread in the side panel, reactions and the composer. Live from
//! `channels.list`, `messages.list` and `messages.replies`.

mod attach;
mod emoji;
mod lists;
mod mention;
mod view;

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{SystemTime, UNIX_EPOCH};

use jiff::Timestamp;
use jiff::tz::TimeZone;
use rune::{El, TextEdit, Tx};
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::room::{Answer, Room, Watch};
use crate::shell::{Place, Shell};

pub(crate) use lists::{open_thread_at, show_sample_mentions, show_sample_threads};
use lists::{Mentioned, watch_mentions, watch_threads};
pub use view::{AgentLook, approvals, channel_rows, conversation, group_rows, head, thread_panel};
pub(crate) use view::{face, list_time, mentions, tag};

/// Messages a conversation opens with, and how many more each scroll to the top loads.
const PAGE: usize = 50;
/// The most `messages.list` returns at once (packages/backend/convex/messages.ts, `list`).
const MOST: usize = 200;
/// Messages from one author this close together show under one name.
const RUN_GAP_MS: f64 = 5.0 * 60_000.0;
/// How long a message you sent waits before it says it's still sending, in seconds: most are
/// listed well before, so most never say it.
const SENDING_SAYS: f64 = 2.0;
/// How many conversations you left keep their messages, so going back shows them at once while
/// the room's fresh answer is on its way.
const KEPT: usize = 8;

/// How many of your sent messages keep their row's key; see `Chat::landed`.
const LANDED_KEPT: usize = 256;

#[derive(Default)]
pub struct Chat {
    team: Option<String>,
    /// You, in this team: what you write doesn't count as new to you.
    me: Option<String>,
    /// The team's conversations (`channels.list`), none before its first answer.
    channels: Option<Vec<Channel>>,
    /// Members' names by id, for the `<@memberId>` mentions in messages (`teams.members`).
    names: HashMap<String, String>,
    /// Why `teams.members` gave no names: the room couldn't be reached, or refused.
    members_problem: Option<String>,
    open: Option<Open>,
    thread: Option<Thread>,
    /// What's written in each composer and not sent yet: a conversation's by its id, a thread's
    /// by its first message's.
    drafts: HashMap<String, TextEdit>,
    /// Messages on their way to the room, sent one at a time so they arrive in the order written.
    outbox: VecDeque<Outgoing>,
    sending: bool,
    /// Messages the room took and hasn't listed yet. Each keeps its row until the room's list has
    /// it, so it never shows twice or not at all for a moment.
    sent: Vec<Outgoing>,
    /// Numbers each message you send, so its row keeps its key while it's on its way.
    next_out: u64,
    /// Your sent messages the room has listed, by message id, with the number their row had
    /// while on its way: the row keeps its key, so the room's copy takes its place without a
    /// flicker.
    landed: HashMap<String, u64>,
    /// How long the open conversation (or the direct message being opened) has been loading, so
    /// its loading line shows only when it's slow.
    loading: Wait,
    /// The messages of the conversations you left last, newest last, shown when you go back
    /// while the room's answer is on its way.
    kept: VecDeque<(String, Vec<Message>)>,
    /// What the room last refused, said above the composer until the next send.
    problem: Option<String>,
    /// The direct message the room just opened for you, until `channels.list` lists it.
    opening: Option<String>,
    /// Who the direct message being opened is with, by member id and name, from the press on
    /// their row until the conversation opens, so the main view says it's on its way.
    pending: Option<(String, String)>,
    channels_watch: Option<Watch>,
    members_watch: Option<Watch>,
    /// Your Pairs, as conversations to open (pairs.rs keeps them up to date). A Pair is outside
    /// every team, so they stay when you switch teams.
    pairs: Vec<Channel>,
    /// The team's agents, by member id, for the mention popover's cats.
    agents: HashSet<String>,
    /// Whether you're one of the team's admins, who may delete anyone's message.
    admin: bool,
    /// Who added each agent, by the agent's member id: they may delete what it posts.
    added_by: HashMap<String, String>,
    /// The emoji picker, while it's open.
    picker: Option<emoji::Picker>,
    /// The people picked by @-mention in each composer, by draft: where each is written and whom
    /// it names.
    picked: HashMap<String, mention::Mentions>,
    /// Which person the mention popover has picked.
    mention_pick: usize,
    /// The mention Escape put away, by draft and where its @ is, so it stays away.
    mention_hidden: Option<(String, usize)>,
    /// Your message being edited in place.
    editing: Option<Editing>,
    /// The message whose Delete asks to be sure, by id, with its button's key.
    deleting: Option<(String, String)>,
    /// The files picked in each composer, by draft.
    attached: HashMap<String, Vec<attach::Attaching>>,
    /// The files being saved, each by its own number; dropping one stops its download.
    downloads: HashMap<u64, Watch>,
    /// The pictures of the messages shown, fetched and decoded small, by message and file.
    pictures: HashMap<String, attach::Kept>,
    /// Counts the frames that looked for pictures to fetch, so the ones out of view longest are
    /// let go first.
    picture_turn: u64,
    /// Where each message with a picture last laid out, by message id, in window points.
    picture_rows: HashMap<String, [f32; 4]>,
    /// Where the conversation's and the thread's scrolling feeds are, in window points: only
    /// the pictures in or near them are fetched.
    feeds: HashMap<&'static str, [f32; 4]>,
    /// Decodes pictures off the UI thread, made when the first one is wanted.
    images: Option<rune::ImageCache>,
    /// Wakes the app when a picture finishes decoding (`AppSpec::setup`).
    waker: Option<rune::Waker>,
    /// The composer files are being dragged over, to drop on its message.
    dropping: Option<String>,
    /// The messages that mention you or reply to you, for Mentions (`messages.mentions`).
    mentioned_list: Option<Result<Vec<Mentioned>, String>>,
    mentioned_watch: Option<Watch>,
    /// The threads with replies you haven't read, by conversation, for Threads
    /// (`messages.unreadThreads`): each conversation's pages, followed to the last.
    threads: HashMap<String, Vec<lists::ThreadsPage>>,
}

/// Your message being edited in place: what's written, who it names, and why the room refused
/// the last save.
struct Editing {
    message_id: String,
    edit: TextEdit,
    picked: mention::Mentions,
    /// The message's revision when editing started, so an edit that landed since isn't lost.
    revision: Option<f64>,
    problem: Option<String>,
}

/// A direct message with one other member, which the People section shows on that member's row.
pub struct Direct<'a> {
    pub channel_id: &'a str,
    /// Who it's with.
    pub with: &'a str,
    pub name: &'a str,
    /// Whether it has something new in it, which bolds the name.
    pub unread: bool,
    /// Unread messages in it that mention you or reply to you.
    pub mentions: usize,
    /// What's new in it, for a screen reader: "2 mentions" or "4 unread".
    pub news: Option<String>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Channel {
    channel_id: String,
    /// "channel", "private" or "direct", or "pair" for one of your Pairs.
    kind: String,
    name: String,
    #[serde(default)]
    unread: usize,
    /// Unread messages that mention you or reply to you.
    #[serde(default)]
    mentions: usize,
    /// "all", "mentions" or "none": with none, what's unread isn't shown.
    notify: Option<String>,
    #[serde(default)]
    read_seq: f64,
    #[serde(default)]
    last_seq: f64,
    /// A direct message you closed, with nothing posted since.
    #[serde(default)]
    closed: bool,
    /// A private channel's or direct message's members.
    #[serde(default)]
    members: Vec<Author>,
    /// A direct message's live runs.
    #[serde(default)]
    runs: Vec<DirectRun>,
    /// Where tasks from its calls go.
    project_id: Option<String>,
    /// Who created a private channel.
    created_by: Option<String>,
    /// In a Pair: your id there, which is on what you write.
    #[serde(skip)]
    you: Option<String>,
    /// In a Pair that ended: the line shown where you would write.
    #[serde(skip)]
    ended: Option<String>,
}

/// A Pair as a conversation: what pairs.rs hands over of each for the conversation view.
pub(crate) struct PairRoom {
    pub id: String,
    pub title: String,
    pub unread: usize,
    /// Its newest message's number.
    pub seq: f64,
    /// Its people, by their id in it.
    pub people: Vec<(String, String)>,
    pub you: Option<String>,
    pub ended: Option<String>,
}

/// One of a Pair's messages (`pairs.messages`).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PairMessage {
    message_id: String,
    seq: f64,
    #[serde(default)]
    body: String,
    at: f64,
    from: PairAuthor,
}

#[derive(Deserialize)]
struct PairAuthor {
    /// "person", "run", "agent" or "deleted".
    kind: String,
    id: Option<String>,
    name: String,
    /// The person a run or agent answers for.
    person: Option<PairPerson>,
}

#[derive(Deserialize)]
struct PairPerson {
    id: Option<String>,
    name: String,
}

#[derive(Deserialize)]
struct PairMessages {
    messages: Vec<PairMessage>,
}

impl PairMessage {
    /// The message as the conversation view shows a channel's: a run's under its label, with the
    /// person who answers for it as its author, as a run posting in a channel is shown.
    fn into_message(self) -> Message {
        let from = self.from;
        let (author, as_run) = match (from.kind.as_str(), from.person) {
            ("run", Some(person)) => (
                Author { member_id: person.id.unwrap_or_else(|| person.name.clone()), name: person.name, kind: "person".into() },
                Some(RunLabel { label: from.name }),
            ),
            (kind, _) => (
                Author {
                    member_id: from.id.unwrap_or_else(|| from.name.clone()),
                    name: from.name,
                    kind: if kind == "agent" { "agent".into() } else { "person".into() },
                },
                None,
            ),
        };
        Message {
            message_id: self.message_id,
            seq: Some(self.seq),
            author,
            body: self.body,
            format: None,
            reply_count: 0,
            last_reply_at: None,
            last_reply_seq: None,
            reactions: Vec::new(),
            as_run,
            addressed_runs: Vec::new(),
            pinned: None,
            system: None,
            edited_at: None,
            revision: None,
            deleted_at: None,
            posted_at: self.at,
            deliveries: Vec::new(),
            attachments: Vec::new(),
        }
    }
}

#[derive(Clone, Deserialize)]
struct DirectRun {
    /// Who sees what the run does, when that's more than this direct message (ADR 0039).
    warning: Option<String>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Message {
    message_id: String,
    seq: Option<f64>,
    author: Author,
    #[serde(default)]
    body: String,
    /// "markdown" (the default) or "html".
    format: Option<String>,
    #[serde(default)]
    reply_count: usize,
    last_reply_at: Option<f64>,
    last_reply_seq: Option<f64>,
    #[serde(default)]
    reactions: Vec<Reaction>,
    /// A run posting as itself (ADR 0029): its driver is the author and answers for it.
    as_run: Option<RunLabel>,
    /// The live runs its `<@run:runId>` mentions are for.
    #[serde(default)]
    addressed_runs: Vec<AddressedRun>,
    pinned: Option<Value>,
    system: Option<System>,
    /// What happened to it at agents the room reaches but doesn't follow (`messages.list`).
    #[serde(default)]
    deliveries: Vec<Delivery>,
    edited_at: Option<f64>,
    /// How many times it was edited, which `messages.edit` checks so an edit isn't lost.
    revision: Option<f64>,
    deleted_at: Option<f64>,
    posted_at: f64,
    /// The files it carries, from a person or an agent.
    #[serde(default)]
    attachments: Vec<attach::Attachment>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Author {
    member_id: String,
    name: String,
    #[serde(default)]
    kind: String,
}

/// A message on its way to an agent by a webhook, or waiting for one that checks in.
#[derive(Clone, Deserialize)]
struct Delivery {
    to: Author,
    /// "sending", "sent", "failed", "waiting" or "seen".
    status: String,
    reason: Option<String>,
}

#[derive(Clone, Deserialize)]
struct RunLabel {
    label: String,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AddressedRun {
    run_id: String,
    label: String,
}

#[derive(Clone, Deserialize)]
struct Reaction {
    emoji: String,
    count: usize,
    #[serde(default)]
    mine: bool,
}

/// A line the room wrote rather than someone: a pin, or what happened to an agent's run.
#[derive(Clone, Deserialize)]
struct System {
    kind: String,
    text: Option<String>,
    tone: Option<String>,
    /// The run a run line tells of, which pressing it opens.
    #[serde(rename = "runId")]
    run_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Member {
    member_id: String,
    name: String,
    #[serde(default)]
    kind: String,
    role: Option<String>,
    added_by: Option<AddedBy>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AddedBy {
    member_id: String,
}

struct Open {
    channel_id: String,
    /// Oldest first, none before the first answer (or the ones it showed when you left it).
    messages: Option<Vec<Message>>,
    /// Whether the room has listed its messages since it opened.
    listed: bool,
    limit: usize,
    /// How far you had read when you opened it, if anything was unread: the "new" divider goes
    /// after it.
    read_at_open: Option<f64>,
    watch: Option<Watch>,
    /// The message it was opened at, such as a search result's.
    target: Option<Target>,
}

/// A message a conversation was opened at, shown highlighted.
struct Target {
    message_id: String,
    /// The top-level message it is, or replies to: the one the conversation shows.
    anchor: Option<String>,
    /// The messages around it (`messages.around`), shown in place of the newest ones while it
    /// is older than they are.
    around: Option<Vec<Message>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Around {
    messages: Vec<Message>,
    anchor_id: String,
}

struct Thread {
    /// The message the replies are to.
    root: String,
    /// Oldest first, none before the first answer.
    replies: Option<Vec<Message>>,
    watch: Option<Watch>,
}

struct Outgoing {
    /// Names its row while it's on its way.
    id: u64,
    /// The composer it came from: a conversation's id, or a thread's first message's.
    draft: String,
    body: String,
    /// `messages.post`, or `pairs.post` in a Pair.
    function: &'static str,
    args: Map<String, Value>,
    /// When it was written, in ms, the time its row shows.
    at: f64,
    /// How long it has been on its way.
    wait: Wait,
    /// The room's id for it, once posted.
    posted: Option<String>,
    /// The files it carries, shown on its row while it's on its way.
    files: Vec<attach::Attachment>,
}

/// Something on its way: when it started, on the frame clock (stamped by `poll`), and whether it
/// has taken long enough to say so.
#[derive(Default)]
struct Wait {
    since: Option<f64>,
    slow: bool,
}

impl Wait {
    /// Starts the wait at `t` if it hasn't started, and becomes slow `after` seconds in. True when
    /// it just became slow, which the view shows.
    fn tick(&mut self, t: f64, after: f64, tx: &mut Tx) -> bool {
        let Some(since) = self.since else {
            self.since = Some(t);
            tx.wake_at(t + after);
            return false;
        };
        if self.slow || t < since + after {
            return false;
        }
        self.slow = true;
        true
    }
}

impl Channel {
    fn is_pair(&self) -> bool {
        self.kind == "pair"
    }

    /// What it tells you about, with the room's defaults where it says nothing: everything in a
    /// direct message, mentions in a channel (channels.setNotify).
    fn level(&self) -> &str {
        match self.notify.as_deref() {
            Some(level @ ("all" | "mentions" | "none")) => level,
            _ if self.kind == "direct" || self.is_pair() => "all",
            _ => "mentions",
        }
    }

    /// Its counts, as the sounds and the app icon take them.
    fn counts(&self) -> crate::sounds::Unread {
        crate::sounds::Unread { channel_id: self.channel_id.clone(), kind: self.kind.clone(), unread: self.unread, mentions: self.mentions, notify: self.notify.clone() }
    }

    /// Set to nothing: the sidebar marks it muted.
    fn muted(&self) -> bool {
        self.notify.as_deref() == Some("none")
    }

    /// Whether the sidebar shows it as having something new.
    fn unread(&self) -> bool {
        self.unread > 0 && self.notify.as_deref() != Some("none")
    }

    /// What's new in it, as a screen reader hears it after the name (Shell.tsx, `UnreadBadges`).
    fn news(&self) -> Option<String> {
        match self.mentions {
            0 if self.unread() => Some(format!("{} unread", self.unread)),
            0 => None,
            1 => Some("1 mention".into()),
            n => Some(format!("{n} mentions")),
        }
    }

    /// A direct message with just you and one other member, and no runs: that member's own.
    fn one_to_one(&self, me: Option<&str>) -> bool {
        self.kind == "direct"
            && self.runs.is_empty()
            && self.members.iter().filter(|m| Some(m.member_id.as_str()) != me).count() == 1
    }

    /// Who a direct message is with, so their face matches the one on their messages.
    fn other(&self, me: Option<&str>) -> &str {
        self.members
            .iter()
            .find(|m| Some(m.member_id.as_str()) != me)
            .map_or(&self.channel_id, |m| &m.member_id)
    }
}

impl Message {
    fn speaker(&self) -> &str {
        self.as_run.as_ref().map_or(&self.author.name, |run| &run.label)
    }

    /// Whether you wrote it: a run's message is stored under its driver, who didn't
    /// (lib/chat.ts, `wroteIt`).
    fn wrote(&self, me: Option<&str>) -> bool {
        Some(self.author.member_id.as_str()) == me && self.as_run.is_none()
    }

    /// A message that keeps its own name over it.
    fn plain(&self) -> bool {
        self.system.is_none() && self.deleted_at.is_none() && self.pinned.is_none()
    }

    /// Whether it shows under `prev`'s name: the same author, the same day, within a few minutes
    /// (lib/chat.ts, `continuesRun`).
    fn continues(&self, prev: &Message) -> bool {
        prev.plain()
            && self.plain()
            && prev.author.member_id == self.author.member_id
            && prev.as_run.as_ref().map(|r| &r.label) == self.as_run.as_ref().map(|r| &r.label)
            && self.posted_at >= prev.posted_at
            && self.posted_at - prev.posted_at <= RUN_GAP_MS
            && same_day(prev.posted_at, self.posted_at)
    }
}

impl Chat {
    /// Shows `team`'s conversations, live, in place of whatever was shown.
    pub fn show_team(&mut self, room: Option<&Room>, team: Option<String>, me: Option<String>) {
        *self = Chat {
            drafts: std::mem::take(&mut self.drafts),
            outbox: std::mem::take(&mut self.outbox),
            sending: self.sending,
            next_out: self.next_out,
            // A file being saved finishes, whichever team shows.
            downloads: std::mem::take(&mut self.downloads),
            pairs: std::mem::take(&mut self.pairs),
            // The waker belongs to the window, so a picture decoded later still shows.
            waker: self.waker.clone(),
            team: team.clone(),
            me,
            ..Chat::default()
        };
        let (Some(room), Some(team)) = (room, team) else { return };
        let mine = team.clone();
        self.channels_watch = Some(room.watch("channels.list", team_args(&team), move |s, _, answer| {
            if s.chat.team.as_deref() == Some(mine.as_str()) {
                let before = s.chat.unread_counts();
                s.chat.apply_channels(answer);
                // The first list is what was already waiting: only what comes after it chimes.
                if let (Some(before), Some(after)) = (before, s.chat.unread_counts()) {
                    chime(s, &before, &after);
                }
                open_opening(s);
                mark_read(s);
                watch_threads(s);
                watch_mentions(s);
            }
        }));
        self.watch_members(room);
    }

    /// Watches the team's members anew (`teams.members`), whose names show you at the
    /// sidebar's foot.
    pub fn watch_members(&mut self, room: &Room) {
        let Some(team) = self.team.clone() else { return };
        self.members_problem = None;
        self.members_watch = Some(room.watch_saying_late("teams.members", team_args(&team), move |s, _, answer| {
            if s.chat.team.as_deref() == Some(team.as_str()) {
                s.chat.apply_members(answer);
            }
        }));
    }

    pub(crate) fn apply_members(&mut self, answer: Answer) {
        match answer.and_then(|v| serde_json::from_value::<Vec<Member>>(v).map_err(|e| e.to_string())) {
            Ok(members) => {
                let me = self.me.as_deref();
                self.admin = members.iter().any(|m| Some(m.member_id.as_str()) == me && m.role.as_deref() == Some("admin"));
                self.agents = members.iter().filter(|m| m.kind == "agent").map(|m| m.member_id.clone()).collect();
                self.added_by = members.iter().filter_map(|m| Some((m.member_id.clone(), m.added_by.as_ref()?.member_id.clone()))).collect();
                self.names = members.into_iter().map(|m| (m.member_id, m.name)).collect();
                self.members_problem = None;
            }
            Err(problem) => self.members_problem = Some(problem),
        }
    }

    /// Why the room gave no members' names, which leaves you shown only as "You".
    pub fn members_problem(&self) -> Option<&str> {
        self.members_problem.as_deref()
    }

    /// Each conversation's unread counts, your Pairs' too, for the sounds and the app icon; None
    /// before the room's first list of the team's.
    pub(crate) fn unread_counts(&self) -> Option<Vec<crate::sounds::Unread>> {
        let channels = self.channels.as_ref()?;
        Some(channels.iter().chain(&self.pairs).map(Channel::counts).collect())
    }

    /// Your Pairs' unread counts, for the sounds.
    pub(crate) fn pair_counts(&self) -> Vec<crate::sounds::Unread> {
        self.pairs.iter().map(Channel::counts).collect()
    }

    /// The conversation shown in a window that has the focus, where a message arriving makes no
    /// sound: you see it arrive. A terminal or Space shown over the conversation keeps it for
    /// Back, but hides it.
    pub(crate) fn viewing(&self, place: Place, focused: bool) -> Option<&str> {
        (focused && place == Place::Conversation).then(|| self.open_id()).flatten()
    }

    pub(crate) fn apply_channels(&mut self, answer: Answer) {
        match answer.and_then(|v| serde_json::from_value::<Vec<Channel>>(v).map_err(|e| e.to_string())) {
            Ok(channels) => self.channels = Some(channels),
            Err(problem) => self.problem = Some(problem),
        }
    }

    pub(crate) fn apply_messages(&mut self, channel_id: &str, answer: Answer) {
        let messages = answer.and_then(|v| serde_json::from_value::<Vec<Message>>(v).map_err(|e| e.to_string()));
        self.show_messages(channel_id, messages);
    }

    /// Shows a Pair's messages (`pairs.messages`) as a conversation's.
    pub(crate) fn apply_pair_messages(&mut self, pair_id: &str, answer: Answer) {
        let messages = answer.and_then(|v| serde_json::from_value::<PairMessages>(v).map_err(|e| e.to_string()));
        self.show_messages(pair_id, messages.map(|page| page.messages.into_iter().map(PairMessage::into_message).collect()));
    }

    fn show_messages(&mut self, channel_id: &str, messages: Result<Vec<Message>, String>) {
        let Some(open) = self.open.as_mut().filter(|open| open.channel_id == channel_id) else { return };
        match messages {
            Ok(messages) => {
                // A message you sent hands its row to the room's in this same commit.
                hand_over(&mut self.sent, &mut self.landed, channel_id, &messages);
                open.messages = Some(messages);
                open.listed = true;
            }
            Err(problem) => self.problem = Some(problem),
        }
    }

    fn apply_replies(&mut self, root: &str, answer: Answer) {
        let Some(thread) = self.thread.as_mut().filter(|thread| thread.root == root) else { return };
        match answer.and_then(|v| serde_json::from_value::<Vec<Message>>(v).map_err(|e| e.to_string())) {
            Ok(replies) => {
                hand_over(&mut self.sent, &mut self.landed, root, &replies);
                thread.replies = Some(replies);
            }
            Err(problem) => self.problem = Some(problem),
        }
    }

    /// Whether the open conversation or its thread lists the message the room just posted.
    /// The key of a message's row in `scope`: the one it had while it was on its way, if it's
    /// one you sent here.
    pub(crate) fn row_key(&self, scope: &str, message_id: &str) -> String {
        match self.landed.get(message_id) {
            Some(n) => format!("{scope}/yours/{n}"),
            None => format!("{scope}/message/{message_id}"),
        }
    }

    fn listed_now(&self, out: &Outgoing) -> bool {
        let listed = self.open.as_ref().and_then(|open| open.messages.as_ref());
        let replies = self.thread.as_ref().and_then(|thread| thread.replies.as_ref());
        listed.into_iter().chain(replies).any(|messages| lists(messages, out))
    }

    /// Leaves the open conversation, keeping its messages to show if you come back. What was
    /// open over its messages (the emoji picker, an edit, a delete's question) closes.
    fn leave_open(&mut self) {
        self.picker = None;
        self.editing = None;
        self.deleting = None;
        self.mention_hidden = None;
        let Some(open) = self.open.take() else { return };
        let (Some(mut messages), None) = (open.messages, open.target) else { return };
        // The newest page is what opening shows.
        messages.drain(..messages.len().saturating_sub(PAGE));
        self.kept.retain(|(id, _)| *id != open.channel_id);
        if self.kept.len() >= KEPT {
            self.kept.pop_front();
        }
        self.kept.push_back((open.channel_id, messages));
    }

    /// The messages a conversation showed when you left it, if it's one of the last few.
    fn take_kept(&mut self, id: &str) -> Option<Vec<Message>> {
        let at = self.kept.iter().position(|(kept, _)| kept == id)?;
        self.kept.remove(at).map(|(_, messages)| messages)
    }

    /// Your name where you're writing: in a Pair, as its people know you.
    fn my_name(&self) -> String {
        let me = self.me_here();
        let in_pair = self.open_channel().filter(|c| c.is_pair()).and_then(|c| c.members.iter().find(|m| Some(m.member_id.as_str()) == me));
        in_pair
            .map(|m| m.name.clone())
            .or_else(|| me.and_then(|me| self.names.get(me)).cloned())
            .unwrap_or_else(|| "You".to_owned())
    }

    fn channel(&self, id: &str) -> Option<&Channel> {
        self.channels.iter().flatten().chain(&self.pairs).find(|c| c.channel_id == id)
    }

    /// How many messages are new in a conversation, counting those read here since the room last
    /// said.
    pub(crate) fn unread(&self, id: &str) -> usize {
        self.channel(id).map_or(0, |c| c.unread)
    }

    /// Puts your Pairs where the conversation view finds them, with what's new in each.
    pub(crate) fn set_pairs(&mut self, pairs: Vec<PairRoom>) {
        self.pairs = pairs
            .into_iter()
            .map(|pair| Channel {
                channel_id: pair.id,
                kind: "pair".into(),
                name: pair.title,
                unread: pair.unread,
                mentions: 0,
                notify: None,
                read_seq: pair.seq - pair.unread as f64,
                last_seq: pair.seq,
                closed: false,
                members: pair.people.into_iter().map(|(id, name)| Author { member_id: id, name, kind: "person".into() }).collect(),
                runs: Vec::new(),
                created_by: None,
                project_id: None,
                you: pair.you,
                ended: pair.ended,
            })
            .collect();
    }

    /// The Pair open in the main view, if a Pair is what's open.
    pub fn open_pair(&self) -> Option<&str> {
        self.open_channel().filter(|c| c.is_pair()).map(|c| c.channel_id.as_str())
    }

    /// The private channel open in the main view: its id, name, members and who created it.
    pub(crate) fn open_private(&self) -> Option<PrivateView<'_>> {
        let channel = self.open_channel().filter(|c| c.kind == "private")?;
        let members = channel.members.iter().map(|m| (m.member_id.as_str(), m.name.as_str())).collect();
        Some((&channel.channel_id, &channel.name, members, channel.created_by.as_deref()))
    }

    /// You, in the open conversation: your id in a Pair, else your member id in the team.
    fn me_here(&self) -> Option<&str> {
        match self.open_channel() {
            Some(channel) if channel.is_pair() => channel.you.as_deref(),
            _ => self.me.as_deref(),
        }
    }

    /// You, in the team: your member id.
    pub fn me(&self) -> Option<&str> {
        self.me.as_deref()
    }

    fn open_channel(&self) -> Option<&Channel> {
        self.channel(&self.open.as_ref()?.channel_id)
    }

    /// The open thread's first message, from the open conversation.
    fn thread_root(&self) -> Option<&Message> {
        let root = &self.thread.as_ref()?.root;
        self.open.as_ref()?.shown()?.iter().find(|m| &m.message_id == root)
    }

    /// The message the open conversation was opened at, shown highlighted.
    fn target(&self) -> Option<&str> {
        Some(self.open.as_ref()?.target.as_ref()?.message_id.as_str())
    }

    /// Members' names by id, for `<@memberId>` mentions and for picking someone.
    pub fn names(&self) -> &HashMap<String, String> {
        &self.names
    }

    /// The team's conversations you can see, by id, as a picker names them: `#general`, or a
    /// private channel's or direct message's own name.
    pub fn places(&self) -> Vec<(String, String)> {
        self.channels
            .iter()
            .flatten()
            .map(|c| {
                let label = if c.kind == "channel" { format!("#{}", c.name) } else { c.name.clone() };
                (c.channel_id.clone(), label)
            })
            .collect()
    }

    /// The team's channels you can see, by id and name, each with whether it's private, in the
    /// sidebar's order.
    pub(crate) fn channels(&self) -> Vec<(&str, &str, bool)> {
        self.channels
            .iter()
            .flatten()
            .filter(|c| (c.kind == "channel" || c.kind == "private") && !c.closed)
            .map(|c| (c.channel_id.as_str(), c.name.as_str(), c.kind == "private"))
            .collect()
    }

    /// Whether `channels.list` has answered yet.
    pub(crate) fn listed(&self) -> bool {
        self.channels.is_some()
    }

    /// Whether the team's conversations include `id`; None before their first answer.
    pub fn lists(&self, id: &str) -> Option<bool> {
        self.channels.as_ref().map(|channels| channels.iter().any(|c| c.channel_id == id))
    }

    /// The open conversation's id and notification level ("all", "mentions" or "none"), when it
    /// is a channel, private or not: their headers carry the choice (notify::level).
    pub(crate) fn open_level(&self) -> Option<(&str, &str)> {
        let channel = self.open_channel().filter(|c| c.kind == "channel" || c.kind == "private")?;
        Some((&channel.channel_id, channel.level()))
    }

    /// A conversation's notification level, by id.
    pub(crate) fn level(&self, id: &str) -> Option<&str> {
        self.channel(id).map(Channel::level)
    }

    /// Sets a conversation's level as the room will once it takes the change, and gives the one
    /// it had, to put back if the room refuses.
    pub(crate) fn set_level(&mut self, id: &str, level: &str) -> Option<String> {
        let channel = self.channels.as_mut()?.iter_mut().find(|c| c.channel_id == id)?;
        let was = channel.level().to_owned();
        channel.notify = Some(level.to_owned());
        Some(was)
    }

    /// A conversation's name, such as the channel a call is in.
    pub fn channel_name(&self, id: &str) -> Option<&str> {
        self.channel(id).map(|c| c.name.as_str())
    }

    /// The team's places to talk, as the Voice section lists them: its channels, and a direct
    /// message while `live` says it has a call. Each is its id, its name and whether it's direct.
    pub(crate) fn voice_rooms(&self, live: impl Fn(&str) -> bool) -> Vec<(&str, &str, bool)> {
        self.channels
            .iter()
            .flatten()
            .filter(|c| c.kind == "channel" || c.kind == "private" || (c.kind == "direct" && live(&c.channel_id)))
            .map(|c| (c.channel_id.as_str(), c.name.as_str(), c.kind == "direct"))
            .collect()
    }

    /// Your direct messages with one other member each, leaving out the ones you closed.
    pub fn directs(&self) -> impl Iterator<Item = Direct<'_>> {
        let me = self.me.as_deref();
        self.channels.iter().flatten().filter(move |c| !c.closed && c.one_to_one(me)).map(move |c| Direct {
            channel_id: &c.channel_id,
            with: c.other(me),
            name: &c.name,
            unread: c.unread(),
            mentions: c.mentions,
            news: c.news(),
        })
    }

    /// The open conversation's id.
    pub fn open_id(&self) -> Option<&str> {
        self.open.as_ref().map(|open| open.channel_id.as_str())
    }

    /// The agent the open conversation is with, by member id and name, when it's a direct
    /// message with that agent alone.
    pub fn open_agent(&self) -> Option<(&str, &str)> {
        let channel = self.open_channel().filter(|c| c.kind == "direct")?;
        let me = self.me.as_deref();
        let mut others = channel.members.iter().filter(|m| Some(m.member_id.as_str()) != me);
        let agent = others.next().filter(|m| m.kind == "agent")?;
        others.next().is_none().then_some((agent.member_id.as_str(), agent.name.as_str()))
    }

    /// What's waiting to be sent, in order.
    #[cfg(test)]
    pub(crate) fn outbox_bodies(&self) -> Vec<String> {
        self.outbox.iter().map(|o| o.body.clone()).collect()
    }

    /// Whether the side panel shows a thread.
    pub fn thread_open(&self) -> bool {
        self.thread.is_some()
    }

    /// Unread messages across the team that mention you or reply to you.
    pub fn mentions(&self) -> usize {
        self.channels.iter().flatten().map(|c| c.mentions).sum()
    }

    pub fn close_thread(&mut self) {
        self.thread = None;
    }

    /// Leaves the open conversation and its thread.
    pub fn close(&mut self) {
        self.leave_open();
        self.thread = None;
        self.pending = None;
    }

    /// Who the direct message being opened is with, by member id and name, until it opens.
    pub fn pending(&self) -> Option<(&str, &str)> {
        self.pending.as_ref().map(|(id, name)| (id.as_str(), name.as_str()))
    }

    /// What the room last refused, such as opening a direct message.
    pub(crate) fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    /// A new account's chat: nothing of the old one's but the waker, which belongs to the window.
    pub(crate) fn kept(&self) -> Chat {
        Chat { waker: self.waker.clone(), ..Chat::default() }
    }

    /// Hands over the waker the app wakes with, so a picture decoded off the UI thread shows.
    pub fn set_waker(&mut self, waker: rune::Waker) {
        self.waker = Some(waker);
    }

    /// Decodes pictures off the UI thread, waking the app when one is ready.
    fn images(&mut self) -> &rune::ImageCache {
        let waker = self.waker.clone();
        self.images.get_or_insert_with(|| rune::ImageCache::new(waker.unwrap_or_else(|| std::sync::Arc::new(|| {}))))
    }

    fn draft(&mut self, id: &str) -> &mut TextEdit {
        self.drafts.entry(id.to_owned()).or_insert_with(|| TextEdit::new(""))
    }

    /// Moves the mentions picked in a composer along with what was just written in it.
    fn follow_mentions(&mut self, draft: &str) {
        if let (Some(mentions), Some(edit)) = (self.picked.get_mut(draft), self.drafts.get(draft)) {
            mentions.follow(&edit.text, Some(edit.range().1));
        }
    }

    /// Finds a message in the open conversation or its thread.
    fn message_mut(&mut self, id: &str) -> Option<&mut Message> {
        let listed = self.open.as_mut().and_then(Open::shown_mut).into_iter().flatten();
        let replies = self.thread.as_mut().and_then(|t| t.replies.as_mut()).into_iter().flatten();
        listed.chain(replies).find(|m| m.message_id == id)
    }
}

impl Open {
    /// The messages the conversation shows: the newest ones, or the ones around the message it
    /// was opened at while that one is older than they are.
    fn shown(&self) -> Option<&Vec<Message>> {
        if self.around_shown() {
            self.target.as_ref()?.around.as_ref()
        } else {
            self.messages.as_ref()
        }
    }

    fn shown_mut(&mut self) -> Option<&mut Vec<Message>> {
        if self.around_shown() {
            self.target.as_mut()?.around.as_mut()
        } else {
            self.messages.as_mut()
        }
    }

    /// Whether it shows the messages around the one it was opened at: the newest loaded don't
    /// reach that one.
    fn around_shown(&self) -> bool {
        let Some(Target { anchor: Some(anchor), around: Some(_), .. }) = &self.target else { return false };
        !self.messages.iter().flatten().any(|m| &m.message_id == anchor)
    }
}

fn team_args(team: &str) -> Map<String, Value> {
    let mut args = Map::new();
    args.insert("teamId".into(), Value::String(team.into()));
    args
}

/// Opens a conversation in the main view, live.
pub(crate) fn open(s: &mut Shell, channel_id: &str) {
    let Some(channel) = s.chat.channel(channel_id) else { return };
    let read_at_open = channel.unread().then_some(channel.read_seq);
    s.place = Place::Conversation;
    s.chat.thread = None;
    s.chat.pending = None;
    s.chat.loading = Wait::default();
    s.chat.leave_open();
    // Back in a conversation you were just in: its messages show at once while the room's
    // fresh answer is on its way.
    let messages = s.chat.take_kept(channel_id);
    s.chat.open = Some(Open {
        channel_id: channel_id.to_owned(),
        messages,
        listed: false,
        limit: PAGE,
        read_at_open,
        watch: None,
        target: None,
    });
    watch_messages(s);
    mark_read(s);
    crate::notes::watch_channel(s, channel_id);
    crate::browsers::watch_channel(s, channel_id);
}

/// Opens a conversation in the main view: a channel, a direct message or a Pair.
pub fn open_conversation(s: &mut Shell, id: &str) {
    open(s, id);
}

/// Opens a conversation the room just made, such as a new channel, once `channels.list` lists it.
pub(crate) fn open_when_listed(s: &mut Shell, id: &str) {
    s.chat.opening = Some(id.to_owned());
    open_opening(s);
}

/// What's new in your Pairs changed: the one open is read as you see it.
pub(crate) fn pairs_changed(s: &mut Shell) {
    mark_read(s);
}

/// Plays the sound for what came in between two lists of conversations' counts, unless it's in
/// the conversation you're looking at.
pub(crate) fn chime(s: &mut Shell, before: &[crate::sounds::Unread], after: &[crate::sounds::Unread]) {
    let viewing = s.chat.viewing(s.place, s.people.focused());
    if let Some(sound) = crate::sounds::for_messages(before, after, viewing) {
        crate::sounds::play(s, sound);
    }
}

/// Opens a conversation at one of its messages, highlighted: among the messages around it when
/// it's older than the newest ones, and a reply in its thread (`messages.around`).
pub fn open_at(s: &mut Shell, channel_id: &str, message_id: &str) {
    open(s, channel_id);
    let Some(open) = s.chat.open.as_mut().filter(|o| o.channel_id == channel_id) else { return };
    open.target = Some(Target { message_id: message_id.to_owned(), anchor: None, around: None });
    let (Some(room), Some(team)) = (&s.room, &s.chat.team) else { return };
    let mut args = team_args(team);
    args.insert("messageId".into(), Value::String(message_id.to_owned()));
    let target = message_id.to_owned();
    room.call("messages.around", args, move |s, tx, answer| {
        apply_around(s, &target, answer);
        reveal(s, tx);
    });
}

/// Shows the messages around the one a conversation was opened at, and its thread when it's a
/// reply. The room answers null for a message you can no longer see.
pub(crate) fn apply_around(s: &mut Shell, message_id: &str, answer: Answer) {
    let around = match answer.and_then(|v| serde_json::from_value::<Option<Around>>(v).map_err(|e| e.to_string())) {
        Ok(around) => around,
        Err(problem) => {
            s.chat.problem = Some(problem);
            return;
        }
    };
    let Some(target) = s.chat.open.as_mut().and_then(|o| o.target.as_mut()) else { return };
    if target.message_id != message_id {
        return;
    }
    let Some(around) = around else {
        if let Some(open) = s.chat.open.as_mut() {
            open.target = None;
        }
        return;
    };
    let reply = around.anchor_id != message_id;
    target.anchor = Some(around.anchor_id.clone());
    target.around = Some(around.messages);
    if reply {
        open_thread(s, &around.anchor_id);
    }
}

/// Scrolls the message a conversation was opened at into view, in the thread when it's a reply.
fn reveal(s: &Shell, tx: &mut rune::Tx) {
    let Some(target) = s.chat.open.as_ref().and_then(|o| o.target.as_ref()) else { return };
    let reply = target.anchor.as_ref().is_some_and(|anchor| anchor != &target.message_id);
    let scope = if reply { "thread" } else { "chat" };
    tx.scroll_into_view(s.chat.row_key(scope, &target.message_id));
}

/// Leaves the messages around the one a conversation was opened at for its newest ones.
fn jump_to_newest(s: &mut Shell, tx: &mut rune::Tx) {
    if let Some(open) = s.chat.open.as_mut() {
        open.target = None;
    }
    tx.scroll_to_bottom("chat/feed");
}

/// An open private channel: its id, name, members (id and name) and who made it.
pub(crate) type PrivateView<'a> = (&'a str, &'a str, Vec<(&'a str, &'a str)>, Option<&'a str>);

fn watch_messages(s: &mut Shell) {
    let pair = s.chat.open_pair().is_some();
    let (Some(room), Some(open)) = (&s.room, &mut s.chat.open) else { return };
    let channel = open.channel_id.clone();
    if pair {
        let mut args = Map::new();
        args.insert("pairId".into(), Value::String(channel.clone()));
        args.insert("limit".into(), Value::from(open.limit));
        open.watch = Some(room.watch("pairs.messages", args, move |s, _, answer| {
            s.chat.apply_pair_messages(&channel, answer);
            mark_read(s);
        }));
        return;
    }
    let Some(team) = &s.chat.team else { return };
    let mut args = team_args(team);
    args.insert("channelId".into(), Value::String(channel.clone()));
    args.insert("limit".into(), Value::from(open.limit));
    open.watch = Some(room.watch("messages.list", args, move |s, tx, answer| {
        let first = s.chat.open.as_ref().is_some_and(|o| o.channel_id == channel && !o.listed);
        s.chat.apply_messages(&channel, answer);
        mark_read(s);
        if first {
            reveal(s, tx);
        }
    }));
}

/// Opens your direct message with `member`: the one you have, or a new one the room opens for you
/// (`channels.openDirect`), which also brings back one you closed.
pub fn message(s: &mut Shell, member: &str) {
    let existing = s.chat.directs().find(|d| d.with == member).map(|d| d.channel_id.to_owned());
    if let Some(id) = existing {
        open(s, &id);
        return;
    }
    // Until the room opens it, the main view shows who it's with and that it's on its way, and
    // their row shows as picked.
    let name = s
        .chat
        .names
        .get(member)
        .cloned()
        .or_else(|| s.people.agents(&s.chat).into_iter().find(|a| a.member_id == member).map(|a| a.name.to_owned()))
        .or_else(|| s.people.others(&s.chat).into_iter().find(|(id, ..)| id == member).map(|(_, name, _)| name))
        .unwrap_or_default();
    s.place = Place::Conversation;
    s.chat.leave_open();
    s.chat.thread = None;
    s.chat.problem = None;
    s.chat.loading = Wait::default();
    s.chat.pending = Some((member.to_owned(), name));
    let (Some(room), Some(team)) = (&s.room, &s.chat.team) else { return };
    let mut args = team_args(team);
    args.insert("memberIds".into(), Value::Array(vec![Value::String(member.to_owned())]));
    let mine = team.clone();
    room.call("channels.openDirect", args, move |s, _, answer| {
        if s.chat.team.as_deref() != Some(mine.as_str()) {
            return;
        }
        match answer {
            Ok(opened) => {
                s.chat.opening = opened["channelId"].as_str().map(str::to_owned);
                open_opening(s);
            }
            Err(problem) => s.chat.problem = Some(problem),
        }
    });
}

/// Opens the direct message the room just opened, once `channels.list` lists it.
fn open_opening(s: &mut Shell) {
    let Some(id) = s.chat.opening.clone() else { return };
    let Some(channel) = s.chat.channels.iter_mut().flatten().find(|c| c.channel_id == id) else { return };
    channel.closed = false;
    s.chat.opening = None;
    open(s, &id);
}

/// Loads older messages, once the oldest loaded one is in view.
fn load_older(s: &mut Shell) {
    let Some(open) = &mut s.chat.open else { return };
    let full = open.messages.as_ref().is_some_and(|m| m.len() >= open.limit);
    if !full || open.limit >= MOST {
        return;
    }
    open.limit = (open.limit + PAGE).min(MOST);
    watch_messages(s);
}

/// Marks the open conversation read up to its newest message, as you see it. Its unread state
/// clears here at once, and the room's next answer agrees.
fn mark_read(s: &mut Shell) {
    if s.place != Place::Conversation {
        return;
    }
    let Some(id) = s.chat.open.as_ref().map(|o| o.channel_id.clone()) else { return };
    let chat = &mut s.chat;
    let Some(channel) = chat.channels.iter_mut().flatten().chain(&mut chat.pairs).find(|c| c.channel_id == id) else {
        return;
    };
    if channel.unread == 0 && channel.mentions == 0 {
        return;
    }
    channel.unread = 0;
    channel.mentions = 0;
    channel.read_seq = channel.last_seq;
    let (pair, seq) = (channel.is_pair(), channel.last_seq);
    let Some(room) = &s.room else { return };
    let done = |s: &mut Shell, _: &mut rune::Tx, answer: Answer| {
        if let Err(problem) = answer {
            s.chat.problem = Some(problem);
        }
    };
    if pair {
        let mut args = Map::new();
        args.insert("pairId".into(), Value::String(id));
        args.insert("seq".into(), Value::from(seq));
        room.call("pairs.markRead", args, done);
        return;
    }
    let Some(team) = &s.chat.team else { return };
    let mut args = team_args(team);
    args.insert("channelId".into(), Value::String(id));
    room.call("channels.markRead", args, done);
}

/// Opens the replies to `root` in the side panel, live.
fn open_thread(s: &mut Shell, root: &str) {
    s.notes.close_transcript();
    s.chat.thread = Some(Thread {
        root: root.to_owned(),
        replies: None,
        watch: None,
    });
    let (Some(room), Some(team), Some(thread)) = (&s.room, &s.chat.team, &mut s.chat.thread) else { return };
    let mut args = team_args(team);
    args.insert("messageId".into(), Value::String(root.to_owned()));
    let mine = root.to_owned();
    thread.watch = Some(room.watch("messages.replies", args, move |s, _, answer| {
        s.chat.apply_replies(&mine, answer);
    }));
}

/// Adds your reaction, or takes it back if it's there. Shown at once; the room's next answer
/// agrees, or a refusal says why.
fn react(s: &mut Shell, message_id: &str, emoji: &str) {
    let Some(message) = s.chat.message_mut(message_id) else { return };
    let mine = match message.reactions.iter_mut().find(|r| r.emoji == emoji) {
        Some(reaction) => {
            let mine = reaction.mine;
            reaction.mine = !mine;
            reaction.count = if mine { reaction.count.saturating_sub(1) } else { reaction.count + 1 };
            mine
        }
        None => {
            message.reactions.push(Reaction { emoji: emoji.to_owned(), count: 1, mine: true });
            false
        }
    };
    message.reactions.retain(|r| r.count > 0);
    let (Some(room), Some(team)) = (&s.room, &s.chat.team) else { return };
    let mut args = team_args(team);
    args.insert("messageId".into(), Value::String(message_id.to_owned()));
    args.insert("emoji".into(), Value::String(emoji.to_owned()));
    room.call(if mine { "messages.unreact" } else { "messages.react" }, args, |s, _, answer| {
        if let Err(problem) = answer {
            s.chat.problem = Some(problem);
        }
    });
}

/// Adds your reaction with `emoji` from the picker. One you already gave stays as it is.
fn react_with(s: &mut Shell, message_id: &str, emoji: &str) {
    let Some(message) = s.chat.message_mut(message_id) else { return };
    if message.reactions.iter().any(|r| r.emoji == emoji && r.mine) {
        return;
    }
    react(s, message_id, emoji);
}

/// Whether you may edit `message`: one you wrote that the room didn't, and that's still there
/// (messages.ts, `editable`). A run's message is its own, not yours.
fn may_edit(message: &Message, me: Option<&str>) -> bool {
    message.wrote(me) && message.system.is_none() && message.deleted_at.is_none()
}

/// Whether you may delete `message`: yours, one a run you drive posted, one an agent you added
/// posted, or anyone's when you're an admin (messages.ts, `mayDelete`).
fn may_delete(message: &Message, me: Option<&str>, admin: bool, added_by: &HashMap<String, String>) -> bool {
    if message.system.is_some() || message.deleted_at.is_some() {
        return false;
    }
    let author = message.author.member_id.as_str();
    admin || Some(author) == me || (me.is_some() && added_by.get(author).map(String::as_str) == me)
}

impl Chat {
    /// Whether you may edit or delete a message, in the team's conversations (not a Pair's,
    /// whose messages the room keeps elsewhere).
    fn may(&self, message: &Message) -> (bool, bool) {
        if self.open_pair().is_some() || message.message_id.starts_with("sending-") {
            return (false, false);
        }
        let me = self.me.as_deref();
        (may_edit(message, me), may_delete(message, me, self.admin, &self.added_by))
    }

    /// Who can be @-mentioned in the open conversation: its members in a private channel or
    /// direct message, the whole team in a channel. Not you.
    fn mentionable(&self) -> Vec<mention::Person> {
        let me = self.me.as_deref();
        let Some(channel) = self.open_channel() else { return Vec::new() };
        let mut people: Vec<mention::Person> = if channel.kind == "channel" {
            self.names.iter().map(|(id, name)| mention::Person { id: id.clone(), name: name.clone(), agent: self.agents.contains(id) }).collect()
        } else {
            channel.members.iter().map(|m| mention::Person { id: m.member_id.clone(), name: m.name.clone(), agent: m.kind == "agent" }).collect()
        };
        people.retain(|p| Some(p.id.as_str()) != me && !p.name.is_empty());
        people
    }
}

/// Starts editing your message in place: its words with their mentions as names.
fn start_edit(s: &mut Shell, message_id: &str) {
    let Some(message) = s.chat.message_mut(message_id) else { return };
    let (body, revision) = (message.body.clone(), message.revision);
    let (text, picked) = mention::decode(&body, &s.chat.names);
    let mut edit = TextEdit::new(text);
    let end = edit.text.len();
    edit.set_caret(end);
    edit.focused = true;
    s.chat.editing = Some(Editing { message_id: message_id.to_owned(), edit, picked, revision, problem: None });
}

fn cancel_edit(s: &mut Shell) {
    s.chat.editing = None;
}

/// Saves the message being edited (`messages.edit`). It shows the new words at once; a refusal
/// opens the editor again with them and says why.
fn save_edit(s: &mut Shell) {
    let Some(editing) = s.chat.editing.take() else { return };
    let written = editing.edit.text.trim().to_owned();
    let body = mention::encode(&editing.edit.text, &editing.picked).trim().to_owned();
    let Some(message) = s.chat.message_mut(&editing.message_id) else { return };
    if body == message.body {
        return;
    }
    if written.is_empty() && message.attachments.is_empty() {
        // Nothing left to keep: that's a delete, which asks first.
        s.chat.editing = Some(Editing { problem: Some("A message needs words or a file. To take it back, delete it.".into()), ..editing });
        return;
    }
    let before = (message.body.clone(), message.edited_at, message.revision);
    message.body = body.clone();
    message.edited_at = Some(now_ms());
    message.revision = message.revision.map(|r| r + 1.0);
    let (Some(room), Some(team)) = (&s.room, &s.chat.team) else { return };
    let mut args = team_args(team);
    args.insert("messageId".into(), Value::String(editing.message_id.clone()));
    args.insert("body".into(), Value::String(body));
    if let Some(revision) = editing.revision {
        args.insert("expectedRevision".into(), Value::from(revision as u64));
    }
    room.call("messages.edit", args, move |s, tx, answer| {
        let Err(problem) = answer else { return };
        if let Some(message) = s.chat.message_mut(&editing.message_id) {
            (message.body, message.edited_at, message.revision) = before;
        }
        s.chat.editing = Some(Editing { problem: Some(problem), ..editing });
        tx.animated();
    });
}

/// Asks to be sure before deleting a message, from its Delete button `anchor`.
fn ask_delete(s: &mut Shell, message_id: &str, anchor: &str) {
    s.chat.deleting = Some((message_id.to_owned(), anchor.to_owned()));
}

/// Deletes the message Delete asked about (`messages.delete`): it shows as deleted at once, and
/// as it was again when the room refuses, so it can be deleted again.
fn delete(s: &mut Shell) {
    let Some((message_id, _)) = s.chat.deleting.take() else { return };
    let at = now_ms();
    let Some(before) = s.chat.delete_shown(&message_id, at) else { return };
    if s.chat.editing.as_ref().is_some_and(|e| e.message_id == message_id) {
        s.chat.editing = None;
    }
    let (Some(room), Some(team)) = (&s.room, &s.chat.team) else { return };
    let mut args = team_args(team);
    args.insert("messageId".into(), Value::String(message_id));
    room.call("messages.delete", args, move |s, tx, answer| {
        if let Err(problem) = answer {
            s.chat.undelete_shown(at, before);
            s.chat.problem = Some(problem);
            tx.animated();
        }
    });
}

impl Chat {
    /// Shows a message as deleted at `at`: no words, reactions or files. Hands back the message
    /// as it was, for `undelete_shown`.
    fn delete_shown(&mut self, id: &str, at: f64) -> Option<Message> {
        let message = self.message_mut(id)?;
        let before = message.clone();
        message.deleted_at = Some(at);
        message.body.clear();
        message.reactions.clear();
        message.attachments.clear();
        Some(before)
    }

    /// Shows a message `delete_shown` deleted at `at` as it was before, unless the room's list
    /// has shown it anew since.
    fn undelete_shown(&mut self, at: f64, before: Message) {
        let Some(message) = self.message_mut(&before.message_id) else { return };
        if message.deleted_at == Some(at) {
            *message = before;
        }
    }
}

/// The popovers the conversation shows, for the shell's root: the emoji picker, the people to
/// @-mention, and the question before a delete.
pub fn overlays(s: &Shell) -> Vec<El> {
    let mut shown = Vec::new();
    if let Some(picker) = emoji::overlay(s) {
        shown.extend(picker);
    }
    shown.extend(mention::overlay(s));
    if let Some((_, anchor)) = &s.chat.deleting {
        shown.extend(view::delete_pop(anchor));
    }
    shown
}

/// Sends what's written in a composer: the open conversation's, or with `reply` the thread's.
/// The composer clears at once; a refused message goes back into it (Composer.tsx, `restore`).
fn send(s: &mut Shell, reply: bool) {
    let chat = &mut s.chat;
    let Some(open) = &chat.open else { return };
    let pair = chat.open_pair().is_some();
    let reply_to = if reply {
        let Some(thread) = &chat.thread else { return };
        Some(thread.root.clone())
    } else {
        None
    };
    let key = reply_to.clone().unwrap_or_else(|| open.channel_id.clone());
    let mut args = Map::new();
    if pair {
        args.insert("pairId".into(), Value::String(open.channel_id.clone()));
    } else {
        let Some(team) = &chat.team else { return };
        args = team_args(team);
        args.insert("channelId".into(), Value::String(open.channel_id.clone()));
    }
    // A direct message whose run's output others see says so above the composer, so what's sent
    // there was written knowing it (ADR 0039).
    if chat.open_channel().is_some_and(|c| c.runs.iter().any(|r| r.warning.is_some())) {
        args.insert("acknowledgeWarning".into(), Value::Bool(true));
    }
    let written = chat.draft(&key).text.trim().to_owned();
    let files = chat.attached.get(&key).map(Vec::as_slice).unwrap_or_default();
    // A file still uploading holds the message back; Send waits for it.
    let Some(uploads) = attach::ready(files) else { return };
    if written.is_empty() && uploads.is_empty() {
        return;
    }
    let shown: Vec<attach::Attachment> = files
        .iter()
        .filter(|f| matches!(f.state, attach::State::Ready { .. }))
        .enumerate()
        .map(|(index, f)| attach::Attachment { index, name: f.name.clone(), size: f.size as f64, ..Default::default() })
        .collect();
    let picked = chat.picked.remove(&key).unwrap_or_default();
    let body = mention::encode(&chat.draft(&key).text, &picked).trim().to_owned();
    chat.attached.remove(&key);
    let draft = chat.draft(&key);
    let focused = draft.focused;
    *draft = TextEdit::new("");
    draft.focused = focused;
    args.insert(if pair { "text" } else { "body" }.into(), Value::String(body.clone()));
    if !uploads.is_empty() {
        args.insert("attachments".into(), Value::Array(uploads));
    }
    if let Some(root) = reply_to {
        args.insert("replyTo".into(), Value::String(root));
    }
    chat.problem = None;
    let function = if pair { "pairs.post" } else { "messages.post" };
    let id = chat.next_out;
    chat.next_out += 1;
    chat.outbox.push_back(Outgoing { id, draft: key, body, function, args, at: now_ms(), wait: Wait::default(), posted: None, files: shown });
    send_next(s);
}

fn send_next(s: &mut Shell) {
    let Some(room) = &s.room else { return };
    if s.chat.sending {
        return;
    }
    let Some(next) = s.chat.outbox.front() else { return };
    s.chat.sending = true;
    room.call(next.function, next.args.clone(), |s, tx, answer| {
        s.chat.sending = false;
        let sent = s.chat.outbox.pop_front();
        match (sent, answer) {
            (Some(sent), Err(problem)) => {
                // Its row leaves, its words go back to be sent again, and why grows open above
                // the composer: the user's own send caused this answer, so it moves.
                restore(&mut s.chat, sent);
                s.chat.problem = Some(problem);
                tx.animated();
            }
            (sent, Ok(posted)) => {
                s.chat.problem = not_delivered(&posted);
                if s.chat.problem.is_some() {
                    tx.animated();
                } else if sent.is_some() {
                    crate::sounds::play(s, crate::sounds::Sound::Sent);
                }
                // The row stays until the room's list has the message (show_messages hands it
                // over), unless the list already came first.
                if let Some(mut sent) = sent {
                    sent.posted = posted.as_str().or_else(|| posted["messageId"].as_str()).map(str::to_owned);
                    if sent.posted.is_some() && !s.chat.listed_now(&sent) {
                        s.chat.sent.push(sent);
                    }
                }
            }
            (None, Err(_)) => {}
        }
        send_next(s);
    });
}

/// Puts a message the room refused back in its composer: its words with their mentions as
/// names, and its files, which stay uploaded for an hour.
fn restore(chat: &mut Chat, sent: Outgoing) {
    let (text, picked) = mention::decode(&sent.body, &chat.names);
    chat.follow_mentions(&sent.draft);
    let after = chat.picked.remove(&sent.draft).unwrap_or_default();
    let draft = chat.draft(&sent.draft);
    let (joined, picked) = if draft.text.is_empty() { (text, picked) } else { (format!("{text}\n{}", draft.text), picked.then("\n", after)) };
    draft.replace_text(joined);
    let caret = draft.text.len();
    draft.set_caret(caret);
    chat.picked.insert(sent.draft.clone(), picked);
    let uploads = sent.args.get("attachments").and_then(Value::as_array).cloned().unwrap_or_default();
    for (upload, file) in uploads.iter().zip(&sent.files) {
        let (Some(upload_id), Some(storage_id)) = (upload["uploadId"].as_str(), upload["storageId"].as_str()) else { continue };
        let id = chat.next_out;
        chat.next_out += 1;
        let state = attach::State::Ready { upload_id: upload_id.to_owned(), storage_id: storage_id.to_owned() };
        let back = attach::Attaching { id, name: file.name.clone(), size: file.size as u64, state, preview: None, _work: None };
        chat.attached.entry(sent.draft.clone()).or_default().push(back);
    }
}

/// How far this computer's clock may run ahead of the room's before a sent message is retired
/// too soon (`hand_over`).
const CLOCK_SLACK_MS: f64 = 5.0 * 60_000.0;

/// Hands each sent message the room now lists over to its row there (`Chat::landed`). `draft` is
/// the conversation (or thread) `messages` are from.
fn hand_over(sent: &mut Vec<Outgoing>, landed: &mut HashMap<String, u64>, draft: &str, messages: &[Message]) {
    // Only a moment's worth matter; past this the oldest ones' rows are long settled.
    if landed.len() > LANDED_KEPT {
        landed.clear();
    }
    // A page that starts after a posted message was written can't list it: you left before the
    // room's answer came, and enough newer messages came while you were gone to push it off the
    // page. It's in the room, so its row goes rather than wait under the newest ones.
    let oldest = messages.iter().map(|m| m.posted_at).reduce(f64::min);
    sent.retain(|out| {
        let listed = lists(messages, out);
        if let (true, Some(id)) = (listed, &out.posted) {
            landed.insert(id.clone(), out.id);
        }
        let passed = out.draft == draft && out.posted.is_some() && oldest.is_some_and(|t| t > out.at + CLOCK_SLACK_MS);
        !listed && !passed
    });
}

/// Whether `messages` has the message `out` became.
fn lists(messages: &[Message], out: &Outgoing) -> bool {
    out.posted.as_ref().is_some_and(|id| messages.iter().any(|m| m.message_id == *id))
}

/// Runs at the start of every frame: a slow load shows its loading line, and a message slow to
/// send says so. Both start counting the first frame they're on their way. The pictures of the
/// messages shown are fetched, and show once decoded.
pub fn poll(s: &mut Shell, t: f64, tx: &mut Tx) -> bool {
    let chat = &mut s.chat;
    let loading = match &chat.open {
        Some(open) => open.shown().is_none(),
        None => chat.pending.is_some() && chat.problem.is_none(),
    };
    let mut changed = false;
    if loading {
        changed |= chat.loading.tick(t, crate::look::motion::LOADING_DELAY, tx);
    }
    for out in chat.outbox.iter_mut().chain(&mut chat.sent) {
        changed |= out.wait.tick(t, SENDING_SAYS, tx);
    }
    // Mentions and Threads watch the room only while they're shown, however you got there.
    watch_mentions(s);
    watch_threads(s);
    changed | attach::poll_pictures(s)
}

/// What a Pair message's answer says of the runs whose inbox was full: they missed it, though
/// it's posted (lib/pairs.ts, `notDeliveredLine`).
fn not_delivered(posted: &Value) -> Option<String> {
    let labels: Vec<&str> = posted["notDelivered"].as_array()?.iter().filter_map(Value::as_str).collect();
    let (last, rest) = labels.split_last()?;
    let names = if rest.is_empty() { (*last).to_owned() } else { format!("{} and {last}", rest.join(", ")) };
    Some(format!("{names} missed this message (inbox full). Posted to the Pair."))
}

fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |since| since.as_millis() as f64)
}

/// Whether two times fall on the same local day.
fn same_day(a: f64, b: f64) -> bool {
    matches!((local(a), local(b)), (Some(a), Some(b)) if a.date() == b.date())
}

fn local(ms: f64) -> Option<jiff::ZonedDateTime> {
    Some(Timestamp::from_millisecond(ms as i64).ok()?.to_zoned_datetime(TimeZone::system()))
}

/// Fills the sidebar's conversations with sample data.
pub fn show_sample_channels(s: &mut Shell) {
    s.chat.team = s.team_id().map(str::to_owned);
    s.chat.me = Some(crate::sample::JULIO.into());
    s.chat.apply_channels(Ok(crate::sample::channels()));
    s.chat.apply_members(Ok(crate::sample::members()));
}

/// Fills the sidebar's conversations and opens one of them, for headless renders.
pub fn show_sample(s: &mut Shell, open_id: &str) {
    show_sample_channels(s);
    open(s, open_id);
    s.chat.apply_messages(open_id, Ok(crate::sample::messages(open_id)));
}

/// Opens #reef-runner with a screenshot Maria attached, shown small, and a picture pasted into
/// the composer, for headless renders.
pub fn show_sample_pictures(s: &mut Shell) {
    show_sample_channels(s);
    open(s, "ch-reef");
    s.chat.apply_messages("ch-reef", Ok(crate::sample::messages_with_picture()));
    attach::show_sample_picture(s, "msg-shot", 0, crate::sample::reef_picture(1280, 800));
    attach::show_sample_pasted(s, "ch-reef", "Pasted image 2026-12-12 10.32.05.png", crate::sample::reef_picture(640, 400));
}

/// Opens the sample thread on Maria's question, for headless renders.
pub fn show_sample_thread(s: &mut Shell) {
    open_thread(s, "msg-maria");
    s.chat.apply_replies("msg-maria", Ok(crate::sample::replies()));
}

/// Opens the emoji picker from the open conversation's composer, for headless renders.
pub fn show_sample_picker(s: &mut Shell) {
    let Some(draft) = s.chat.open.as_ref().map(|o| o.channel_id.clone()) else { return };
    emoji::toggle(s, emoji::Target::Composer { draft, key: "composer".into() });
}

/// Opens the emoji picker to react to `message_id` in the open conversation, for headless renders.
pub fn show_sample_reacting(s: &mut Shell, message_id: &str) {
    let anchor = format!("{}/add-reaction", s.chat.row_key("chat", message_id));
    emoji::toggle(s, emoji::Target::React { message_id: message_id.to_owned(), anchor });
}

/// Starts editing `message_id` in place, for headless renders.
pub fn show_sample_editing(s: &mut Shell, message_id: &str) {
    start_edit(s, message_id);
}

/// Asks whether to delete `message_id`, for headless renders.
pub fn show_sample_deleting(s: &mut Shell, message_id: &str) {
    let anchor = format!("{}/delete", s.chat.row_key("chat", message_id));
    ask_delete(s, message_id, &anchor);
}

/// Writes `text` in the open conversation's composer with the caret after it, as if typed, for
/// headless renders: an @ in it opens the mention list.
pub fn type_sample(s: &mut Shell, text: &str) {
    let Some(id) = s.chat.open.as_ref().map(|o| o.channel_id.clone()) else { return };
    let draft = s.chat.draft(&id);
    draft.replace_text(text.to_owned());
    draft.set_caret(text.len());
    draft.focused = true;
}

/// Writes `text` in the open conversation's composer, for headless renders.
pub fn write_sample(s: &mut Shell, text: &str) {
    if let Some(id) = s.chat.open.as_ref().map(|o| o.channel_id.clone()) {
        s.chat.draft(&id).text = text.into();
    }
}

#[cfg(test)]
mod tests {
    use rune::{Env, Key, KeyEvent, Mods, Runtime};

    use super::show_sample_channels;
    use crate::sample;
    use crate::shell::{Shell, view};

    /// A send the room took while you were away, and that 50 newer messages pushed off the page,
    /// leaves when you come back instead of showing as still sending under the newest ones.
    #[test]
    fn a_send_the_page_has_passed_is_retired() {
        let out = |id: u64, draft: &str, at: f64| super::Outgoing {
            id,
            draft: draft.into(),
            body: "hi".into(),
            function: "messages.post",
            args: Default::default(),
            at,
            wait: Default::default(),
            posted: Some(format!("m-{id}")),
            files: Vec::new(),
        };
        let message = |id: &str, posted_at: f64| -> super::Message {
            serde_json::from_value(serde_json::json!({
                "messageId": id,
                "author": { "memberId": "me", "name": "Me" },
                "postedAt": posted_at,
            }))
            .unwrap()
        };
        let hour = 3_600_000.0;
        let mut sent = vec![out(1, "ch-a", 0.0), out(2, "ch-b", 0.0), out(3, "ch-a", hour)];
        let mut landed = std::collections::HashMap::new();
        // The page for ch-a starts an hour on: the first send is past, the third is listed.
        let page = vec![message("x", hour - 1.0 + 60_000.0 * 10.0), message("m-3", hour + 1.0)];
        super::hand_over(&mut sent, &mut landed, "ch-a", &page);
        let left: Vec<u64> = sent.iter().map(|o| o.id).collect();
        assert_eq!(left, vec![2], "another conversation's send stays");
        assert_eq!(landed.get("m-3"), Some(&3));
        // A page that may still reach back to when it was written keeps it.
        let mut sent = vec![out(4, "ch-a", hour)];
        super::hand_over(&mut sent, &mut landed, "ch-a", &[message("y", hour + 60_000.0)]);
        assert_eq!(sent.len(), 1);
    }

    fn chat() -> Runtime<Shell> {
        let mut state = Shell::default();
        state.teams = sample::teams(&["Nuko Nova"]);
        show_sample_channels(&mut state);
        let mut rt = Runtime::new(state, view, (1920.0, 1080.0), Env::new(true, 1.0));
        settle(&mut rt);
        rt
    }

    /// Opens a sample conversation from the sidebar, with its messages as the room answers them.
    fn open(rt: &mut Runtime<Shell>, row: &str, id: &'static str) {
        rt.click(row);
        rt.update(move |s, _| s.chat.apply_messages(id, Ok(sample::messages(id))));
        settle(rt);
    }

    fn settle(rt: &mut Runtime<Shell>) {
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
    }

    fn label(rt: &Runtime<Shell>, key: &str) -> String {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .and_then(|e| e.label)
            .unwrap_or_else(|| panic!("{key} has no label"))
    }

    /// The texts drawn inside an element, without the direction isolates Markdown puts around
    /// some runs (they draw nothing).
    fn texts_in(rt: &Runtime<Shell>, key: &str) -> Vec<String> {
        let ([x, y, w, h], _) = rt.presented(key).unwrap_or_else(|| panic!("{key} is not shown"));
        rt.elements()
            .into_iter()
            .filter(|e| {
                let [ex, ey, ew, eh] = e.rect;
                ex >= x && ey >= y && ex + ew <= x + w && ey + eh <= y + h
            })
            .filter_map(|e| e.text)
            .map(|text| text.chars().filter(|c| !matches!(c, '\u{2066}'..='\u{2069}')).collect())
            .collect()
    }

    fn top(rt: &Runtime<Shell>, key: &str) -> f32 {
        rt.presented(key).unwrap_or_else(|| panic!("{key} is not shown")).0[1]
    }

    /// Whether a button takes presses: it's focusable only then.
    fn sendable(rt: &Runtime<Shell>, key: &str) -> bool {
        rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).unwrap_or_else(|| panic!("{key} is not shown")).focusable
    }

    fn press(rt: &mut Runtime<Shell>, key: Key) {
        rt.key(KeyEvent { key, mods: Mods::default() });
        settle(rt);
    }

    fn body(rt: &Runtime<Shell>, id: &str) -> String {
        let shown = rt.state.chat.open.as_ref().and_then(|o| o.shown()).expect("messages are shown");
        shown.iter().find(|m| m.message_id == id).map(|m| m.body.clone()).unwrap_or_default()
    }

    #[test]
    fn you_may_edit_your_own_and_delete_yours_your_agents_or_any_as_an_admin() {
        let message = |author: &str| -> super::Message {
            serde_json::from_value(serde_json::json!({ "messageId": "m", "author": { "memberId": author, "name": "A" }, "postedAt": 1.0 })).unwrap()
        };
        let mine = Some("me");
        let added: std::collections::HashMap<String, String> = [("agent".to_owned(), "me".to_owned())].into();
        assert!(super::may_edit(&message("me"), mine));
        assert!(!super::may_edit(&message("other"), mine));
        assert!(!super::may_edit(&message("agent"), mine), "an agent's words stay its own");
        assert!(super::may_delete(&message("me"), mine, false, &added));
        assert!(super::may_delete(&message("agent"), mine, false, &added), "an agent you added");
        assert!(!super::may_delete(&message("other"), mine, false, &added));
        assert!(super::may_delete(&message("other"), mine, true, &added), "an admin may");
        assert!(!super::may_delete(&message("me"), None, false, &added));
        let mut gone = message("me");
        gone.deleted_at = Some(2.0);
        assert!(!super::may_edit(&gone, mine) && !super::may_delete(&gone, mine, true, &added));
    }

    #[test]
    fn the_hover_bar_offers_edit_and_delete_only_on_what_you_may_change() {
        let mut rt = chat();
        open(&mut rt, "channel/ch-reef", "ch-reef");
        assert!(rt.presented("chat/message/msg-julio/edit").is_some());
        assert!(rt.presented("chat/message/msg-julio/delete").is_some());
        assert!(rt.presented("chat/message/msg-maria/edit").is_none());
        assert!(rt.presented("chat/message/msg-maria/delete").is_none());
        assert!(rt.presented("chat/message/msg-maria/add-reaction").is_some());
    }

    #[test]
    fn any_emoji_from_the_picker_reacts_to_a_message() {
        let mut rt = chat();
        open(&mut rt, "channel/ch-reef", "ch-reef");
        rt.click("chat/message/msg-maria/add-reaction");
        settle(&mut rt);
        assert!(rt.presented("emoji/picker").is_some());
        type_text(&mut rt, "rocket");
        settle(&mut rt);
        rt.click("emoji/🚀");
        settle(&mut rt);
        assert!(rt.presented("emoji/picker").is_none());
        assert_eq!(label(&rt, "chat/message/msg-maria/react/🚀"), "🚀 1");
    }

    #[test]
    fn the_composer_s_emoji_button_puts_one_at_the_caret() {
        let mut rt = chat();
        open(&mut rt, "channel/ch-reef", "ch-reef");
        rt.update(|s, _| s.chat.draft("ch-reef").focused = true);
        type_text(&mut rt, "Ship it ");
        rt.click("composer/emoji");
        settle(&mut rt);
        type_text(&mut rt, "tada");
        press(&mut rt, Key::Enter);
        assert!(rt.presented("emoji/picker").is_none());
        assert_eq!(rt.state.chat.drafts["ch-reef"].text, "Ship it 🎉");
    }

    #[test]
    fn an_at_sign_offers_teammates_and_sends_the_one_picked_as_a_mention() {
        let mut rt = chat();
        open(&mut rt, "channel/ch-reef", "ch-reef");
        rt.update(|s, _| s.chat.draft("ch-reef").focused = true);
        type_text(&mut rt, "Thanks @mar");
        settle(&mut rt);
        assert!(rt.presented("mention/mmaria0001").is_some());
        press(&mut rt, Key::Enter);
        assert_eq!(rt.state.chat.drafts["ch-reef"].text, "Thanks @Maria ");
        assert!(rt.presented("mention/list").is_none());
        type_text(&mut rt, "and @cod");
        settle(&mut rt);
        rt.click("mention/mcodex0001");
        settle(&mut rt);
        type_text(&mut rt, "!");
        enter(&mut rt, false);
        assert_eq!(rt.state.chat.outbox_bodies(), vec!["Thanks <@mmaria0001> and <@mcodex0001> !".to_owned()]);
    }

    #[test]
    fn your_message_edits_in_place_return_saves_and_escape_cancels() {
        let mut rt = chat();
        open(&mut rt, "channel/ch-reef", "ch-reef");
        rt.click("chat/message/msg-julio/edit");
        settle(&mut rt);
        assert!(rt.presented("chat/message/msg-julio/edit/field").is_some());
        type_text(&mut rt, " Thanks!");
        press(&mut rt, Key::Escape);
        assert!(rt.presented("chat/message/msg-julio/edit/field").is_none());
        assert_eq!(body(&rt, "msg-julio"), "Can you take this one? Ship it after the test run.");
        rt.click("chat/message/msg-julio/edit");
        settle(&mut rt);
        type_text(&mut rt, " Thanks!");
        press(&mut rt, Key::Enter);
        assert!(rt.presented("chat/message/msg-julio/edit/field").is_none());
        assert_eq!(body(&rt, "msg-julio"), "Can you take this one? Ship it after the test run. Thanks!");
    }

    #[test]
    fn deleting_asks_first_then_takes_the_message_away() {
        let mut rt = chat();
        open(&mut rt, "channel/ch-reef", "ch-reef");
        rt.click("chat/message/msg-julio/delete");
        settle(&mut rt);
        rt.click("chat/delete/cancel");
        settle(&mut rt);
        assert!(rt.presented("chat/delete").is_none());
        rt.click("chat/message/msg-julio/delete");
        settle(&mut rt);
        rt.click("chat/delete/confirm");
        settle(&mut rt);
        let shown = rt.state.chat.open.as_ref().and_then(|o| o.shown()).unwrap();
        assert!(shown.iter().find(|m| m.message_id == "msg-julio").is_some_and(|m| m.deleted_at.is_some()));
    }

    #[test]
    fn a_delete_the_room_refuses_shows_the_message_again() {
        let mut rt = chat();
        open(&mut rt, "channel/ch-reef", "ch-reef");
        let julio = |rt: &Runtime<Shell>| rt.state.chat.open.as_ref().and_then(|o| o.shown()).and_then(|m| m.iter().find(|m| m.message_id == "msg-julio").cloned()).unwrap();
        let before = julio(&rt);
        let kept = rt.state.chat.delete_shown("msg-julio", 5.0).unwrap();
        assert!(julio(&rt).deleted_at == Some(5.0) && julio(&rt).body.is_empty());
        rt.state.chat.undelete_shown(5.0, kept);
        let after = julio(&rt);
        assert!(after.deleted_at.is_none() && after.body == before.body && after.reactions.len() == before.reactions.len());
        // One the room's list has shown anew since stays as the list has it.
        let kept = rt.state.chat.delete_shown("msg-julio", 6.0).unwrap();
        rt.state.chat.message_mut("msg-julio").unwrap().deleted_at = Some(7.0);
        rt.state.chat.undelete_shown(6.0, kept);
        assert_eq!(julio(&rt).deleted_at, Some(7.0));
    }

    #[test]
    fn an_agent_s_file_shows_with_its_size_and_ways_to_open_it() {
        let mut rt = chat();
        open(&mut rt, "channel/ch-reef", "ch-reef");
        assert!(texts_in(&rt, "chat/message/msg-codex/files").contains(&"test-report.html".to_owned()));
        assert!(rt.presented("chat/message/msg-codex/file/0/open").is_some());
        assert!(rt.presented("chat/message/msg-codex/file/0/download").is_some());
    }

    /// A tiny PNG, as a screenshot pastes.
    fn screenshot() -> rune::ClipboardImage {
        rune::ClipboardImage::from_rgba(2, 2, &[255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255]).expect("a picture")
    }

    fn attached(rt: &Runtime<Shell>, draft: &str) -> Vec<String> {
        rt.state.chat.attached.get(draft).map(|files| files.iter().map(|f| f.name.clone()).collect()).unwrap_or_default()
    }

    /// The middle of a shown element, where a drop lands.
    fn middle(rt: &Runtime<Shell>, key: &str) -> (f32, f32) {
        let ([x, y, w, h], _) = rt.presented(key).unwrap_or_else(|| panic!("{key} is not shown"));
        (x + w / 2.0, y + h / 2.0)
    }

    #[test]
    fn a_pasted_picture_becomes_a_chip_that_uploads_and_is_sent_with_the_message() {
        let mut rt = chat();
        open(&mut rt, "channel/ch-reef", "ch-reef");
        rt.update(|s, _| s.chat.draft("ch-reef").focused = true);
        settle(&mut rt);
        let picture = screenshot();
        rt.paste_content(rune::ClipboardContent::new("").with_image(picture.clone()));
        settle(&mut rt);
        let files = &rt.state.chat.attached["ch-reef"];
        assert_eq!(files.len(), 1);
        let file = &files[0];
        assert!(file.name.starts_with("Pasted image ") && file.name.ends_with(".png"), "{}", file.name);
        assert_eq!(file.size, picture.png().len() as u64, "the PNG itself is what uploads");
        assert!(matches!(file.state, super::attach::State::Uploading));
        assert!(file.preview.is_some(), "its chip shows the picture");
        assert_eq!(rt.state.chat.drafts["ch-reef"].text, "", "nothing pasted as words");
        let chip = format!("composer/file/{}", file.id);
        assert!(label(&rt, &chip).ends_with("Uploading\u{2026}"));
        assert!(rt.presented(&format!("{chip}/picture")).is_some());
        assert!(!sendable(&rt, "composer/send"), "send waits for the upload");
        let (id, name) = (file.id, file.name.clone());
        rt.update(move |s, _| super::attach::finish(s, "ch-reef", id, Ok(("u1".into(), "s1".into()))));
        settle(&mut rt);
        assert!(sendable(&rt, "composer/send"));
        rt.click("composer/send");
        settle(&mut rt);
        let sent = &rt.state.chat.outbox[0];
        assert_eq!(sent.args["attachments"][0]["name"], name.as_str());
        assert_eq!(sent.args["attachments"][0]["uploadId"], "u1");
        assert!(attached(&rt, "ch-reef").is_empty(), "the composer is empty again");
    }

    #[test]
    fn words_pasted_with_a_picture_paste_as_words() {
        // A spreadsheet's cells copy as words and a picture of them.
        let mut rt = chat();
        open(&mut rt, "channel/ch-reef", "ch-reef");
        rt.update(|s, _| s.chat.draft("ch-reef").focused = true);
        settle(&mut rt);
        rt.paste_content(rune::ClipboardContent::new("214 of 214").with_image(screenshot()));
        settle(&mut rt);
        assert!(attached(&rt, "ch-reef").is_empty());
        assert_eq!(rt.state.chat.drafts["ch-reef"].text, "214 of 214");
    }

    #[test]
    fn a_file_copied_in_a_file_manager_is_attached_when_pasted() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("build.log");
        std::fs::write(&log, "ok\n").unwrap();
        let mut rt = chat();
        open(&mut rt, "channel/ch-reef", "ch-reef");
        rt.update(|s, _| s.chat.draft("ch-reef").focused = true);
        settle(&mut rt);
        rt.paste_content(rune::ClipboardContent::new(log.display().to_string()).with_files([log.clone()]));
        settle(&mut rt);
        assert_eq!(attached(&rt, "ch-reef"), ["build.log"]);
        assert_eq!(rt.state.chat.drafts["ch-reef"].text, "", "its path isn't pasted as words");
        assert!(rt.state.chat.attached["ch-reef"][0].preview.is_none(), "a log has no picture");
    }

    #[test]
    fn files_dropped_on_a_conversation_or_thread_are_attached_to_its_message() {
        let dir = tempfile::tempdir().unwrap();
        let (log, shot, folder) = (dir.path().join("crash.log"), dir.path().join("loader.png"), dir.path().join("assets"));
        std::fs::write(&log, "panic\n").unwrap();
        std::fs::write(&shot, screenshot().png()).unwrap();
        std::fs::create_dir(&folder).unwrap();
        let mut rt = chat();
        open(&mut rt, "channel/ch-reef", "ch-reef");
        let feed = middle(&rt, "chat/feed");
        rt.drag_files(vec![log.clone(), shot.clone()], Some(feed));
        settle(&mut rt);
        assert!(rt.presented("composer/drop").is_some(), "the composer says where they'll go");
        rt.drop_files(vec![log.clone(), shot.clone()], Some(feed));
        settle(&mut rt);
        assert!(rt.presented("composer/drop").is_none());
        assert_eq!(attached(&rt, "ch-reef"), ["crash.log", "loader.png"]);
        assert!(rt.state.chat.attached["ch-reef"][1].preview.is_some(), "a picture's chip shows it");
        // Over the composer too, and a folder says to attach what's in it.
        let field = middle(&rt, "composer/box");
        rt.drop_files(vec![folder], Some(field));
        settle(&mut rt);
        let refused = &rt.state.chat.attached["ch-reef"][2];
        assert!(matches!(&refused.state, super::attach::State::Failed(why) if why.contains("is a folder")));
        // A thread takes what's dropped on it for its own reply.
        rt.click("chat/message/msg-maria/replies");
        rt.update(|s, _| s.chat.apply_replies("msg-maria", Ok(sample::replies())));
        settle(&mut rt);
        rt.drop_files(vec![log], Some(middle(&rt, "thread/feed")));
        settle(&mut rt);
        assert_eq!(attached(&rt, "msg-maria"), ["crash.log"]);
        assert_eq!(attached(&rt, "ch-reef").len(), 3);
    }

    #[test]
    fn a_picture_shows_small_in_its_message_and_other_files_stay_cards() {
        let mut rt = chat();
        rt.poll = Some(super::poll);
        rt.click("channel/ch-reef");
        rt.update(|s, _| s.chat.apply_messages("ch-reef", Ok(sample::messages_with_picture())));
        settle(&mut rt);
        assert!(rt.presented("chat/message/msg-shot/file/0/picture").is_none(), "nothing shows until it's fetched");
        assert!(rt.presented("chat/message/msg-shot/file/0/open").is_some(), "its card is there meanwhile");
        rt.update(|s, _| super::attach::fetched_sample_picture(s, "msg-shot", 0, sample::reef_picture(1280, 800)));
        settle(&mut rt);
        let ([_, _, w, h], _) = rt.presented("chat/message/msg-shot/file/0/picture").expect("the picture shows once decoded");
        assert_eq!((w, h), (360.0, 225.0), "it fits its box and keeps its shape");
        assert_eq!(label(&rt, "chat/message/msg-shot/file/0/picture"), "Open reef-loader.png");
        assert!(rt.presented("chat/message/msg-shot/file/0/download").is_some(), "with its name, Open and Download under it");
        assert!(rt.presented("chat/message/msg-codex/file/0/picture").is_none(), "a report stays a card");
        assert!(rt.presented("chat/message/msg-codex/file/0/open").is_some());
    }

    #[test]
    fn a_picture_scrolled_far_away_is_no_longer_wanted_so_it_can_be_let_go() {
        let mut rt = chat();
        rt.poll = Some(super::poll);
        rt.click("channel/ch-reef");
        rt.update(|s, _| s.chat.apply_messages("ch-reef", Ok(sample::messages_with_picture())));
        rt.update(|s, _| super::attach::fetched_sample_picture(s, "msg-shot", 0, sample::reef_picture(1280, 800)));
        settle(&mut rt);
        assert!(rt.state.chat.picture_rows.contains_key("msg-shot"), "the message with the picture says where it is");
        assert!(rt.state.chat.feeds.contains_key("chat/feed"));
        assert_eq!(rt.state.chat.pictures["msg-shot/0"].wanted, rt.state.chat.picture_turn, "in view, it's wanted");
        // The feed scrolled a long way: the message is far above it now.
        rt.update(|s, _| {
            if let Some(row) = s.chat.picture_rows.get_mut("msg-shot") {
                row[1] -= 10_000.0;
            }
        });
        let before = rt.state.chat.pictures["msg-shot/0"].wanted;
        settle(&mut rt);
        assert_eq!(rt.state.chat.pictures["msg-shot/0"].wanted, before, "out of view, it's no longer wanted");
        assert!(rt.state.chat.picture_turn > before);
    }

    #[test]
    fn opening_a_team_keeps_the_waker_so_a_decoded_picture_still_shows() {
        let mut chat = super::Chat::default();
        chat.set_waker(std::sync::Arc::new(|| {}));
        chat.show_team(None, Some("team-1".into()), None);
        assert!(chat.waker.is_some());
    }

    #[test]
    fn a_file_that_is_no_picture_after_all_stays_a_card() {
        let mut rt = chat();
        rt.poll = Some(super::poll);
        rt.click("channel/ch-reef");
        rt.update(|s, _| s.chat.apply_messages("ch-reef", Ok(sample::messages_with_picture())));
        rt.update(|s, _| super::attach::fetched_sample_picture(s, "msg-shot", 0, b"not a picture".to_vec()));
        settle(&mut rt);
        assert!(matches!(rt.state.chat.pictures["msg-shot/0"].picture, super::attach::Picture::Failed));
        assert!(rt.presented("chat/message/msg-shot/file/0/picture").is_none());
        assert!(rt.presented("chat/message/msg-shot/file/0/open").is_some());
    }

    fn type_text(rt: &mut Runtime<Shell>, text: &str) {
        rt.key(KeyEvent { key: Key::Text(text.into()), mods: Mods::default() });
        rt.frame(0.0);
    }

    fn enter(rt: &mut Runtime<Shell>, shift: bool) {
        rt.key(KeyEvent { key: Key::Enter, mods: Mods { shift, ..Mods::default() } });
        settle(rt);
    }

    #[test]
    fn sidebar_lists_conversations_with_what_is_new_and_leaves_closed_ones_out() {
        // The member list hasn't answered here, so each direct message still gets its person's row.
        let rt = chat();
        assert_eq!(label(&rt, "channel/ch-reef"), "reef-runner");
        assert_eq!(label(&rt, "channel/ch-general"), "general, 4 unread");
        // Notifications off: what's unread there isn't shown, and it says it's muted.
        assert_eq!(label(&rt, "channel/ch-website"), "website, muted");
        assert_eq!(label(&rt, "people/mmaria0001"), "Maria, 2 mentions");
        assert_eq!(label(&rt, "people/msam00001"), "Sam");
        assert!(rt.presented("people/mpriya0001").is_none());
    }

    #[test]
    fn opening_a_conversation_reads_it_and_marks_where_the_new_messages_start() {
        let mut rt = chat();
        open(&mut rt, "people/mmaria0001", "ch-maria");
        assert_eq!(label(&rt, "people/mmaria0001"), "Maria");
        assert!(top(&rt, "chat/message/dm-2") < top(&rt, "chat/new"));
        assert!(top(&rt, "chat/new") < top(&rt, "chat/message/dm-3"));
        assert!(rt.presented("chat/day/dm-1").is_some(), "yesterday's messages have their day");
        assert!(rt.presented("chat/day/dm-3").is_some(), "today's have theirs");
    }

    #[test]
    fn messages_close_together_from_one_author_show_under_one_name() {
        let mut rt = chat();
        open(&mut rt, "people/mmaria0001", "ch-maria");
        assert!(texts_in(&rt, "chat/message/dm-3").contains(&"Maria".to_owned()));
        assert_eq!(texts_in(&rt, "chat/message/dm-4"), ["The draft is in #general."]);
    }

    #[test]
    fn messages_read_as_markdown_and_an_html_message_runs_nothing() {
        let mut rt = chat();
        open(&mut rt, "channel/ch-website", "ch-website");
        let report = texts_in(&rt, "chat/message/web-2/body");
        assert!(report.contains(&"Pricing page on phones".to_owned()), "{report:?}");
        assert!(!report.iter().any(|t| t.contains("## ") || t.contains("```") || t.contains("**")), "{report:?}");
        assert!(rt.presented("chat/message/web-2/body/code/0/copy").is_some(), "a code block has its Copy button");
        let ask = texts_in(&rt, "chat/message/web-1/body");
        assert!(ask.iter().any(|t| t.starts_with("@Codex can you check")), "{ask:?}");
        // Raw HTML in Markdown reads as the text it is.
        assert!(texts_in(&rt, "chat/message/web-3/body").iter().any(|t| t.contains("<img> fallback")));
        let page = texts_in(&rt, "chat/message/web-5/body");
        assert!(page.contains(&"Deploy preview".to_owned()), "{page:?}");
        assert!(!page.iter().any(|t| t.contains("alert") || t.contains('<')), "{page:?}");
    }

    #[test]
    fn mentions_show_the_name_they_stand_for() {
        let mut rt = chat();
        open(&mut rt, "people/mmaria0001", "ch-maria");
        assert!(
            texts_in(&rt, "chat/message/dm-3/body")
                .contains(&"@Julio can you read the 1.4 release notes before lunch?".to_owned())
        );
    }

    #[test]
    fn pressing_a_reaction_adds_yours_and_pressing_it_again_takes_it_back() {
        let mut rt = chat();
        open(&mut rt, "channel/ch-reef", "ch-reef");
        let reaction = "chat/message/msg-codex/react/👍";
        assert_eq!(label(&rt, reaction), "👍 1");
        rt.click(reaction);
        settle(&mut rt);
        assert_eq!(label(&rt, reaction), "👍 2");
        rt.click(reaction);
        settle(&mut rt);
        assert_eq!(label(&rt, reaction), "👍 1");
    }

    #[test]
    fn replies_open_in_the_side_panel_and_close_from_it() {
        let mut rt = chat();
        open(&mut rt, "channel/ch-reef", "ch-reef");
        assert_eq!(label(&rt, "chat/message/msg-maria/replies"), "2 replies");
        rt.click("chat/message/msg-maria/replies");
        rt.update(|s, _| s.chat.apply_replies("msg-maria", Ok(sample::replies())));
        settle(&mut rt);
        assert_eq!(label(&rt, "panel"), "Thread");
        assert!(rt.presented("thread/message/msg-maria").is_some());
        assert!(top(&rt, "thread/message/msg-maria") < top(&rt, "thread/message/reply-1"));
        assert!(top(&rt, "thread/message/reply-1") < top(&rt, "thread/message/reply-2"));
        rt.click("thread/close");
        settle(&mut rt);
        assert!(rt.presented("panel").is_none());
    }

    #[test]
    fn return_sends_what_is_written_and_shift_return_starts_a_new_line() {
        let mut rt = chat();
        open(&mut rt, "channel/ch-reef", "ch-reef");
        assert!(rt.presented("composer/mic").is_none(), "no voice messages");
        assert!(!sendable(&rt, "composer/send"));
        rt.update(|s, _| s.chat.draft("ch-reef").focused = true);
        type_text(&mut rt, "Shipping");
        enter(&mut rt, true);
        type_text(&mut rt, "now");
        settle(&mut rt);
        assert_eq!(rt.state.chat.drafts["ch-reef"].text, "Shipping\nnow");
        assert!(sendable(&rt, "composer/send"), "send turns on with words to send");
        enter(&mut rt, false);
        assert_eq!(rt.state.chat.drafts["ch-reef"].text, "");
        assert!(!sendable(&rt, "composer/send"));
        let sent = &rt.state.chat.outbox[0].args;
        assert_eq!(sent["channelId"], "ch-reef");
        assert_eq!(sent["body"], "Shipping\nnow");
        assert!(sent.get("replyTo").is_none());
    }

    #[test]
    fn a_reply_written_in_a_thread_is_sent_to_it() {
        let mut rt = chat();
        open(&mut rt, "channel/ch-reef", "ch-reef");
        rt.click("chat/message/msg-julio/reply");
        settle(&mut rt);
        rt.update(|s, _| s.chat.draft("msg-julio").focused = true);
        type_text(&mut rt, "On it");
        enter(&mut rt, false);
        let sent = &rt.state.chat.outbox[0].args;
        assert_eq!(sent["replyTo"], "msg-julio");
        assert_eq!(sent["body"], "On it");
    }

    #[test]
    fn writing_in_a_pair_posts_to_the_pair() {
        let mut rt = chat();
        rt.update(|s, _| crate::pairs::show_sample(s));
        rt.click("pair/pair-ana");
        settle(&mut rt);
        rt.update(|s, _| s.chat.draft("pair-ana").focused = true);
        type_text(&mut rt, "Looks good");
        enter(&mut rt, false);
        let sent = &rt.state.chat.outbox[0];
        assert_eq!(sent.function, "pairs.post");
        assert_eq!(sent.args["pairId"], "pair-ana");
        assert_eq!(sent.args["text"], "Looks good");
    }

    /// Writes `body` in the open conversation and sends it with Return.
    fn send(rt: &mut Runtime<Shell>, channel: &'static str, body: &str) {
        rt.update(move |s, _| s.chat.draft(channel).focused = true);
        type_text(rt, body);
        rt.key(KeyEvent { key: Key::Enter, mods: Mods::default() });
        rt.frame(1.0 / 60.0);
    }

    /// The room takes the oldest message on its way and lists it as `id`, the way its answer
    /// and its watch arrive.
    fn room_lists(rt: &mut Runtime<Shell>, channel: &'static str, id: &'static str) {
        rt.update(move |s, _| {
            let mut out = s.chat.outbox.pop_front().expect("a message on its way");
            out.posted = Some(id.into());
            let (body, at) = (out.body.clone(), out.at);
            s.chat.sent.push(out);
            let mut messages = sample::messages(channel);
            let mut yours = messages[1].clone();
            yours["messageId"] = id.into();
            yours["seq"] = 9.into();
            yours["body"] = body.into();
            yours["postedAt"] = (at + 1.0).into();
            messages.as_array_mut().unwrap().push(yours);
            s.chat.apply_messages(channel, Ok(messages));
        });
    }

    #[test]
    fn a_message_you_send_is_in_the_feed_at_once_and_the_rooms_copy_takes_its_place() {
        let mut rt = chat();
        open(&mut rt, "channel/ch-reef", "ch-reef");
        send(&mut rt, "ch-reef", "Shipping the fix now");
        let pending = "chat/yours/0";
        assert!(rt.presented(pending).is_some(), "your message is in the feed the frame you send it");
        assert!(top(&rt, "chat/message/msg-codex") < top(&rt, pending));
        assert!(texts_in(&rt, pending).iter().any(|t| t == "Shipping the fix now"));
        let at = top(&rt, pending);
        room_lists(&mut rt, "ch-reef", "msg-new");
        rt.frame(1.0 / 60.0);
        assert!(rt.presented("chat/message/msg-new").is_none(), "one row, not two");
        assert_eq!(top(&rt, pending), at, "the room's copy takes your row's place");
        assert!(texts_in(&rt, pending).iter().any(|t| t == "Shipping the fix now"));
        assert!(rt.state.chat.sent.is_empty());
    }

    #[test]
    fn a_message_slow_to_send_says_so_after_a_while() {
        let mut rt = chat();
        rt.poll = Some(super::poll);
        open(&mut rt, "channel/ch-reef", "ch-reef");
        send(&mut rt, "ch-reef", "Shipping");
        for _ in 0..60 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.presented("chat/yours/0/sending").is_none(), "most get there before it would show");
        for _ in 0..90 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.presented("chat/yours/0/sending").is_some());
    }

    #[test]
    fn a_conversation_says_its_loading_only_when_it_is_slow() {
        let mut rt = chat();
        rt.poll = Some(super::poll);
        rt.click("channel/ch-reef");
        rt.frame(1.0 / 60.0);
        assert!(rt.presented("chat/loading").is_some());
        assert!(texts_in(&rt, "chat/loading").is_empty(), "a quick load goes from nothing to the messages");
        for _ in 0..40 {
            rt.frame(1.0 / 60.0);
        }
        assert!(texts_in(&rt, "chat/loading").iter().any(|t| t.starts_with("Loading messages")));
    }

    #[test]
    fn going_back_to_a_conversation_shows_its_messages_while_the_room_answers() {
        let mut rt = chat();
        open(&mut rt, "channel/ch-reef", "ch-reef");
        open(&mut rt, "channel/ch-general", "ch-general");
        rt.click("channel/ch-reef");
        rt.frame(1.0 / 60.0);
        assert!(rt.presented("chat/message/msg-maria").is_some());
    }

    #[test]
    fn motion_gate() {
        use rune::motion_gate::{self, AllowRow, Job, Recording, Run};
        // Each cut here is the design (DESIGN.md, Motion): sending happens all day, so your
        // message is simply there; the mic and send buttons swap as you type; going to another
        // conversation is navigation; and hover lands at once.
        const ALLOW: &[AllowRow] = &[
            AllowRow::new("pop-in", "chat%2Fyours%2F0", "chat/send", "your message is in the feed the frame you send it").max(1),
            AllowRow::new("jump", "chat%2Fcolumn", "chat/send", "the feed grows by your message at once, as it lands").max(1),
            AllowRow::new("flash", "composer%2Fsend", "chat/send", "the send button's press fades as it dims with the field emptied").max(1),
            AllowRow::new("fade-snap", "chat%2Fmessage%2Fmsg-codex%2Factions", "chat/react", "the message's actions show at once on hover").max(1),
            AllowRow::new("pop-out", "chat%2Ffeed", "nav/channel", "going to another conversation is a cut").max(2),
            AllowRow::new("jump", "main%2Fhead%2Ftitle", "nav/channel", "the header takes the new conversation's name at once").max(4),
            AllowRow::new("text-swap", "main%2Ftitle", "nav/channel", "the header names the new conversation at once").max(2),
        ];

        fn app() -> Run<Shell> {
            let mut state = Shell::default();
            state.teams = sample::teams(&["Nuko Nova"]);
            show_sample_channels(&mut state);
            let mut r = Run::new(Runtime::new(state, view, (1320.0, 840.0), Env::new(true, 1.0)), 120.0);
            r.rt.poll = Some(super::poll);
            r.rt.click("channel/ch-reef");
            r.rt.update(|s, _| s.chat.apply_messages("ch-reef", Ok(sample::messages("ch-reef"))));
            r.idle(1.0);
            r.step();
            r
        }

        /// Return sends: your message is in the feed at once, then the room's copy takes its
        /// place.
        fn send_one() -> Recording {
            let mut r = app();
            r.rt.update(|s, _| s.chat.draft("ch-reef").focused = true);
            r.rt.key(KeyEvent { key: Key::Text("Shipping the fix now".into()), mods: Mods::default() });
            r.play(0.2);
            r.act("return", |rt| rt.key(KeyEvent { key: Key::Enter, mods: Mods::default() }));
            r.play(0.4);
            room_lists(&mut r.rt, "ch-reef", "msg-new");
            r.play(0.6);
            r.rec
        }

        /// Adding your reaction and taking it back, quickly.
        fn react() -> Recording {
            let mut r = app();
            let key = "chat/message/msg-codex/react/👍";
            r.act("add", move |rt| Run::tap(rt, key));
            r.play(0.12);
            r.act("take back", move |rt| Run::tap(rt, key));
            r.play(0.6);
            r.rec
        }

        /// Going to another conversation and back.
        fn switch() -> Recording {
            let mut r = app();
            r.act("general", |rt| Run::tap(rt, "channel/ch-general"));
            r.rt.update(|s, _| s.chat.apply_messages("ch-general", Ok(sample::messages("ch-general"))));
            r.play(0.6);
            r.act("reef", |rt| Run::tap(rt, "channel/ch-reef"));
            r.play(0.6);
            r.rec
        }

        motion_gate::gate_rows(
            vec![
                ("chat/send".into(), Box::new(send_one) as Job),
                ("chat/react".into(), Box::new(react) as Job),
                ("nav/channel".into(), Box::new(switch) as Job),
            ],
            ALLOW,
        );
    }
}
