//! A shared terminal in the main view: who's in control in its header, a bar with what teammates
//! may do and the controls for the wheel, then the screen. Its side panel holds requests for
//! control, suggested commands and who typed what.

use rune::{El, ScrollSpec, Span, TextStyle, Tx, col, edit_access, el, icon, rich, row, text, text_input};

use super::panel::{FAILED, fail_text, primary};
use super::screen::{BACKGROUND, FOREGROUND};
use super::{
    Access, OpenTerminal, Seat, answer_request, ask_for_wheel, close_terminal, dismiss_suggestion,
    edit_suggestion, group_typed, key, laid_out, measured, pass_wheel, send_suggestion, set_access, show_typed,
    suggest, take_wheel,
};
use crate::icons;
use crate::inbox::{button, count, format_time, harness_label, wall_ms};
use crate::look::{
    BODY, BUTTON_HOVER, CURRENT, FAINT, FIELD_FOCUS, HEAD_HEIGHT, HOVER, LINE, LIVE, MUTED, ON_PRIMARY,
    PANEL_WIDTH, PRIMARY, RAISED, SIDEBAR, SMALL, SPEAK, STRONG, TEXT, TITLE, WAIT, color, pressable,
};
use crate::shell::{Shell, icon_button, nav};

/// Mono is 13 px in terminals, with rows 1.35 apart (views/TerminalView.tsx, the xterm options).
const MONO: TextStyle = TextStyle::new(13.0, 400.0).lh(13.0 * 1.35).mono();
/// `.tabs button`: 12.5 px at 500.
const SEGMENT: TextStyle = TextStyle::new(12.5, 500.0).lh(12.5 * 1.35);
/// `.decide code`: 600 at 13 px, mono.
const CODE: TextStyle = TextStyle { weight: 600.0, ..MONO };
const WHO: TextStyle = TextStyle { weight: 500.0, ..BODY };
/// The cells a measuring line holds; more of them average out rounding.
const PROBE: &str = "0123456789012345678901234567890123456789";

/// The header's start: Back, the terminal's title and who's in control.
pub fn head(s: &Shell) -> (Option<El>, Option<El>) {
    let terminal = s.runs.terminal.as_ref().and_then(|open| open.terminal.as_ref());
    let title = terminal.map_or_else(
        || "Terminal".to_owned(),
        |t| t.title.clone().filter(|t| !t.is_empty()).unwrap_or_else(|| harness_label(&t.tool).to_owned()),
    );
    let start = row()
        .key("terminal/head")
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .child(icon_button("terminal/back", "Back", &icons::CHEVRON_LEFT, 28.0).on_press_tx(nav(close_terminal)))
        .child(text(title).key("main/title").font(TITLE).color(color(TEXT)).truncate().min_w(0.0))
        .children(Seat::of(s).map(|seat| driver_pill(s, &seat)));
    (Some(start), None)
}

/// Who's in control, or how the terminal ended (components/WorkHead.tsx, `DriverPill`).
fn driver_pill(s: &Shell, seat: &Seat) -> El {
    let (glyph, said, tint) = if seat.live {
        let said = match &seat.terminal.driver {
            Some(_) if seat.driving => "You're in control".to_owned(),
            Some(driver) => format!("{} is in control", driver.name),
            None => "Nobody is in control".to_owned(),
        };
        (&icons::WHEEL, said, TEXT)
    } else {
        let run = s.runs.run.as_ref().and_then(|open| open.run.as_ref());
        match (seat.terminal.status.as_str(), run.map(|r| r.state.as_str())) {
            ("failed", _) => (&icons::X, "Didn't start".to_owned(), FAILED),
            (_, Some("failed")) => (&icons::X, "Failed".to_owned(), FAILED),
            (_, Some("done")) => (&icons::CHECK, "Done".to_owned(), SPEAK),
            (_, Some("stopped")) => (&icons::STOP, "Stopped".to_owned(), MUTED),
            _ => (&icons::STOP, "Ended".to_owned(), MUTED),
        }
    };
    row()
        .key("terminal/driver")
        .role("status")
        .label("In control")
        .h(28.0)
        .pl(8.0)
        .pr(12.0)
        .gap(6.0)
        .center_y()
        .radius(99.0)
        .fill(color(if seat.driving && seat.live { CURRENT } else { RAISED }))
        .child(icon(glyph, 16.0).color(color(tint)))
        .child(text(said).key("terminal/driver/said").font(STRONG).color(color(tint)).truncate())
}

