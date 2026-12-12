//! What the app tells you outside its window: a system banner for a message addressed to you while
//! the window is in the background, the count on the Dock or taskbar icon, and how much each
//! channel tells you about (`level`, channels.setNotify). See docs/notifications.md.
//!
//! Banners come from the room's `messages.addressed`, the list it keeps for them: direct messages,
//! mentions, replies to you, and every message in a channel set to all messages. They keep the
//! sounds' quiet (sounds::Prefs::hushed): none while sounds are paused, or while the system's
//! Focus or Do Not Disturb is on and the sounds follow it. None while the window has the focus,
//! where you see the message arrive. A burst becomes one banner that counts it.

mod level;

use std::time::{Duration, Instant};

use rune::{AppHandle, Tx, WindowHandle};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::room::{Answer, Watch};
use crate::shell::Shell;

pub use level::{head_button, overlays, show_sample};
#[cfg(test)]
pub(crate) use level::LEVELS;

/// Where the settings are kept in the app's preferences.
const KEY: &str = "notifications";

/// Messages that come within this of the last banner join it, which then counts them, rather
/// than stacking a banner each.
const BURST: Duration = Duration::from_secs(3);

/// The most characters of a message a banner shows.
const SHOWN: usize = 180;

/// The banners Settings keeps to show, and tests to read.
const KEPT: usize = 20;

/// The banner settings, kept on this computer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Prefs {
    /// System banners at all.
    pub banners: bool,
    /// The message's words in a banner, or only who wrote and where.
    pub show_text: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs { banners: true, show_text: true }
    }
}

/// One of `messages.addressed`: a message the room says is for you.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Alert {
    pub message_id: String,
    pub channel_id: String,
    pub channel: Place,
    #[serde(default)]
    pub author: Author,
    /// Posted by a live run as itself: the banner names the run.
    pub as_run: Option<RunName>,
    /// direct, mention, reply, everyone or all.
    pub reason: String,
    /// The message as plain text, or how many files it has.
    #[serde(default)]
    pub preview: String,
    /// The order it reached you in, which only grows.
    #[serde(default)]
    pub seq: f64,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Place {
    /// channel, private or direct.
    pub kind: String,
    /// `#name`, or the other members' names in a direct message.
    pub label: String,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Author {
    #[serde(default)]
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct RunName {
    pub label: String,
}

/// A banner as posted.
#[derive(Clone, Debug, PartialEq)]
pub struct Banner {
    /// The same id again replaces it, as a burst does.
    pub id: String,
    pub title: String,
    pub body: String,
    /// Where a click goes.
    pub team: String,
    pub channel: String,
}

/// The banner showing, while more messages may join it, and how many it counts. It shows the
/// newest, which a burst's next messages always bring.
struct Burst {
    id: String,
    at: Instant,
    count: usize,
}

/// How far a team's alerts are handled.
struct Seen {
    team: String,
    /// The newest alert handled.
    seq: f64,
    /// While the alerts since `seq` are asked for a page at a time: the room's latest list, to
    /// go through once they're in (or in their place, if they can't be had).
    catching_up: Option<Vec<Alert>>,
}

pub struct Notify {
    /// None until read from the preferences.
    prefs: Option<Prefs>,
    /// The way back to the UI thread, once the window is up.
    app: Option<AppHandle<Shell>>,
    /// The main window, whose icon carries the count.
    window: Option<WindowHandle>,
    /// `messages.addressed` for each of your teams, so a banner comes from any of them.
    watches: Vec<(String, Watch)>,
    /// How far each team's alerts are handled; a team is missing until its first answer, which
    /// is what was already waiting and shows no banner.
    seen: Vec<Seen>,
    burst: Option<Burst>,
    /// The level choice open in a channel's header.
    pub(crate) level: Option<level::Picking>,
    /// The count on the app's icon, as last set.
    pub badge: Option<u32>,
    /// Whether the system lets the app post banners; None until asked.
    pub permission: Option<rune_notify::Permission>,
    /// The banners posted, newest last.
    pub posted: Vec<Banner>,
    /// Whether to hand banners to the system: off in tests and headless renders, which read
    /// `posted`.
    pub live: bool,
}

impl Default for Notify {
    fn default() -> Self {
        Notify {
            prefs: None,
            app: None,
            window: None,
            watches: Vec::new(),
            seen: Vec::new(),
            burst: None,
            level: None,
            badge: None,
            permission: None,
            posted: Vec::new(),
            live: !cfg!(test) && !rune::is_headless(),
        }
    }
}

impl Notify {
    /// What outlives a sign-out: the window and the way back to the UI thread (set only once, when
    /// the window opens), the banner settings and the system's answer on banners, and the count last
    /// set, so the next frame clears it. The watches and banners of the account go.
    pub(crate) fn kept(&mut self) -> Notify {
        Notify {
            prefs: self.prefs.take(),
            app: self.app.take(),
            window: self.window.take(),
            badge: self.badge,
            permission: self.permission.take(),
            live: self.live,
            ..Notify::default()
        }
    }
}

/// The identity the system shows banners under. Call it before the window opens: on Windows it
/// names the process (its AppUserModelID, the installer's icon beside it); on Linux it names the
/// desktop entry the installers write (`uplink-room.desktop`), where the server finds the icon.
/// macOS reads both from the app's bundle.
pub fn register() {
    if rune::is_headless() {
        return;
    }
    let id = if cfg!(target_os = "linux") { "uplink-room" } else { crate::desktop::instance_id() };
    let mut identity = rune_notify::Identity::new(id, "Uplink Room");
    if let Some(icon) = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.join("icon.ico"))).filter(|icon| icon.is_file()) {
        identity = identity.icon(icon);
    }
    if let Err(problem) = rune_notify::register(&identity) {
        eprintln!("notify: banners can't be shown: {problem}");
    }
}

