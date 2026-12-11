//! The window's frame, as the mockup lays it out: the team rail (only with two or more teams),
//! the sidebar, the main view and the side panel. The views that later fill the sidebar's
//! sections, the main view and the side panel plug in here.

use rune::{
    Current, Cx, El, Icon, ScrollSpec, Spring, col, el, icon, row, text,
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
    RAISED, SECTION, SIDEBAR, SIDEBAR_WIDTH, STRONG, TEAM_ON, TEXT, TITLE, color,
};

#[derive(Default)]
pub struct Shell {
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
    /// The line to the room, once signed in.
    pub room: Option<Room>,
    /// Updates, links into the app, and the menus.
    pub desktop: Desktop,
}

pub struct Team {
    pub id: String,
    pub name: String,
    /// You, as a member of this team.
    pub me: Option<String>,
}

impl Shell {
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

/// What the main view shows, picked in the sidebar.
#[derive(Clone, Copy, Default, PartialEq)]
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
    fn label(self) -> &'static str {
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

    fn icon(self) -> &'static Icon {
        match self {
            Place::Inbox => &icons::INBOX,
            Place::Terminal => &icons::TERMINAL,
            Place::Space => &icons::COMPUTER,
            Place::Threads => &icons::MESSAGES_SQUARE,
            Place::Mentions => &icons::AT_SIGN,
            Place::DirectMessages => &icons::INBOX,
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
    let (width, _) = cx.window_size();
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
    shell = shell.child(sidebar(s)).child(main_view(s, docked));
    if s.members_open || s.chat.thread_open() || work::panel_open(s) || notes::panel_open(s) || browsers::panel_open(s) {
        // A thread takes the panel while it's open; closing it brings the members back.
        let panel = if s.chat.thread_open() {
            chat::thread_panel(&s.chat)
        } else if notes::panel_open(s) {
            notes::transcript_panel(&s.notes)
        } else if work::panel_open(s) {
            work::panel(&s.work)
        } else if browsers::panel_open(s) {
            browsers::panel(s)
        } else {
            side_panel(s)
        };
        shell = shell.child(if docked {
            panel
        } else {
            panel.pin(None, Some(0.0), Some(0.0), Some(0.0))
        });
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
        shell = shell.child(if docked { panel } else { panel.pin(None, Some(0.0), Some(0.0), Some(0.0)) });
    }
    // Popovers, at the root so no scrolling list clips them.
    shell.children(private::overlays(s)).children(pairs::overlays(s)).children(calls::overlays(s)).children(setup::overlay(s))
}

/// `.rail`: Direct messages, then each team by its initials, then Add a team.
fn team_rail(s: &Shell) -> El {
    let teams = s.teams.iter().enumerate().map(|(i, team)| {
        let on = i == s.team;
        let mut button = rail_button(s, format!("team/{i}"), &team.name, on)
            .on_press(move |s: &mut Shell| s.open_team(i))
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
            rail_button(s, "rail/direct-messages".into(), "Direct messages", false)
                .child(icon(&icons::MESSAGE_CIRCLE, 18.0).color(color(TEXT))),
        )
        .child(el().key("rail/sep").size(32.0, 2.0).radius(2.0).fill(color(LINE)))
        .children(teams)
        .child(
            rail_button(s, "rail/add-team".into(), "Add a team", false)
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
    el().key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .size(48.0, 48.0)
        .center()
        .radius(if on || hovered { 14.0 } else { 16.0 })
        .fill(color(fill))
        // `transition: border-radius .16s ease-out, background .16s ease-out`.
        .motion(Spring::new(0.16, 0.0))
        .on_hover_change(move |s: &mut Shell, inside, _| {
            if inside {
                s.rail_hover = Some(watched.clone());
            } else if s.rail_hover.as_ref() == Some(&watched) {
                s.rail_hover = None;
            }
        })
}

/// A team's initials, as the rail shows it: the first letter of its first two words.
pub(crate) fn initials(name: &str) -> String {
    name.split_whitespace()
        .filter_map(|word| word.chars().next())
        .take(2)
        .flat_map(char::to_uppercase)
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
                .on_press(search::open);
            if s.place == Place::Search { search.fill(color(CURRENT)) } else { search }
        })
        .child(icon_button("sidebar/new-message", "New message", &icons::SQUARE_PEN, 28.0));
    let mentions = s.chat.mentions();
    let places = [Place::Inbox, Place::Threads, Place::Mentions, Place::DirectMessages].map(|place| {
        let row = place_row(place, place == s.place);
        if place == Place::Mentions && mentions > 0 {
            row.child(count(mentions))
        } else {
            row
        }
    });
    let list = col()
        .key("sidebar/list")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .pt(12.0)
        .px(8.0)
        .pb(12.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .children(places)
        .child(section("agents", "Agents", "Add an agent"))
        .children(agents::sidebar_rows(s))
        .child(section("people", "People", "Invite someone"))
        .children(people::sidebar_rows(&s.people, &s.chat, s.place))
        .child(section_with(
            "channels",
            "Channels",
            icon_button("section/channels/add", "Add a channel", &icons::PLUS, 22.0).on_press(private::open_new),
        ))
        .children(chat::channel_rows(&s.chat, s.place))
        .children(pairs::sidebar(s))
        .children(work::sidebar(&s.work, s.place))
        .child(section("voice", "Voice", "Add a voice room"))
        .children(calls::voice_rooms(s));
    col()
        .key("sidebar")
        .w(SIDEBAR_WIDTH)
        .h_full()
        .fill(color(SIDEBAR))
        .child(head)
        .child(list)
        .children(crate::desktop::foot(s))
        .children(calls::connected_panel(s))
        .child(me_bar(s))
}

/// `.me`: you, at the sidebar's foot, with your mute and deafen and the gear that opens Settings.
fn me_bar(s: &Shell) -> El {
    let me = s.teams.get(s.team).and_then(|team| team.me.as_deref()).unwrap_or("");
    let name = s.chat.names().get(me).map_or("You", String::as_str);
    let gear = icon_button("me/settings", "User settings", &icons::SETTINGS, 32.0)
        .checked(s.place == Place::Settings)
        .on_press(settings::open);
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
        .child(text(name).key("me/name").font(STRONG).color(color(TEXT)).truncate().grow(1.0).min_w(0.0))
        .children(calls::user_buttons(s))
        .child(if s.place == Place::Settings { gear.fill(color(CURRENT)) } else { gear })
}

/// `.row`, and `.row.on` for the place the main view shows.
fn place_row(place: Place, on: bool) -> El {
    let tint = color(if on { TEXT } else { MUTED });
    let mut row = row()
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
        .on_press(move |s: &mut Shell| {
            s.place = place;
            s.chat.close();
        })
        .child(icon(place.icon(), 18.0).color(tint).group_color(color(TEXT)))
        .child(
            text(place.label())
                .font(BODY)
                .color(tint)
                .group_color(color(TEXT))
                .grow(1.0)
                .a11y_hidden(),
        );
    if on {
        row = row.current(Current::Page).fill(color(CURRENT));
    }
    row
}

/// `.sec`: a section's heading and its +. The section's rows come with the views that fill it.
fn section(key: &str, title: &str, add: &str) -> El {
    section_with(key, title, icon_button(&format!("section/{key}/add"), add, &icons::PLUS, 22.0))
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
    el().key(key.to_owned())
        .role("button")
        .label(label)
        .focusable(true)
        .size(size, size)
        .center()
        .radius(size / 2.0)
        .hover_group()
        .hover_fill(color(HOVER))
        .child(icon(glyph, 18.0).color(color(MUTED)).group_color(color(TEXT)))
}

/// Whether the members show in the side panel, with nothing else taking it.
fn members_shown(s: &Shell) -> bool {
    s.members_open && !s.chat.thread_open() && !work::panel_open(s) && !notes::panel_open(s) && !browsers::panel_open(s)
}

/// `.main`: its header row over what the place shows.
fn main_view(s: &Shell, docked: bool) -> El {
    let members = icon_button(
        "main/members",
        if s.members_open { "Hide members" } else { "Show members" },
        &icons::USERS,
        28.0,
    )
    .checked(members_shown(s))
    .on_press(|s: &mut Shell| {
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
        let title = text(s.place.label()).key("main/title").font(BODY).color(color(TEXT)).truncate();
        (Some(title), None)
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
            row()
                .key("main/head/end")
                .grow(1.0)
                .min_w(0.0)
                .gap(4.0)
                .center_y()
                .justify_end()
                .children((s.place == Place::Board).then(|| work::actions(&s.work)).into_iter().flatten())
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
    } else if s.place == Place::Conversation {
        body = body.children(calls::stage(s));
        body = body.child(chat::conversation(&s.chat, &s.notes, chat::approvals(s), agents::look(s)));
    } else if s.place == Place::Board {
        body = body.child(work::view(&s.work));
    } else if s.place == Place::Files {
        body = body.child(files::view(s));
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
        .child(body)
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
                .on_press(|s: &mut Shell| s.members_open = false),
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
        .child(people::member_list(&s.people, &s.chat))
}

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime};

    use super::{Shell, view};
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