/// The main view's body: the bar, any notes, then the screen.
pub fn view(s: &Shell) -> El {
    let mut body = col().key("terminal").w_full().h_full().min_h(0.0);
    let Some(open) = &s.runs.terminal else { return body };
    let Some(seat) = Seat::of(s) else {
        return body.children(open.problem.as_deref().map(problem));
    };
    if seat.live {
        body = body.child(bar(s, open, &seat)).children(open.hand_off.then(|| hand_off(s, &seat)));
    }
    body = body.children(notes(&seat)).children(open.problem.as_deref().map(problem));
    body.child(screen(open, &seat))
}

fn problem(said: &str) -> El {
    text(said).key("terminal/problem").font(SMALL).color(color(LIVE)).wrap().px(16.0).pt(8.0)
}

/// `.terminal-bar`: what teammates can do and the wheel's controls, then what the level means,
/// where it runs and who's watching.
fn bar(s: &Shell, open: &OpenTerminal, seat: &Seat) -> El {
    let terminal = seat.terminal;
    let mut controls = row().key("terminal/controls").gap(8.0).center_y();
    if !seat.offline {
        if seat.driving {
            controls = controls.child(
                button("terminal/hand-off".into(), "Hand off")
                    .checked(open.hand_off)
                    .on_press(|s: &mut Shell| {
                        if let Some(open) = &mut s.runs.terminal {
                            open.hand_off = !open.hand_off;
                        }
                    }),
            );
        } else if seat.can_take() {
            controls = controls.child(with_icon("terminal/take", "Take control", &icons::WHEEL, true).on_press(take_wheel));
        } else if terminal.access == Access::Drive {
            controls = controls.child(if open.asked {
                button("terminal/ask".into(), "Asked for control")
            } else {
                with_icon("terminal/ask", "Ask for control", &icons::HAND, true).on_press(ask_for_wheel)
            });
        }
    }
    controls = controls.child(side_toggle(s, open, seat));
    let level = level(seat);
    // At the smallest window the controls fold under the access levels instead of running off,
    // as a Space's do.
    let first = row()
        .w_full()
        .gap(10.0)
        .flex_wrap()
        .center_y()
        .child(access_control(&level, set_access, false))
        .child(el().grow(1.0))
        .child(controls);
    let machine = terminal.machine.as_ref().map(|m| m.name.as_str());
    let mut place = rich(
        match machine {
            Some(name) => format!("{} on {name}", harness_label(&terminal.tool)),
            None => harness_label(&terminal.tool).to_owned(),
        },
        machine.map_or_else(Vec::new, |name| {
            let at = harness_label(&terminal.tool).len() + 4;
            vec![Span::new(at, at + name.len()).mono()]
        }),
    )
    .key("terminal/where")
    .font(SMALL)
    .color(color(MUTED));
    if let Some(cap) = cap(&level) {
        place = place.help(cap);
    }
    let mut second = row()
        .w_full()
        .gap(12.0)
        .center_y()
        .child(text(access_line(&level)).key("terminal/access/line").font(SMALL).color(color(FAINT)).truncate().min_w(0.0).grow(1.0))
        .child(place);
    let watchers = terminal.watching.iter().map(|m| (m.member_id.as_str(), m.name.as_str()));
    let driver = terminal.driver.as_ref().map(|d| d.member_id.as_str());
    if let Some(watching) = watching(watchers, seat.me.as_deref(), driver, seat.driving) {
        second = second.child(text(watching).key("terminal/watching").font(SMALL).color(color(MUTED)));
    }
    col()
        .key("terminal/bar")
        .w_full()
        .px(16.0)
        .pt(4.0)
        .pb(10.0)
        .gap(8.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], color(LINE))
        .child(first)
        .child(second)
}

/// The terminal's access level as you see it.
fn level<'a>(seat: &Seat<'a>) -> Level<'a> {
    let terminal = seat.terminal;
    Level {
        surface: Surface::Terminal,
        access: terminal.access,
        lowered_from: terminal.lowered_from,
        most_open: terminal.machine.as_ref().and_then(|m| m.most_open_access),
        machine: terminal.machine.as_ref().map(|m| m.name.as_str()),
        open_up: seat.starter() && !seat.offline,
        lower: seat.owns_machine() && !seat.offline,
        driving: seat.driving,
        driver: terminal.driver.as_ref().map(|d| d.name.as_str()),
    }
}

