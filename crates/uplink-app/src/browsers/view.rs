//! The channel header's Browser button and the side panel it opens: the start form and the
//! channel's saved logins while no browser is live; while one is, who's in control and watching,
//! Open in browser, the address to open or suggest, requests for control, suggestions, the access
//! level and End.

use rune::{El, ScrollSpec, Tx, col, edit_access, el, icon, row, text};

use super::{
    Browser, Change, Connection, Keep, Logins, NAME_MAX, Panel, SavedLogin, answer_request, ask_for_wheel,
    dismiss_suggestion, end, end_text, forget, go, open_in_browser, open_suggestion, panel_open, pass_wheel, rename,
    set_access, set_keep, set_start_access, shown, start, start_with, take_wheel, toggle_panel,
};
use crate::icons;
use crate::inbox::{button, local, wall_ms};
use crate::look::{
    BODY, BUTTON_HOVER, CURRENT, FAINT, HEAD_HEIGHT, HOVER, LINE, LIVE, MUTED, PANEL_WIDTH, RAISED, SIDEBAR, SMALL,
    STRONG, TEXT, TITLE, WAIT, color, pressable, spinning,
};
use crate::runs::{Access, Level, Surface, access_control, access_line, field, primary, title, watching, with_icon};
use crate::shell::{Place, Shell, icon_button};

/// What Hyperbeam does with saved logins, in the words the app uses wherever forgetting comes up
/// (views/browser/SavedLogins.tsx, `FORGET_FACTS`).
const FORGET_FACTS: &str = "Saved logins are encrypted at Hyperbeam. Forgetting blocks future browsers from loading them and overwrites them with an empty session once active browsers end.";

/// The header's Browser button, in a team conversation: its lamp is lit while a browser is live
/// there (BrowserDock.tsx, `BrowserButton`).
pub fn actions(s: &Shell) -> Option<El> {
    let here = s.browsers.here.as_ref()?;
    if s.place != Place::Conversation || !s.chat.is_open(&here.channel_id) {
        return None;
    }
    let lit = here.live.as_ref().is_some_and(|live| !live.is_empty());
    let label = if lit { "Shared browser, live" } else { "Shared browser" };
    let on = panel_open(s);
    let mut glyph = el().size(16.0, 16.0).child(icon(&icons::BROWSER, 16.0).color(color(TEXT)));
    if lit {
        // A dot on the icon's corner, edged in the button's own fill to part it from the icon.
        glyph = glyph.child(
            el().key("browser/lamp")
                .absolute(11.0, -3.0)
                .size(8.0, 8.0)
                .radius(4.0)
                .fill(color(MUTED))
                .border(1.5, color(if on { CURRENT } else { HOVER })),
        );
    }
    Some(pressable(
        row()
            .key("browser/button")
            .role("button")
            .label(label)
            .help(label)
            .focusable(true)
            .checked(on)
            .h(32.0)
            .px(14.0)
            .gap(6.0)
            .center_y()
            .radius(99.0)
            .fill(color(if on { CURRENT } else { HOVER }))
            .hover_fill(color(BUTTON_HOVER))
            .on_press_tx(toggled)
            .child(glyph)
            .child(text("Browser").font(STRONG).color(color(TEXT)).a11y_hidden()),
        false,
    ))
}

/// Opens or closes the panel. It answers a press, so it lands on the next frame rather than
/// sliding in.
fn toggled(s: &mut Shell, tx: &mut Tx) {
    toggle_panel(s);
    tx.instant();
}

/// You, in the panel's team.
struct Seat<'a> {
    s: &'a Shell,
    panel: &'a Panel,
    me: Option<&'a str>,
    admin: bool,
    channel: String,
}

impl Seat<'_> {
    fn is(&self, member: &str) -> bool {
        self.me == Some(member)
    }

    fn most_open(&self) -> Access {
        self.panel.settings.as_ref().map_or(Access::Open, |s| s.most_open_access)
    }
}

