//! People and presence: who in the team is here, what they're doing, and your own custom status.
//! The sidebar's People section lists who is around and whoever you have a direct message with,
//! each with their presence and what's unread there, and pressing one opens your direct message
//! with them. The Members panel lists everyone, grouped Online, Away, Agents and Offline, as the
//! mockup draws it. Both come live from `teams.members`, `members.presence`, `teams.roster` and
//! `calls.live` (with the call's channel named from the chat's `channels.list`), and this app says
//! you're here with `members.heartbeat`.

use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::time::Duration;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use rune::{
    Current, El, ScrollSpec, TextEdit, Tx, WakeKey, col, edit_access, el, icon, row, text, text_input,
};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::cat::{self, Cat, Eyes};
use crate::chat::{self, Chat, Direct};
use crate::icons;
use crate::inbox::{count, wall_ms};
use crate::look::{
    BODY, BUTTON_HOVER, CURRENT, DOING, FACES, FAINT, HOVER, LINE, LIVE, LIVE_BADGE, MUTED, NAME, OFFLINE_OPACITY,
    ON_PRIMARY, PRIMARY, PRIMARY_HOVER, RAISED, SECTION, SIDEBAR, SMALL, SPEAK, STRONG, TAG, TEXT, UNREAD, WAIT, YOU,
    color, grouped, motion, press_row, pressable, steady_label,
};
use crate::room::{Answer, Room, Watch};
use crate::shell::{self, Place, Shell, initials, nav};

/// Someone whose newest beat is older than this reads as offline: a beat a minute, with room for
/// one late one.
const ONLINE_MS: f64 = 150_000.0;
/// Input this recent keeps you active with the window behind another (`ACTIVE_INPUT_MS`).
const ACTIVE_INPUT_MS: f64 = 5.0 * 60_000.0;
/// The app beats once a minute while it's open, and at once when you come or go (`BEAT_MS`).
const BEAT: f64 = 60.0;
/// "Last seen" and who has gone offline are read again every 30 seconds (`useNow(30_000)`).
const TICK_MS: f64 = 30_000.0;
/// The longest custom status the room keeps (packages/backend/convex/members.ts, `MAX_STATUS`).
const MAX_STATUS: usize = 80;
const BEAT_WAKE: WakeKey = WakeKey::new(3);
const TICK_WAKE: WakeKey = WakeKey::new(4);

