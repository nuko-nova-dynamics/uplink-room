//! The window's frame, as the mockup lays it out: the team rail (only with two or more teams),
//! the sidebar, the main view and the side panel. The views that later fill the sidebar's
//! sections, the main view and the side panel plug in here.

use rune::{
    Current, Cx, El, Icon, ScrollSpec, Tx, col, el, icon, row, text,
};

use crate::approve::Approvals;
use crate::agents::{self, Agents};
use crate::calls::{self, Calls};
use crate::browsers::{self, Browsers};
use crate::runs::{self, Runs};
use crate::spaces::{self, Spaces};
use crate::chat::{self, Chat};
use crate::desktop::Desktop;
use crate::files::{self, Files};
use crate::icons;
use crate::inbox::{self, Inbox, count};
use crate::notes::{self, Notes};
use crate::pairs::{self, Pairs};
use crate::people::{self, People};
use crate::private::{self, Private};
use crate::room::Room;
use crate::search::{self, Search};
use crate::settings::{self, Settings};
use crate::setup::{self, Setup};
use crate::work::{self, Work};
use crate::look::{
    BODY, CURRENT, DOCK, FAINT, GROUND, HEAD_HEIGHT, HOVER, LINE, MUTED, PANEL_WIDTH, RAIL, RAIL_WIDTH,
    RAISED, SECTION, SIDEBAR, SIDEBAR_WIDTH, SMALL, STRONG, TEAM_ON, TEXT, TITLE, color, motion, press_row,
    pressable,
};

#[derive(Default)]
pub struct Shell {
    /// You: your name and email, and whether you're signing out.
    pub account: crate::account::Account,
    /// The teams you're in, in the room's order (`people.me`).
    pub teams: Vec<Team>,
    /// The team the sidebar and main view show, an index into `teams`.
    pub team: usize,
    pub place: Place,
    /// The side panel, which shows the members.
    pub members_open: bool,
    /// Why the shell has no teams to show: no sign-in, or the room refused.
    pub problem: Option<String>,
    /// The rail button under the pointer, which rounds its corners less (`.rail .team:hover`).
    rail_hover: Option<String>,
    pub runs: Runs,
    pub spaces: Spaces,
    pub inbox: Inbox,
    pub work: Work,
    pub files: Files,
    pub chat: Chat,
    pub people: People,
    pub private: Private,
    pub pairs: Pairs,
    pub search: Search,
    pub agents: Agents,
    pub settings: Settings,
    pub setup: Setup,
    pub approvals: Approvals,
    pub notes: Notes,
    pub calls: Calls,
    pub browsers: Browsers,
    /// The app's sounds, and the settings for them.
    pub sounds: crate::sounds::Sounds,
    /// The microphone, speaker and camera, and the settings for them.
    pub av: crate::av::AudioVideo,
    /// Banners, the count on the app's icon, and each channel's level.
    pub notify: crate::notify::Notify,
    /// The line to the room, once signed in.
    pub room: Option<Room>,
    /// Updates, links into the app, and the menus.
    pub desktop: Desktop,
    /// The quick switcher, which ⌘K or Ctrl+K opens over everything.
    pub switcher: crate::switcher::Switcher,
    /// Whether the sidebar's list has more under its bottom edge, which shows "More below".
    sidebar_more: bool,
    /// A confirmation showing for a moment (a check after a save), and when it goes, on the
    /// frame clock.
    pub(crate) confirm: Option<(String, f64)>,
}

pub struct Team {
    pub id: String,
    pub name: String,
    /// You, as a member of this team.
    pub me: Option<String>,
}

impl Shell {
    /// Forgets everything the signed-in account brought: the room and its watches, your teams and
    /// what each page held. What belongs to this computer stays: updates and the menus, sounds,
    /// audio and video, and the app's store. The old state is let go off the UI thread, since the
    /// room's runtime stops as it goes.
    pub(crate) fn forget_account(&mut self) {
        let kept = Shell {
            desktop: std::mem::take(&mut self.desktop),
            sounds: std::mem::take(&mut self.sounds),
            av: std::mem::take(&mut self.av),
            notify: self.notify.kept(),
            setup: self.setup.kept(),
            ..Shell::default()
        };
        let old = std::mem::replace(self, kept);
        std::thread::spawn(move || drop(old));
    }

    /// The team the sidebar and main view show.
    pub fn team_id(&self) -> Option<&str> {
        self.teams.get(self.team).map(|team| team.id.as_str())
    }

    /// Shows team `i`, and its Inbox.
    pub fn open_team(&mut self, i: usize) {
        self.team = i;
        runs::leave_team(self);
        spaces::leave_team(self);
        browsers::leave_team(self);
        let team = self.team_id().map(str::to_owned);
        let me = self.teams.get(i).and_then(|team| team.me.clone());
        self.inbox.show_team(self.room.as_ref(), team.clone());
        self.chat.show_team(self.room.as_ref(), team.clone(), me.clone());
        self.people.show_team(self.room.as_ref(), team.clone(), me);
        self.search.show_team(team.clone());
        self.notes.show_team(team);
        self.private.close();
        // Your Pairs are outside every team: one watch, whichever team is shown.
        pairs::watch(self);
        if self.place == Place::Conversation {
            self.place = Place::Inbox;
        }
        // A board and its files are one team's: another team opens to its Inbox.
        if matches!(self.place, Place::Board | Place::Files) {
            self.place = Place::Inbox;
        }
        let me = self.teams.get(i).and_then(|team| team.me.clone());
        self.work.show_team(self.room.as_ref(), self.team_id().map(str::to_owned), me.clone());
        self.files.show_team(self.team_id().map(str::to_owned), me);
        settings::show_team(self);
        calls::show_team(self);
    }
}