/// The side panel (BrowserPanel.tsx, `BrowserPanel`).
pub fn panel(s: &Shell) -> El {
    let head = row()
        .key("browser/head")
        .w_full()
        .h(HEAD_HEIGHT)
        .pl(20.0)
        .pr(12.0)
        .gap(8.0)
        .center_y()
        .child(icon(&icons::BROWSER, 18.0).color(color(TEXT)))
        .child(text("Shared browser").font(TITLE).color(color(TEXT)).grow(1.0))
        .child(icon_button("browser/close", "Close browser", &icons::X, 28.0).on_press_tx(toggled));
    let mut body = col()
        .key("browser/body")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(20.0)
        .pb(20.0)
        .gap(12.0)
        .scroll(ScrollSpec { stick_bottom: false });
    if let Some(panel) = &s.browsers.panel {
        let me = s.teams.get(s.team).and_then(|team| team.me.as_deref());
        let seat = Seat {
            s,
            panel,
            me,
            admin: panel.admin(me),
            channel: s.chat.channel_name(&panel.channel_id).unwrap_or("this channel").to_owned(),
        };
        body = body.children(panel.problem.as_deref().map(|said| {
            text(said).key("browser/problem").font(SMALL).color(color(LIVE)).wrap().pt(8.0)
        }));
        let loaded = s.browsers.here.as_ref().is_some_and(|here| here.live.is_some());
        body = match (&panel.settings, shown(s)) {
            (Some(settings), _) if !settings.configured => body.child(not_configured(&settings.env_var, seat.admin)),
            (Some(_), Some(browser)) if loaded => body.children(live_browser(&seat, browser)),
            (Some(_), None) if loaded => body.child(start_form(&seat)).children(saved_logins(&seat)),
            _ => body,
        };
    }
    col()
        .key("panel")
        .role("complementary")
        .label("Shared browser")
        .w(PANEL_WIDTH)
        .h_full()
        .fill(color(SIDEBAR))
        .border_sides([0.0, 0.0, 0.0, 1.0], color(LINE))
        .child(head)
        .child(body)
}

fn said(key: &str, said: impl Into<String>) -> El {
    text(said.into()).key(key.to_owned()).font(BODY).color(color(MUTED)).wrap()
}

fn hint(key: &str, said: impl Into<String>) -> El {
    text(said.into()).key(key.to_owned()).font(SMALL).color(color(FAINT)).wrap()
}

fn label(said: &str) -> El {
    text(said).font(SMALL).color(color(MUTED))
}

/// `.note`, as a browser that ended here says why.
fn note(key: &str, said: String, warn: bool) -> El {
    row()
        .role("status")
        .w_full()
        .mt(12.0)
        .px(12.0)
        .py(8.0)
        .radius(8.0)
        .fill(color(RAISED))
        .child(text(said).key(key.to_owned()).font(BODY).color(color(if warn { WAIT } else { MUTED })).wrap().grow(1.0).min_w(0.0))
}

fn not_configured(env_var: &str, admin: bool) -> El {
    col()
        .key("browser/not-configured")
        .w_full()
        .pt(12.0)
        .gap(8.0)
        .child(title("Shared browsers aren't set up"))
        .child(said(
            "browser/not-configured/said",
            if admin {
                "Add your Hyperbeam API key to this team's Convex environment."
            } else {
                "Ask an admin to add a Hyperbeam API key to this team's Convex environment."
            },
        ))
        .child(text(format!("npx convex env set {env_var} <key>")).key("browser/not-configured/cmd").font(BODY.mono()).color(color(TEXT)).wrap())
        .child(hint("browser/not-configured/hint", "Hyperbeam's free tier includes 10,000 participant-minutes per month."))
}

/// A row of choices, one always picked (`.seg`).
fn segments(key: &str, label: &str, choices: Vec<El>) -> El {
    // Equal segments across the panel: a track sized to its words left an empty stretch beside it.
    let columns = choices.len().max(1);
    col()
        .key(key.to_owned())
        .role("radiogroup")
        .label(label)
        .w_full()
        .equal_columns(columns)
        .gap(4.0)
        .padding(3.0)
        .radius(99.0)
        .fill(color(RAISED))
        .children(choices.into_iter().map(|choice| choice.justify_center()))
}

/// Choices as many as the channel has (its saved logins, any number and up to 60 characters each):
/// they wrap in their track, as equal columns can't hold them.
fn wrapping_segments(key: &str, label: &str, choices: Vec<El>) -> El {
    row()
        .key(key.to_owned())
        .role("radiogroup")
        .label(label)
        .gap(4.0)
        .padding(3.0)
        .radius(16.0)
        .fill(color(RAISED))
        .flex_wrap()
        .children(choices)
}

fn segment(key: String, label: &str, on: bool) -> El {
    let mut segment = row()
        .key(key)
        .role("radio")
        .label(label)
        .checked(on)
        .px(12.0)
        .py(5.0)
        .center_y()
        .radius(99.0)
        .child(text(label).font(SMALL).color(color(if on { TEXT } else { MUTED })).a11y_hidden());
    if on {
        segment = segment.fill(color(CURRENT));
    } else {
        segment = segment.focusable(true).hover_fill(color(HOVER));
    }
    segment
}