/// Starts once the window is up: a click on a banner brings the app forward at its conversation,
/// and the app learns whether the system allows its banners.
pub fn start(app: AppHandle<Shell>, window: &WindowHandle) {
    if rune::is_headless() {
        return;
    }
    let clicks = app.clone();
    rune_notify::on_click(move |click| {
        let (Some(team), Some(channel)) = (click.get("team"), click.get("channel")) else { return };
        // On Wayland the window takes the focus only with the server's token.
        match click.activation_token() {
            Some(token) => clicks.activate(token),
            None => clicks.open(),
        }
        let (team, channel) = (team.to_owned(), channel.to_owned());
        clicks.update(move |s, _| clicked(s, team, channel));
    });
    let window = window.clone();
    let back = app.clone();
    app.update(move |s, _| {
        s.notify.app = Some(back);
        s.notify.window = Some(window);
        check_permission(s);
    });
}

/// Asks again whether the system allows banners, which Settings shows. On Linux the first ask
/// waits on the session bus, so it runs off the UI thread there.
pub fn check_permission(s: &Shell) {
    let Some(app) = s.notify.app.clone() else { return };
    rune_notify::permission(move |permission| app.update(move |s, _| s.notify.permission = Some(permission)));
}

/// A banner was clicked: the window comes forward at its conversation, and the next message makes
/// a banner of its own.
pub fn clicked(s: &mut Shell, team: String, channel: String) {
    if s.notify.live {
        rune_notify::bring_to_front();
    }
    s.notify.burst = None;
    crate::desktop::go(s, team, crate::desktop::link::Place::Channel { id: channel, message: None });
}

/// The settings, read from the preferences the first time they're needed.
pub fn prefs(s: &mut Shell) -> Prefs {
    if s.notify.prefs.is_none() {
        let prefs = crate::setup::prefs(s).get::<Prefs>(KEY).unwrap_or_default();
        s.notify.prefs = Some(prefs);
    }
    s.notify.shown_prefs()
}

impl Notify {
    /// The settings, or the defaults before they're read.
    pub fn shown_prefs(&self) -> Prefs {
        self.prefs.clone().unwrap_or_default()
    }
}