/// Try again, after the room couldn't be reached: watches the Inbox and the members anew,
/// leaving the view, conversation and call as they are.
pub(crate) fn reconnect(s: &mut Shell) {
    let Some(room) = s.room.clone() else { return };
    s.inbox.show_team(Some(&room), s.team_id().map(str::to_owned));
    s.chat.watch_members(&room);
}

/// Shows the confirmation `key` for `motion::CONFIRM_HOLD`, then lets it go: one at a time,
/// since a newer one is what the user just did.
pub(crate) fn confirm(s: &mut Shell, tx: &mut Tx, key: &str) {
    let until = tx.clock() + motion::CONFIRM_HOLD;
    s.confirm = Some((key.to_owned(), until));
    tx.wake_at(until);
}

/// Whether the confirmation `key` is showing.
pub(crate) fn confirming(s: &Shell, key: &str) -> bool {
    s.confirm.as_ref().is_some_and(|(k, _)| k == key)
}

/// Lets a confirmation go once its time is up. Runs at the start of every frame.
pub(crate) fn poll_confirm(s: &mut Shell, t: f64, tx: &mut Tx) -> bool {
    if s.confirm.as_ref().is_some_and(|(_, until)| *until <= t) {
        s.confirm = None;
        // It goes by itself, so it goes softly.
        tx.animated();
        return true;
    }
    false
}

/// What the main view shows, picked in the sidebar.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Place {
    /// The app opens to the Inbox, as the Electron app did (Shell.tsx).
    #[default]
    Inbox,
    /// A run's shared terminal, opened from its panel.
    Terminal,
    /// A shared Space, opened from its run.
    Space,
    Threads,
    Mentions,
    DirectMessages,
    /// A channel or direct message, picked under Channels or People.
    Conversation,
    /// A project's task board, or the tasks without a project, picked under Projects.
    Board,
    /// A project's files, beside its board.
    Files,
    /// Message search, opened from the sidebar's header.
    Search,
    /// The team's and your settings, opened from the user bar.
    Settings,
}

impl Place {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Place::Inbox => "Inbox",
            Place::Terminal => "Terminal",
            Place::Space => "Space",
            Place::Threads => "Threads",
            Place::Mentions => "Mentions",
            Place::DirectMessages => "Direct messages",
            Place::Conversation => "Conversation",
            Place::Board => "Tasks",
            Place::Files => "Files",
            Place::Search => "Search",
            Place::Settings => "Settings",
        }
    }

    pub(crate) fn icon(self) -> &'static Icon {
        match self {
            Place::Inbox => &icons::INBOX,
            Place::Terminal => &icons::TERMINAL,
            Place::Space => &icons::COMPUTER,
            Place::Threads => &icons::MESSAGES_SQUARE,
            Place::Mentions => &icons::AT_SIGN,
            Place::DirectMessages => &icons::MESSAGE_CIRCLE,
            Place::Conversation => &icons::MESSAGE_CIRCLE,
            Place::Board => &icons::FOLDER,
            Place::Files => &icons::FOLDER,
            Place::Search => &icons::SEARCH,
            Place::Settings => &icons::SETTINGS,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Place::Inbox => "place/inbox",
            Place::Terminal => "place/terminal",
            Place::Space => "place/space",
            Place::Threads => "place/threads",
            Place::Mentions => "place/mentions",
            Place::DirectMessages => "place/direct-messages",
            Place::Conversation => "place/conversation",
            Place::Board => "place/board",
            Place::Files => "place/files",
            Place::Search => "place/search",
            Place::Settings => "place/settings",
        }
    }
}

pub fn view(s: &Shell, cx: &mut Cx<Shell>) -> El {
    let (width, height) = cx.window_size();
    let rail = s.teams.len() >= 2;
    let beside = SIDEBAR_WIDTH + if rail { RAIL_WIDTH } else { 0.0 };
    // Whether you're using this window, for the presence the app beats (people::poll).
    let mut shell = row()
        .key("shell")
        .w_full()
        .h_full()
        .fill(color(GROUND))
        .on_window_focus(|s: &mut Shell, focused, _| {
            s.people.window_focus(focused);
            // Back from System Settings, where a permission may have been switched on.
            if focused {
                setup::refresh_permissions(s);
            }
        })
        .on_key_preview(|s: &mut Shell, _, _| {
            s.people.input();
            false
        })
        .on_any_press(|s: &mut Shell, _, _, _| s.people.input());
    if rail {
        shell = shell.child(team_rail(s));
    }
    // A side panel sits beside the main view while that leaves it at least the panel's width; over
    // it when the window is narrower, so the conversation keeps its width at the smallest size.
    let docked = width - beside - PANEL_WIDTH >= PANEL_WIDTH;
    shell = shell.child(sidebar(s)).child(main_view(s, docked, height));
    if s.members_open || s.chat.thread_open() || work::panel_open(s) || notes::panel_open(s) || browsers::panel_open(s) {
        // A thread takes the panel while it's open; closing it brings the members back.
        let panel = if s.chat.thread_open() {
            chat::thread_panel(&s.chat, copied(s))
        } else if notes::panel_open(s) {
            notes::transcript_panel(&s.notes)
        } else if work::panel_open(s) {
            work::panel(&s.work)
        } else if browsers::panel_open(s) {
            browsers::panel(s)
        } else {
            side_panel(s)
        };
        let panel = panel.on_escape(|s: &mut Shell, tx: &mut Tx| {
            close_panel(s);
            tx.instant();
        });
        shell = shell.child(drawer(panel, docked));
    }
    // A run and a terminal's suggestions (or a Space's side) take the panel when neither of the
    // above wants it, and an agent's computer when nothing else does.
    let panel = if s.place == Place::Space { spaces::side(s) } else { runs::panel(s) };
    if !s.members_open
        && !s.chat.thread_open()
        && !notes::panel_open(s)
        && !browsers::panel_open(s)
        && let Some(panel) = panel.or_else(|| agents::computer_panel(s, docked))
    {
        shell = shell.child(drawer(panel, docked));
    }
    // Popovers, at the root so no scrolling list clips them.
    shell
        .children(private::overlays(s))
        .children(crate::notify::overlays(s))
        .children(pairs::overlays(s))
        .children(calls::overlays(s))
        .children(crate::chat::overlays(s))
        .children(setup::overlay(s))
        // The quick switcher, over everything else.
        .children(crate::switcher::overlay(s).into_iter().flatten())
}