/// The start form (BrowserPanel.tsx, `StartBrowser`).
fn start_form(seat: &Seat) -> El {
    let panel = seat.panel;
    let mut form = col().key("browser/start").w_full().gap(10.0);
    if let Some(said) = panel.ended.as_ref().and_then(end_text) {
        let failed = panel.ended.as_ref().is_some_and(|b| b.end_reason.as_deref() == Some("failed"));
        form = form.child(note("browser/ended", said, failed));
    }
    let access = panel.start_access();
    // You drive first, so the level speaks to the driver.
    let level = Level {
        surface: Surface::Browser,
        access,
        lowered_from: None,
        most_open: Some(seat.most_open()),
        machine: None,
        open_up: true,
        lower: false,
        driving: true,
        driver: None,
    };
    let url = field(&panel.start.url, "browser/start/url", "Open at", false)
        .placeholder("https://", color(FAINT))
        .on_edit(edit_access(|s: &mut Shell| match s.browsers.panel.as_mut() {
            Some(panel) => &mut panel.start.url,
            None => &mut s.browsers.dropped,
        }))
        .on_submit(|s: &mut Shell, _| start(s));
    let blocked = panel.start_blocked();
    let mut go = with_icon("browser/start/go", "Start browser", &icons::BROWSER, true);
    go = match blocked {
        Some(why) => go.disabled(true).opacity(0.5).help(why),
        None => go.on_press(start),
    };
    let idle = panel.settings.as_ref().map_or(0, |s| s.idle_minutes);
    form.child(title(&format!("Browse together in #{}", seat.channel)))
        .child(said("browser/start/said", "Everyone in this channel can watch. You start in control."))
        .child(col().w_full().gap(6.0).child(label("Open at")).child(url))
        .child(col().w_full().gap(6.0).child(access_control(&level, set_start_access, true)).child(hint("browser/start/access", access_line(&level))))
        .child(logins_picker(seat))
        .child(row().child(go))
        .child(hint("browser/start/hint", format!("It ends after {idle} minutes without input, or 5 minutes with nobody watching.")))
}

/// Which logins a new browser uses (SavedLogins.tsx, `LoginsPicker`).
fn logins_picker(seat: &Seat) -> El {
    let panel = seat.panel;
    let chosen = panel.start.logins;
    let kept: Vec<&SavedLogin> = panel.logins.iter().filter(|l| l.status == "kept").collect();
    let pick = |logins: Logins, key: &str, label: &str| {
        segment(format!("browser/logins/{key}"), label, chosen == logins).on_press(move |s: &mut Shell| {
            let Some(panel) = &mut s.browsers.panel else { return };
            if panel.start.logins == logins {
                return;
            }
            panel.start.logins = logins;
            panel.start.name = Default::default();
            panel.start.keep = Keep::default();
            panel.start.saved = panel.logins.iter().find(|l| l.status == "kept" && !l.in_use).map(|l| l.saved_login_id.clone());
        })
    };
    let mut saved = pick(Logins::Saved, "saved", "Use saved");
    if kept.is_empty() {
        // Still focusable, so its hint says why.
        saved = segment("browser/logins/saved".into(), "Use saved", false).disabled(true).help(format!("No saved logins in #{}.", seat.channel));
    }
    let mut picker = col()
        .key("browser/logins")
        .w_full()
        .gap(6.0)
        .child(label("Logins"))
        .child(segments("browser/logins/choice", "Logins", vec![
            pick(Logins::Temporary, "temporary", "Temporary"),
            pick(Logins::Keep, "keep", "Keep logins"),
            saved,
        ]));
    picker = match chosen {
        Logins::Temporary => picker.child(hint("browser/logins/hint", "Sign-ins aren't saved after this browser ends.")),
        Logins::Keep => {
            let name = field(&panel.start.name, "browser/logins/name", "Name", false)
                .placeholder("staging admin", color(FAINT))
                .max_len(NAME_MAX)
                .on_edit(edit_access(|s: &mut Shell| match s.browsers.panel.as_mut() {
                    Some(panel) => &mut panel.start.name,
                    None => &mut s.browsers.dropped,
                }))
                .on_submit(|s: &mut Shell, _| start(s));
            let keeps = Keep::ALL.iter().map(|&keep| {
                segment(format!("browser/logins/keep/{}", keep.word()), keep.label(), panel.start.keep == keep).on_press(move |s: &mut Shell| {
                    if let Some(panel) = &mut s.browsers.panel {
                        panel.start.keep = keep;
                    }
                })
            });
            picker
                .child(label("Name"))
                .child(name)
                .child(label("Keep for"))
                .child(segments("browser/logins/keep", "Keep for", keeps.collect()))
                .child(hint(
                    "browser/logins/hint",
                    format!("Saves cookies, passwords and history when the browser ends. Anyone in #{} can reuse them.", seat.channel),
                ))
        }
        Logins::Saved => {
            let choices = kept.iter().map(|login| {
                let id = login.saved_login_id.clone();
                let on = panel.start.saved.as_deref() == Some(id.as_str());
                let shown = if login.in_use { format!("{} (saving…)", login.name) } else { login.name.clone() };
                let choice = segment(format!("browser/logins/use/{id}"), &shown, on);
                if login.in_use {
                    choice.disabled(true)
                } else {
                    choice.on_press(move |s: &mut Shell| {
                        if let Some(panel) = &mut s.browsers.panel {
                            panel.start.saved = Some(id.clone());
                        }
                    })
                }
            });
            picker
                .child(wrapping_segments("browser/logins/use", "Saved logins", choices.collect()))
                .child(hint("browser/logins/hint", "New sign-ins are saved when the browser ends."))
        }
    };
    picker
}