/// Takes one live query's answer into the people.
type Apply = fn(&mut People, &'static str, Answer);

pub struct People {
    team: Option<String>,
    /// You, as a member of the team shown.
    me: Option<String>,
    /// The team's members (`teams.members`), none before its first answer.
    members: Option<Vec<Member>>,
    seen: Vec<Seen>,
    roster: Vec<Rostered>,
    calls: Vec<Call>,
    /// Why the member list can't be shown: the queries the room refused, each until it answers.
    problems: Vec<(&'static str, String)>,
    /// The wall clock in milliseconds, for presence and "Last seen".
    now_ms: f64,
    /// Whether this window is the one in use.
    focused: bool,
    last_input_ms: f64,
    /// What the last beat said (active or not), and when it went on the frame clock.
    sent: Option<bool>,
    sent_at: f64,
    /// This launch of the app, so the room keeps it apart from your other computers.
    session: String,
    /// Your status, while you edit it.
    pub editing: Option<StatusEdit>,
    /// Counts the times your status was opened, so a save's answer reaches only the editor it
    /// was sent from.
    edits: u64,
    watches: Vec<Watch>,
}

pub struct StatusEdit {
    id: u64,
    edit: TextEdit,
    /// The status on its way to the room (`None` to clear it).
    pub sending: Option<Option<String>>,
    problem: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Member {
    member_id: String,
    name: String,
    kind: String,
    status: Option<String>,
    /// How the room reaches an agent (`teams.members`), which says what an idle one is doing.
    reach: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Seen {
    member_id: String,
    last_seen_at: f64,
    active: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Rostered {
    member_id: Option<String>,
    state: String,
    line: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Call {
    channel_id: String,
    participants: Vec<Joined>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Joined {
    member_id: String,
    screen: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Presence {
    Active,
    Away,
    Offline,
}

/// Where the member list puts someone.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Group {
    Online,
    Away,
    Agents,
    Offline,
}

impl Group {
    const ALL: [Group; 4] = [Group::Online, Group::Away, Group::Agents, Group::Offline];

    fn key(self) -> &'static str {
        match self {
            Group::Online => "online",
            Group::Away => "away",
            Group::Agents => "agents",
            Group::Offline => "offline",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Group::Online => "Online",
            Group::Away => "Away",
            Group::Agents => "Agents",
            Group::Offline => "Offline",
        }
    }
}

/// An agent in the team, as the sidebar's Agents section and its conversation show it.
pub struct Agent<'a> {
    pub member_id: &'a str,
    pub name: &'a str,
    /// The state of its most urgent run (`teams.roster`), or "idle".
    pub state: &'a str,
    /// What it's on: its most urgent run's title.
    pub line: Option<&'a str>,
    /// The line under its name, as the member list has it.
    pub doing: String,
}

/// One member as the lists show them.
struct Person<'a> {
    member: &'a Member,
    me: bool,
    presence: Presence,
    last_seen: Option<f64>,
    /// The call they're in, by its channel's name, and whether they share a screen there.
    call: Option<(&'a str, bool)>,
    /// For an agent, its roster entry: the state of its most urgent run and what it's on.
    agent: Option<&'a Rostered>,
}

impl Default for People {
    fn default() -> People {
        let random = RandomState::new();
        People {
            team: None,
            me: None,
            members: None,
            seen: Vec::new(),
            roster: Vec::new(),
            calls: Vec::new(),
            problems: Vec::new(),
            now_ms: 0.0,
            focused: true,
            last_input_ms: 0.0,
            sent: None,
            sent_at: 0.0,
            session: format!("{:016x}{:016x}", random.hash_one(1u8), random.hash_one(2u8)),
            editing: None,
            edits: 0,
            watches: Vec::new(),
        }
    }
}

impl People {
    /// Shows `team`'s people, live, in place of whoever was shown.
    pub fn show_team(&mut self, room: Option<&Room>, team: Option<String>, me: Option<String>) {
        self.members = None;
        self.seen.clear();
        self.roster.clear();
        self.calls.clear();
        self.problems.clear();
        self.editing = None;
        self.watches.clear();
        self.sent = None;
        self.team = team.clone();
        self.me = me;
        let (Some(room), Some(team)) = (room, team) else { return };
        self.now_ms = wall_ms();
        let mut args = Map::new();
        args.insert("teamId".into(), Value::String(team.clone()));
        // The call's channel is named from the chat's own `channels.list` (Chat::channel_name).
        let queries: [(&'static str, Apply); 4] = [
            ("teams.members", |p, f, a| p.members = p.take(f, a).or(p.members.take())),
            ("members.presence", |p, f, a| p.seen = p.take(f, a).unwrap_or_default()),
            ("teams.roster", |p, f, a| p.roster = p.take(f, a).unwrap_or_default()),
            ("calls.live", |p, f, a| p.calls = p.take(f, a).unwrap_or_default()),
        ];
        for (function, apply) in queries {
            let team = team.clone();
            self.watches.push(room.watch(function, args.clone(), move |s, _, answer| {
                // An answer already on its way when the team changed is the old team's.
                if s.team_id() == Some(team.as_str()) {
                    apply(&mut s.people, function, answer);
                }
            }));
        }
    }

    /// Takes `function`'s answer as `T`, keeping the room's reason when it refused until the
    /// same query answers again.
    fn take<T: DeserializeOwned>(&mut self, function: &'static str, answer: Answer) -> Option<T> {
        self.problems.retain(|(f, _)| *f != function);
        match answer.and_then(|value| serde_json::from_value(value).map_err(|e| e.to_string())) {
            Ok(value) => Some(value),
            Err(problem) => {
                self.problems.push((function, problem));
                None
            }
        }
    }

    /// Why the member list can't be shown, while a query is refused.
    fn problem(&self) -> Option<&str> {
        self.problems.first().map(|(_, problem)| problem.as_str())
    }

    /// Opens your status with `text` written in it.
    fn new_edit(&mut self, text: &str) -> StatusEdit {
        self.edits += 1;
        StatusEdit { id: self.edits, edit: TextEdit::new(text), sending: None, problem: None }
    }

    /// Fills in the team's people from the room's answers, for headless renders and tests.
    pub fn apply(&mut self, members: Value, seen: Value, roster: Value, calls: Value) {
        self.members = self.take("teams.members", Ok(members));
        self.seen = self.take("members.presence", Ok(seen)).unwrap_or_default();
        self.roster = self.take("teams.roster", Ok(roster)).unwrap_or_default();
        self.calls = self.take("calls.live", Ok(calls)).unwrap_or_default();
    }

    /// Whether the window is in front, taking your keys.
    pub fn focused(&self) -> bool {
        self.focused
    }

    /// The window came to the front or went behind another.
    pub fn window_focus(&mut self, focused: bool) {
        self.focused = focused;
    }

    /// A key or a press anywhere in the window.
    pub fn input(&mut self) {
        self.last_input_ms = wall_ms();
    }

    fn presence(&self, member: &str) -> (Presence, Option<f64>) {
        let Some(seen) = self.seen.iter().find(|seen| seen.member_id == member) else {
            return (Presence::Offline, None);
        };
        let presence = if self.now_ms - seen.last_seen_at > ONLINE_MS {
            Presence::Offline
        } else if seen.active {
            Presence::Active
        } else {
            Presence::Away
        };
        (presence, Some(seen.last_seen_at))
    }

    /// Everyone in the team, most present first. `chat` names the channel a call is in.
    fn everyone<'a>(&'a self, chat: &'a Chat) -> Vec<Person<'a>> {
        let mut people: Vec<Person<'_>> = self
            .members
            .iter()
            .flatten()
            .map(|member| {
                let me = self.me.as_deref() == Some(member.member_id.as_str());
                let (presence, last_seen) = self.presence(&member.member_id);
                let call = self.calls.iter().find_map(|call| {
                    let joined = call.participants.iter().find(|p| p.member_id == member.member_id)?;
                    Some((chat.channel_name(&call.channel_id).unwrap_or("a call"), joined.screen))
                });
                Person {
                    member,
                    me,
                    // You're here: this window is open, whatever the room's last beat says.
                    presence: if me { Presence::Active } else { presence },
                    last_seen,
                    call,
                    agent: (member.kind == "agent")
                        .then(|| self.roster.iter().find(|r| r.member_id.as_deref() == Some(&member.member_id)))
                        .flatten(),
                }
            })
            .collect();
        people.sort_by(|a, b| {
            a.rank()
                .cmp(&b.rank())
                .then_with(|| a.member.name.to_lowercase().cmp(&b.member.name.to_lowercase()))
        });
        people
    }

    /// The team's people other than you, each with their id, name and the hint the sidebar gives
    /// them (what they're doing, Away, or when they were last here), for the quick switcher.
    pub(crate) fn others(&self, chat: &Chat) -> Vec<(String, String, Option<String>)> {
        self.everyone(chat)
            .into_iter()
            .filter(|p| !p.me && p.member.kind != "agent")
            .map(|p| (p.member.member_id.clone(), p.member.name.clone(), p.hint()))
            .collect()
    }

    /// Whether the member list has answered with anyone yet.
    pub(crate) fn known(&self, chat: &Chat) -> bool {
        !self.everyone(chat).is_empty()
    }

    /// The team's agents, by name. `chat` names the channel a call is in.
    pub fn agents<'a>(&'a self, chat: &'a Chat) -> Vec<Agent<'a>> {
        self.everyone(chat)
            .into_iter()
            .filter(|p| p.member.kind == "agent")
            .map(|p| Agent {
                member_id: &p.member.member_id,
                name: &p.member.name,
                state: p.agent.map_or("idle", |agent| agent.state.as_str()),
                line: p.agent.and_then(|agent| agent.line.as_deref()),
                doing: p.doing(self.now_ms),
            })
            .collect()
    }

    fn my_status(&self) -> Option<&str> {
        let me = self.me.as_deref()?;
        self.members.iter().flatten().find(|m| m.member_id == me)?.status.as_deref()
    }

    /// Takes the room's answer to `members.setStatus` from the editor `id`: done, or why not.
    /// It's dropped once that editor is closed, a new one open in its place included.
    pub fn status_saved(&mut self, id: u64, answer: Answer) {
        if self.editing.as_ref().is_none_or(|editing| editing.id != id) {
            return;
        }
        match answer {
            Ok(_) => self.editing = None,
            Err(problem) => {
                if let Some(editing) = &mut self.editing {
                    editing.sending = None;
                    editing.problem = Some(problem);
                }
            }
        }
    }
}

impl Person<'_> {
    fn group(&self) -> Group {
        if self.member.kind == "agent" {
            Group::Agents
        } else if self.me || self.call.is_some() || self.presence == Presence::Active {
            // Someone talking in a call is here, whatever their last app beat says.
            Group::Online
        } else if self.presence == Presence::Away {
            Group::Away
        } else {
            Group::Offline
        }
    }

    /// You lead, then whoever is in a call, then active, then away (People.tsx, `byPresence`).
    fn rank(&self) -> u8 {
        if self.me {
            0
        } else if self.call.is_some() {
            1
        } else {
            match self.presence {
                Presence::Active => 2,
                Presence::Away => 3,
                Presence::Offline => 4,
            }
        }
    }

    /// The line under someone's name: the call they're in and their custom status, else for an
    /// agent what it's on, else Away or when they were last here. Nothing for someone active,
    /// whose dot says it (People.tsx, `doingOf`).
    fn doing(&self, now_ms: f64) -> String {
        let mut parts = Vec::new();
        if let Some((room, screen)) = self.call {
            parts.push(if screen { format!("In {room}, sharing a screen") } else { format!("In {room}") });
        }
        if let Some(status) = &self.member.status {
            parts.push(status.clone());
        }
        if !parts.is_empty() {
            return parts.join(" · ");
        }
        if self.member.kind == "agent" {
            let line = self.agent.and_then(|agent| agent.line.as_deref());
            return match (self.agent.map_or("idle", |agent| agent.state.as_str()), line) {
                ("waiting", Some(line)) => format!("Waiting for you: {line}"),
                ("waiting", None) => "Waiting for you".into(),
                ("working", Some(line)) => line.into(),
                ("working", None) => "Working".into(),
                ("unknown", Some(line)) => format!("Status unknown: {line}"),
                ("unknown", None) => "Status unknown".into(),
                // An idle agent says how the room reaches it (lib/chat.ts, `CHECKS_IN`).
                _ => match self.member.reach.as_deref() {
                    Some("checks_in") => "Checks in on its own schedule".into(),
                    Some("mcp_events") => "Wakes via MCP Events".into(),
                    _ => "Idle".into(),
                },
            };
        }
        if self.me {
            return "Set a status".into();
        }
        match (self.presence, self.last_seen) {
            (Presence::Away, _) => "Away".into(),
            (Presence::Offline, Some(at)) => last_seen(at, now_ms),
            _ => String::new(),
        }
    }

    /// What the sidebar says beside the name: shorter than the member list's line.
    fn hint(&self) -> Option<String> {
        if let Some((room, _)) = self.call {
            return Some(format!("In {room}"));
        }
        if let Some(status) = &self.member.status {
            return Some(status.clone());
        }
        (self.presence == Presence::Away).then(|| "Away".into())
    }

    fn eyes(&self) -> Eyes {
        Eyes::of(self.agent.map_or("idle", |agent| agent.state.as_str()))
    }
}

/// When someone offline was last here: minutes or hours ago today, then yesterday, a weekday
/// this past week, else the date.
fn last_seen(at_ms: f64, now_ms: f64) -> String {
    let minutes = ((now_ms - at_ms) / 60_000.0).round().max(1.0) as i64;
    if minutes < 60 {
        return format!("Last seen {minutes} min ago");
    }
    let zone = TimeZone::system();
    let local = |ms: f64| Timestamp::from_millisecond(ms as i64).ok().map(|t| t.to_zoned_datetime(zone.clone()));
    let (Some(at), Some(now)) = (local(at_ms), local(now_ms)) else {
        return String::new();
    };
    let days = now.date().since(at.date()).map_or(0, |span| span.get_days());
    match days {
        0 => format!("Last seen {} h ago", (minutes as f64 / 60.0).round() as i64),
        1 => "Last seen yesterday".into(),
        2..=6 => format!("Last seen {}", at.strftime("%A")),
        _ => format!("Last seen {}", at.strftime("%b %-d")),
    }
}

/// Runs at the start of every frame: reads the clock for presence, and beats while the app is
/// open, once a minute and at once when you come or go.
pub fn poll(s: &mut Shell, t: f64, tx: &mut Tx) -> bool {
    let people = &mut s.people;
    let now_ms = wall_ms();
    let changed = (now_ms / TICK_MS).floor() != (people.now_ms / TICK_MS).floor();
    people.now_ms = now_ms;
    if people.members.is_some() {
        tx.wake_after_key(TICK_WAKE, Duration::from_secs_f64((TICK_MS - now_ms % TICK_MS) / 1000.0));
    }
    let (Some(room), Some(team)) = (&s.room, &people.team) else { return changed };
    let active = people.focused || now_ms - people.last_input_ms < ACTIVE_INPUT_MS;
    if people.sent != Some(active) || t - people.sent_at >= BEAT {
        people.sent = Some(active);
        people.sent_at = t;
        let mut args = Map::new();
        args.insert("teamId".into(), Value::String(team.clone()));
        args.insert("active".into(), Value::Bool(active));
        args.insert("sessionId".into(), Value::String(people.session.clone()));
        // A beat the room didn't take is tried again at the next one.
        room.call("members.heartbeat", args, |_, _, _| {});
    }
    tx.wake_after_key(BEAT_WAKE, Duration::from_secs_f64((people.sent_at + BEAT - t).max(0.0)));
    changed
}

/// A member's face: an agent's cat, or a person's initials with their presence dot.
fn face(person: &Person<'_>, size: f32) -> El {
    let member = person.member;
    if member.kind == "agent" {
        return cat::face(Cat::of(&member.member_id, &member.name), person.eyes(), size);
    }
    let mut face = el().size(size, size).child(initials_face(&member.member_id, &member.name, size));
    // `.pres`, and the smaller `.pav.sm .pres` beside the sidebar's names. Its ring is the panel's
    // color, so it reads as cut out of the face.
    let (dot, out) = if size < 32.0 { (11.0, 3.0) } else { (12.0, 2.0) };
    let ring = 3.0;
    let inner = dot - 2.0 * ring;
    let mark = match person.presence {
        Presence::Active => el().size(inner, inner).radius(inner / 2.0).fill(color(SPEAK)),
        // `.pres.away`: a hollow dot, its inside the panel's color with a 2-point muted ring.
        Presence::Away => el().size(inner, inner).radius(inner / 2.0).border(2.0, color(MUTED)),
        Presence::Offline => return face.a11y_hidden(),
    };
    face = face.child(
        el().absolute(size - dot + out, size - dot + out)
            .size(dot, dot)
            .radius(dot / 2.0)
            .center()
            .fill(color(SIDEBAR))
            .child(mark),
    );
    face.a11y_hidden()
}

/// `.ini`: a face drawn as initials, shaded by who it is, so it matches the one on their messages.
fn initials_face(id: &str, name: &str, size: f32) -> El {
    let shade = FACES[id.bytes().map(usize::from).sum::<usize>() % FACES.len()];
    el().size(size, size)
        .radius(size / 2.0)
        .center()
        .fill(color(shade))
        .child(text(initials(name)).font(TAG).color(color(TEXT)))
}

/// The sidebar's People section: who else is around and whoever you have a direct message with,
/// then your direct messages with more than one other member, then All members. Agents have their
/// own section (agents::sidebar_rows). Each person's
/// row has their presence and, when your direct message with them has something new, their name
/// in bold and how many messages there mention you. Pressing it opens that direct message.
pub fn sidebar_rows(people: &People, chat: &Chat, place: Place) -> Vec<El> {
    let everyone = people.everyone(chat);
    let online = everyone.iter().filter(|p| p.group() == Group::Online).count();
    let directs: Vec<Direct<'_>> = chat.directs().collect();
    let direct_with = |id: &str| directs.iter().find(|d| d.with == id);
    let mut rows: Vec<El> = everyone
        .iter()
        .filter(|p| !p.me && p.member.kind != "agent")
        .filter_map(|person| {
            let id = person.member.member_id.as_str();
            let direct = direct_with(id);
            let around = matches!(person.group(), Group::Online | Group::Away);
            (around || direct.is_some()).then(|| person_row(chat, place, id, &person.member.name, Some(person), direct))
        })
        .collect();
    // A direct message with someone the member list doesn't have (yet) still gets their row.
    rows.extend(
        directs
            .iter()
            .filter(|d| !everyone.iter().any(|p| p.member.member_id == d.with))
            .map(|d| person_row(chat, place, d.with, d.name, None, Some(d))),
    );
    rows.extend(chat::group_rows(chat, place));
    // Before the member list answers, no count: "0 online" would read as everyone being away.
    let said = if everyone.is_empty() { String::new() } else { format!("{} online", grouped(online)) };
    // `.row`: All members opens the member list, as Discord's does.
    rows.push(press_row(
        row()
            .key("people/all")
            .role("button")
            .label(if said.is_empty() { "All members".to_owned() } else { format!("All members, {said}") })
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
            .on_press_tx(|s: &mut Shell, tx: &mut Tx| {
                // The members take the panel from a thread, as the header's Members button does.
                s.chat.close_thread();
                s.members_open = true;
                // The main view narrows at once; only the panel slides in.
                tx.instant();
            })
            .child(icon(&icons::USERS, 18.0).color(color(MUTED)).group_color(color(TEXT)))
            .child(
                text("All members")
                    .font(BODY)
                    .color(color(MUTED))
                    .group_color(color(TEXT))
                    .grow(1.0)
                    .a11y_hidden(),
            )
            .children((!said.is_empty()).then(|| text(said).key("people/all/hint").font(SMALL).color(color(FAINT)).a11y_hidden())),
    ));
    rows
}

/// `.person-row`: a person's face, name and hint, and what's new in your direct message with them.
fn person_row(
    chat: &Chat,
    place: Place,
    id: &str,
    name: &str,
    person: Option<&Person<'_>>,
    direct: Option<&Direct<'_>>,
) -> El {
    let hint = person.and_then(Person::hint);
    let unread = direct.is_some_and(|d| d.unread);
    let on = place == Place::Conversation
        && (direct.is_some_and(|d| chat.is_open(d.channel_id)) || chat.pending().is_some_and(|(member, _)| member == id));
    let label = [Some(name.to_owned()), hint.clone(), direct.and_then(|d| d.news.clone())]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(", ");
    let face = match person {
        Some(person) => face(person, 24.0),
        None => initials_face(id, name, 24.0).a11y_hidden(),
    };
    let member = id.to_owned();
    let mut row = row()
        .key(format!("people/{id}"))
        .role("button")
        .label(label)
        .focusable(true)
        .w_full()
        .min_h(32.0)
        .px(8.0)
        .py(5.0)
        .gap(10.0)
        .center_y()
        .radius(8.0)
        .hover_fill(color(HOVER))
        .on_press_tx(nav(move |s: &mut Shell| chat::message(s, &member)))
        .child(face)
        .child(
            text(name)
                .font(if unread { UNREAD } else { BODY })
                .color(color(TEXT))
                .truncate()
                // A long name gives way to its hint and count instead of pushing them out.
                .min_w(0.0)
                .shrink()
                .a11y_hidden(),
        );
    if let Some(hint) = hint {
        row = row.child(
            text(hint)
                .key(format!("people/{id}/hint"))
                .font(SMALL)
                .color(color(FAINT))
                .truncate()
                .min_w(0.0)
                .a11y_hidden(),
        );
    }
    if let Some(direct) = direct.filter(|d| d.mentions > 0) {
        row = row.child(el().grow(1.0)).child(count(direct.mentions));
    }
    let row = press_row(row);
    if on { row.current(Current::Page).fill(color(CURRENT)) } else { row }
}

/// `.pbody.mlist`: everyone, grouped Online, Away, Agents and Offline, each group with its count.
/// `saved` is true for a moment after your status saved, which your row shows with a check.
pub fn member_list(people: &People, chat: &Chat, saved: bool) -> El {
    let mut list = col()
        .key("members")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(12.0)
        .pt(4.0)
        .pb(20.0)
        .scroll(ScrollSpec { stick_bottom: false });
    if let Some(problem) = people.problem() {
        return list.child(text(problem).key("members/problem").font(SMALL).color(color(FAINT)).wrap().px(8.0));
    }
    let everyone = people.everyone(chat);
    let mut first = true;
    for group in Group::ALL {
        let members: Vec<&Person<'_>> = everyone.iter().filter(|p| p.group() == group).collect();
        if members.is_empty() {
            continue;
        }
        // `.mgroup`, whose first sits closer to the header.
        list = list.child(
            text(format!("{}, {}", group.label(), grouped(members.len())))
                .key(format!("members/{}", group.key()))
                .font(SECTION)
                .color(color(FAINT))
                .pt(if first { 4.0 } else { 16.0 })
                .pb(6.0)
                .px(10.0),
        );
        first = false;
        for person in members {
            list = list.child(member_row(people, person, saved));
            if person.me
                && let Some(editing) = &people.editing
            {
                list = list.child(status_editor(editing, people.my_status()));
            }
        }
    }
    list
}

/// `.person`: face, name and what they're doing, and LIVE while they share a screen. Your own row
/// opens your status.
fn member_row(people: &People, person: &Person<'_>, saved: bool) -> El {
    let id = &person.member.member_id;
    let doing = person.doing(people.now_ms);
    let mut name = row()
        .w_full()
        .gap(4.0)
        .items_end()
        // A long name truncates and keeps "you" in view.
        .child(text(person.member.name.as_str()).font(NAME).color(color(TEXT)).truncate().min_w(0.0).shrink());
    if person.me {
        name = name.child(text("you").font(YOU).color(color(FAINT)));
        if saved {
            // Your status saved: a check that stays a moment, so the save is seen to land.
            name = name.child(
                icon(&icons::CHECK, 14.0)
                    .key(format!("members/person/{id}/saved"))
                    .label("Status saved")
                    .color(color(SPEAK))
                    .transition(motion::chip())
                    .transition_motion(motion::REVEAL_IN, motion::REVEAL_OUT),
            );
        }
    }
    let tint = if person.agent.is_some_and(|agent| agent.state == "waiting") && person.member.status.is_none() && person.call.is_none() {
        WAIT
    } else if person.me && person.member.status.is_none() && person.call.is_none() {
        FAINT
    } else {
        MUTED
    };
    let mut words = col().grow(1.0).min_w(0.0).child(name);
    if !doing.is_empty() {
        words = words.child(
            text(doing.as_str())
                .key(format!("members/person/{id}/doing"))
                .font(DOING)
                .color(color(tint))
                .truncate(),
        );
    }
    let mut label = person.member.name.clone();
    if person.me {
        label.push_str(" (you)");
    }
    if !doing.is_empty() {
        label = format!("{label}, {doing}");
    }
    let mut row = row()
        .key(format!("members/person/{id}"))
        .label(label)
        .w_full()
        .px(8.0)
        .py(6.0)
        .gap(12.0)
        .center_y()
        .radius(10.0)
        .hover_fill(color(HOVER))
        .child(face(person, 32.0))
        .child(words);
    if person.call.is_some_and(|(_, screen)| screen) {
        row = row.child(
            el().key(format!("members/person/{id}/live"))
                .radius(4.0)
                .px(5.0)
                .py(1.0)
                .fill(color(LIVE))
                .child(text("LIVE").font(LIVE_BADGE).color(color(0xffffff))),
        );
    }
    if person.group() == Group::Offline {
        row = row.opacity(OFFLINE_OPACITY);
    }
    if person.me {
        row = row
            .role("button")
            .focusable(true)
            .expanded(people.editing.is_some())
            .on_press_tx(|s: &mut Shell, tx: &mut Tx| open_status(s, tx));
        row = press_row(row);
        if people.editing.is_some() {
            row = row.fill(color(CURRENT));
        }
    }
    row
}

fn open_status(s: &mut Shell, tx: &mut Tx) {
    let people = &mut s.people;
    if people.editing.is_some() {
        people.editing = None;
        return;
    }
    let current = people.my_status().unwrap_or("").to_owned();
    people.editing = Some(people.new_edit(&current));
    tx.focus_when_shown("members/status/field", false);
}

/// Saves what you wrote as your status, or clears it.
fn save_status(s: &mut Shell, clear: bool) {
    let people = &mut s.people;
    let current = people.my_status().unwrap_or("").to_owned();
    let (Some(team), Some(editing)) = (people.team.clone(), &mut people.editing) else { return };
    if editing.sending.is_some() {
        return;
    }
    let written = editing.edit.text.trim();
    if !clear && written == current {
        return;
    }
    let status = (!clear && !written.is_empty()).then(|| written.to_owned());
    editing.sending = Some(status.clone());
    editing.problem = None;
    let id = editing.id;
    let mut args = Map::new();
    args.insert("teamId".into(), Value::String(team));
    args.insert("text".into(), status.map_or(Value::Null, Value::String));
    if let Some(room) = &s.room {
        room.call("members.setStatus", args, move |s, tx, answer| status_answer(s, tx, id, answer));
    }
}

/// The room's answer to the save from editor `id`. Saved, your row shows a check for a moment.
fn status_answer(s: &mut Shell, tx: &mut Tx, id: u64, answer: Answer) {
    let mine = s.people.editing.as_ref().is_some_and(|editing| editing.id == id);
    let saved = answer.is_ok();
    s.people.status_saved(id, answer);
    if mine && saved {
        shell::confirm(s, tx, SAVED);
    }
    // The answer comes from the room, not a press: the editor still closes, or its problem
    // still shows, the way it would have on a press.
    tx.animated();
}

/// What `shell::confirm` holds after your status saved.
pub(crate) const SAVED: &str = "members/status/saved";

/// Your status, as you edit it under your row: a line your team sees beside your name.
fn status_editor(editing: &StatusEdit, current: Option<&str>) -> El {
    let sending = editing.sending.is_some();
    let unchanged = editing.edit.text.trim() == current.unwrap_or("");
    let field = text_input(&editing.edit, BODY)
        .key("members/status/field")
        .label("Your status")
        .w_full()
        .single_line()
        .max_len(MAX_STATUS)
        .color(color(TEXT))
        .placeholder("What are you working on?", color(FAINT))
        .caret(color(TEXT), color(CURRENT))
        .on_edit(edit_access(|s: &mut Shell| {
            let people = &mut s.people;
            if people.editing.is_none() {
                people.editing = Some(people.new_edit(""));
            }
            &mut people.editing.as_mut().expect("your status is open").edit
        }))
        .on_submit(|s: &mut Shell, _| save_status(s, false));
    let mut buttons = row().w_full().gap(8.0).justify_end();
    if current.is_some() {
        buttons = buttons.child(
            button("members/status/clear", "Clear", false)
                .disabled(sending)
                .on_press(|s: &mut Shell| save_status(s, true)),
        );
    }
    buttons = buttons
        .child(button("members/status/cancel", "Cancel", false).on_press(|s: &mut Shell| s.people.editing = None))
        .child({
            // Save and Saving share one width, so the row of buttons holds still while it sends.
            let said = steady_label(&["Save", "Saving"], usize::from(sending), STRONG, color(ON_PRIMARY));
            let save = button_with("members/status/save", if sending { "Saving" } else { "Save" }, true, said)
                .disabled(sending || unchanged);
            if sending || unchanged {
                save.opacity(0.5)
            } else {
                save.on_press(|s: &mut Shell| save_status(s, false))
            }
        });
    let mut editor = col()
        .key("members/status")
        .w_full()
        .px(8.0)
        .pt(4.0)
        .pb(8.0)
        .gap(8.0)
        // It opens under your row in place.
        .transition(motion::reveal())
        .transition_motion(motion::REVEAL_IN, motion::REVEAL_OUT)
        .on_escape(|s: &mut Shell, _| s.people.editing = None)
        .child(
            el().w_full()
                .px(12.0)
                .py(6.0)
                .radius(8.0)
                .fill(color(RAISED))
                .border(1.0, color(LINE))
                .child(field),
        );
    if let Some(problem) = &editing.problem {
        editor = editor.child(
            text(problem.as_str())
                .key("members/status/problem")
                .font(SMALL)
                .color(color(FAINT))
                .wrap()
                .transition(motion::reveal())
                .transition_motion(motion::REVEAL_IN, motion::REVEAL_OUT),
        );
    }
    editor.child(buttons)
}

/// `.btn.sec2`, or `.btn.pri` for the one that does what you came for.
pub(crate) fn button(key: &str, label: &str, primary: bool) -> El {
    let ink = if primary { ON_PRIMARY } else { TEXT };
    button_with(key, label, primary, text(label).font(STRONG).color(color(ink)))
}

/// A button whose face is given: a label that changes, for one.
pub(crate) fn button_with(key: &str, label: &str, primary: bool, face: El) -> El {
    let (fill, hover) = if primary { (PRIMARY, PRIMARY_HOVER) } else { (HOVER, BUTTON_HOVER) };
    let button = row()
        .key(key.to_owned())
        .role("button")
        .label(label)
        .focusable(true)
        .h(32.0)
        .px(16.0)
        .center_y()
        .radius(99.0)
        .fill(color(fill))
        .hover_fill(color(hover))
        .child(face.a11y_hidden());
    // A disabled button never takes the press, so it never shrinks either.
    pressable(button, false)
}

/// Fills the people with sample data, for headless renders and tests.
pub fn show_sample(s: &mut Shell) {
    use crate::sample;
    let now_ms = wall_ms();
    show_sample_with(s, sample::members(), sample::presence(now_ms), sample::roster(), sample::calls());
}

/// Fills the people with the given answers, for the stress scenes.
pub fn show_sample_with(s: &mut Shell, members: Value, seen: Value, roster: Value, calls: Value) {
    s.people.team = s.team_id().map(str::to_owned);
    s.people.me = s.teams.get(s.team).and_then(|team| team.me.clone());
    s.people.now_ms = wall_ms();
    s.people.apply(members, seen, roster, calls);
    // The People section shows your direct messages on their people's rows, and the call's
    // channel is named from the conversations.
    chat::show_sample_channels(s);
}

/// Opens your status with `text` written in it, for headless renders.
pub fn edit_sample_status(s: &mut Shell, text: &str) {
    s.people.editing = Some(s.people.new_edit(text));
}

#[cfg(test)]
mod tests {
    use rune::{Env, Key, KeyEvent, Mods, Runtime};
    use serde_json::{Value, json};

    use super::show_sample;
    use crate::sample;
    use crate::shell::{Place, Shell, view};

    fn people() -> Runtime<Shell> {
        let mut state = Shell::default();
        state.teams = sample::teams(&["Nuko Nova"]);
        state.members_open = true;
        show_sample(&mut state);
        let mut rt = Runtime::new(state, view, (1920.0, 1080.0), Env::new(true, 1.0));
        settle(&mut rt);
        rt
    }

    fn settle(rt: &mut Runtime<Shell>) {
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
    }

    fn shown(rt: &Runtime<Shell>, key: &str) -> bool {
        rt.presented(key).is_some()
    }

    fn label(rt: &Runtime<Shell>, key: &str) -> String {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .and_then(|e| e.label)
            .unwrap_or_else(|| panic!("{key} has no label"))
    }

    fn shown_text(rt: &Runtime<Shell>, key: &str) -> String {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .and_then(|e| e.text)
            .unwrap_or_else(|| panic!("{key} shows no text"))
    }

    fn top(rt: &Runtime<Shell>, key: &str) -> f32 {
        rt.presented(key).unwrap_or_else(|| panic!("{key} is not shown")).0[1]
    }

    /// The member list's people, top to bottom, by id.
    fn listed(rt: &Runtime<Shell>, group: &str, next: Option<&str>) -> Vec<String> {
        let from = top(rt, &format!("members/{group}"));
        let to = next.map_or(f32::INFINITY, |next| top(rt, &format!("members/{next}")));
        let mut rows: Vec<(f32, String)> = rt
            .elements()
            .into_iter()
            .filter_map(|e| {
                let key = e.key?;
                let id = key.strip_prefix("members/person/")?;
                (!id.contains('/') && e.rect[1] > from && e.rect[1] < to).then(|| (e.rect[1], id.to_owned()))
            })
            .collect();
        rows.sort_by(|a, b| a.0.total_cmp(&b.0));
        rows.into_iter().map(|(_, id)| id).collect()
    }

    fn type_text(rt: &mut Runtime<Shell>, text: &str) {
        rt.key(KeyEvent { key: Key::Text(text.into()), mods: Mods::default() });
        rt.frame(0.0);
    }

    fn press(rt: &mut Runtime<Shell>, key: Key) {
        rt.key(KeyEvent { key, mods: Mods::default() });
        settle(rt);
    }

    #[test]
    fn member_list_groups_everyone_with_counts_and_says_what_each_is_doing() {
        let rt = people();
        assert_eq!(shown_text(&rt, "members/online"), "Online, 2");
        assert_eq!(shown_text(&rt, "members/away"), "Away, 1");
        assert_eq!(shown_text(&rt, "members/agents"), "Agents, 4");
        assert_eq!(shown_text(&rt, "members/offline"), "Offline, 2");
        // You lead your group, then whoever is in a call.
        assert_eq!(listed(&rt, "online", Some("away")), [sample::JULIO, "mmaria0001"]);
        assert_eq!(listed(&rt, "away", Some("agents")), ["msam00001"]);
        assert_eq!(listed(&rt, "offline", None), ["mleo00001", "mpriya0001"]);
        assert_eq!(shown_text(&rt, "members/person/mmaria0001/doing"), "In Build, sharing a screen");
        assert!(shown(&rt, "members/person/mmaria0001/live"));
        assert!(!shown(&rt, &format!("members/person/{}/live", sample::JULIO)));
        assert_eq!(shown_text(&rt, "members/person/msam00001/doing"), "Away");
        assert_eq!(shown_text(&rt, "members/person/mpriya0001/doing"), "Last seen yesterday");
        assert_eq!(
            shown_text(&rt, "members/person/mcodex0001/doing"),
            "Waiting for you: approve a deploy"
        );
        assert_eq!(shown_text(&rt, "members/person/mclaude001/doing"), "Writing level tests");
        assert_eq!(shown_text(&rt, "members/person/mnote00001/doing"), "In Build");
    }

    #[test]
    fn sidebar_lists_who_is_around_and_all_members_opens_the_list() {
        let mut rt = people();
        assert_eq!(shown_text(&rt, "people/mmaria0001/hint"), "In Build");
        assert_eq!(shown_text(&rt, "people/msam00001/hint"), "Away");
        // You, agents and anyone offline aren't in the section.
        for id in [sample::JULIO, "mcodex0001", "mpriya0001", "mleo00001"] {
            assert!(!shown(&rt, &format!("people/{id}")), "{id}");
        }
        assert_eq!(shown_text(&rt, "people/all/hint"), "2 online");
        rt.click("panel/close");
        settle(&mut rt);
        assert!(!shown(&rt, "members"));
        rt.click("people/all");
        settle(&mut rt);
        assert!(shown(&rt, "members"));
    }

    #[test]
    fn presence_moves_people_between_groups_as_it_changes() {
        let mut rt = people();
        let now = rt.state.people.now_ms;
        // Sam comes back to the app, and Maria's app goes quiet for longer than a missed beat.
        let seen = json!([
            { "memberId": "msam00001", "lastSeenAt": now, "active": true },
            { "memberId": "mmaria0001", "lastSeenAt": now - 200_000.0, "active": true },
        ]);
        rt.update(move |s, _| s.people.seen = s.people.take("members.presence", Ok(seen)).unwrap());
        settle(&mut rt);
        assert!(!shown(&rt, "members/away"));
        // Maria is still in the call, so still here.
        assert_eq!(listed(&rt, "online", Some("agents")), [sample::JULIO, "mmaria0001", "msam00001"]);
        assert_eq!(shown_text(&rt, "people/all/hint"), "3 online");

        rt.update(|s, _| s.people.calls.clear());
        settle(&mut rt);
        assert_eq!(listed(&rt, "online", Some("agents")), [sample::JULIO, "msam00001"]);
        assert_eq!(listed(&rt, "offline", None), ["mleo00001", "mmaria0001", "mpriya0001"]);
        assert_eq!(shown_text(&rt, "members/person/mmaria0001/doing"), "Last seen 3 min ago");
        // Gone from who's around, Maria keeps her row for your direct message, with no dot or hint.
        assert_eq!(label(&rt, "people/mmaria0001"), "Maria, 2 mentions");
        assert!(!shown(&rt, "people/mmaria0001/hint"));
    }

    #[test]
    fn a_person_row_shows_their_presence_and_what_is_new_in_your_direct_message() {
        let rt = people();
        assert_eq!(label(&rt, "people/mmaria0001"), "Maria, In Build, 2 mentions");
        assert_eq!(label(&rt, "people/msam00001"), "Sam, Away");
        // One row each: their direct messages are on their rows, not beside them.
        assert!(!shown(&rt, "direct/ch-maria"));
        assert!(!shown(&rt, "direct/ch-sam"));
        // Offline with a direct message you closed, Priya stays out.
        assert!(!shown(&rt, "people/mpriya0001"));
        assert!(top(&rt, "people/mmaria0001") < top(&rt, "people/msam00001"));
        assert!(top(&rt, "people/msam00001") < top(&rt, "people/all"));
    }

    #[test]
    fn pressing_a_person_opens_your_direct_message_with_them() {
        let mut rt = people();
        rt.click("people/mmaria0001");
        rt.update(|s, _| s.chat.apply_messages("ch-maria", Ok(sample::messages("ch-maria"))));
        settle(&mut rt);
        assert!(rt.state.place == Place::Conversation);
        assert_eq!(shown_text(&rt, "main/title"), "Maria");
        assert!(shown(&rt, "chat/message/dm-3"));
        // Reading it clears what was new; her presence stays.
        assert_eq!(label(&rt, "people/mmaria0001"), "Maria, In Build");
        assert!(rt.state.chat.is_open("ch-maria"));

        rt.click("people/msam00001");
        settle(&mut rt);
        assert!(rt.state.chat.is_open("ch-sam"));
        assert_eq!(shown_text(&rt, "main/title"), "Sam");
    }

    #[test]
    fn all_members_takes_the_panel_from_an_open_thread() {
        let mut rt = people();
        rt.update(|s, _| {
            crate::chat::show_sample(s, "ch-reef");
            crate::chat::show_sample_thread(s);
        });
        settle(&mut rt);
        assert_eq!(label(&rt, "panel"), "Thread");
        rt.click("people/all");
        settle(&mut rt);
        assert!(shown(&rt, "members"));
    }

    #[test]
    fn you_set_your_status_from_your_row_and_it_shows_once_saved() {
        let mut rt = people();
        let me = format!("members/person/{}", sample::JULIO);
        rt.click(&me);
        settle(&mut rt);
        assert!(shown(&rt, "members/status/field"));
        // Nothing written yet: Save has nothing to save, and there's no status to clear.
        assert!(!shown(&rt, "members/status/clear"));
        press(&mut rt, Key::Enter);
        assert!(rt.state.people.editing.as_ref().is_some_and(|e| e.sending.is_none()));

        type_text(&mut rt, "  Reviewing PRs ");
        press(&mut rt, Key::Enter);
        let sending = rt.state.people.editing.as_ref().and_then(|e| e.sending.clone());
        assert_eq!(sending, Some(Some("Reviewing PRs".into())));
        // As the room answers the call, then its live member list.
        let id = rt.state.people.editing.as_ref().expect("your status is open").id;
        rt.update(move |s, _| s.people.status_saved(id, Ok(Value::Null)));
        let mut members = sample::members();
        members[0]["status"] = json!("Reviewing PRs");
        rt.update(move |s, _| s.people.members = s.people.take("teams.members", Ok(members)));
        settle(&mut rt);
        assert!(!shown(&rt, "members/status"));
        assert_eq!(shown_text(&rt, &format!("{me}/doing")), "In Build · Reviewing PRs");
    }

    #[test]
    fn a_saved_status_shows_a_check_on_your_row_for_a_moment() {
        let mut rt = people();
        rt.poll = Some(crate::shell::poll_confirm);
        let me = format!("members/person/{}", sample::JULIO);
        let check = format!("{me}/saved");
        rt.click(&me);
        settle(&mut rt);
        type_text(&mut rt, "Reviewing PRs");
        press(&mut rt, Key::Enter);
        let id = rt.state.people.editing.as_ref().expect("your status is open").id;
        rt.update(move |s, tx| super::status_answer(s, tx, id, Ok(Value::Null)));
        settle(&mut rt);
        assert!(!shown(&rt, "members/status"));
        assert!(shown(&rt, &check));
        for _ in 0..120 {
            rt.frame(1.0 / 60.0);
        }
        assert!(!shown(&rt, &check));
    }

    #[test]
    fn a_refused_query_shows_why_until_it_answers_again() {
        let mut rt = people();
        rt.update(|s, _| {
            let _: Option<Vec<super::Seen>> = s.people.take("members.presence", Err("Too many requests".into()));
        });
        settle(&mut rt);
        assert_eq!(shown_text(&rt, "members/problem"), "Too many requests");
        // Another query answering leaves it; the same one answering clears it.
        rt.update(|s, _| s.people.members = s.people.take("teams.members", Ok(sample::members())));
        assert_eq!(rt.state.people.problem(), Some("Too many requests"));
        rt.update(|s, _| s.people.seen = s.people.take("members.presence", Ok(json!([]))).unwrap_or_default());
        settle(&mut rt);
        assert!(!shown(&rt, "members/problem"));
    }

    #[test]
    fn a_save_answered_after_your_status_was_closed_leaves_the_one_opened_since() {
        let mut rt = people();
        let me = format!("members/person/{}", sample::JULIO);
        rt.click(&me);
        settle(&mut rt);
        type_text(&mut rt, "Lunch");
        press(&mut rt, Key::Enter);
        let sent = rt.state.people.editing.as_ref().expect("your status is open").id;
        // Closed and opened again before the room answers.
        rt.update(|s, _| s.people.editing = None);
        rt.click(&me);
        settle(&mut rt);
        rt.update(move |s, _| s.people.status_saved(sent, Err("You can't post here.".into())));
        settle(&mut rt);
        assert!(shown(&rt, "members/status"));
        assert!(!shown(&rt, "members/status/problem"));
        rt.update(move |s, _| s.people.status_saved(sent, Ok(Value::Null)));
        assert!(rt.state.people.editing.is_some(), "the save was the closed editor's");
    }

    #[test]
    fn clearing_your_status_sends_none_and_a_refusal_keeps_the_editor_open() {
        let mut rt = people();
        let mut members = sample::members();
        members[0]["status"] = json!("Heads down until 3");
        rt.update(move |s, _| s.people.members = s.people.take("teams.members", Ok(members)));
        rt.click(&format!("members/person/{}", sample::JULIO));
        settle(&mut rt);
        rt.click("members/status/clear");
        settle(&mut rt);
        let sending = rt.state.people.editing.as_ref().and_then(|e| e.sending.clone());
        assert_eq!(sending, Some(None));
        let id = rt.state.people.editing.as_ref().expect("your status is open").id;
        rt.update(move |s, _| s.people.status_saved(id, Err("You can't post here.".into())));
        settle(&mut rt);
        assert_eq!(shown_text(&rt, "members/status/problem"), "You can't post here.");
        // Escape leaves it as it was.
        press(&mut rt, Key::Escape);
        assert!(!shown(&rt, "members/status"));
        assert_eq!(
            shown_text(&rt, &format!("members/person/{}/doing", sample::JULIO)),
            "In Build · Heads down until 3"
        );
    }
}