/// `.btn` with its icon before the label: `.pri` for the one thing to do, else `.sec2`.
pub(crate) fn with_icon(key: &str, label: &str, glyph: &'static rune::Icon, primary: bool) -> El {
    let (fill, hover, ink) = if primary { (PRIMARY, 0xffffff, ON_PRIMARY) } else { (HOVER, BUTTON_HOVER, TEXT) };
    let button = row()
        .key(key.to_owned())
        .role("button")
        .label(label)
        .focusable(true)
        .h(32.0)
        .pl(12.0)
        .pr(16.0)
        .gap(6.0)
        .center_y()
        .radius(99.0)
        .fill(color(fill))
        .hover_fill(color(hover))
        .child(icon(glyph, 16.0).color(color(ink)))
        .child(text(label).font(STRONG).color(color(ink)).a11y_hidden());
    // It only gives under a press once the caller adds one, so a disabled one stays still.
    pressable(button, false)
}

/// A shared screen, in the words its access levels use (components/WorkHead.tsx, `SURFACE`).
#[derive(Clone, Copy)]
pub(crate) enum Surface {
    Terminal,
    Space,
    Browser,
}

impl Surface {
    fn key(self) -> &'static str {
        match self {
            Surface::Terminal => "terminal",
            Surface::Space => "space",
            Surface::Browser => "browser",
        }
    }

    fn thing(self) -> &'static str {
        match self {
            Surface::Terminal => "the terminal",
            Surface::Space => "the screen",
            Surface::Browser => "the page",
        }
    }

    fn touch(self) -> &'static str {
        match self {
            Surface::Terminal => "type",
            Surface::Space => "click or type",
            Surface::Browser => "click or type",
        }
    }

    fn suggest(self) -> &'static str {
        match self {
            Surface::Terminal => "suggest commands",
            Surface::Space => "suggest actions",
            Surface::Browser => "suggest URLs",
        }
    }

    fn you_pick(self) -> &'static str {
        match self {
            Surface::Terminal => "you decide which to run",
            Surface::Space => "you decide",
            Surface::Browser => "you decide which to open",
        }
    }

    fn they_pick(self) -> &'static str {
        match self {
            Surface::Terminal => "decides which to run",
            Surface::Space => "decides",
            Surface::Browser => "decides which to open",
        }
    }

    fn keeps(self) -> &'static str {
        match self {
            Surface::Terminal => "Your keyboard stays on at every level.",
            Surface::Space => "Your mouse and keyboard stay on at every level.",
            Surface::Browser => "Your mouse and keyboard stay on at every level.",
        }
    }

    /// Who sets the most open level, and who else may lower it: a shared browser's are the team's
    /// (views/browser/BrowserPanel.tsx, `AccessSeg`).
    fn limit(self, machine: Option<&str>) -> String {
        match self {
            Surface::Browser => "This team allows shared browsers".into(),
            _ => format!("{} allows", machine.unwrap_or("This machine")),
        }
    }

    fn lowerer(self) -> &'static str {
        match self {
            Surface::Browser => "An admin",
            _ => "Whoever the machine belongs to",
        }
    }

    fn opener(self) -> &'static str {
        match self {
            Surface::Terminal => "whoever started this terminal",
            Surface::Space => "whoever shared this Space",
            Surface::Browser => "whoever started this browser",
        }
    }
}

/// A shared screen's access level, as one person sees it.
pub(crate) struct Level<'a> {
    pub surface: Surface,
    pub access: Access,
    pub lowered_from: Option<Access>,
    pub most_open: Option<Access>,
    pub machine: Option<&'a str>,
    /// Whoever started or shared it can open it up, to the machine's limit.
    pub open_up: bool,
    /// Whoever the machine belongs to can lower it.
    pub lower: bool,
    pub driving: bool,
    pub driver: Option<&'a str>,
}

/// The machine's own limit, for whoever may open the screen up.
pub(crate) fn cap(level: &Level) -> Option<String> {
    let most = level.most_open?;
    (level.open_up && most != Access::Open)
        .then(|| format!("{} allows up to {}.", level.machine.unwrap_or("This machine"), most.label()))
}