/// "Nov 9" (SavedLogins.tsx, `day`).
fn day(ms: f64) -> String {
    local(ms).map_or_else(String::new, |at| at.strftime("%b %-d").to_string())
}

/// "Kept until Nov 9", or "Kept until someone forgets them" (SavedLogins.tsx, `keptText`).
fn kept_text(keep: Keep, expires_at: Option<f64>) -> String {
    match expires_at {
        Some(at) if keep != Keep::Forever => format!("Kept until {}", day(at)),
        _ => "Kept until someone forgets them".into(),
    }
}

/// "just now", "3m ago" (lib/format.ts, `agoText`), or past a week "on Nov 28, 4:51 AM".
fn ago_text(ms: f64, now_ms: f64) -> String {
    crate::inbox::ago_said(ms, now_ms)
}

/// The channel's saved logins, and what was forgotten lately (SavedLogins.tsx, `SavedLoginsList`).
fn saved_logins(seat: &Seat) -> Option<El> {
    let logins = &seat.panel.logins;
    if logins.is_empty() {
        return None;
    }
    let now = wall_ms();
    let mut list = col().key("browser/saved").w_full().child(title(&format!("Saved logins in #{}", seat.channel)));
    for login in logins.iter().filter(|l| l.status == "kept") {
        let id = login.saved_login_id.clone();
        let key = format!("browser/saved/{id}");
        let action = if login.in_use {
            row().key(format!("{key}/in-use")).px(8.0).py(2.0).radius(99.0).fill(color(HOVER)).child(text("In use").font(SMALL).color(color(MUTED)))
        } else {
            let start = id.clone();
            with_icon(&format!("{key}/start"), "Start with these", &icons::BROWSER, false).on_press(move |s: &mut Shell| start_with(s, &start))
        };
        let used = match login.last_used_at {
            Some(at) => format!(" Last used {}.", ago_text(at, now)),
            None => " Not used yet.".into(),
        };
        let mut item = col()
            .key(key.clone())
            .w_full()
            .gap(6.0)
            .py(10.0)
            .border_sides([0.0, 0.0, 1.0, 0.0], color(LINE))
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(icon(&icons::USER, 14.0).color(color(FAINT)))
                    .child(text(login.name.as_str()).key(format!("{key}/name")).font(STRONG).color(color(TEXT)).truncate().min_w(0.0).grow(1.0))
                    .child(action),
            )
            .child(hint(
                &format!("{key}/meta"),
                format!("{}. Saved by {}.{used}", kept_text(login.keep, login.expires_at), login.saved_by.name),
            ));
        if login.may_change(seat.me, seat.admin) {
            item = item.child(controls(seat.panel, &login.saved_login_id, &login.name));
        }
        list = list.child(item);
    }
    let forgotten: Vec<&SavedLogin> = logins.iter().filter(|l| l.status == "forgotten").collect();
    if !forgotten.is_empty() {
        list = list.child(title("Forgotten"));
        for login in forgotten {
            let key = format!("browser/forgotten/{}", login.saved_login_id);
            let when = login.forgotten_at.map(day).unwrap_or_default();
            let said = if login.forget_reason.as_deref() == Some("expired") {
                format!("Expired {when}.")
            } else {
                format!("Forgotten by {} on {when}.", login.forgotten_by.as_ref().map_or("someone", |m| m.name.as_str()))
            };
            list = list.child(
                col()
                    .key(key.clone())
                    .w_full()
                    .gap(4.0)
                    .py(8.0)
                    .child(
                        row()
                            .gap(8.0)
                            .center_y()
                            .child(icon(&icons::TRASH, 14.0).color(color(FAINT)))
                            .child(text(login.name.as_str()).font(STRONG).color(color(MUTED)).truncate()),
                    )
                    .child(hint(&format!("{key}/said"), said)),
            );
        }
    }
    Some(list.child(hint("browser/saved/facts", FORGET_FACTS).pt(8.0)))
}