/// The side panel, beside the main view or over it. It opens like a drawer: the main view takes
/// its new width at once (the handlers that open and close a panel commit instantly) while the
/// panel slides in, from the window's edge when it lies over the main view and a short way when
/// it sits beside it. It closes at once: Rune can't fade an exit inside an instant commit, and a
/// panel that leaves while the main view snaps wider would only look torn.
fn drawer(panel: El, docked: bool) -> El {
    let panel = panel
        .transition(if docked { motion::panel_beside() } else { motion::panel_over() })
        .transition_motion(motion::PANEL_IN, motion::PANEL_IN)
        .enter_in_instant();
    if docked { panel } else { panel.pin(None, Some(0.0), Some(0.0), Some(0.0)) }
}

/// A press that goes somewhere: it lands at once (DESIGN.md, Motion). Going somewhere happens
/// many times a day, so the new place is simply there on the next frame.
pub(crate) fn nav(f: impl Fn(&mut Shell) + 'static) -> impl Fn(&mut Shell, &mut Tx) + 'static {
    move |s, tx| {
        f(s);
        tx.instant();
    }
}

/// `.rail`: Direct messages, then each team by its initials, then Add a team.
fn team_rail(s: &Shell) -> El {
    let teams = s.teams.iter().enumerate().map(|(i, team)| {
        let on = i == s.team;
        let mut button = rail_button(s, format!("team/{i}"), &team.name, on)
            .help(team.name.as_str())
            .on_press_tx(nav(move |s: &mut Shell| s.open_team(i)))
            .child(text(initials(&team.name)).font(TITLE).color(color(TEXT)).a11y_hidden());
        if on {
            button = button.current(Current::Page).child(
                // `.rail .team.on::before`: the pill at the rail's edge beside the team you're in.
                el().key(format!("team/{i}/on"))
                    .absolute(-12.0, 10.0)
                    .size(4.0, 28.0)
                    .corners([0.0, 4.0, 4.0, 0.0])
                    .fill(color(TEXT)),
            );
        }
        button
    });
    col()
        .key("rail")
        .w(RAIL_WIDTH)
        .h_full()
        .py(12.0)
        .gap(8.0)
        .items_center()
        .fill(color(RAIL))
        .child(
            rail_button(s, "rail/direct-messages".into(), "Direct messages", s.place == Place::DirectMessages)
                .help("Direct messages")
                .on_press_tx(nav(|s: &mut Shell| {
                    s.place = Place::DirectMessages;
                    s.chat.close();
                }))
                .child(icon(&icons::MESSAGE_CIRCLE, 18.0).color(color(TEXT))),
        )
        .child(el().key("rail/sep").size(32.0, 2.0).radius(2.0).fill(color(LINE)))
        .children(teams)
        .child(
            rail_button(s, "rail/add-team".into(), "Add a team", false)
                .help("Add a team")
                .on_press_tx(nav(crate::setup::add_team))
                .child(icon(&icons::PLUS, 18.0).color(color(TEXT))),
        )
}

fn rail_button(s: &Shell, key: String, label: &str, on: bool) -> El {
    let hovered = s.rail_hover.as_deref() == Some(key.as_str());
    let fill = if on {
        TEAM_ON
    } else if hovered {
        HOVER
    } else {
        RAISED
    };
    let watched = key.clone();
    let button = el()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .size(48.0, 48.0)
        .center()
        .radius(if on || hovered { 14.0 } else { 16.0 })
        .fill(color(fill))
        // `transition: border-radius .16s ease-out, background .16s ease-out`, as the app's
        // colour-only state changes go.
        .motion(motion::STATE)
        .on_hover_change(move |s: &mut Shell, inside, _| {
            if inside {
                s.rail_hover = Some(watched.clone());
            } else if s.rail_hover.as_ref() == Some(&watched) {
                s.rail_hover = None;
            }
        });
    pressable(button, false)
}

/// A team's initials, as the rail shows it: the first letter of its first two words. A letter is
/// a whole grapheme, so a flag or a skin-toned emoji at the start of a word stays whole.
pub(crate) fn initials(name: &str) -> String {
    use unicode_segmentation::UnicodeSegmentation;
    name.split_whitespace()
        .filter_map(|word| word.graphemes(true).next())
        .take(2)
        .map(str::to_uppercase)
        .collect()
}

/// `.side`: the team's name over its places and sections.
fn sidebar(s: &Shell) -> El {
    let name = s.teams.get(s.team).map_or("", |team| team.name.as_str());
    let head = row()
        .key("sidebar/head")
        .w_full()
        .h(HEAD_HEIGHT)
        .pl(16.0)
        .pr(12.0)
        .gap(8.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], color(LINE))
        .child(
            row()
                .key("sidebar/team")
                .grow(1.0)
                .min_w(0.0)
                .gap(6.0)
                .center_y()
                .child(text(name).key("sidebar/team-name").font(TITLE).color(color(TEXT)).truncate())
                .child(icon(&icons::CHEVRON_DOWN, 18.0).color(color(TEXT))),
        )
        .child({
            let search = icon_button("sidebar/search", "Search", &icons::SEARCH, 28.0)
                .checked(s.place == Place::Search)
                .on_press_tx(nav(search::open));
            if s.place == Place::Search { search.fill(color(CURRENT)) } else { search }
        })
        .child(
            icon_button("sidebar/new-message", "New message", &icons::SQUARE_PEN, 28.0)
                .help(format!("New message ({})", crate::switcher::SHORTCUT))
                .on_press(crate::switcher::open),
        );
    let mentions = s.chat.mentions();
    let places = [Place::Inbox, Place::Threads, Place::Mentions, Place::DirectMessages].map(|place| {
        let row = place_row(place, place == s.place);
        if place == Place::Mentions && mentions > 0 {
            row.child(count(mentions))
        } else {
            row
        }
    });
    // An empty section says what goes in it and how to add one; only once the room has said it's
    // empty, so a team that's still loading doesn't flash them.
    let people_known = s.room.is_none() || s.people.known(&s.chat);
    let chat_known = s.room.is_none() || s.chat.listed();
    let agents = agents::sidebar_rows(s);
    let agent_hint = (agents.is_empty() && people_known).then(|| hint_row("agents", "Add an agent to work with", nav(add_agent)));
    // Its rows end with All members, so a section with only that one has no one else in it.
    let people = people::sidebar_rows(&s.people, &s.chat, s.place);
    let people_hint = (people_known && people.len() <= 1).then(|| hint_row("people", "Invite a teammate", nav(invite_someone)));
    let channels = chat::channel_rows(&s.chat, s.place);
    let channel_hint = (channels.is_empty() && chat_known).then(|| hint_row("channels", "Create a channel", |s: &mut Shell, _: &mut Tx| private::open_new(s)));
    let rooms = calls::voice_rooms(s);
    let room_hint = (rooms.is_empty() && chat_known).then(|| hint_row("voice", "Every channel is a room to talk in", |s: &mut Shell, _: &mut Tx| private::open_new(s)));
    let list = col()
        .key("sidebar/list")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .pt(12.0)
        .px(8.0)
        .pb(12.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .scroll_edge_fade(24.0)
        .on_scroll_tail_gap_if(8.0, |s: &mut Shell, far| {
            let changed = s.sidebar_more != far;
            s.sidebar_more = far;
            changed
        })
        .children(places)
        .child(section_with(
            "agents",
            "Agents",
            add_button("agents", "Add an agent", "Add an agent: opens Settings, Agents").on_press_tx(nav(add_agent)),
        ))
        .children(agents)
        .children(agent_hint)
        .child(section_with(
            "people",
            "People",
            add_button("people", "Invite someone", "Invite someone to the team").on_press_tx(nav(invite_someone)),
        ))
        .children(people)
        .children(people_hint)
        .child(section_with(
            "channels",
            "Channels",
            add_button("channels", "Add a channel", "Create a channel").on_press(private::open_new),
        ))
        .children(channels)
        .children(channel_hint)
        .children(pairs::sidebar(s))
        .children(work::sidebar(&s.work, s.place))
        .child(section_with(
            "voice",
            "Voice",
            add_button("voice", "Add a voice room", "Add a voice room: a new channel").on_press(private::open_new),
        ))
        .children(rooms)
        .children(room_hint);
    // `More below` while the list hides rows under its bottom edge; pressing it scrolls there.
    let more = s.sidebar_more.then(|| {
        row()
            .key("sidebar/more")
            .role("button")
            .label("More below: scroll the sidebar down")
            .focusable(true)
            .pin(None, None, Some(0.0), Some(8.0))
            .w_full()
            .justify_center()
            .child(
                row()
                    .h(24.0)
                    .px(10.0)
                    .gap(4.0)
                    .center_y()
                    .radius(12.0)
                    .fill(color(RAISED))
                    .border(1.0, color(LINE))
                    .child(icon(&icons::CHEVRON_DOWN, 14.0).color(color(MUTED)))
                    .child(text("More below").key("sidebar/more/label").font(SMALL).color(color(MUTED))),
            )
            .on_press_tx(|_: &mut Shell, tx| tx.scroll_to_bottom("sidebar/list"))
    });
    col()
        .key("sidebar")
        .w(SIDEBAR_WIDTH)
        .h_full()
        .fill(color(SIDEBAR))
        .child(head)
        .child(col().key("sidebar/scroller").w_full().grow(1.0).min_h(0.0).child(list).children(more))
        .children(crate::desktop::foot(s))
        .children(calls::connected_panel(s))
        .child(me_bar(s))
}

/// `.me`: you, at the sidebar's foot, with your mute and deafen and the gear that opens Settings.
fn me_bar(s: &Shell) -> El {
    let me = s.teams.get(s.team).and_then(|team| team.me.as_deref()).unwrap_or("");
    let known = s.chat.names().get(me).map(String::as_str);
    let name = known.unwrap_or("You");
    // Before the room has said who you are, a line under "You" says why it's only that. When the
    // room couldn't be reached, it says so, with Try again, rather than Connecting… for good.
    let problem = s.chat.members_problem().filter(|_| known.is_none());
    let status = match (known, &s.room) {
        (Some(_), _) => None,
        (None, _) if problem.is_some() => Some("Can't reach the room"),
        (None, Some(_)) => Some("Connecting\u{2026}"),
        (None, None) => Some("Not signed in"),
    };
    let retry = problem.map(|why| {
        pressable(
            text("Try again")
                .key("me/retry")
                .role("button")
                .label("Try again")
                .help(why)
                .focusable(true)
                .font(SMALL)
                .color(color(TEXT)),
            false,
        )
        .on_press_tx(nav(reconnect))
    });
    let gear = icon_button("me/settings", "User settings", &icons::SETTINGS, 32.0)
        .checked(s.place == Place::Settings)
        .on_press_tx(nav(settings::open));
    row()
        .key("me")
        .w_full()
        .px(10.0)
        .py(8.0)
        .gap(8.0)
        .center_y()
        .fill(color(DOCK))
        .border_sides([1.0, 0.0, 0.0, 0.0], color(LINE))
        .child(chat::face(me, name, 32.0))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(text(name).key("me/name").font(STRONG).color(color(TEXT)).truncate())
                .children(status.map(|said| text(said).key("me/status").font(SMALL).color(color(FAINT)).truncate()))
                .children(retry),
        )
        .children(calls::user_buttons(s))
        .child(if s.place == Place::Settings { gear.fill(color(CURRENT)) } else { gear })
}