/// "Teammates can" and the level: a choice for whoever may open it up (up to the machine's limit)
/// and whoever the machine belongs to (only lower), plain words for everyone else
/// (components/WorkHead.tsx, `AccessControl`).
/// Who may do what, as a row of levels beside "Teammates can" in a view's bar. `in_panel` (a
/// shared browser's side panel, 368pt wide) lays the four levels out as a two by two grid that
/// fills the panel, under the label: on one line they ran past its edge, and wrapped they left
/// Take control alone on a second row.
pub(crate) fn access_control(level: &Level, set: fn(&mut Shell, Access), in_panel: bool) -> El {
    let key = level.surface.key();
    let label = text("Teammates can").font(SMALL).color(color(MUTED));
    let lowered = level.lowered_from.map(|was| {
        row()
            .key(format!("{key}/access/lowered"))
            .px(8.0)
            .py(2.0)
            .radius(99.0)
            .fill(color(HOVER))
            .child(text(format!("{}, was {}", level.access.label(), was.label())).font(SMALL).color(color(WAIT)))
    });
    if !level.open_up && !level.lower {
        return row()
            .key(format!("{key}/access"))
            .gap(6.0)
            .center_y()
            .child(label)
            .child(icon(access_icon(level.access), 14.0).color(color(TEXT)))
            .child(text(level.access.label()).key(format!("{key}/access/level")).font(STRONG).color(color(TEXT)))
            .children(lowered);
    }
    let limit = level.surface.limit(level.machine);
    let segments = Access::ALL.iter().map(|&choice| {
        let blocked = level.most_open.is_some_and(|most| choice > most);
        let allowed = level.open_up || (level.lower && choice <= level.access);
        let on = choice == level.access;
        let help = if blocked {
            format!("{limit} at most {}.", level.most_open.map_or("", Access::label))
        } else if !allowed {
            format!("Only {} can open it up. {} can lower it.", level.surface.opener(), level.surface.lowerer())
        } else {
            sentence(choice, level)
        };
        let tint = if on { TEXT } else if blocked || !allowed { FAINT } else { MUTED };
        let mut segment = row()
            .key(format!("{key}/access/{}", choice.word()))
            .role("radio")
            .label(choice.label())
            .help(help)
            .checked(on)
            .gap(6.0)
            .px(12.0)
            .py(5.0)
            .center_y()
            .radius(if in_panel { 9.0 } else { 99.0 })
            .child(icon(access_icon(choice), 14.0).color(color(tint)))
            .child(text(choice.label()).font(SEGMENT).color(color(tint)).a11y_hidden());
        if on {
            segment = segment.fill(color(CURRENT));
        } else if !blocked && allowed {
            segment = segment.focusable(true).hover_fill(color(HOVER)).on_press(move |s: &mut Shell| set(s, choice));
        } else {
            segment = segment.disabled(true);
        }
        segment
    });
    if in_panel {
        let grid = col()
            .role("radiogroup")
            .label("Teammates can")
            .w_full()
            .equal_columns(2)
            .gap(4.0)
            .padding(3.0)
            .radius(12.0)
            .fill(color(RAISED))
            .children(segments.map(|segment| segment.justify_center()));
        return col().key(format!("{key}/access")).w_full().gap(6.0).child(label).child(grid).children(lowered);
    }
    row()
        .key(format!("{key}/access"))
        .gap(8.0)
        .center_y()
        .child(label)
        // `.tabs`.
        .child(row().role("radiogroup").label("Teammates can").gap(4.0).padding(3.0).radius(99.0).fill(color(RAISED)).children(segments))
        .children(lowered)
}

fn access_icon(level: Access) -> &'static rune::Icon {
    match level {
        Access::Watch => &icons::EYE,
        Access::Suggest => &icons::BULB,
        Access::Drive => &icons::WHEEL,
        Access::Open => &icons::UNLOCK,
    }
}