/// Keep for, Rename and Forget, for whoever saved them or an admin; forgetting asks once more
/// (SavedLogins.tsx, `SavedLoginControls`).
fn controls(panel: &Panel, id: &str, name: &str) -> El {
    let key = format!("browser/saved/{id}");
    let changing = panel.changing.as_ref().filter(|(changing, _)| changing == id).map(|(_, change)| change);
    let bar = row().key(format!("{key}/controls")).w_full().gap(8.0).flex_wrap().center_y();
    let change = |change: fn(&str) -> Change| {
        let id = id.to_owned();
        let name = name.to_owned();
        move |s: &mut Shell| {
            if let Some(panel) = &mut s.browsers.panel {
                panel.changing = Some((id.clone(), change(&name)));
            }
        }
    };
    let cancel = |key: String| {
        button(key, "Cancel").on_press(|s: &mut Shell| {
            if let Some(panel) = &mut s.browsers.panel {
                panel.changing = None;
            }
        })
    };
    match changing {
        Some(Change::Rename(edit)) => {
            let (done, submit) = (id.to_owned(), id.to_owned());
            bar.child(
                field(edit, &format!("{key}/rename/field"), &format!("New name for {name}"), false)
                    .max_len(super::NAME_MAX)
                    .on_edit(edit_access(|s: &mut Shell| match s.browsers.panel.as_mut().and_then(|p| p.changing.as_mut()) {
                        Some((_, Change::Rename(edit))) => &mut **edit,
                        _ => &mut s.browsers.dropped,
                    }))
                    .on_submit(move |s: &mut Shell, _| rename(s, &submit)),
            )
            .child(button(format!("{key}/rename/save"), "Save").on_press(move |s: &mut Shell| rename(s, &done)))
            .child(cancel(format!("{key}/rename/cancel")))
        }
        Some(Change::Forget) => {
            let gone = id.to_owned();
            bar.role("group")
                .label(format!("Forget {name}"))
                .child(text(format!("Forget \u{201c}{name}\u{201d}?")).key(format!("{key}/forget/said")).font(BODY).color(color(TEXT)).grow(1.0))
                .child(button(format!("{key}/forget/yes"), "Forget").on_press(move |s: &mut Shell| forget(s, &gone)))
                .child(cancel(format!("{key}/forget/cancel")))
        }
        Some(Change::Keep) => {
            // Each restarts the clock from now, the one already picked too.
            let keeps = Keep::ALL.map(|keep| {
                let id = id.to_owned();
                let said = if keep == Keep::Forever { keep.label().to_owned() } else { format!("{} from now", keep.label()) };
                button(format!("{key}/keep/{}", keep.word()), &said).on_press(move |s: &mut Shell| set_keep(s, &id, keep))
            });
            bar.children(keeps).child(cancel(format!("{key}/keep/cancel")))
        }
        // Three buttons sharing the panel's width, as its other rows fill it.
        None => bar.child(
            col()
                .w_full()
                .equal_columns(3)
                .gap(8.0)
                .child(button(format!("{key}/keep"), "Keep for\u{2026}").justify_center().on_press(change(|_| Change::Keep)))
                .child(button(format!("{key}/rename"), "Rename").justify_center().on_press(change(|name| {
                    Change::Rename(Box::new(rune::TextEdit::new(name)))
                })))
                .child(with_icon(&format!("{key}/forget"), "Forget", &icons::TRASH, false).justify_center().on_press(change(|_| Change::Forget))),
        ),
    }
}