/// Changes the settings with `change` and keeps them.
pub fn change(s: &mut Shell, change: impl FnOnce(&mut Prefs)) {
    let mut prefs = prefs(s);
    change(&mut prefs);
    if crate::setup::prefs(s).set(KEY, &prefs).is_err() {
        eprintln!("notify: couldn't save the banner settings");
    }
    s.notify.prefs = Some(prefs);
}

/// Runs at the start of every frame: watches each of your teams' messages for you, and keeps the
/// count on the app's icon. Nothing here shows in the window, so it never asks for the view again.
pub fn poll(s: &mut Shell, _: &mut Tx) -> bool {
    watch_teams(s);
    let count = s.chat.unread_counts().map_or(0, |counts| badge_count(&counts));
    if s.notify.badge != Some(count) {
        s.notify.badge = Some(count);
        if let Some(window) = &s.notify.window {
            window.set_taskbar(rune::Taskbar::new().badge(count, badge_said(count)));
        }
    }
    false
}

/// Starts a watch for each team you're in that has none, and ends those for teams you left.
fn watch_teams(s: &mut Shell) {
    let Some(room) = s.room.clone() else {
        s.notify.watches.clear();
        return;
    };
    let notify = &mut s.notify;
    if notify.watches.len() == s.teams.len() && notify.watches.iter().zip(&s.teams).all(|((id, _), team)| *id == team.id) {
        return;
    }
    let mut watches = std::mem::take(&mut notify.watches);
    notify.watches = s
        .teams
        .iter()
        .map(|team| {
            let id = team.id.clone();
            let watch = match watches.iter().position(|(watched, _)| *watched == id) {
                Some(i) => watches.swap_remove(i).1,
                None => {
                    let mine = id.clone();
                    let mut args = Map::new();
                    args.insert("teamId".into(), Value::String(id.clone()));
                    room.watch("messages.addressed", args, move |s, _, answer| arrived(s, &mine, answer))
                }
            };
            (id, watch)
        })
        .collect();
    notify.seen.retain(|seen| s.teams.iter().any(|t| t.id == seen.team));
}

/// The most pages of alerts asked for at once after a gap; past them, the next list finds the
/// rest.
const PAGES: usize = 20;

/// How many alerts a page asks for, the most the room gives.
const PAGE: usize = 50;

/// A new list of what's addressed to you in `team`: a banner for what's new since the last.
///
/// The list holds only the newest few. When none of it was handled before, more may have come
/// than it holds, so the alerts since the last handled are asked for a page at a time first
/// (`after`, messages.addressed), and none is skipped.
pub(crate) fn arrived(s: &mut Shell, team: &str, answer: Answer) {
    let Ok(alerts) = answer.and_then(|v| serde_json::from_value::<Vec<Alert>>(v).map_err(|e| e.to_string())) else { return };
    listed(s, team, alerts);
}

fn listed(s: &mut Shell, team: &str, alerts: Vec<Alert>) {
    let newest = alerts.iter().map(|a| a.seq).fold(0.0, f64::max);
    let all_seen = &mut s.notify.seen;
    let Some(i) = all_seen.iter().position(|seen| seen.team == team) else {
        // The first list is what was already waiting: only what comes after it shows.
        all_seen.push(Seen { team: team.to_owned(), seq: newest, catching_up: None });
        return;
    };
    let seen = &mut all_seen[i];
    if let Some(latest) = &mut seen.catching_up {
        *latest = alerts;
        return;
    }
    let after = seen.seq;
    if newest <= after {
        return;
    }
    if !holds_all_since(&alerts, after)
        && let Some(room) = &s.room
    {
        seen.catching_up = Some(alerts);
        let (client, mine) = (room.client(), team.to_owned());
        room.run(pages(client, team.to_owned(), after), move |s, _, paged| caught_up(s, &mine, paged));
        return;
    }
    take_in(s, team, alerts);
}