/// What `choice` lets teammates do, said to the driver or to a teammate
/// (components/WorkHead.tsx, `accessSentence`).
fn sentence(choice: Access, level: &Level) -> String {
    let surface = level.surface;
    if level.driving {
        return match choice {
            Access::Watch => format!("Teammates can view {} only.", surface.thing()),
            Access::Suggest => format!("Teammates can {}, and {}.", surface.suggest(), surface.you_pick()),
            Access::Drive => "Teammates can ask for control.".into(),
            Access::Open => "Anyone can take control, one at a time.".into(),
        };
    }
    let driver = level.driver.unwrap_or("whoever is in control");
    match choice {
        Access::Watch => format!("View only. You can't {}.", surface.touch()),
        Access::Suggest => format!("You can {}, and {driver} {}.", surface.suggest(), surface.they_pick()),
        Access::Drive => format!("You can ask {driver} for control."),
        Access::Open => "You can take control, one at a time.".into(),
    }
}

/// The line under the control: the driver also hears that no level turns their own input off
/// (components/WorkHead.tsx, `accessLine`).
pub(crate) fn access_line(level: &Level) -> String {
    let said = sentence(level.access, level);
    if level.driving { format!("{said} {}", level.surface.keeps()) } else { said }
}

/// Who else has the screen open, from its watchers' ids and names (components/WorkHead.tsx,
/// `watchingText`). Nobody else watching while you're in control isn't said.
pub(crate) fn watching<'a>(
    watchers: impl Iterator<Item = (&'a str, &'a str)>,
    me: Option<&str>,
    driver: Option<&str>,
    driving: bool,
) -> Option<String> {
    let mut others: Vec<&str> = Vec::new();
    let mut seen: Vec<&str> = Vec::new();
    for (id, name) in watchers {
        if me == Some(id) || Some(id) == driver || seen.contains(&id) {
            continue;
        }
        seen.push(id);
        others.push(name);
    }
    let Some(first) = others.first() else {
        return (!driving).then(|| "You're watching".into());
    };
    let names = match others.len() {
        1 => (*first).to_owned(),
        2 => format!("{first} and {}", others[1]),
        n => format!("{first} and {} others", n - 1),
    };
    Some(match (driving, others.len()) {
        (true, 1) => format!("{names} is watching"),
        (true, _) => format!("{names} are watching"),
        (false, 1) => format!("You and {names} are watching"),
        (false, _) => format!("You, {names} are watching"),
    })
}

/// The header button for the side panel, with how many things wait there.
fn side_toggle(s: &Shell, open: &OpenTerminal, seat: &Seat) -> El {
    let waiting = waiting(open, seat);
    let shown = side_open(s);
    let mut toggle = button("terminal/side".into(), "Suggestions")
        .checked(shown)
        // The panel answers the press, so it lands on the next frame instead of sliding in.
        .on_press_tx(|s: &mut Shell, tx: &mut Tx| {
            let shown = side_open(s);
            if let Some(open) = &mut s.runs.terminal {
                open.side = Some(!shown);
            }
            tx.instant();
        });
    if waiting > 0 {
        toggle = toggle.gap(8.0).child(count(waiting));
    }
    if shown {
        toggle = toggle.fill(color(CURRENT));
    }
    toggle
}

/// Suggestions, and for the driver requests for control, waiting in the side panel.
fn waiting(open: &OpenTerminal, seat: &Seat) -> usize {
    if !seat.live {
        return 0;
    }
    open.suggestions.len() + if seat.driving { open.requests.len() } else { 0 }
}

/// Whether the terminal's side panel shows: as you last set it, else while something waits there.
pub(super) fn side_open(s: &Shell) -> bool {
    let (Some(open), Some(seat)) = (&s.runs.terminal, Seat::of(s)) else { return false };
    open.side.unwrap_or_else(|| waiting(open, &seat) > 0)
}

/// Whom the driver can hand the wheel to.
fn hand_off(s: &Shell, seat: &Seat) -> El {
    let heirs = seat.heirs(&s.runs.members);
    let mut list = row()
        .key("terminal/hand-off/list")
        .w_full()
        .px(16.0)
        .py(10.0)
        .gap(8.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], color(LINE))
        .child(text("Hand off to").font(SMALL).color(color(MUTED)));
    if heirs.is_empty() {
        return list.child(text("No one can take control at this access level.").font(SMALL).color(color(FAINT)));
    }
    for heir in heirs {
        let to = heir.member_id.clone();
        list = list.child(button(format!("terminal/hand-off/{to}"), &heir.name).on_press(move |s: &mut Shell| pass_wheel(s, &to)));
    }
    list
}