/// `.row`, and `.row.on` for the place the main view shows.
fn place_row(place: Place, on: bool) -> El {
    let tint = color(if on { TEXT } else { MUTED });
    let row = row()
        .key(place.key())
        .role("button")
        .label(place.label())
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
        .on_press_tx(nav(move |s: &mut Shell| {
            s.place = place;
            s.chat.close();
        }))
        .child(icon(place.icon(), 18.0).color(tint).group_color(color(TEXT)))
        .child(
            text(place.label())
                .font(BODY)
                .color(tint)
                .group_color(color(TEXT))
                .grow(1.0)
                .a11y_hidden(),
        );
    let row = press_row(row);
    if on { row.current(Current::Page).fill(color(CURRENT)) } else { row }
}

/// A section's +, with a tooltip that says what it does.
fn add_button(key: &str, label: &str, help: &str) -> El {
    icon_button(&format!("section/{key}/add"), label, &icons::PLUS, 22.0).help(help)
}

/// The + under Agents: Settings, at Agents, where you add one.
fn add_agent(s: &mut Shell) {
    settings::open_at(s, settings::Section::Agents);
}

/// The + under People: Settings, at Members, where you invite someone.
fn invite_someone(s: &mut Shell) {
    settings::open_at(s, settings::Section::Members);
}

