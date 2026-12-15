//! Settings, opened from the user bar's gear: a page for each part of the team and of you, picked
//! in a list beside it, as the Electron app's Settings view groups them (views/Settings.tsx). Each
//! page reads the room live while it's shown and acts through the Room API: members and invites,
//! agents with their keys, scopes, webhook, MCP Events and A2A endpoint, the hosted assistants
//! that join through the connector, GitHub, the team's machines and your profiles on them, your
//! notifications, privacy, command line sign-ins and diagnostics, the team's call quality limit,
//! your account (signing out, leaving the team), and the app on this computer (its version and
//! updates, Open at Login, the command line on PATH, and its keyboard shortcuts). A secret the room shows once (a new agent key, an invite's token) is held only
//! while its page shows it, with a Copy button, and goes when the page closes.

mod account;
mod agents;
mod app;
mod audio_video;
mod calls;
mod connectors;
mod github;
mod machines;
mod members;
mod profiles;
mod sample;
mod sounds;
mod you;

use rune::{El, Icon, ScrollSpec, TextEdit, TextStyle, Tx, col, el, icon, row, text, text_input};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::icons;
use crate::inbox::wall_ms;
use crate::look::{
    BODY, CURRENT, FAINT, FIELD_FOCUS, GROUND, HOVER, LINE, MUTED, ON_PRIMARY, PRIMARY, SECTION, SIDEBAR, REACTED, SMALL, STRONG, TEXT,
    TITLE, WAIT, color, motion, press_row, steady_label,
};
use crate::room::{Answer, Room, Watch};
use crate::shell::{Place, Shell, icon_button};

pub use sample::{show_sample, show_sample_cloud, show_sample_new_profile, show_sample_pairing};

/// The pane's widest, so a page's lines stay readable on a wide window.
const PANE_WIDTH: f32 = 760.0;
const NAV_WIDTH: f32 = 220.0;
/// As the popovers' fields (`pop.rs`).
const FIELD: TextStyle = TextStyle::new(14.0, 400.0).lh(20.0);

/// A page of Settings.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub enum Section {
    #[default]
    Members,
    Agents,
    Connectors,
    GitHub,
    Calls,
    Machines,
    Profiles,
    Account,
    Notifications,
    Sounds,
    AudioVideo,
    Privacy,
    CommandLine,
    General,
    Shortcuts,
    Diagnostics,
}

impl Section {
    /// In the order the list shows them, under their group's heading.
    const ALL: [(Section, &'static str); 16] = [
        (Section::Members, "Team"),
        (Section::Agents, "Team"),
        (Section::Connectors, "Team"),
        (Section::GitHub, "Team"),
        (Section::Calls, "Team"),
        (Section::Machines, "Machines"),
        (Section::Profiles, "Machines"),
        (Section::Account, "You"),
        (Section::Notifications, "You"),
        (Section::Sounds, "You"),
        (Section::AudioVideo, "You"),
        (Section::Privacy, "You"),
        (Section::CommandLine, "You"),
        (Section::General, "App"),
        (Section::Shortcuts, "App"),
        (Section::Diagnostics, "App"),
    ];

    fn label(self) -> &'static str {
        match self {
            Section::Members => "Members",
            Section::Agents => "Agents",
            Section::Connectors => "Connectors",
            Section::GitHub => "GitHub",
            Section::Calls => "Calls",
            Section::Machines => "Machines",
            Section::Profiles => "Profiles",
            Section::Account => "Account",
            Section::Notifications => "Notifications",
            Section::Sounds => "Sounds",
            Section::AudioVideo => "Audio & video",
            Section::Privacy => "Privacy",
            Section::CommandLine => "Command line",
            Section::General => "General",
            Section::Shortcuts => "Keyboard shortcuts",
            Section::Diagnostics => "Diagnostics",
        }
    }

