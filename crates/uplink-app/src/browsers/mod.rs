//! Shared browsers (spec #7): a cloud browser people in a channel use together, with a terminal's
//! rules (one person in control at a time, an access level for teammates, suggested URLs), and
//! saved logins it can start from and save back to (ADR 0011). The channel's header button opens a
//! side panel to start one, see who's in it and in control, and manage the channel's saved logins.
//! Rune draws no web pages, so the browser itself opens in the system browser, from a page served
//! on loopback that joins it with a one-time ticket (`page`).

mod page;
mod sample;
#[cfg(test)]
mod tests;
mod view;

use std::time::Duration;

use rune::{TextEdit, Tx};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use crate::room::{Answer, Watch};
use crate::runs::Access;
use crate::shell::{Place, Shell};

pub use sample::show_sample;
pub use view::{actions, panel};

/// How often an open browser tells the room you're still watching (views/browser/BrowserDock.tsx,
/// `WATCH_EVERY_MS`).
const WATCH_EVERY: Duration = Duration::from_secs(15);

/// A saved login's name, at most (views/browser/SavedLogins.tsx, the name field's `maxLength`).
const NAME_MAX: usize = 60;

#[derive(Default)]
pub struct Browsers {
    /// The conversation in the main view, and its live browsers.
    here: Option<Here>,
    panel: Option<Panel>,
    /// The browser open in the system browser.
    viewing: Option<Viewing>,
    /// Counts the pages opened, so a page's reports reach only its own `viewing`.
    opened: u64,
    /// A field that's been taken away still gets the edit on its way to it.
    dropped: TextEdit,
}

struct Here {
    channel_id: String,
    team_id: String,
    /// Starting or live, as `browsers.list` answers; `None` until it does.
    live: Option<Vec<Browser>>,
    _watch: Option<Watch>,
}

/// The side panel, for the channel it was opened in.
struct Panel {
    channel_id: String,
    team_id: String,
    settings: Option<Settings>,
    logins: Vec<SavedLogin>,
    members: Vec<Member>,
    /// The live browser the watches below are for.
    browser_id: Option<String>,
    requests: Vec<WheelRequest>,
    suggestions: Vec<Suggestion>,
    /// The browser that ended here last, to say why.
    ended: Option<Browser>,
    start: Start,
    /// The URL to open or suggest in the live browser.
    address: TextEdit,
    hand_off: bool,
    confirm_end: bool,
    /// The saved logins being changed, and how.
    changing: Option<(String, Change)>,
    problem: Option<String>,
    _watches: Vec<Watch>,
    _browser_watches: Vec<Watch>,
}

/// The start form (views/browser/BrowserPanel.tsx, `StartBrowser`).
#[derive(Default)]
struct Start {
    url: TextEdit,
    /// What teammates can do; until picked, Ask for control or the team's limit if lower.
    access: Option<Access>,
    logins: Logins,
    name: TextEdit,
    keep: Keep,
    saved: Option<String>,
}

/// Which logins a new browser uses: none kept, new ones kept under a name, or saved ones.
#[derive(Clone, Copy, Default, PartialEq)]
enum Logins {
    #[default]
    Temporary,
    Keep,
    Saved,
}

enum Change {
    /// Picking a new keep, which restarts the clock from now.
    Keep,
    Rename(Box<TextEdit>),
    Forget,
}

/// The browser open in the system browser, from `browsers.join` until its tab closes.
struct Viewing {
    browser_id: String,
    team_id: String,
    opened: u64,
    connection: Connection,
    /// The page's address on loopback, once it's served.
    url: Option<String>,
    _browser: Option<Watch>,
    _serve: Option<Watch>,
    _events: Option<Watch>,
}