/// An empty section's one row: what goes in it, which adds one when pressed.
fn hint_row(key: &str, said: &str, on_press: impl Fn(&mut Shell, &mut Tx) + 'static) -> El {
    let row = row()
        .key(format!("section/{key}/hint"))
        .role("button")
        .label(said)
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
        .on_press_tx(on_press)
        .child(icon(&icons::PLUS, 16.0).color(color(FAINT)).group_color(color(MUTED)))
        .child(text(said).font(BODY).color(color(FAINT)).group_color(color(MUTED)).truncate().grow(1.0).a11y_hidden());
    press_row(row)
}

/// A section's heading with its own button, which a view gives what to do.
pub(crate) fn section_with(key: &str, title: &str, add: El) -> El {
    row()
        .key(format!("section/{key}"))
        .w_full()
        .pt(14.0)
        .px(8.0)
        .pb(4.0)
        .center_y()
        .justify_between()
        .child(text(title).font(SECTION).color(color(FAINT)))
        .child(add)
}

/// `.iconbtn`: a round button holding one 18-point icon.
pub(crate) fn icon_button(key: &str, label: &str, glyph: &'static Icon, size: f32) -> El {
    let button = el()
        .key(key.to_owned())
        .role("button")
        .label(label)
        .focusable(true)
        .size(size, size)
        .center()
        .radius(size / 2.0)
        .hover_group()
        .hover_fill(color(HOVER))
        .help(label)
        .child(icon(glyph, 18.0).color(color(MUTED)).group_color(color(TEXT)));
    pressable(button, true)
}

/// The button whose copy is still being confirmed, for a code block's Copy button to show it.
fn copied(s: &Shell) -> Option<&str> {
    s.confirm.as_ref().map(|(key, _)| key.as_str())
}

/// Whether the members show in the side panel, with nothing else taking it.
fn members_shown(s: &Shell) -> bool {
    s.members_open && !s.chat.thread_open() && !work::panel_open(s) && !notes::panel_open(s) && !browsers::panel_open(s)
}