    fn key(self) -> &'static str {
        match self {
            Section::Members => "members",
            Section::Agents => "agents",
            Section::Connectors => "connectors",
            Section::GitHub => "github",
            Section::Calls => "calls",
            Section::Machines => "machines",
            Section::Profiles => "profiles",
            Section::Account => "account",
            Section::Notifications => "notifications",
            Section::Sounds => "sounds",
            Section::AudioVideo => "audio-video",
            Section::Privacy => "privacy",
            Section::CommandLine => "command-line",
            Section::General => "general",
            Section::Shortcuts => "shortcuts",
            Section::Diagnostics => "diagnostics",
        }
    }

    fn icon(self) -> &'static Icon {
        match self {
            Section::Members => &icons::USERS,
            Section::Agents => &icons::TERMINAL,
            Section::Connectors => &icons::LINK,
            Section::GitHub => &icons::FOLDER,
            Section::Calls => &icons::PHONE,
            Section::Machines => &icons::COMPUTER,
            Section::Profiles => &icons::LOCK,
            Section::Account => &icons::USER,
            Section::Notifications => &icons::INBOX,
            Section::Sounds => &icons::VOLUME,
            Section::AudioVideo => &icons::HEADPHONES,
            Section::Privacy => &icons::EYE,
            Section::CommandLine => &icons::TERMINAL,
            Section::General => &icons::SETTINGS,
            Section::Shortcuts => &icons::BULB,
            Section::Diagnostics => &icons::ALERT,
        }
    }
}

#[derive(Default)]
pub struct Settings {
    pub section: Section,
    team: Option<String>,
    /// You, as a member of the team shown.
    me: Option<String>,
    /// The team's members (`teams.members`), for the Members and Agents pages and whether you're
    /// an admin.
    members: Option<Vec<members::Member>>,
    pub(crate) members_page: members::Page,
    pub(crate) agents: agents::Page,
    pub(crate) connectors: connectors::Page,
    pub(crate) github: github::Page,
    pub(crate) machines: machines::Page,
    pub(crate) profiles: profiles::Page,
    pub(crate) you: you::Page,
    pub(crate) calls: calls::Page,
    pub(crate) account: account::Page,
    /// The room's MCP address, for hosted assistants to add.
    address: Option<String>,
    /// The room's Convex address, which a machine's bridge pairs with.
    convex_url: Option<String>,
    /// What the room said about the last thing you did here, when it refused.
    problem: Option<String>,
    /// The wall clock in milliseconds, for "made 3d ago" and what has expired.
    now_ms: f64,
    /// Whether Settings has been opened since it last closed.
    open: bool,
    /// Counts the times the page's watches started, so an answer for one before is dropped.
    generation: u64,
    /// Counts the times the Agents page started watching an agent, so an answer about the agent
    /// shown before is dropped.
    pick: u64,
    /// Counts the requests a form sent, so a form takes only the answer to its own.
    asked: u64,
    watches: Vec<Watch>,
}

/// One request a form sent: its answer reaches only the form that still waits on it, not one
/// opened after that form was cancelled, nor a form once Settings reopened.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Asked {
    generation: u64,
    n: u64,
}

impl Settings {
    /// Names a request a form is about to send.
    fn ask(&mut self) -> Asked {
        self.asked += 1;
        Asked { generation: self.generation, n: self.asked }
    }

    /// Whether you're an admin of the team shown.
    fn admin(&self) -> bool {
        self.member(self.me.as_deref()).is_some_and(|m| m.role == "admin")
    }

    fn member(&self, id: Option<&str>) -> Option<&members::Member> {
        let id = id?;
        self.members.as_ref()?.iter().find(|m| m.member_id == id)
    }

    fn agents(&self) -> impl Iterator<Item = &members::Member> {
        self.members.iter().flatten().filter(|m| m.kind == "agent")
    }

    /// Shows why the room refused what was asked, and lets a form that waited on it be sent again.
    fn refused(&mut self, problem: String) {
        self.problem = Some(problem);
        if let Some(inviting) = &mut self.members_page.inviting {
            inviting.busy = false;
        }
        if let Some(new_key) = &mut self.agents.new_key {
            new_key.busy = false;
        }
        if let Some(review) = &mut self.connectors.reviewing {
            review.busy = false;
        }
    }

    /// Takes a query's answer as `T`, keeping the room's reason when it refused.
    fn take<T: DeserializeOwned>(&mut self, answer: Answer) -> Option<T> {
        match answer.and_then(|value| serde_json::from_value(value).map_err(|e| e.to_string())) {
            Ok(value) => Some(value),
            Err(problem) => {
                self.problem = Some(problem);
                None
            }
        }
    }
}

/// Shows `problem` over the page, as a refusal from the room shows.
pub(crate) fn show_problem(s: &mut Shell, problem: String) {
    s.settings.refused(problem);
}