/// The live browser (BrowserPanel.tsx, `LiveBrowser`).
fn live_browser(seat: &Seat, browser: &Browser) -> Vec<El> {
    let driving = seat.is(&browser.driver.member_id);
    let starter = seat.is(&browser.started_by.member_id);
    let mut parts = vec![bar(seat, browser, driving), live_logins(seat, browser), stage(seat, browser, driving)];
    parts.push(address(seat, browser, driving));
    if driving && !seat.panel.requests.is_empty() {
        parts.push(requests(seat));
    }
    if !seat.panel.suggestions.is_empty() {
        parts.push(suggestions(seat, driving));
    }
    let level = Level {
        surface: Surface::Browser,
        access: browser.access,
        lowered_from: browser.lowered_from,
        most_open: Some(seat.most_open()),
        machine: None,
        open_up: starter && browser.status == "live",
        // An admin can lower anyone's browser.
        lower: seat.admin && browser.status == "live",
        driving,
        driver: Some(browser.driver.name.as_str()),
    };
    parts.push(wheel_and_end(seat, browser, &level, driving, starter));
    if seat.panel.hand_off && driving {
        parts.push(hand_off(seat, browser));
    }
    parts.push(hint("browser/foot", format!("{} It ends after {} minutes without input.", access_line(&level), browser.idle_minutes)));
    parts
}

/// Who's in control, and how your connection is or who's watching.
fn bar(seat: &Seat, browser: &Browser, driving: bool) -> El {
    let said = if driving { "You're in control".to_owned() } else { format!("{} is in control", browser.driver.name) };
    let pill = row()
        .key("browser/driver")
        .role("status")
        .label("In control")
        .h(28.0)
        .pl(8.0)
        .pr(12.0)
        .gap(6.0)
        .center_y()
        .radius(99.0)
        .fill(color(if driving { CURRENT } else { RAISED }))
        .child(icon(&icons::WHEEL, 16.0).color(color(TEXT)))
        .child(text(said).key("browser/driver/said").font(STRONG).color(color(TEXT)).truncate());
    let connection = viewing(seat, browser).map(|v| &v.connection);
    let status = match connection {
        _ if browser.status == "starting" => Some("Connecting…"),
        Some(Connection::Lost(_)) => Some("Connection lost"),
        Some(Connection::Joining | Connection::Connecting | Connection::Reconnecting) => Some("Connecting…"),
        _ => None,
    };
    let side = match status {
        Some(status) => Some(text(status).key("browser/connection").role("status").font(SMALL).color(color(MUTED))),
        None => {
            let watchers = browser.watching.iter().map(|m| (m.member_id.as_str(), m.name.as_str()));
            watching(watchers, seat.me, Some(&browser.driver.member_id), driving)
                .map(|said| text(said).key("browser/watching").font(SMALL).color(color(MUTED)))
        }
    };
    row().key("browser/bar").w_full().pt(12.0).gap(8.0).center_y().child(pill).child(el().grow(1.0)).children(side)
}

/// The page open in the system browser, if it's this browser's.
fn viewing<'a>(seat: &Seat<'a>, browser: &Browser) -> Option<&'a super::Viewing> {
    seat.s.browsers.viewing.as_ref().filter(|v| v.browser_id == browser.browser_id)
}

/// Which saved logins the live browser saves to (SavedLogins.tsx, `LiveLogins`).
fn live_logins(seat: &Seat, browser: &Browser) -> El {
    let line = |said: String, glyph: &'static rune::Icon, tint: u32| {
        row()
            .key("browser/live-logins")
            .w_full()
            .gap(6.0)
            .child(icon(glyph, 14.0).color(color(tint)))
            .child(text(said).key("browser/live-logins/said").font(SMALL).color(color(tint)).wrap().grow(1.0).min_w(0.0))
    };
    let Some(login) = &browser.saved_login else {
        return line("Temporary session. Sign-ins aren't saved.".into(), &icons::USER, MUTED);
    };
    if login.status == "forgotten" {
        return line(
            format!("\u{201c}{}\u{201d} was forgotten. This session continues, but logins won't be reused.", login.name),
            &icons::ALERT,
            WAIT,
        );
    }
    let said = format!("Saving logins to {} when it ends. {}.", login.name, kept_text(login.keep, login.expires_at));
    let mut block = col().w_full().gap(6.0).child(line(said, &icons::USER, MUTED));
    let row = seat.panel.logins.iter().find(|l| l.saved_login_id == login.saved_login_id);
    if row.is_some_and(|row| row.may_change(seat.me, seat.admin)) {
        block = block.child(controls(seat.panel, &login.saved_login_id, &login.name));
    }
    block
}