/// What the page last said about its connection (BrowserDock.tsx, `onFrame`).
#[derive(Clone, Debug, PartialEq)]
enum Connection {
    Joining,
    Connecting,
    Playing,
    Reconnecting,
    /// Hyperbeam ends it in this many milliseconds unless someone uses it.
    Closing(u64),
    Lost(String),
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Browser {
    browser_id: String,
    status: String,
    end_reason: Option<String>,
    ended_by: Option<Member>,
    fail_reason: Option<String>,
    access: Access,
    lowered_from: Option<Access>,
    saved_login: Option<LiveLogin>,
    started_by: Member,
    driver: Member,
    #[serde(default)]
    watching: Vec<Member>,
    idle_minutes: u32,
    longest_minutes: u32,
}

/// The saved logins a live browser loaded and saves back to.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LiveLogin {
    saved_login_id: String,
    name: String,
    keep: Keep,
    expires_at: Option<f64>,
    status: String,
}

#[derive(Clone, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Member {
    member_id: String,
    name: String,
    role: Option<String>,
    /// For an agent, the person who added it.
    added_by: Option<Box<Member>>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Settings {
    configured: bool,
    env_var: String,
    most_open_access: Access,
    idle_minutes: u32,
}

/// One of the channel's saved logins. The room never says more than its name, who saved it and
/// how long it's kept: no profile, cookie or password ever reaches the app.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SavedLogin {
    saved_login_id: String,
    name: String,
    keep: Keep,
    expires_at: Option<f64>,
    status: String,
    saved_by: Member,
    last_used_at: Option<f64>,
    #[serde(default)]
    in_use: bool,
    forgotten_at: Option<f64>,
    forget_reason: Option<String>,
    forgotten_by: Option<Member>,
}

/// How long saved logins are kept (packages/backend/convex/lib/savedLogins.ts, `vKeep`).
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq)]
enum Keep {
    #[serde(rename = "1d")]
    Day,
    /// Offered first once someone decides to keep logins (SavedLogins.tsx, `DEFAULT_KEEP`).
    #[default]
    #[serde(rename = "7d")]
    Week,
    #[serde(rename = "30d")]
    Month,
    #[serde(rename = "forever")]
    Forever,
}

impl Keep {
    const ALL: [Keep; 4] = [Keep::Day, Keep::Week, Keep::Month, Keep::Forever];