/// `.note`s over the screen: an offline machine, or how the terminal ended.
fn notes(seat: &Seat) -> Option<El> {
    let terminal = seat.terminal;
    let machine = terminal.machine.as_ref().map(|m| m.name.as_str());
    let said = if !seat.live {
        let mut said = if terminal.status == "failed" {
            match terminal.fail_reason.as_deref().and_then(fail_text) {
                Some(why) => format!("Failed to start: {why}"),
                None => "Failed to start.".into(),
            }
        } else {
            match machine {
                Some(name) => format!("Terminal ended ({} on {name}).", harness_label(&terminal.tool)),
                None => "Terminal ended.".into(),
            }
        };
        if seat.offline && let Some(name) = machine {
            said.push_str(&format!(" {name} is offline."));
        }
        said
    } else if seat.offline {
        format!("{} is offline. Input is paused until it reconnects.", machine.unwrap_or("Its machine"))
    } else {
        return None;
    };
    Some(
        row()
            .key("terminal/note")
            .mx(16.0)
            .mt(10.0)
            .px(12.0)
            .py(8.0)
            .radius(8.0)
            .fill(color(RAISED))
            .child(text(said).font(BODY).color(color(MUTED)).wrap().grow(1.0).min_w(0.0)),
    )
}

/// `.term`: the grid, under a bar that says whether your keys reach it.
fn screen(open: &OpenTerminal, seat: &Seat) -> El {
    let keyboard_on = seat.keyboard_on();
    let badge = if keyboard_on {
        "Keyboard on".to_owned()
    } else if !seat.live {
        "Keyboard off: ended".into()
    } else if seat.offline {
        "Keyboard off: machine offline".into()
    } else {
        match &seat.terminal.driver {
            Some(driver) => format!("Keyboard off: {} is in control", driver.name),
            None => "Keyboard off".into(),
        }
    };
    let dot = || el().size(8.0, 8.0).radius(4.0).fill(color(0x3a3a40));
    let bar = row()
        .key("terminal/screen/bar")
        .w_full()
        .h(22.0)
        .px(10.0)
        .gap(6.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], color(0x1d1d22))
        .child(dot())
        .child(dot())
        .child(dot())
        .child(el().grow(1.0))
        .child(icon(if keyboard_on { &icons::WHEEL } else { &icons::EYE }, 12.0).color(color(if keyboard_on { SPEAK } else { FAINT })))
        .child(text(badge).key("terminal/keyboard").font(SMALL).color(color(if keyboard_on { MUTED } else { FAINT })));
    let lines = open.screen.lines(seat.live).into_iter().enumerate().map(|(i, line)| {
        rich(line.text, line.spans).key(format!("terminal/row/{i}")).font(MONO).color(color(FOREGROUND)).h(MONO.line_height)
    });
    let probe = text(PROBE)
        .key("terminal/probe")
        .font(MONO)
        .absolute(0.0, 0.0)
        .opacity(0.0)
        .a11y_hidden()
        .on_layout(|s: &mut Shell, rect| measured(s, rect, PROBE.len() as f32));
    let grid = col()
        .key("terminal/screen")
        .role("textbox")
        .label("Terminal")
        .help(if keyboard_on { "Your keys go to the terminal." } else { "Watching. Your keys stay here." })
        .focusable(true)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .on_key(|s: &mut Shell, event, _| key(s, event))
        .on_layout(laid_out)
        .child(probe)
        .children(lines);
    col()
        .key("terminal/frame")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .padding(16.0)
        .child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .radius(8.0)
                .clip_rounded(8.0)
                .fill(color(BACKGROUND))
                .child(bar)
                .child(col().w_full().grow(1.0).min_h(0.0).px(12.0).py(10.0).child(grid)),
        )
}