/// Where the page itself would be: it opens in the system browser, and this says how it's doing
/// there (BrowserPanel.tsx, `StageStatus`).
fn stage(seat: &Seat, browser: &Browser, driving: bool) -> El {
    let mut stage = col().key("browser/stage").role("status").w_full().padding(16.0).gap(10.0).radius(8.0).fill(color(RAISED));
    if browser.status == "starting" {
        return stage.child(
            row()
                .gap(8.0)
                .center_y()
                .child(spinning(icon(&icons::LOADING, 16.0).color(color(MUTED))))
                .child(said("browser/stage/said", "Starting browser…")),
        );
    }
    let connection = viewing(seat, browser).map(|v| &v.connection);
    let (glyph, line) = match connection {
        Some(Connection::Closing(ms)) => {
            let seconds = (ms / 1000).max(1);
            (&icons::CLOCK, format!("Ends in {seconds} seconds unless someone uses it."))
        }
        Some(Connection::Lost(problem)) => (&icons::ALERT, problem.clone()),
        Some(Connection::Joining | Connection::Connecting | Connection::Reconnecting) => (&icons::LOADING, "Connecting…".into()),
        _ if driving => (&icons::WHEEL, "You're in control.".into()),
        _ => (&icons::EYE, format!("You're watching. Only {}'s input reaches the page.", browser.driver.name)),
    };
    let tint = if matches!(connection, Some(Connection::Closing(_))) { WAIT } else { MUTED };
    // Only the loading mark turns: it says the wait is live, the other marks say where things are.
    let waiting = matches!(connection, Some(Connection::Joining | Connection::Connecting | Connection::Reconnecting));
    let mark = icon(glyph, 16.0).color(color(tint));
    stage = stage.child(
        row()
            .w_full()
            .gap(8.0)
            .child(if waiting { spinning(mark) } else { mark })
            .child(text(line).key("browser/stage/said").font(BODY).color(color(tint)).wrap().grow(1.0).min_w(0.0)),
    );
    let open = match connection {
        None => with_icon("browser/open", "Open in browser", &icons::EXTERNAL_LINK, true),
        Some(Connection::Lost(_)) => button("browser/open".into(), "Reconnect"),
        // Its tab is open: this opens it afresh, as a ticket works once.
        Some(_) => with_icon("browser/open", "Open in browser", &icons::EXTERNAL_LINK, false),
    };
    stage.child(row().child(open.on_press(open_in_browser)))
}

/// The address to open, or suggest to whoever is in control (BrowserPanel.tsx, `UrlRow`).
fn address(seat: &Seat, browser: &Browser, driving: bool) -> El {
    let can = (driving || browser.access >= Access::Suggest) && browser.status == "live";
    let (placeholder, verb) = if driving {
        ("Enter a URL".to_owned(), "Open")
    } else if browser.access >= Access::Suggest {
        ("Suggest a URL".to_owned(), "Suggest")
    } else {
        (format!("View only ({})", browser.access.label()), "Suggest")
    };
    let edit = &seat.panel.address;
    let mut input = field(edit, "browser/address", if driving { "Open a URL" } else { "Suggest a URL" }, false)
        .placeholder(placeholder, color(FAINT));
    let mut send = button("browser/address/go".into(), verb);
    if can {
        input = input
            .on_edit(edit_access(|s: &mut Shell| match s.browsers.panel.as_mut() {
                Some(panel) => &mut panel.address,
                None => &mut s.browsers.dropped,
            }))
            .on_submit(move |s: &mut Shell, _| go(s, driving));
        send = if edit.text.trim().is_empty() { send.disabled(true) } else { send.on_press(move |s: &mut Shell| go(s, driving)) };
    } else {
        input = input.disabled(true);
        send = send.disabled(true);
    }
    row()
        .key("browser/url")
        .w_full()
        .gap(8.0)
        .center_y()
        .child(icon(&icons::LINK, 16.0).color(color(MUTED)))
        .child(input.grow(1.0).min_w(0.0))
        .child(send)
}

/// Requests for control, for whoever is in control.
fn requests(seat: &Seat) -> El {
    let mut list = col().key("browser/requests").role("group").label("Control requests").w_full().gap(8.0);
    for request in &seat.panel.requests {
        let id = request.request_id.clone();
        let no = id.clone();
        list = list.child(
            row()
                .key(format!("browser/request/{id}"))
                .w_full()
                .gap(8.0)
                .center_y()
                .child(text(format!("{} asks for control", request.from.name)).font(BODY).color(color(TEXT)).grow(1.0).min_w(0.0))
                .child(primary(&format!("browser/request/{id}/grant"), "Hand off").on_press(move |s: &mut Shell| answer_request(s, &id, true)))
                .child(button(format!("browser/request/{no}/deny"), "Not now").on_press(move |s: &mut Shell| answer_request(s, &no, false))),
        );
    }
    list
}