    fn word(self) -> &'static str {
        match self {
            Keep::Day => "1d",
            Keep::Week => "7d",
            Keep::Month => "30d",
            Keep::Forever => "forever",
        }
    }

    /// SavedLogins.tsx, `KEEP_LABEL`.
    fn label(self) -> &'static str {
        match self {
            Keep::Day => "1 day",
            Keep::Week => "7 days",
            Keep::Month => "30 days",
            Keep::Forever => "Until deleted",
        }
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WheelRequest {
    request_id: String,
    from: Member,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Suggestion {
    suggestion_id: String,
    url: String,
    from: Member,
}

fn parse<T: DeserializeOwned>(answer: Answer) -> Result<T, String> {
    answer.and_then(|value| serde_json::from_value(value).map_err(|e| e.to_string()))
}

fn args(team_id: &str, pairs: &[(&str, Value)]) -> Map<String, Value> {
    let mut args = Map::new();
    args.insert("teamId".into(), team_id.into());
    for (name, value) in pairs {
        args.insert((*name).into(), value.clone());
    }
    args
}

fn live(browser: &Browser) -> bool {
    browser.status == "starting" || browser.status == "live"
}

/// Watches the live browsers of a conversation opened in the main view, for its header's button.
/// A Pair is outside the team, so it has none.
pub fn watch_channel(s: &mut Shell, channel_id: &str) {
    if s.chat.open_pair() == Some(channel_id) {
        s.browsers.here = None;
        s.browsers.panel = None;
        return;
    }
    if s.browsers.here.as_ref().is_some_and(|here| here.channel_id == channel_id) {
        return;
    }
    if s.browsers.panel.as_ref().is_some_and(|panel| panel.channel_id != channel_id) {
        s.browsers.panel = None;
    }
    let Some(team_id) = s.team_id().map(str::to_owned) else { return };
    let watch = s.room.as_ref().map(|room| {
        let id = channel_id.to_owned();
        room.watch("browsers.list", args(&team_id, &[("channelId", channel_id.into())]), move |s, _, answer| {
            let Some(here) = s.browsers.here.as_mut().filter(|here| here.channel_id == id) else { return };
            // A refusal keeps the last list: the lamp is a hint, and the panel says what's wrong.
            if let Ok(live) = parse(answer) {
                here.live = Some(live);
            }
            settle(s);
        })
    });
    s.browsers.here = Some(Here { channel_id: channel_id.to_owned(), team_id, live: None, _watch: watch });
}

/// Leaves this team's browsers behind, for another team: the panel closes, and an open browser
/// stops counting you as watching.
pub fn leave_team(s: &mut Shell) {
    stop_viewing(s);
    s.browsers.here = None;
    s.browsers.panel = None;
}

/// Whether the browser panel takes the side panel.
pub fn panel_open(s: &Shell) -> bool {
    s.place == Place::Conversation
        && s.browsers.panel.as_ref().is_some_and(|panel| s.chat.is_open(&panel.channel_id))
}

/// Closes the panel, for the members.
pub fn close_panel(s: &mut Shell) {
    s.browsers.panel = None;
}

/// The live browser in the conversation shown, if there is one.
fn shown(s: &Shell) -> Option<&Browser> {
    s.browsers.here.as_ref()?.live.as_ref()?.first()
}

/// Opens the panel for the conversation in the main view, in place of a thread, a transcript, a
/// task or the members, or closes it.
fn toggle_panel(s: &mut Shell) {
    if panel_open(s) {
        s.browsers.panel = None;
        return;
    }
    let Some(here) = &s.browsers.here else { return };
    let (channel_id, team_id) = (here.channel_id.clone(), here.team_id.clone());
    s.members_open = false;
    s.chat.close_thread();
    s.notes.close_transcript();
    s.work.close_task();
    let mut watches = Vec::new();
    if let Some(room) = s.room.clone() {
        let watch = |function: &'static str, args: Map<String, Value>, apply: fn(&mut Panel, Answer)| {
            let id = channel_id.clone();
            room.watch(function, args, move |s, _, answer| {
                if let Some(panel) = s.browsers.panel.as_mut().filter(|panel| panel.channel_id == id) {
                    apply(panel, answer);
                }
            })
        };
        watches.push(watch("browsers.settings", args(&team_id, &[]), |panel, answer| match parse(answer) {
            Ok(settings) => panel.settings = Some(settings),
            Err(problem) => panel.problem = Some(problem),
        }));
        let channel = args(&team_id, &[("channelId", channel_id.as_str().into())]);
        watches.push(watch("savedLogins.list", channel, |panel, answer| {
            if let Ok(logins) = parse(answer) {
                panel.logins = logins;
            }
        }));
        watches.push(watch("teams.members", args(&team_id, &[]), |panel, answer| {
            if let Ok(members) = parse(answer) {
                panel.members = members;
            }
        }));
    }
    s.browsers.panel = Some(Panel {
        channel_id,
        team_id,
        settings: None,
        logins: Vec::new(),
        members: Vec::new(),
        browser_id: None,
        requests: Vec::new(),
        suggestions: Vec::new(),
        ended: None,
        start: Start::default(),
        address: TextEdit::default(),
        hand_off: false,
        confirm_end: false,
        changing: None,
        problem: None,
        _watches: watches,
        _browser_watches: Vec::new(),
    });
    settle(s);
}