/// Whether a list of the newest alerts holds every one since `after`: it reaches back to one
/// handled already. One that doesn't may have left some out.
pub fn holds_all_since(alerts: &[Alert], after: f64) -> bool {
    alerts.iter().any(|a| a.seq <= after)
}

/// Asks for the alerts in `team` since `after`, a page at a time, oldest first.
async fn pages(client: std::sync::Arc<uplink_core::room::RoomClient>, team: String, after: f64) -> Result<Vec<Alert>, String> {
    let mut got: Vec<Alert> = Vec::new();
    let mut cursor = after;
    for _ in 0..PAGES {
        let mut args = Map::new();
        args.insert("teamId".into(), Value::String(team.clone()));
        args.insert("after".into(), Value::from(cursor));
        args.insert("limit".into(), Value::from(PAGE));
        let answer = client.call("messages.addressed", args).await.map_err(|e| e.to_string())?;
        let page = serde_json::from_value::<Vec<Alert>>(answer).map_err(|e| e.to_string())?;
        let Some(last) = page.iter().map(|a| a.seq).reduce(f64::max) else { break };
        cursor = cursor.max(last);
        got.extend(page);
    }
    Ok(got)
}

/// The alerts since the last handled in `team`, paged (or why not): a banner for them, then the
/// room's latest list goes through as any list does. Without the pages, the latest list shows
/// what it holds.
pub(crate) fn caught_up(s: &mut Shell, team: &str, paged: Result<Vec<Alert>, String>) {
    let Some(seen) = s.notify.seen.iter_mut().find(|seen| seen.team == team) else { return };
    let Some(latest) = seen.catching_up.take() else { return };
    match paged {
        // The latest list goes through as any does, and asks for pages again only if more came
        // than it holds since these.
        Ok(paged) if !paged.is_empty() => {
            take_in(s, team, paged);
            listed(s, team, latest);
        }
        Ok(_) => take_in(s, team, latest),
        Err(problem) => {
            eprintln!("notify: couldn't catch up on messages for you: {problem}");
            take_in(s, team, latest);
        }
    }
}

/// Moves `team`'s handled mark past `alerts`, and shows a banner for those past it before.
fn take_in(s: &mut Shell, team: &str, alerts: Vec<Alert>) {
    let Some(seen) = s.notify.seen.iter_mut().find(|seen| seen.team == team) else { return };
    let after = seen.seq;
    seen.seq = alerts.iter().map(|a| a.seq).fold(after, f64::max);
    let mut fresh: Vec<Alert> = alerts.into_iter().filter(|a| a.seq > after).collect();
    if fresh.is_empty() {
        return;
    }
    fresh.sort_by(|a, b| a.seq.total_cmp(&b.seq));
    let prefs = prefs(s);
    let hushed = crate::sounds::prefs(s).hushed();
    if !may_show(&prefs, s.people.focused(), hushed) {
        return;
    }
    // Levels changed since the room wrote the alert count: the shown team's channels know them.
    let shown_team = s.team_id() == Some(team);
    let viewing = s.chat.viewing(s.place, s.people.focused());
    let chat = &s.chat;
    let fresh = allowed(fresh, |id| shown_team.then(|| chat.level(id)).flatten(), viewing);
    if fresh.is_empty() {
        return;
    }
    show(s, team, fresh, prefs.show_text, Instant::now());
}

/// Whether a banner may show at all: they're on, the window is behind others, and nothing asks
/// for quiet.
pub fn may_show(prefs: &Prefs, focused: bool, hushed: bool) -> bool {
    prefs.banners && !focused && !hushed
}

/// The alerts a banner shows: not in the conversation you're looking at, and only what each
/// conversation's level lets through (`level_of`, None where the app doesn't know it yet).
pub fn allowed<'a>(alerts: Vec<Alert>, level_of: impl Fn(&str) -> Option<&'a str>, viewing: Option<&str>) -> Vec<Alert> {
    alerts
        .into_iter()
        .filter(|a| Some(a.channel_id.as_str()) != viewing && level_allows(level_of(&a.channel_id), &a.reason))
        .collect()
}