/// `.main`: its header row over what the place shows.
fn main_view(s: &Shell, docked: bool, height: f32) -> El {
    let members = icon_button(
        "main/members",
        if s.members_open { "Hide members" } else { "Show members" },
        &icons::USERS,
        28.0,
    )
    .checked(members_shown(s))
    .on_press_tx(|s: &mut Shell, tx: &mut Tx| {
        // The main view takes its new width at once; only the panel's entrance plays (drawer).
        tx.instant();
        // With a task or a browser in the panel, the members take its place too.
        if work::panel_open(s) || browsers::panel_open(s) {
            s.work.close_task();
            browsers::close_panel(s);
            s.members_open = true;
            return;
        }
        // With a thread or a transcript in the panel, the members take its place.
        s.members_open = !s.members_open || s.chat.thread_open() || notes::panel_open(s);
        s.chat.close_thread();
        s.notes.close_transcript();
    });
    let members = if members_shown(s) {
        members.fill(color(CURRENT))
    } else {
        members
    };
    let (start, middle) = if s.place == Place::Terminal {
        runs::head(s)
    } else if s.place == Place::Space {
        spaces::head(s)
    } else if s.place == Place::Conversation {
        agents::head(s, docked).unwrap_or_else(|| chat::head(s))
    } else if s.place == Place::Board {
        let (start, _) = work::head(&s.work);
        (start, files::tabs(s))
    } else if s.place == Place::Files {
        files::head(s)
    } else if s.place == Place::Search {
        search::head(&s.search)
    } else {
        let lead = icon(s.place.icon(), 18.0).color(color(MUTED));
        (Some(head_title(lead, s.place.label(), None)), None)
    };
    // `.mhead` is a grid of `1fr auto 1fr`: two equal sides around what sits in the middle.
    let head = row()
        .key("main/head")
        .w_full()
        .h(HEAD_HEIGHT)
        .px(16.0)
        .center_y()
        .child(
            row()
                .key("main/head/start")
                .grow(1.0)
                .min_w(0.0)
                .gap(6.0)
                .center_y()
                .children(start),
        )
        .child(row().key("main/head/middle").children(middle))
        .child(
            // Its buttons can't shrink, so it keeps their width and the start's title truncates
            // first; with min_w(0) they ran left over the middle's tabs.
            row()
                .key("main/head/end")
                .grow(1.0)
                .gap(4.0)
                .center_y()
                .justify_end()
                .children((s.place == Place::Board).then(|| work::actions(&s.work)).into_iter().flatten())
                .children(crate::notify::head_button(s))
                .children(browsers::actions(s))
                .children(pairs::actions(s))
                // A Pair is outside the team, so the team's members don't belong beside it.
                .children(pairs::actions(s).is_empty().then_some(members)),
        );
    let mut body = col().key("main/body").w_full().grow(1.0).min_h(0.0);
    if let Some(problem) = &s.problem {
        body = body.center().padding(24.0).child(
            text(problem.as_str())
                .key("main/problem")
                .font(BODY)
                .color(color(FAINT))
                .wrap(),
        );
    } else if s.place == Place::Terminal {
        body = body.child(runs::view(s));
    } else if s.place == Place::Space {
        body = body.child(spaces::view(s));
    } else if s.place == Place::Inbox {
        body = body.child(inbox::view(s));
    } else if s.place == Place::Threads {
        body = body.child(crate::lists::threads(s));
    } else if s.place == Place::Mentions {
        body = body.child(crate::lists::mentions(s));
    } else if s.place == Place::DirectMessages {
        body = body.child(crate::lists::directs(s));
    } else if s.place == Place::Conversation {
        body = body.children(calls::stage(s, height));
        body = body.child(chat::conversation(&s.chat, &s.notes, chat::approvals(s), agents::look(s), copied(s)));
    } else if s.place == Place::Board {
        body = body.child(work::view(&s.work));
    } else if s.place == Place::Files {
        body = body.child(files::view(s, docked));
    } else if s.place == Place::Search {
        body = body.child(search::view(s));
    } else if s.place == Place::Settings {
        body = body.child(settings::view(s));
    }
    col()
        .key("main")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .border_sides([0.0, 0.0, 0.0, 1.0], color(LINE))
        .child(head)
        // A call you're in, from wherever you are, with its mute, leave and a way back to it.
        .children(calls::bar(s))
        .child(body)
}

/// The main view's title, the same for every place: a face or a mark, the name, and a quiet
/// line after it (a person's status, what an agent's on).
pub(crate) fn head_title(lead: El, name: &str, detail: Option<&str>) -> El {
    row()
        .key("main/head/title")
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .child(lead)
        .child(text(name).key("main/title").font(STRONG).color(color(TEXT)).truncate().min_w(0.0).shrink())
        .children(detail.map(|detail| {
            text(detail).key("main/head/detail").font(SMALL).color(color(FAINT)).truncate().min_w(0.0).shrink()
        }))
}

/// Escape on a side panel closes it, whichever it shows.
pub(crate) fn close_panel(s: &mut Shell) {
    if s.chat.thread_open() {
        s.chat.close_thread();
    } else if notes::panel_open(s) {
        s.notes.close_transcript();
    } else if work::panel_open(s) {
        s.work.close_task();
    } else if browsers::panel_open(s) {
        browsers::close_panel(s);
    } else {
        s.members_open = false;
    }
}

/// `.panel`: the members, beside or over the main view.
fn side_panel(s: &Shell) -> El {
    let head = row()
        .key("panel/head")
        .w_full()
        .h(HEAD_HEIGHT)
        .pl(20.0)
        .pr(12.0)
        .gap(8.0)
        .center_y()
        .child(
            row()
                .key("panel/title")
                .grow(1.0)
                .min_w(0.0)
                .gap(8.0)
                .center_y()
                .child(icon(&icons::USERS, 18.0).color(color(TEXT)))
                .child(text("Members").font(TITLE).color(color(TEXT))),
        )
        .child(
            icon_button("panel/close", "Close members", &icons::X, 28.0)
                .on_press_tx(|s: &mut Shell, tx: &mut Tx| {
                    s.members_open = false;
                    tx.instant();
                }),
        );
    col()
        .key("panel")
        .role("complementary")
        .label("Side panel")
        .w(PANEL_WIDTH)
        .h_full()
        .fill(color(SIDEBAR))
        .border_sides([0.0, 0.0, 0.0, 1.0], color(LINE))
        .child(head)
        .child(people::member_list(&s.people, &s.chat, confirming(s, people::SAVED)))
}