/// The terminal's side panel: requests for control, suggested commands, the suggest form and who
/// typed what (views/TerminalView.tsx, `TerminalSide`).
pub fn side(s: &Shell) -> Option<El> {
    if !side_open(s) {
        return None;
    }
    let open = s.runs.terminal.as_ref()?;
    let seat = Seat::of(s)?;
    let head = row()
        .key("terminal/side/head")
        .w_full()
        .h(HEAD_HEIGHT)
        .pl(20.0)
        .pr(12.0)
        .gap(8.0)
        .center_y()
        .child(icon(&icons::BULB, 18.0).color(color(TEXT)))
        .child(text(if seat.live { "Suggestions" } else { "Activity" }).font(TITLE).color(color(TEXT)).grow(1.0))
        .child(icon_button("terminal/side/close", "Close suggestions", &icons::X, 28.0).on_press_tx(|s: &mut Shell, tx: &mut Tx| {
            if let Some(open) = &mut s.runs.terminal {
                open.side = Some(false);
            }
            tx.instant();
        }));
    let mut body = col()
        .key("terminal/side/body")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(20.0)
        .pb(20.0)
        .scroll(ScrollSpec { stick_bottom: false });
    if seat.driving && seat.live && !open.requests.is_empty() {
        body = body.child(title("Asking for control"));
        for request in &open.requests {
            let id = request.request_id.clone();
            let no = id.clone();
            body = body.child(
                col()
                    .key(format!("terminal/request/{id}"))
                    .w_full()
                    .gap(8.0)
                    .pb(12.0)
                    .child(text(format!("{} wants control", request.from.name)).font(BODY).color(color(TEXT)))
                    .child(
                        row()
                            .gap(8.0)
                            .child(primary(&format!("terminal/request/{id}/grant"), "Hand off").on_press(move |s: &mut Shell| answer_request(s, &id, true)))
                            .child(button(format!("terminal/request/{no}/deny"), "Not now").on_press(move |s: &mut Shell| answer_request(s, &no, false))),
                    ),
            );
        }
    }
    body = body.child(suggestions(open, &seat));
    if seat.live && !seat.driving {
        body = body.child(suggest_form(open, &seat));
    }
    body = body.child(typed(s, open));
    Some(
        col()
            .key("panel")
            .role("complementary")
            .label("Terminal controls")
            .w(PANEL_WIDTH)
            .h_full()
            .fill(color(SIDEBAR))
            .border_sides([0.0, 0.0, 0.0, 1.0], color(LINE))
            .child(head)
            .child(body),
    )
}

/// `.ptitle`.
pub(crate) fn title(said: &str) -> El {
    text(said).font(STRONG).color(color(TEXT)).mt(22.0).mx(2.0).mb(8.0)
}

fn code(said: &str) -> El {
    text(said).font(CODE).color(color(TEXT)).wrap()
}

fn suggestions(open: &OpenTerminal, seat: &Seat) -> El {
    let mut list = col().key("terminal/suggestions").w_full().child(title("Suggested commands"));
    if open.suggestions.is_empty() {
        return list.child(text("None waiting.").key("terminal/suggestions/none").font(BODY).color(color(FAINT)));
    }
    for suggestion in &open.suggestions {
        let id = suggestion.suggestion_id.clone();
        let editing = open.editing.as_ref().filter(|(editing, _)| *editing == id).map(|(_, edit)| edit);
        let mut item = col()
            .key(format!("terminal/suggestion/{id}"))
            .w_full()
            .gap(6.0)
            .py(10.0)
            .border_sides([0.0, 0.0, 1.0, 0.0], color(LINE))
            .child(text(format!("{} suggests", suggestion.from.name)).font(SMALL).color(color(MUTED)));
        item = item.child(match editing {
            Some(edit) => field(edit, &format!("terminal/suggestion/{id}/field"), "Command to send", true)
                .on_edit(edit_access(|s: &mut Shell| match s.runs.terminal.as_mut().and_then(|o| o.editing.as_mut()) {
                    Some((_, edit)) => edit,
                    None => &mut s.runs.dropped,
                }))
                .on_escape(|s: &mut Shell, _| {
                    if let Some(open) = &mut s.runs.terminal {
                        open.editing = None;
                    }
                }),
            None => code(&suggestion.command).key(format!("terminal/suggestion/{id}/command")),
        });
        if seat.driving {
            let (send, edit, dismiss) = (id.clone(), id.clone(), id.clone());
            let mut buttons = row().gap(8.0).pt(4.0);
            let mut send_button = primary(&format!("terminal/suggestion/{id}/send"), "Send");
            if seat.offline {
                send_button = send_button.disabled(true).help("The machine is offline, so this can't reach it.");
            } else {
                send_button = send_button.on_press(move |s: &mut Shell| send_suggestion(s, &send));
            }
            buttons = buttons.child(send_button);
            if editing.is_none() {
                buttons = buttons.child(button(format!("terminal/suggestion/{id}/edit"), "Edit").on_press(move |s: &mut Shell| edit_suggestion(s, &edit)));
            }
            buttons = buttons.child(button(format!("terminal/suggestion/{id}/dismiss"), "Dismiss").on_press(move |s: &mut Shell| dismiss_suggestion(s, &dismiss)));
            item = item.child(buttons);
            if seat.offline {
                item = item.child(text("The machine is offline. Send it once it's back.").font(SMALL).color(color(FAINT)));
            }
        } else {
            item = item.child(text("Only the person in control can send suggestions.").font(SMALL).color(color(FAINT)));
        }
        list = list.child(item);
    }
    list
}