/// Whether a conversation at `level` tells you about a message addressed to you for `reason`, as
/// the room decides it (lib/chat.ts, `alertsAt`).
pub fn level_allows(level: Option<&str>, reason: &str) -> bool {
    match level {
        Some("none") => false,
        Some("mentions") => matches!(reason, "mention" | "reply" | "everyone"),
        _ => true,
    }
}

/// Posts a banner for `alerts`, oldest first, or folds them into the one showing when it went up
/// moments ago.
fn show(s: &mut Shell, team: &str, alerts: Vec<Alert>, show_text: bool, now: Instant) {
    let notify = &mut s.notify;
    let (Some(first), Some(newest)) = (alerts.first(), alerts.last()) else { return };
    let (id, before) = match notify.burst.take().filter(|b| now.duration_since(b.at) < BURST) {
        Some(burst) => (burst.id, burst.count),
        None => (format!("message-{}", first.message_id), 0),
    };
    let count = before + alerts.len();
    let (title, body) = words(newest, count, show_text);
    let banner = Banner { id: id.clone(), title, body, team: team.to_owned(), channel: newest.channel_id.clone() };
    if notify.live {
        let posted = rune_notify::post(
            &rune_notify::Notification::new(&banner.id, &banner.title).body(&banner.body).info("team", &banner.team).info("channel", &banner.channel),
        );
        if !posted {
            eprintln!("notify: the system didn't take a banner");
        }
    }
    notify.posted.push(banner);
    if notify.posted.len() > KEPT {
        notify.posted.remove(0);
    }
    notify.burst = Some(Burst { id, at: now, count });
}

/// A banner's title and body for `count` messages, `newest` the last: who wrote and where over
/// what they wrote, or the count over the newest when there are several. Without the text, what
/// it is in its place.
pub fn words(newest: &Alert, count: usize, show_text: bool) -> (String, String) {
    let who = newest.as_run.as_ref().map(|r| r.label.as_str()).filter(|n| !n.is_empty()).unwrap_or(match newest.author.name.as_str() {
        "" => "Someone",
        name => name,
    });
    let title = if newest.channel.kind == "direct" { who.to_owned() } else { format!("{who} in {}", newest.channel.label) };
    let preview = newest.preview.trim();
    let body = if show_text && !preview.is_empty() { clip(preview) } else { said(&newest.reason).to_owned() };
    match count {
        0 | 1 => (title, body),
        n => (format!("{n} new messages"), format!("{title}: {body}")),
    }
}

/// What a message addressed to you is, for a banner that doesn't show its words.
fn said(reason: &str) -> &'static str {
    match reason {
        "direct" => "Sent you a message",
        "mention" => "Mentioned you",
        "reply" => "Replied to you",
        "everyone" => "Mentioned everyone",
        _ => "New message",
    }
}

/// At most [`SHOWN`] characters, on one line, with an ellipsis where it was cut.
fn clip(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(SHOWN) {
        Some((at, _)) => format!("{}\u{2026}", line[..at].trim_end()),
        None => line,
    }
}

/// The count on the app's icon: unread direct messages and Pairs, and in channels what their
/// level lets through (every unread message, or only mentions); none from a muted conversation.
pub fn badge_count(counts: &[crate::sounds::Unread]) -> u32 {
    let total: usize = counts
        .iter()
        .map(|c| match c.notify.as_deref() {
            Some("none") => 0,
            Some("all") => c.unread,
            Some("mentions") => c.mentions,
            _ if c.kind == "direct" || c.kind == "pair" => c.unread,
            _ => c.mentions,
        })
        .sum();
    u32::try_from(total).unwrap_or(u32::MAX)
}

/// What the taskbar tells a screen reader about the count.
fn badge_said(count: u32) -> String {
    match count {
        1 => "1 unread message".to_owned(),
        n => format!("{n} unread messages"),
    }
}

#[cfg(test)]
mod tests;