#[cfg(test)]
mod tests {
    use rune::{Env, Key, KeyEvent, Mods, Runtime};

    use super::{Place, Shell, view};
    use crate::sample;

    fn shell(teams: &[&str], members_open: bool, size: (f32, f32)) -> Runtime<Shell> {
        let state = Shell {
            teams: sample::teams(teams),
            members_open,
            ..Shell::default()
        };
        let mut rt = Runtime::new(state, view, size, Env::new(true, 1.0));
        settle(&mut rt);
        rt
    }

    fn settle(rt: &mut Runtime<Shell>) {
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
    }

    /// Left edge and width of an element, as drawn.
    fn span(rt: &Runtime<Shell>, key: &str) -> (f32, f32) {
        let ([x, _, w, _], _) = rt.presented(key).unwrap_or_else(|| panic!("{key} is not shown"));
        (x, w)
    }

    fn shown_text(rt: &Runtime<Shell>, key: &str) -> String {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .and_then(|e| e.text)
            .unwrap_or_else(|| panic!("{key} shows no text"))
    }

    #[test]
    fn initials_take_whole_graphemes() {
        assert_eq!(super::initials("Nuko Nova"), "NN");
        assert_eq!(super::initials("Q"), "Q");
        assert_eq!(super::initials("🦊 Fox"), "🦊F");
        assert_eq!(super::initials("🇵🇱 ola"), "🇵🇱O");
        assert_eq!(super::initials("👋🏽 Wave"), "👋🏽W");
        assert_eq!(super::initials("émile zola"), "ÉZ");
    }

    #[test]
    fn team_rail_shows_only_with_two_or_more_teams() {
        assert!(shell(&["Nuko Nova"], false, (1920.0, 1080.0)).presented("rail").is_none());
        assert!(shell(&["Nuko Nova", "Miami Web"], false, (1920.0, 1080.0)).presented("rail").is_some());
    }

    #[test]
    fn full_hd_window_lays_out_the_mockup_columns() {
        let rt = shell(&["Nuko Nova", "Miami Web"], true, (1920.0, 1080.0));
        assert_eq!(span(&rt, "rail"), (0.0, 72.0));
        assert_eq!(span(&rt, "sidebar"), (72.0, 288.0));
        assert_eq!(span(&rt, "main"), (360.0, 1152.0));
        assert_eq!(span(&rt, "panel"), (1512.0, 408.0));
    }

    #[test]
    fn smallest_window_lays_the_panel_over_the_main_view() {
        let rt = shell(&["Nuko Nova", "Miami Web"], true, (960.0, 600.0));
        assert_eq!(span(&rt, "main"), (360.0, 600.0));
        assert_eq!(span(&rt, "panel"), (552.0, 408.0));
    }

    #[test]
    fn pressing_a_team_shows_it_in_the_sidebar() {
        let mut rt = shell(&["Nuko Nova", "Miami Web"], false, (1920.0, 1080.0));
        assert_eq!(shown_text(&rt, "sidebar/team-name"), "Nuko Nova");
        rt.click("team/1");
        settle(&mut rt);
        assert_eq!(shown_text(&rt, "sidebar/team-name"), "Miami Web");
        assert!(rt.presented("team/1/on").is_some());
        assert!(rt.presented("team/0/on").is_none());
    }

    #[test]
    fn pressing_a_place_shows_it_in_the_main_view() {
        let mut rt = shell(&["Nuko Nova"], false, (1920.0, 1080.0));
        assert_eq!(shown_text(&rt, "main/title"), "Inbox");
        rt.click("place/mentions");
        settle(&mut rt);
        assert_eq!(shown_text(&rt, "main/title"), "Mentions");
    }

    fn press_key(rt: &mut Runtime<Shell>, key: Key) {
        rt.key(KeyEvent { key, mods: Mods::default() });
        settle(rt);
    }

    #[test]
    fn an_empty_place_says_what_goes_there_and_offers_the_next_step() {
        let mut rt = shell(&["Nuko Nova"], false, (1320.0, 840.0));
        rt.click("place/threads");
        settle(&mut rt);
        assert_eq!(shown_text(&rt, "threads/empty/title"), "No threads yet");
        rt.click("threads/empty/open");
        settle(&mut rt);
        assert!(rt.state.switcher.open);
        rt.update(|s, _| crate::switcher::close(s));
        rt.click("place/direct-messages");
        settle(&mut rt);
        assert_eq!(shown_text(&rt, "directs/empty/title"), "No direct messages yet");
        rt.click("place/mentions");
        settle(&mut rt);
        assert_eq!(shown_text(&rt, "mentions/empty/title"), "No new mentions");
    }