/// `.input`: a one-line field.
pub(crate) fn field(edit: &rune::TextEdit, key: &str, label: &str, mono: bool) -> El {
    text_input(edit, if mono { BODY.mono() } else { BODY })
        .key(key.to_owned())
        .label(label)
        .w_full()
        .px(12.0)
        .py(9.0)
        .radius(8.0)
        .fill(color(RAISED))
        .color(color(TEXT))
        .caret(color(TEXT), color(FIELD_FOCUS))
}

/// The suggest form, for a teammate at Suggest or above.
fn suggest_form(open: &OpenTerminal, seat: &Seat) -> El {
    let can = seat.terminal.access >= Access::Suggest;
    let mut input = field(&open.suggest, "terminal/suggest/field", "Suggest a command", true)
        .placeholder(if can { "pnpm test" } else { "View only" }, color(FAINT));
    if can {
        input = input
            .on_edit(edit_access(|s: &mut Shell| match s.runs.terminal.as_mut() {
                Some(open) => &mut open.suggest,
                None => &mut s.runs.dropped,
            }))
            .on_submit(|s: &mut Shell, _| suggest(s));
    } else {
        input = input.disabled(true);
    }
    let mut send = with_icon("terminal/suggest", "Suggest", &icons::BULB, false);
    if can && !open.suggest.text.trim().is_empty() {
        send = send.on_press(suggest);
    } else {
        send = send.disabled(true);
    }
    let mut form = col().key("terminal/suggest-form").w_full().gap(8.0).child(title("Suggest a command")).child(input).child(row().child(send));
    if !can {
        form = form.child(text("Suggestions require Suggest access or higher.").key("terminal/suggest/hint").font(SMALL).color(color(FAINT)));
    }
    form
}

/// Who typed what, oldest first, as the screen shows it.
fn typed(s: &Shell, open: &OpenTerminal) -> El {
    let mut log = col().key("terminal/typed").w_full().child(title("Who typed what"));
    let groups: Vec<_> = group_typed(&open.typed)
        .into_iter()
        .filter(|entry| entry.kind.is_some() || !show_typed(&entry.data).is_empty())
        .collect();
    if groups.is_empty() {
        return log.child(text("Nothing typed yet.").font(BODY).color(color(FAINT)));
    }
    let me = super::me(s);
    let now = wall_ms();
    for (i, entry) in groups.iter().rev().enumerate() {
        let mine = me.as_deref() == Some(entry.by.member_id.as_str());
        let reply = entry.kind.as_deref() == Some("reply");
        let who = match (reply, mine) {
            (true, true) => "Your screen".to_owned(),
            (true, false) => format!("{}'s screen", entry.by.name),
            (false, true) => "You".to_owned(),
            (false, false) => entry.by.name.clone(),
        };
        let shown: String = if reply {
            entry.data.replace('\x1b', "⎋").replace('\x07', "")
        } else {
            show_typed(&entry.data)
        }
        .chars()
        .take(120)
        .collect();
        let mut line = row()
            .key(format!("terminal/typed/{i}"))
            .w_full()
            .py(4.0)
            .gap(8.0)
            .center_y()
            .child(text(format_time(entry.at, now)).font(SMALL).color(color(FAINT)))
            .child(text(who).font(WHO).color(color(TEXT)))
            .child(text(shown).key(format!("terminal/typed/{i}/data")).font(BODY.mono()).color(color(if reply { FAINT } else { TEXT })).truncate().min_w(0.0).grow(1.0));
        if let Some(by) = &entry.suggested_by {
            line = line.child(text(format!("from {}", by.name)).font(SMALL).color(color(MUTED)));
        }
        log = log.child(line);
    }
    log
}