/// After the channel's live browsers change: the panel follows the live browser's requests and
/// suggestions, and once it ends, says why.
fn settle(s: &mut Shell) {
    let live_id = shown(s).map(|b| b.browser_id.clone());
    let room = s.room.clone();
    let Some(panel) = &mut s.browsers.panel else { return };
    if panel.browser_id == live_id {
        return;
    }
    let previous = std::mem::replace(&mut panel.browser_id, live_id.clone());
    panel.requests.clear();
    panel.suggestions.clear();
    panel.hand_off = false;
    panel.confirm_end = false;
    panel._browser_watches.clear();
    if live_id.is_some() {
        panel.ended = None;
    }
    let Some(room) = room else { return };
    let Some(id) = live_id.clone().or(previous) else { return };
    let base = args(&panel.team_id, &[("browserId", id.as_str().into())]);
    let watch = |function: &'static str, apply: fn(&mut Panel, Answer)| {
        let id = id.clone();
        room.watch(function, base.clone(), move |s, _, answer| {
            if let Some(panel) = s.browsers.panel.as_mut() {
                apply_for(panel, &id, answer, apply);
            }
        })
    };
    if live_id.is_some() {
        panel._browser_watches.push(watch("browsers.wheelRequests", |panel, answer| {
            if let Ok(requests) = parse(answer) {
                panel.requests = requests;
            }
        }));
        panel._browser_watches.push(watch("browsers.suggestions", |panel, answer| {
            if let Ok(suggestions) = parse(answer) {
                panel.suggestions = suggestions;
            }
        }));
    } else {
        panel._browser_watches.push(watch("browsers.get", |panel, answer| {
            if let Ok(browser) = parse(answer) {
                panel.ended = Some(browser);
            }
        }));
    }
}

/// Hands a watch's answer to the panel only while it still follows that browser, or, for the one
/// that ended, while no other is live.
fn apply_for(panel: &mut Panel, id: &str, answer: Answer, apply: fn(&mut Panel, Answer)) {
    if panel.browser_id.as_deref().is_none_or(|live| live == id) {
        apply(panel, answer);
    }
}

/// Sends a call about the panel's channel; a refusal shows in the panel.
fn act(s: &mut Shell, function: &'static str, pairs: &[(&str, Value)]) {
    let Some(panel) = &s.browsers.panel else { return };
    let (channel, team) = (panel.channel_id.clone(), panel.team_id.clone());
    let Some(room) = s.room.clone() else { return };
    room.call(function, args(&team, pairs), move |s, _, answer| {
        if let Some(panel) = s.browsers.panel.as_mut().filter(|panel| panel.channel_id == channel) {
            panel.problem = answer.err();
        }
    });
}

/// Sends a call about the live browser.
fn act_on_live(s: &mut Shell, function: &'static str, pairs: &[(&str, Value)]) {
    let Some(id) = shown(s).map(|b| b.browser_id.clone()) else { return };
    let mut pairs = pairs.to_vec();
    pairs.push(("browserId", id.into()));
    act(s, function, &pairs);
}

impl Panel {
    /// Whether you're one of the team's admins, who can lower any browser's access and change
    /// anyone's saved logins.
    fn admin(&self, me: Option<&str>) -> bool {
        self.members.iter().any(|m| Some(m.member_id.as_str()) == me && m.role.as_deref() == Some("admin"))
    }

    /// The level a new browser starts at: Ask for control, or the team's limit if that's lower.
    fn start_access(&self) -> Access {
        let most = self.settings.as_ref().map_or(Access::Open, |s| s.most_open_access);
        self.start.access.unwrap_or(if Access::Drive <= most { Access::Drive } else { most })
    }