    #[test]
    fn mentions_and_direct_messages_list_what_they_have() {
        let mut rt = shell(&["Nuko Nova"], false, (1320.0, 840.0));
        rt.update(|s, _| {
            crate::people::show_sample(s);
            crate::chat::show_sample_channels(s);
        });
        rt.click("place/direct-messages");
        settle(&mut rt);
        assert!(rt.presented("directs/ch-maria").is_some());
        rt.click("place/mentions");
        rt.update(|s, _| crate::chat::show_sample_mentions(s));
        settle(&mut rt);
        assert!(rt.presented("mentions/msg-codex").is_some());
        rt.click("mentions/dm-3");
        settle(&mut rt);
        assert_eq!(rt.state.place, Place::Conversation);
        assert_eq!(rt.state.chat.open_id(), Some("ch-maria"));
    }

    #[test]
    fn threads_lists_threads_with_new_replies_and_opens_one_beside_its_conversation() {
        let mut rt = shell(&["Nuko Nova"], false, (1320.0, 840.0));
        rt.update(|s, _| {
            crate::people::show_sample(s);
            crate::chat::show_sample_channels(s);
        });
        rt.click("place/threads");
        rt.update(|s, _| crate::chat::show_sample_threads(s));
        settle(&mut rt);
        let rows: Vec<String> = rt.elements().into_iter().filter_map(|e| e.key).filter(|k| k.starts_with("threads/gen-") || k.starts_with("threads/web-")).collect();
        assert_eq!(rows, ["threads/gen-9", "threads/web-1", "threads/gen-11"], "newest reply first");
        rt.click("threads/web-1");
        settle(&mut rt);
        assert_eq!(rt.state.place, Place::Conversation);
        assert_eq!(rt.state.chat.open_id(), Some("ch-website"));
        assert!(rt.state.chat.thread_open());
    }

    #[test]
    fn the_rail_s_direct_messages_opens_them() {
        let mut rt = shell(&["Nuko Nova", "Miami Web"], false, (1320.0, 840.0));
        rt.click("rail/direct-messages");
        settle(&mut rt);
        assert_eq!(rt.state.place, Place::DirectMessages);
    }

    #[test]
    fn an_empty_section_offers_to_add_one() {
        let mut rt = shell(&["Nuko Nova"], false, (1320.0, 840.0));
        assert!(rt.presented("section/channels/hint").is_some());
        rt.click("section/agents/hint");
        settle(&mut rt);
        assert_eq!(rt.state.place, Place::Settings);
        assert!(rt.state.settings.section == crate::settings::Section::Agents);
        rt.click("section/people/add");
        settle(&mut rt);
        assert!(rt.state.settings.section == crate::settings::Section::Members);
    }

    #[test]
    fn escape_closes_the_side_panel() {
        let mut rt = shell(&["Nuko Nova"], true, (1920.0, 1080.0));
        assert!(rt.presented("panel").is_some());
        press_key(&mut rt, Key::Escape);
        assert!(!rt.state.members_open);
    }

    #[test]
    fn a_call_shows_its_bar_away_from_its_conversation() {
        let mut rt = shell(&["Nuko Nova"], false, (1320.0, 840.0));
        rt.update(|s, _| {
            crate::calls::sample::show(s);
            crate::chat::show_sample(s, "ch-build");
        });
        settle(&mut rt);
        assert!(rt.presented("callbar").is_none());
        rt.click("place/inbox");
        settle(&mut rt);
        assert!(rt.presented("callbar").is_some());
        rt.click("callbar/open");
        settle(&mut rt);
        assert_eq!(rt.state.chat.open_id(), Some("ch-build"));
        assert!(rt.presented("callbar").is_none());
    }

    #[test]
    fn an_agent_picked_opens_at_once_while_the_room_makes_its_conversation() {
        let mut rt = shell(&["Nuko Nova"], false, (1320.0, 840.0));
        rt.update(|s, _| {
            crate::people::show_sample(s);
            crate::chat::show_sample_channels(s);
        });
        settle(&mut rt);
        rt.click("agents/mhermes001");
        settle(&mut rt);
        assert_eq!(rt.state.place, Place::Conversation);
        assert_eq!(shown_text(&rt, "main/title"), "Hermes");
        assert!(rt.presented("chat/pending").is_some());
    }

    #[test]
    fn your_name_waits_with_why() {
        let rt = shell(&["Nuko Nova"], false, (1320.0, 840.0));
        assert_eq!(shown_text(&rt, "me/status"), "Not signed in");
    }

    #[test]
    fn a_room_that_never_answers_says_so_with_try_again_until_it_does() {
        let mut rt = shell(&["Nuko Nova"], false, (1320.0, 840.0));
        rt.update(|s, _| s.chat.apply_members(Err(crate::room::NO_ANSWER.to_owned())));
        settle(&mut rt);
        assert_eq!(shown_text(&rt, "me/status"), "Can't reach the room");
        let retry = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("me/retry"));
        assert_eq!(retry.and_then(|e| e.help).as_deref(), Some(crate::room::NO_ANSWER));

        let julio = sample::JULIO;
        rt.update(|s, _| s.chat.apply_members(Ok(serde_json::json!([{ "memberId": julio, "name": "Julio" }]))));
        settle(&mut rt);
        assert_eq!(shown_text(&rt, "me/name"), "Julio");
        assert!(rt.presented("me/status").is_none());
        assert!(rt.presented("me/retry").is_none());
    }

    #[test]
    fn members_button_opens_the_panel_and_close_shuts_it() {
        let mut rt = shell(&["Nuko Nova"], false, (1920.0, 1080.0));
        assert!(rt.presented("panel").is_none());
        rt.click("main/members");
        settle(&mut rt);
        assert!(rt.presented("panel").is_some());
        rt.click("panel/close");
        settle(&mut rt);
        assert!(rt.presented("panel").is_none());
    }
}