/// Opens Settings at the page it was last on.
pub fn open(s: &mut Shell) {
    s.place = Place::Settings;
    s.chat.close();
    let section = s.settings.section;
    go(s, section);
}

/// Opens Settings at `section`, as the sidebar's + for agents does.
pub fn open_at(s: &mut Shell, section: Section) {
    s.place = Place::Settings;
    s.chat.close();
    go(s, section);
}

/// Shows `section`, live.
pub fn go(s: &mut Shell, section: Section) {
    let team = s.team_id().map(str::to_owned);
    let me = s.teams.get(s.team).and_then(|team| team.me.clone());
    let keep_members = s.settings.team == team;
    let address = s.room.as_ref().map(Room::mcp_address);
    let convex_url = s.room.as_ref().and_then(|room| room.deployment_url().ok());
    let settings = &mut s.settings;
    let members = if keep_members { settings.members.take() } else { None };
    *settings = Settings {
        section,
        team,
        me,
        members,
        address,
        convex_url,
        open: true,
        now_ms: wall_ms(),
        generation: settings.generation + 1,
        pick: settings.pick,
        ..Settings::default()
    };
    if section == Section::Notifications {
        crate::notify::check_permission(s);
    }
    start(s);
}

/// Another team is shown: Settings shows the same page for it.
pub fn show_team(s: &mut Shell) {
    if s.place == Place::Settings {
        let section = s.settings.section;
        go(s, section);
    } else {
        s.settings.watches.clear();
    }
}

/// Closes Settings' watches and drops what it held, a secret still showing with it, once another
/// place is shown.
pub fn leave(s: &mut Shell) {
    if s.place != Place::Settings && s.settings.open {
        let section = s.settings.section;
        let (generation, pick) = (s.settings.generation + 1, s.settings.pick);
        s.settings = Settings { section, generation, pick, ..Settings::default() };
    }
}

/// Runs at the start of every frame: closes Settings when you leave it and, while it's open,
/// keeps its clock running, so "5 minutes ago", an invite running out and a stalled GitHub sync
/// stay true without reopening the page.
pub fn poll(s: &mut Shell, tx: &mut rune::Tx) -> bool {
    leave(s);
    let settings = &mut s.settings;
    if !settings.open {
        return false;
    }
    tx.wake_after_key(TICK, std::time::Duration::from_secs(TICK_SECONDS));
    settings.tick(wall_ms())
}

impl Settings {
    /// Moves the clock to `now` once it's a tick on; says whether it moved.
    fn tick(&mut self, now: f64) -> bool {
        let tick = |ms: f64| (ms / 1000.0 / TICK_SECONDS as f64).floor();
        let moved = tick(now) != tick(self.now_ms);
        if moved {
            self.now_ms = now;
        }
        moved
    }
}

/// How often Settings' clock moves: times there are said to the minute.
const TICK_SECONDS: u64 = 10;
const TICK: rune::WakeKey = rune::WakeKey::new(10);