    /// What keeps Start browser from starting: a name for new saved logins, or which saved ones.
    fn start_blocked(&self) -> Option<&'static str> {
        match self.start.logins {
            Logins::Keep if self.start.name.text.trim().is_empty() => Some("Enter a name to keep logins."),
            Logins::Saved if self.start.saved.is_none() => Some("Pick saved logins to start with."),
            _ => None,
        }
    }

    /// `browsers.start`'s arguments for the form as filled in.
    fn start_args(&self, logins: Logins, saved: Option<&str>) -> Vec<(&'static str, Value)> {
        let mut pairs = vec![("channelId", Value::from(self.channel_id.as_str())), ("access", self.start_access().word().into())];
        let url = self.start.url.text.trim();
        if !url.is_empty() {
            pairs.push(("url", url.into()));
        }
        match logins {
            Logins::Temporary => {}
            Logins::Keep => pairs.push((
                "newSavedLogin",
                json!({ "name": self.start.name.text.trim(), "keep": self.start.keep.word() }),
            )),
            Logins::Saved => pairs.extend(saved.map(|id| ("savedLoginId", Value::from(id)))),
        }
        pairs
    }
}

impl SavedLogin {
    /// Whoever saved them (or the person who added the agent that did) and admins may change them
    /// (SavedLogins.tsx, `mayChange`).
    fn may_change(&self, me: Option<&str>, admin: bool) -> bool {
        let by = |m: &Member| Some(m.member_id.as_str()) == me;
        admin || by(&self.saved_by) || self.saved_by.added_by.as_deref().is_some_and(by)
    }
}

fn start(s: &mut Shell) {
    let Some(panel) = &s.browsers.panel else { return };
    if panel.start_blocked().is_some() {
        return;
    }
    let pairs = panel.start_args(panel.start.logins, panel.start.saved.as_deref());
    act(s, "browsers.start", &pairs);
}

/// Starts a browser that loads saved logins, from their row in the list.
fn start_with(s: &mut Shell, saved_login_id: &str) {
    let Some(panel) = &s.browsers.panel else { return };
    let pairs = panel.start_args(Logins::Saved, Some(saved_login_id));
    act(s, "browsers.start", &pairs);
}

fn end(s: &mut Shell) {
    if let Some(panel) = &mut s.browsers.panel {
        panel.confirm_end = false;
    }
    act_on_live(s, "browsers.end", &[]);
}

/// Opens the address in the live browser if you're in control, else suggests it.
fn go(s: &mut Shell, driving: bool) {
    let Some(panel) = &mut s.browsers.panel else { return };
    let url = panel.address.text.trim().to_owned();
    if url.is_empty() {
        return;
    }
    panel.address = TextEdit::default();
    act_on_live(s, if driving { "browsers.openUrl" } else { "browsers.suggestUrl" }, &[("url", url.into())]);
}

fn set_access(s: &mut Shell, access: Access) {
    act_on_live(s, "browsers.setAccess", &[("access", access.word().into())]);
}

fn set_start_access(s: &mut Shell, access: Access) {
    if let Some(panel) = &mut s.browsers.panel {
        panel.start.access = Some(access);
    }
}

fn take_wheel(s: &mut Shell) {
    act_on_live(s, "browsers.takeWheel", &[]);
}

fn ask_for_wheel(s: &mut Shell) {
    act_on_live(s, "browsers.requestWheel", &[]);
}

fn pass_wheel(s: &mut Shell, to: &str) {
    if let Some(panel) = &mut s.browsers.panel {
        panel.hand_off = false;
    }
    act_on_live(s, "browsers.passWheel", &[("to", to.into())]);
}

fn answer_request(s: &mut Shell, request_id: &str, grant: bool) {
    act(s, "browsers.answerWheelRequest", &[("requestId", request_id.into()), ("grant", grant.into())]);
}

fn open_suggestion(s: &mut Shell, suggestion_id: &str) {
    act(s, "browsers.openSuggestion", &[("suggestionId", suggestion_id.into())]);
}

fn dismiss_suggestion(s: &mut Shell, suggestion_id: &str) {
    act(s, "browsers.dismissSuggestion", &[("suggestionId", suggestion_id.into())]);
}

fn set_keep(s: &mut Shell, saved_login_id: &str, keep: Keep) {
    if let Some(panel) = &mut s.browsers.panel {
        panel.changing = None;
    }
    act(s, "savedLogins.setKeep", &[("savedLoginId", saved_login_id.into()), ("keep", keep.word().into())]);
}