/// URLs suggested to whoever is in control: Open or Dismiss for them, who suggested it for others.
fn suggestions(seat: &Seat, driving: bool) -> El {
    let mut list = col().key("browser/suggestions").role("group").label("Suggested URLs").w_full().child(title("Suggested"));
    for suggestion in &seat.panel.suggestions {
        let id = suggestion.suggestion_id.clone();
        let mut item = row()
            .key(format!("browser/suggestion/{id}"))
            .w_full()
            .gap(8.0)
            .py(6.0)
            .center_y()
            .child(text(suggestion.url.as_str()).key(format!("browser/suggestion/{id}/url")).font(BODY).color(color(TEXT)).truncate().help(suggestion.url.clone()).min_w(0.0).grow(1.0));
        if driving {
            let (open, dismiss) = (id.clone(), id.clone());
            item = item
                .child(button(format!("browser/suggestion/{id}/open"), "Open").on_press(move |s: &mut Shell| open_suggestion(s, &open)))
                .child(
                    icon_button(&format!("browser/suggestion/{id}/dismiss"), &format!("Dismiss {}", suggestion.url), &icons::X, 28.0)
                        .on_press(move |s: &mut Shell| dismiss_suggestion(s, &dismiss)),
                );
        } else {
            let from = if seat.is(&suggestion.from.member_id) { "Waiting for whoever is in control" } else { suggestion.from.name.as_str() };
            item = item.child(text(from).font(SMALL).color(color(MUTED)));
        }
        list = list.child(item);
    }
    list
}

/// The access level, the wheel's button and End (BrowserPanel.tsx, `LiveBrowser`'s controls and
/// `WheelButton`).
fn wheel_and_end(seat: &Seat, browser: &Browser, level: &Level, driving: bool, starter: bool) -> El {
    let mut controls = row().key("browser/controls").gap(8.0).flex_wrap().center_y();
    if browser.status == "live" {
        if driving {
            controls = controls.child(with_icon("browser/hand-off", "Hand off", &icons::WHEEL, false).checked(seat.panel.hand_off).on_press(|s: &mut Shell| {
                if let Some(panel) = &mut s.browsers.panel {
                    panel.hand_off = !panel.hand_off;
                }
            }));
        } else if browser.access == Access::Open || (starter && browser.access != Access::Drive) {
            controls = controls.child(with_icon("browser/take", "Take control", &icons::WHEEL, true).on_press(take_wheel));
        } else if browser.access == Access::Drive {
            let asked = seat.panel.requests.iter().any(|r| seat.is(&r.from.member_id));
            controls = controls.child(if asked {
                with_icon("browser/ask", "Asked for control", &icons::WHEEL, false).disabled(true)
            } else {
                with_icon("browser/ask", "Ask for control", &icons::WHEEL, false).on_press(ask_for_wheel)
            });
        }
    }
    if starter || driving || seat.admin {
        controls = if seat.panel.confirm_end {
            controls
                .child(
                    row()
                        .key("browser/end/confirm")
                        .role("group")
                        .label("End this browser for everyone?")
                        .gap(8.0)
                        .center_y()
                        .child(text("End for everyone?").font(BODY).color(color(TEXT)))
                        .child(with_icon("browser/end/yes", "End browser", &icons::STOP, false).on_press(end))
                        .child(button("browser/end/cancel".into(), "Cancel").on_press(|s: &mut Shell| {
                            if let Some(panel) = &mut s.browsers.panel {
                                panel.confirm_end = false;
                            }
                        })),
                )
        } else {
            controls.child(with_icon("browser/end", "End", &icons::STOP, false).on_press(|s: &mut Shell| {
                if let Some(panel) = &mut s.browsers.panel {
                    panel.confirm_end = true;
                }
            }))
        };
    }
    col().key("browser/access-bar").w_full().gap(10.0).pt(4.0).child(access_control(level, set_access, true)).child(controls)
}

/// Whom the driver can hand control to: below Ask for control, only back to whoever started it.
fn hand_off(seat: &Seat, browser: &Browser) -> El {
    let heirs: Vec<_> = seat
        .panel
        .members
        .iter()
        .filter(|m| !seat.is(&m.member_id))
        .filter(|m| browser.access >= Access::Drive || m.member_id == browser.started_by.member_id)
        .collect();
    let mut list = row()
        .key("browser/hand-off/list")
        .w_full()
        .gap(8.0)
        .flex_wrap()
        .center_y()
        .child(label("Hand off to"));
    if heirs.is_empty() {
        return list.child(hint("browser/hand-off/none", "No one can take control at this access level."));
    }
    for heir in heirs {
        let to = heir.member_id.clone();
        list = list.child(button(format!("browser/hand-off/{to}"), &heir.name).on_press(move |s: &mut Shell| pass_wheel(s, &to)));
    }
    list
}