/// Starts the watches the page shown reads.
fn start(s: &mut Shell) {
    let Some(room) = s.room.clone() else { return };
    let settings = &mut s.settings;
    let team = settings.team.clone();
    let mut queries: Vec<(&'static str, bool, Apply)> = Vec::new();
    if matches!(settings.section, Section::Members | Section::Agents | Section::Calls | Section::Machines | Section::Profiles | Section::Account) {
        queries.push(("teams.members", true, |s, a| s.members = s.take(a).or(s.members.take())));
    }
    match settings.section {
        Section::Members => {
            queries.push(("invites.list", true, |s, a| s.members_page.invites = s.take(a)));
            queries.push(("teams.settings", true, |s, a| s.members_page.team_settings = s.take(a)));
        }
        Section::Agents => queries.push(("connectors.list", false, |s, a| s.connectors.list = s.take(a))),
        Section::Connectors => queries.push(("connectors.list", false, |s, a| s.connectors.list = s.take(a))),
        Section::GitHub => {
            queries.push(("github.accounts", true, |s, a| s.github.accounts = s.take(a)));
            queries.push(("github.connects", true, |s, a| s.github.connects = s.take(a).unwrap_or_default()));
        }
        Section::Notifications => {
            queries.push(("members.emailNotifications", true, |s, a| s.you.email = s.take(a)));
        }
        Section::Machines => {
            queries.push(("machines.list", true, |s, a| s.machines.list = s.take(a)));
            queries.push(("cloudMachines.settings", true, |s, a| s.machines.cloud = s.take(a)));
        }
        Section::Profiles => {
            queries.push(("profiles.mine", true, |s, a| s.profiles.mine = s.take(a)));
            queries.push(("machines.list", true, |s, a| s.machines.list = s.take(a)));
        }
        Section::CommandLine => queries.push(("people.signIns", false, |s, a| s.you.sign_ins = s.take(a))),
        Section::Calls => queries.push(("teams.settings", true, |s, a| s.calls.settings = s.take(a))),
        Section::Account | Section::Sounds | Section::AudioVideo | Section::Privacy | Section::General | Section::Shortcuts | Section::Diagnostics => {}
    }
    for (function, in_team, apply) in queries {
        let args = if in_team {
            let Some(team) = &team else { continue };
            team_args(team)
        } else {
            Map::new()
        };
        settings.watches.push(watch(&room, settings.generation, function, args, apply));
    }
    if settings.section == Section::Agents {
        agents::watch_selected(s);
    }
}

/// Takes one live query's answer into Settings.
type Apply = fn(&mut Settings, Answer);

fn watch(room: &Room, generation: u64, function: &'static str, args: Map<String, Value>, apply: Apply) -> Watch {
    room.watch(function, args, move |s, tx, answer| {
        if s.settings.generation == generation {
            apply(&mut s.settings, answer);
            if function == "invites.list" {
                members::invites_read(s, tx);
            }
            // The Agents page reads an agent's keys and the rest once it knows the team's agents.
            if function == "teams.members" {
                agents::members_read(s);
            }
        }
    })
}

fn team_args(team: &str) -> Map<String, Value> {
    let mut args = Map::new();
    args.insert("teamId".into(), Value::String(team.into()));
    args
}

/// Calls a team function with `args`, and hands its answer to `done`, or shows why the room
/// refused. Nothing happens without a sign-in, and an answer that comes once Settings shows
/// another team, or is closed, is dropped.
fn call(
    s: &mut Shell,
    function: &'static str,
    extra: Map<String, Value>,
    done: impl FnOnce(&mut Shell, Value) + Send + 'static,
) {
    call_tx(s, function, extra, move |s, _, value| done(s, value));
}

/// `call`, for an answer that opens something, as a link in the browser.
fn call_tx(
    s: &mut Shell,
    function: &'static str,
    extra: Map<String, Value>,
    done: impl FnOnce(&mut Shell, &mut Tx, Value) + Send + 'static,
) {
    let (Some(room), Some(team)) = (&s.room, &s.settings.team) else { return };
    let mut args = team_args(team);
    args.extend(extra);
    s.settings.problem = None;
    let team = team.clone();
    room.call(function, args, move |s, tx, answer| {
        if s.settings.team.as_ref() != Some(&team) {
            return;
        }
        match answer {
            Ok(value) => done(s, tx, value),
            Err(problem) => {
                // The refusal answers the user's own press, so its banner rises in.
                tx.animated();
                s.settings.refused(problem);
            }
        }
    });
}

/// Calls a team function with `args` and hands its answer to `done` as it is, refused or not, for
/// a page that shows its own progress and a Try again. An answer that comes once Settings shows
/// another team, or is closed, is dropped.
fn call_answer(s: &mut Shell, function: &'static str, extra: Map<String, Value>, done: impl FnOnce(&mut Shell, Answer) + Send + 'static) {
    let (Some(room), Some(team)) = (&s.room, &s.settings.team) else { return };
    let mut args = team_args(team);
    args.extend(extra);
    let team = team.clone();
    room.call(function, args, move |s, tx, answer| {
        if s.settings.team.as_ref() == Some(&team) {
            if answer.is_err() {
                // A refusal changes what the page says about the user's own press: it comes in softly.
                tx.animated();
            }
            done(s, answer);
        }
    });
}

/// Calls an account function (one outside any team, as `connectors.remove`).
fn call_account(s: &mut Shell, function: &'static str, args: Map<String, Value>) {
    let Some(room) = &s.room else { return };
    s.settings.problem = None;
    room.call(function, args, |s, tx, answer| {
        if let Err(problem) = answer {
            tx.animated();
            s.settings.refused(problem);
        }
    });
}

/// One argument, for a call that takes little else.
fn arg(name: &str, value: impl Into<Value>) -> Map<String, Value> {
    let mut args = Map::new();
    args.insert(name.into(), value.into());
    args
}

/// The main view's body while Settings is open: the list of pages beside the page shown.
pub fn view(s: &Shell) -> El {
    let settings = &s.settings;
    // It scrolls: at the smallest window the last pages are below its bottom edge.
    let mut nav = col()
        .key("settings/nav")
        .role("navigation")
        .label("Settings sections")
        .w(NAV_WIDTH)
        .h_full()
        .min_h(0.0)
        .py(12.0)
        .px(8.0)
        .gap(2.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .scroll_edge_fade(24.0);
    let mut group = "";
    for (section, heading) in Section::ALL {
        if heading != group {
            group = heading;
            nav = nav.child(text(heading).font(SECTION).color(color(FAINT)).px(8.0).pt(12.0).pb(4.0));
        }
        nav = nav.child(nav_row(section, section == settings.section));
    }
    let page = match settings.section {
        Section::Members => members::view(s),
        Section::Agents => agents::view(s),
        Section::Connectors => connectors::view(s),
        Section::GitHub => github::view(s),
        Section::Calls => calls::view(s),
        Section::Machines => machines::view(s),
        Section::Profiles => profiles::view(s),
        Section::Account => account::view(s),
        Section::Notifications => you::notifications(s),
        Section::Sounds => sounds::view(s),
        Section::AudioVideo => audio_video::view(s),
        Section::Privacy => you::privacy(),
        Section::CommandLine => you::command_line(s),
        Section::General => app::general(s),
        Section::Shortcuts => app::shortcuts(s),
        Section::Diagnostics => you::diagnostics(s),
    };
    let mut pane = col().key("settings/pane").w_full().max_w(PANE_WIDTH).px(24.0).py(20.0).gap(16.0);
    if let Some(problem) = &settings.problem {
        pane = pane.child(revealed(
            row()
                .key("settings/problem")
                .role("alert")
                .w_full()
                .padding(12.0)
                .gap(8.0)
                .center_y()
                .radius(10.0)
                .border(1.0, color(WAIT))
                .child(icon(&icons::ALERT, 18.0).color(color(WAIT)))
                .child(text(problem.as_str()).font(BODY).color(color(TEXT)).wrap().grow(1.0).min_w(0.0))
                .child(icon_button("settings/problem/close", "Dismiss", &icons::X, 28.0).on_press(|s: &mut Shell| s.settings.problem = None)),
        ));
    }
    row()
        .key("settings")
        .w_full()
        .h_full()
        .child(nav.border_sides([0.0, 1.0, 0.0, 0.0], color(LINE)))
        .child(
            col()
                .key("settings/scroll")
                .grow(1.0)
                .min_w(0.0)
                .h_full()
                .scroll(ScrollSpec { stick_bottom: false })
                .child(pane.child(page)),
        )
}

fn nav_row(section: Section, on: bool) -> El {
    let tint = color(if on { TEXT } else { MUTED });
    let mut line = row()
        .key(format!("settings/nav/{}", section.key()))
        .role("button")
        .label(section.label())
        .focusable(true)
        .w_full()
        .min_h(32.0)
        .px(8.0)
        .gap(10.0)
        .center_y()
        .radius(8.0)
        .hover_group()
        .hover_fill(color(HOVER))
        // Another page is navigation: it cuts, the row only darkens while pressed.
        .on_press_tx(crate::shell::nav(move |s: &mut Shell| go(s, section)))
        .child(icon(section.icon(), 18.0).color(tint).group_color(color(TEXT)))
        .child(text(section.label()).font(BODY).color(tint).group_color(color(TEXT)).a11y_hidden());
    if on {
        line = line.current(rune::Current::Page).fill(color(CURRENT));
    }
    press_row(line)
}

/// `.pane-title` and what's under it.
fn page(title: &str, action: Option<El>, children: Vec<El>) -> El {
    col()
        .key("settings/page")
        .w_full()
        .gap(16.0)
        .child(
            row()
                .w_full()
                .min_h(32.0)
                .gap(8.0)
                .center_y()
                .child(text(title).key("settings/title").font(TITLE).color(color(TEXT)).grow(1.0).min_w(0.0))
                .children(action),
        )
        .children(children)
}

/// `.panel`: a box of blocks, a line between each.
fn panel(key: &str, blocks: Vec<El>) -> El {
    let mut panel = col().key(key.to_owned()).w_full().radius(12.0).fill(color(SIDEBAR)).border(1.0, color(LINE));
    for (i, block) in blocks.into_iter().enumerate() {
        panel = panel.child(if i == 0 { block } else { block.border_sides([1.0, 0.0, 0.0, 0.0], color(LINE)) });
    }
    panel
}

/// `.panel-section`.
fn block() -> El {
    col().w_full().padding(16.0).gap(8.0)
}

/// `.label`.
fn label(said: &str) -> El {
    text(said).font(STRONG).color(color(TEXT))
}

/// `.hint` and `.muted`: a line that explains.
fn hint(said: &str) -> El {
    text(said).font(SMALL).color(color(MUTED)).wrap().w_full()
}

/// `.tag`: a word in a small box, as a key's scopes.
fn tag(said: &str) -> El {
    text(said).font(SMALL).color(color(MUTED)).px(6.0).py(1.0).radius(4.0).fill(color(GROUND))
}

/// A row of buttons, wrapping when the pane is narrow.
fn actions(key: &str, buttons: Vec<El>) -> El {
    row().key(key.to_owned()).w_full().gap(8.0).flex_wrap().center_y().children(buttons)
}

/// `OnOff`: a setting that is on or off, drawn as its On and Off segments. Without `set` it can't
/// be changed here.
fn on_off(key: &str, label: &str, on: bool, set: Option<fn(&mut Shell, bool)>) -> El {
    let side = |value: bool| {
        let said = if value { "On" } else { "Off" };
        let picked = value == on;
        let mut seg = row()
            .key(format!("{key}/{}", said.to_lowercase()))
            .role("radio")
            .label(said)
            .checked(picked)
            .w(64.0)
            .h(28.0)
            .center()
            .radius(8.0);
        if picked {
            // One fill that slides to the side picked, so the change reads as a switch being moved
            // rather than two boxes swapping colour. It is drawn first, under the word.
            seg = seg.child(
                el().key(format!("{key}/thumb"))
                    .absolute(0.0, 0.0)
                    .size(64.0, 28.0)
                    .radius(8.0)
                    .fill(color(CURRENT))
                    .matched(format!("{key}/thumb"))
                    .matched_motion(motion::MOVE)
                    .a11y_hidden(),
            );
        }
        seg = seg.child(text(said).font(BODY).color(color(if picked { TEXT } else { MUTED })).a11y_hidden());
        if let Some(set) = set {
            seg = seg.focusable(true).on_press(move |s: &mut Shell| set(s, value));
        } else {
            seg = seg.disabled(true);
        }
        seg
    };
    let fixed = set.is_none();
    row()
        .key(key.to_owned())
        .role("radiogroup")
        .label(label)
        .opacity(if fixed { 0.5 } else { 1.0 })
        // Its two segments' width: stretched across the card, the empty track read as a field.
        .self_start()
        // The sliding fill passes under the words on purpose: one switch, drawn in layers.
        .motion_intent(rune::MotionIntent::COMPOSITE)
        .padding(2.0)
        .gap(2.0)
        .radius(10.0)
        .fill(color(GROUND))
        .border(1.0, color(LINE))
        .child(side(true))
        .child(side(false))
}

/// A box to tick, with what ticking it means.
fn check(key: String, label: &str, detail: Option<&str>, on: bool) -> El {
    let mut words = col().grow(1.0).min_w(0.0).child(text(label).font(BODY).color(color(TEXT)).a11y_hidden());
    if let Some(detail) = detail {
        words = words.child(text(detail).font(SMALL).color(color(MUTED)).wrap().a11y_hidden());
    }
    // The box's fill and edge move to the new state; the tick fades in and out with them.
    let mut mark = el()
        .size(18.0, 18.0)
        .center()
        .radius(5.0)
        .border(1.0, color(if on { PRIMARY } else { FAINT }))
        .fill(color(PRIMARY).alpha(if on { 1.0 } else { 0.0 }))
        .motion(motion::STATE);
    if on {
        mark = mark.child(
            icon(&icons::CHECK, 14.0)
                .key(format!("{key}/tick"))
                .color(color(ON_PRIMARY))
                .transition(rune::Transition::opacity())
                .transition_motion(motion::SWAP, motion::SWAP),
        );
    }
    row()
        .key(key)
        .role("checkbox")
        .label(label)
        .focusable(true)
        .checked(on)
        .w_full()
        .py(4.0)
        .gap(10.0)
        .items_start()
        .child(mark.mt(1.0))
        .child(words)
}

/// `.secret-box` with its Copy button: something the room shows once. Once pressed, the button
/// says Copied for a moment, at the same width.
fn secret(s: &Shell, key: &str, said: &str, copy_label: &str) -> El {
    let copied = said.to_owned();
    let button_key = format!("{key}/copy");
    let done = crate::shell::confirming(s, &button_key);
    col()
        .key(key.to_owned())
        .w_full()
        .gap(8.0)
        .child(
            text(said)
                .key(format!("{key}/text"))
                .font(BODY.mono())
                .color(color(TEXT))
                .wrap()
                .selectable(true)
                .w_full()
                .padding(12.0)
                .radius(8.0)
                .fill(color(GROUND))
                .border(1.0, color(LINE)),
        )
        .child(row().child(
            steady_button(&button_key, &[copy_label, "Copied"], if done { "Copied" } else { copy_label }, true).on_press_tx({
                let button_key = button_key.clone();
                move |s: &mut Shell, tx| {
                    tx.copy(copied.clone());
                    crate::shell::confirm(s, tx, &button_key);
                }
            }),
        ))
}

/// A button whose words change while it works ("Save", "Saving", "Try again") and keeps the width
/// of the longest of `labels`, so its neighbours never move. `shown` is one of `labels`.
pub(crate) fn steady_button(key: &str, labels: &[&str], shown: &str, primary: bool) -> El {
    let at = labels.iter().position(|label| *label == shown).unwrap_or(0);
    let ink = color(if primary { ON_PRIMARY } else { TEXT });
    let face = steady_label(labels, at, STRONG, ink);
    crate::people::button_with(key, shown, primary, face)
}

/// How long what is below a new block takes to make room before the block fades in, so the two
/// never smear over each other while the page below slides down.
const MAKES_ROOM: f32 = 0.1;

/// Something that comes in among what is already there (a form, a link to copy, a problem): what
/// is below slides down to make room, then it drops in with a short fade.
fn revealed(e: El) -> El {
    e.transition(motion::reveal()).transition_motion(motion::REVEAL_IN, motion::REVEAL_OUT).enter_delay(MAKES_ROOM)
}

/// A question that waits on one more press (Remove? Revoke?), dropping in under its row.
/// The once-more ask under a control: its words and buttons. Escape cancels it, as its Cancel
/// does (DESIGN.md, Keys: Escape closes the topmost open thing).
fn asking(key: &str, children: Vec<El>, cancel: fn(&mut Shell)) -> El {
    revealed(col().key(format!("{key}/asking")).w_full().gap(8.0).children(children)).on_escape(move |s: &mut Shell, _| cancel(s))
}

/// A note in the warning color, as `.note.warn`.
fn warn(key: &str, said: &str) -> El {
    row()
        .w_full()
        .padding(10.0)
        .gap(8.0)
        .radius(8.0)
        .border(1.0, color(WAIT))
        .child(text(said).key(key.to_owned()).font(SMALL).color(color(TEXT)).wrap().grow(1.0).min_w(0.0))
}

/// A one-line field in a page, as `.input`, with its label above.
fn field(
    edit: &TextEdit,
    key: &str,
    label_said: &str,
    placeholder: &str,
    access: impl for<'a> Fn(&'a mut Shell) -> &'a mut TextEdit + 'static,
    submit: Option<fn(&mut Shell)>,
) -> El {
    col().w_full().gap(6.0).child(label(label_said)).child(input(edit, key, label_said, placeholder, access, submit, false))
}

/// The box of a field. A `secure` one hides what's typed, for a key pasted in.
fn input(
    edit: &TextEdit,
    key: &str,
    label_said: &str,
    placeholder: &str,
    access: impl for<'a> Fn(&'a mut Shell) -> &'a mut TextEdit + 'static,
    submit: Option<fn(&mut Shell)>,
    secure: bool,
) -> El {
    let mut input = text_input(edit, FIELD)
        .key(key.to_owned())
        .label(label_said)
        .w_full()
        .color(color(TEXT))
        .placeholder(placeholder, color(FAINT))
        .caret(color(TEXT), color(REACTED))
        .on_edit(access);
    if secure {
        input = input.secure();
    }
    if let Some(submit) = submit {
        input = input.on_submit(move |s: &mut Shell, _| submit(s));
    }
    row()
        .w_full()
        .h(36.0)
        .px(12.0)
        .center_y()
        .radius(10.0)
        .fill(color(GROUND))
        .border(1.0, color(if edit.focused { FIELD_FOCUS } else { LINE }))
        .child(input)
}