fn rename(s: &mut Shell, saved_login_id: &str) {
    let Some(panel) = &mut s.browsers.panel else { return };
    let Some((_, Change::Rename(edit))) = panel.changing.take() else { return };
    let name = edit.text.trim().to_owned();
    let unchanged = panel.logins.iter().any(|l| l.saved_login_id == saved_login_id && l.name == name);
    if !name.is_empty() && !unchanged {
        act(s, "savedLogins.rename", &[("savedLoginId", saved_login_id.into()), ("name", name.into())]);
    }
}

fn forget(s: &mut Shell, saved_login_id: &str) {
    if let Some(panel) = &mut s.browsers.panel {
        panel.changing = None;
    }
    act(s, "savedLogins.forget", &[("savedLoginId", saved_login_id.into())]);
}

/// Joins the live browser and opens it in the system browser. A ticket works once, so opening it
/// again joins again.
fn open_in_browser(s: &mut Shell) {
    let Some(browser) = shown(s).filter(|b| b.status == "live") else { return };
    let browser_id = browser.browser_id.clone();
    let Some(here) = &s.browsers.here else { return };
    let (team_id, channel_id) = (here.team_id.clone(), here.channel_id.clone());
    let title = format!("Shared browser in #{}", s.chat.channel_name(&channel_id).unwrap_or("this channel"));
    stop_viewing(s);
    s.browsers.opened += 1;
    let opened = s.browsers.opened;
    let watch = s.room.as_ref().map(|room| {
        room.watch("browsers.get", args(&team_id, &[("browserId", browser_id.as_str().into())]), move |s, _, answer| {
            // Once it has ended there's nothing to watch: its page says so too.
            let gone = parse::<Browser>(answer).is_ok_and(|b| !live(&b));
            if gone && s.browsers.viewing.as_ref().is_some_and(|v| v.opened == opened) {
                s.browsers.viewing = None;
            }
        })
    });
    s.browsers.viewing = Some(Viewing {
        browser_id: browser_id.clone(),
        team_id: team_id.clone(),
        opened,
        connection: Connection::Joining,
        url: None,
        _browser: watch,
        _serve: None,
        _events: None,
    });
    let Some(room) = s.room.clone() else { return };
    room.call("browsers.join", args(&team_id, &[("browserId", browser_id.into())]), move |s, tx, answer| {
        joined(s, tx, opened, &title, answer);
    });
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Joined {
    embed_url: String,
    ticket: String,
}

/// With `browsers.join`'s embed URL and ticket, serves the page that connects to it and opens it.
/// The ticket goes to that page alone: it's never kept or shown here.
fn joined(s: &mut Shell, tx: &mut Tx, opened: u64, title: &str, answer: Answer) {
    let Some(viewing) = s.browsers.viewing.as_mut().filter(|v| v.opened == opened) else { return };
    let page = parse::<Joined>(answer)
        .and_then(|joined| page::open(&joined.embed_url, &joined.ticket, title).map_err(|e| e.to_string()));
    let page = match page {
        Ok(page) => page,
        Err(problem) => {
            viewing.connection = Connection::Lost(problem);
            return;
        }
    };
    viewing.connection = Connection::Connecting;
    viewing.url = Some(page.url.clone());
    // A browser that can't be opened leaves Open in browser to try again.
    let _ = tx.open_url(&page.url);
    let Some(room) = s.room.clone() else { return };
    let (events, reports) = unbounded_channel();
    viewing._serve = Some(room.spawn(page.serve(events), |_, _, ()| {}));
    listen(s, reports, opened);
    beat(s, opened);
}

/// Takes the page's next report, and keeps listening while it's open.
fn listen(s: &mut Shell, mut reports: UnboundedReceiver<page::Event>, opened: u64) {
    let Some(room) = s.room.clone() else { return };
    let task = room.spawn(
        async move {
            let event = reports.recv().await;
            (reports, event)
        },
        move |s, _, (reports, event)| {
            let Some(event) = event else { return };
            if heard(s, opened, event) {
                listen(s, reports, opened);
            }
        },
    );
    if let Some(viewing) = s.browsers.viewing.as_mut().filter(|v| v.opened == opened) {
        viewing._events = Some(task);
    }
}

/// What the page said, for the panel; false once its tab has closed.
fn heard(s: &mut Shell, opened: u64, event: page::Event) -> bool {
    if event == page::Event::Closed {
        stop_viewing(s);
        return false;
    }
    let Some(viewing) = s.browsers.viewing.as_mut().filter(|v| v.opened == opened) else { return false };
    viewing.connection = match event {
        page::Event::Connecting => Connection::Connecting,
        page::Event::Playing | page::Event::Closing(None) => Connection::Playing,
        page::Event::Reconnecting => Connection::Reconnecting,
        page::Event::Closing(Some(ms)) => Connection::Closing(ms),
        page::Event::Failed => Connection::Lost("Connection lost.".into()),
        page::Event::Ended(reason) => Connection::Lost(
            if reason == "unauthorized" { "Browser access denied." } else { "Browser disconnected." }.into(),
        ),
        page::Event::Error | page::Event::Closed => Connection::Lost("Couldn't connect to browser.".into()),
    };
    true
}

/// Tells the room you're still watching while the page is connected, every so often.
fn beat(s: &mut Shell, opened: u64) {
    let Some(viewing) = s.browsers.viewing.as_ref().filter(|v| v.opened == opened) else { return };
    if matches!(viewing.connection, Connection::Lost(_)) {
        return;
    }
    let Some(room) = s.room.clone() else { return };
    // A missed beat needs no message: the next one comes soon.
    room.call("browsers.watch", args(&viewing.team_id, &[("browserId", viewing.browser_id.as_str().into())]), |_, _, _| {});
    room.after(WATCH_EVERY, move |s, _| beat(s, opened));
}

/// Stops serving the open browser's page and tells the room you've stopped watching.
fn stop_viewing(s: &mut Shell) {
    let Some(viewing) = s.browsers.viewing.take() else { return };
    if let Some(room) = &s.room {
        // Nothing to tell you either way: the room drops a watcher nobody beats for anyway.
        room.call("browsers.leave", args(&viewing.team_id, &[("browserId", viewing.browser_id.into())]), |_, _, _| {});
    }
}

/// Why a browser ended, in words (BrowserPanel.tsx, `END_REASON`).
fn end_text(browser: &Browser) -> Option<String> {
    let said = match browser.end_reason.as_deref()? {
        "ended" => format!("{} ended the browser.", browser.ended_by.as_ref().map_or("Someone", |m| m.name.as_str())),
        "idle" => format!("Ended after {} minutes without input.", browser.idle_minutes),
        "nobody_connected" => "Ended because everyone left.".into(),
        "longest_session" => format!("Ended after reaching the {} limit.", hours(browser.longest_minutes)),
        "timed_out" => "Ended by Hyperbeam timeout.".into(),
        "failed" => match &browser.fail_reason {
            Some(reason) => format!("Couldn't start browser: {reason}"),
            None => "Couldn't start browser.".into(),
        },
        _ => return None,
    };
    if browser.status == "stopping" {
        return Some(format!("{said} It's shutting down at Hyperbeam and counts toward the team's limit until it's gone."));
    }
    Some(said)
}

/// "2 hours", or "90 minutes" (BrowserPanel.tsx, `hours`).
fn hours(minutes: u32) -> String {
    match minutes {
        60 => "1 hour".into(),
        m if m % 60 == 0 => format!("{} hours", m / 60),
        m => format!("{m} minutes"),
    }
}