/// "made 3d ago", "made just now", or past a week "made on Nov 28, 4:51 AM".
fn ago(at_ms: f64, now_ms: f64) -> String {
    crate::inbox::ago_said(at_ms, now_ms)
}

/// "Dec 3", or "Dec 3, 2027" outside this year: a day, as invites and sign-ins show when they
/// expire.
pub(crate) fn day(at_ms: f64, now_ms: f64) -> String {
    let local = |ms: f64| {
        jiff::Timestamp::from_millisecond(ms as i64).ok().map(|t| t.to_zoned_datetime(jiff::tz::TimeZone::system()))
    };
    let (Some(at), Some(now)) = (local(at_ms), local(now_ms)) else { return String::new() };
    at.strftime(if at.year() == now.year() { "%b %-d" } else { "%b %-d, %Y" }).to_string()
}

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime};

    use super::Section;
    use crate::sample;
    use crate::shell::{Place, Shell, view};

    pub(super) fn settle(rt: &mut Runtime<Shell>) {
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
    }

    /// The app with Settings open at `section`, filled with the sample team.
    pub(super) fn app(section: Section) -> Runtime<Shell> {
        let mut state = Shell::default();
        state.teams = sample::teams(&["Nuko Nova"]);
        super::show_sample(&mut state, section);
        // Tall enough that a page's lowest buttons show without scrolling.
        let mut rt = Runtime::new(state, view, (1920.0, 2400.0), Env::new(true, 1.0));
        settle(&mut rt);
        rt
    }

    #[test]
    fn copy_says_copied_for_a_moment_at_the_same_width() {
        let mut rt = app(Section::Connectors);
        // As the app's frame does: a confirmation goes once its moment is up.
        rt.poll = Some(crate::shell::poll_confirm);
        let key = "settings/connectors/address/copy";
        let width = rt.presented(key).expect("the Copy button").0[2];
        rt.click(key);
        settle(&mut rt);
        assert_eq!(shown_text(&rt, key), "Copied");
        assert_eq!(rt.presented(key).expect("the Copy button").0[2], width, "the button keeps its width");
        for _ in 0..120 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(shown_text(&rt, key), "Copy");
    }

    pub(super) fn shown_text(rt: &Runtime<Shell>, key: &str) -> String {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .and_then(|e| e.text.or(e.label))
            .unwrap_or_else(|| panic!("{key} shows no text"))
    }

    #[test]
    fn the_user_bars_gear_opens_settings_and_its_list_picks_a_page() {
        let mut state = Shell::default();
        state.teams = sample::teams(&["Nuko Nova"]);
        crate::people::show_sample(&mut state);
        let mut rt = Runtime::new(state, view, (1920.0, 1080.0), Env::new(true, 1.0));
        settle(&mut rt);
        rt.click("me/settings");
        settle(&mut rt);
        assert!(rt.state.place == Place::Settings);
        assert_eq!(shown_text(&rt, "settings/title"), "Members");
        rt.click("settings/nav/command-line");
        settle(&mut rt);
        assert_eq!(shown_text(&rt, "settings/title"), "Command line");
        rt.click("place/inbox");
        settle(&mut rt);
        assert!(rt.presented("settings").is_none());
    }

    #[test]
    fn the_machines_and_profiles_pages_show_the_room_live() {
        let rt = app(Section::Machines);
        assert_eq!(shown_text(&rt, "settings/title"), "Machines");
        assert!(rt.presented("settings/machines/list").is_some());
        let rt = app(Section::Profiles);
        assert_eq!(shown_text(&rt, "settings/title"), "Profiles");
        assert!(rt.presented("settings/profiles/list").is_some());
    }
}
