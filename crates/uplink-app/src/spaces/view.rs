//! A Space in the main view: who's in control in its header, the access bar with the wheel's
//! controls, then its screen, which opens in the browser. Its side panel holds requests for
//! control, suggestions, who did what, and the Space itself.

use rune::{El, ScrollSpec, Span, TextStyle, Tx, col, edit_access, el, icon, rich, row, text};

use super::{
    Reach, Seat, answer_request, answer_suggestion, ask_for_wheel, close_space, describe, os_label,
    pass_wheel, retry, set_access, stop_sharing, suggest, take_wheel, action_fail_text, view_fail_text,
};
use crate::icons;
use crate::inbox::{button, count, format_time, wall_ms};
use crate::look::{
    BODY, CURRENT, FAINT, HEAD_HEIGHT, LINE, LIVE, MUTED, PANEL_WIDTH, RAISED, SIDEBAR, SMALL, STRONG, TEXT, TITLE, color,
    spinning,
};
use crate::runs::{
    Access, BACKGROUND, FAILED, Level, Surface, access_control, access_line, cap, field, primary, title, watching,
    with_icon,
};
use crate::shell::{Shell, icon_button, nav};

/// `.space-state h2`: 20 px at 700, on 26 px lines.
const HEADING: TextStyle = TextStyle::new(20.0, 700.0).lh(26.0);
/// `.space-input-strip .kb-badge`: 13 px on 18 px lines.
const BADGE: TextStyle = TextStyle::new(13.0, 400.0).lh(18.0);
const WHO: TextStyle = TextStyle { weight: 500.0, ..BODY };

/// What the screen area shows (views/SpaceView.tsx, `Stage`).
enum Stage<'a> {
    Opening(Option<&'static str>),
    /// The view's link on loopback, and whether your input reaches the Space.
    Ready(&'a str, bool),
    Unreachable,
    Failed(String),
    Ended,
    Stopped(&'a str),
}

/// The header's start: Back, the Space's name and who's in control.
pub fn head(s: &Shell) -> (Option<El>, Option<El>) {
    let space = s.spaces.open.as_ref().and_then(|open| open.space.as_ref());
    let start = row()
        .key("space/head")
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .child(icon_button("space/back", "Back", &icons::CHEVRON_LEFT, 28.0).on_press_tx(nav(close_space)))
        .child(icon(&icons::COMPUTER, 18.0).color(color(TEXT)))
        .child(text(space.map_or("Space", |s| s.name.as_str())).key("main/title").font(TITLE).color(color(TEXT)).truncate().min_w(0.0))
        .children(Seat::of(s).map(|seat| driver_pill(&seat)));
    (Some(start), None)
}

/// Who's in control, or how the Space ended (components/WorkHead.tsx, `DriverPill`).
fn driver_pill(seat: &Seat) -> El {
    let (glyph, said, tint) = if seat.live {
        let said = match &seat.space.driver {
            Some(_) if seat.driving => "You're in control".to_owned(),
            Some(driver) => format!("{} is in control", driver.name),
            None => "Nobody is in control".to_owned(),
        };
        (&icons::WHEEL, said, TEXT)
    } else if seat.space.status == "failed" {
        (&icons::X, "Didn't start".to_owned(), FAILED)
    } else {
        (&icons::STOP, "Ended".to_owned(), MUTED)
    };
    row()
        .key("space/driver")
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
        .child(text(said).key("space/driver/said").font(STRONG).color(color(tint)).truncate())
}

/// The main view's body: the bar, any notes, then the screen.
pub fn view(s: &Shell) -> El {
    let body = col().key("space").w_full().h_full().min_h(0.0);
    let Some(open) = &s.spaces.open else { return body };
    let Some(seat) = Seat::of(s) else {
        return body.children(open.problem.as_deref().map(problem)).child(stage(None, &Stage::Opening(None)));
    };
    let mut body = body;
    if seat.live {
        body = body.child(bar(s, &seat)).children(open.hand_off.then(|| hand_off(&seat)));
        if seat.offline {
            let machine = seat.space.machine.as_ref().map_or("Its machine", |m| m.name.as_str());
            body = body.child(note(format!("{machine} is offline, so this Space can't be reached until its bridge is back.")));
        }
    }
    body.children(open.problem.as_deref().map(problem)).child(stage(Some(&seat), &stage_of(&seat)))
}

fn problem(said: &str) -> El {
    text(said).key("space/problem").font(SMALL).color(color(LIVE)).wrap().px(16.0).pt(8.0)
}

/// `.note`, over the screen.
fn note(said: String) -> El {
    row()
        .key("space/note")
        .mx(16.0)
        .mt(10.0)
        .px(12.0)
        .py(8.0)
        .radius(8.0)
        .fill(color(RAISED))
        .child(text(said).font(BODY).color(color(MUTED)).wrap().grow(1.0).min_w(0.0))
}

fn stage_of<'a>(seat: &Seat<'a>) -> Stage<'a> {
    let open = seat.open;
    if !seat.live {
        return Stage::Ended;
    }
    if !seat.running {
        return Stage::Stopped(&seat.space.power);
    }
    let view = open.view.as_ref();
    if let Some(view) = view.filter(|v| v.status == "failed") {
        return Stage::Failed(view_fail_text(view.fail_reason.as_deref().unwrap_or("unknown")).to_owned());
    }
    if let Some(refused) = &open.view_refused {
        return Stage::Failed(refused.clone());
    }
    match open.forward.as_ref().map(|f| &f.reach) {
        Some(Reach::Unreachable) => Stage::Unreachable,
        Some(Reach::Ready(url)) => Stage::Ready(url, view.is_some_and(|v| v.interactive)),
        _ => Stage::Opening(
            view.filter(|v| v.closed_reason.as_deref() == Some("wheel_moved")).map(|_| "Control changed. Reopening Space…"),
        ),
    }
}

/// `.space-stage`: the screen's place. A ready view opens in the browser; until then it says why
/// not, on the panel's own surface rather than a black screen.
fn stage(seat: Option<&Seat>, stage: &Stage) -> El {
    let machine = seat.and_then(|seat| seat.space.machine.as_ref()).map_or("its machine", |m| m.name.as_str());
    let mut state = col().key("space/state").role("status").max_w(420.0).padding(24.0).gap(12.0).items_center();
    let ready = matches!(stage, Stage::Ready(..));
    let heading = |said: String| text(said).key("space/state/title").font(HEADING).color(color(TEXT)).wrap();
    let said = |said: String| text(said).key("space/state/said").font(BODY).color(color(MUTED)).wrap();
    let try_again = || button("space/retry".into(), "Try again").on_press(retry);
    state = match stage {
        Stage::Opening(note) => state
            .child(spinning(icon(&icons::LOADING, 20.0).color(color(MUTED))))
            .child(heading("Opening Space…".into()))
            .children(note.map(|note| said(note.into()))),
        Stage::Ready(url, interactive) => {
            let url = (*url).to_owned();
            let line = if *interactive {
                "You're in control there: your mouse and keyboard reach the Space.".to_owned()
            } else {
                match seat.and_then(|seat| seat.space.driver.as_ref()) {
                    Some(driver) => format!("You can watch there while {} is in control.", driver.name),
                    None => "You can watch there.".to_owned(),
                }
            };
            state
                .child(icon(&icons::COMPUTER, 20.0).color(color(MUTED)))
                .child(heading("Opens in your browser".into()))
                .child(said(format!("{line} Leaving this screen closes it there too.")))
                .child(with_icon("space/open", "Open in browser", &icons::EXTERNAL_LINK, true).on_press_tx(move |_: &mut Shell, tx| {
                    // A browser that can't be opened leaves the button to try again.
                    let _ = tx.open_url(&url);
                }))
        }
        Stage::Unreachable => state
            .child(icon(&icons::ALERT, 20.0).color(color(MUTED)))
            .child(heading("Space unreachable".into()))
            .child(rich(
                format!("Can't reach {machine}. Connect to the same network or Tailscale."),
                vec![Span::new(12, 12 + machine.len()).mono()],
            ).key("space/state/said").font(BODY).color(color(MUTED)).wrap())
            .child(try_again()),
        Stage::Failed(reason) => state
            .child(icon(&icons::ALERT, 20.0).color(color(MUTED)))
            .child(heading("Space didn't open".into()))
            .child(said(format!("Couldn't open Space: {}.", reason.trim().trim_end_matches('.'))))
            .child(try_again()),
        Stage::Ended => state.child(icon(&icons::STOP, 20.0).color(color(MUTED))).child(heading("Space no longer shared".into())),
        Stage::Stopped(power) => {
            let at = 14 + power.len() + 4;
            state
                .child(icon(&icons::STOP, 20.0).color(color(MUTED)))
                .child(heading(format!("Space {power}")))
                .child(rich(
                    format!("This Space is {power} on {machine}. It appears here once started."),
                    vec![Span::new(at, at + machine.len()).mono()],
                ).key("space/state/said").font(BODY).color(color(MUTED)).wrap())
        }
    };
    let mut screen = col()
        .key("space/stage")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .radius(8.0)
        .clip_rounded(8.0)
        .fill(color(if ready { BACKGROUND } else { SIDEBAR }))
        .child(col().w_full().grow(1.0).min_h(0.0).center().child(state));
    if ready && let Some(seat) = seat {
        screen = screen.child(badge(seat));
    }
    col().key("space/frame").w_full().grow(1.0).min_h(0.0).padding(16.0).child(screen)
}

/// `.space-input-strip`: whether your mouse and keyboard reach the Space.
fn badge(seat: &Seat) -> El {
    let said = if seat.driving {
        "Input on".to_owned()
    } else {
        match &seat.space.driver {
            Some(driver) => format!("Watching: {} is in control", driver.name),
            None => "Watching".to_owned(),
        }
    };
    let (border, ink) = if seat.driving { (0x8f939b, 0xebecee) } else { (0x2a2d31, 0xc3c6cc) };
    row()
        .w_full()
        .h(36.0)
        .px(14.0)
        .justify_end()
        .center_y()
        .child(
            row()
                .key("space/input")
                .role("status")
                .h(28.0)
                .px(10.0)
                .gap(6.0)
                .center_y()
                .radius(99.0)
                .fill(color(0x0f1012))
                .border(1.0, color(border))
                .child(icon(if seat.driving { &icons::WHEEL } else { &icons::EYE }, 14.0).color(color(ink)))
                .child(text(said).key("space/input/said").font(BADGE).color(color(ink))),
        )
}

/// The Space's access level as you see it.
fn level<'a>(seat: &Seat<'a>) -> Level<'a> {
    let space = seat.space;
    Level {
        surface: Surface::Space,
        access: space.access,
        lowered_from: space.lowered_from,
        most_open: space.machine.as_ref().and_then(|m| m.most_open_access),
        machine: space.machine.as_ref().map(|m| m.name.as_str()),
        open_up: seat.sharer() && !seat.offline,
        lower: seat.owns_machine() && !seat.offline,
        driving: seat.driving,
        driver: space.driver.as_ref().map(|d| d.name.as_str()),
    }
}

/// The bar: what teammates can do and the wheel's controls, then what the level means, where the
/// Space runs and who's watching.
fn bar(s: &Shell, seat: &Seat) -> El {
    let space = seat.space;
    let open = seat.open;
    let mut controls = row().key("space/controls").gap(8.0).center_y();
    if !seat.offline {
        if seat.driving {
            controls = controls.child(button("space/hand-off".into(), "Hand off").checked(open.hand_off).on_press(|s: &mut Shell| {
                if let Some(open) = &mut s.spaces.open {
                    open.hand_off = !open.hand_off;
                }
            }));
        } else if seat.can_take() {
            controls = controls.child(with_icon("space/take", "Take control", &icons::WHEEL, true).on_press(take_wheel));
        } else if space.access == Access::Drive {
            controls = controls.child(if seat.asked() {
                button("space/ask".into(), "Asked for control")
            } else {
                with_icon("space/ask", "Ask for control", &icons::HAND, true).on_press(ask_for_wheel)
            });
        }
    }
    let side = side_open(s);
    // With the panel folded, stopping the share stays one click away in the bar.
    if !side && (seat.sharer() || seat.owns_machine()) {
        controls = controls.child(with_icon("space/stop", "Stop sharing", &icons::STOP, false).on_press(stop_sharing));
    }
    let waiting = seat.waiting();
    // The panel answers the press, so it lands on the next frame instead of sliding in.
    let mut toggle = button("space/side".into(), "Suggestions").checked(side).on_press_tx(|s: &mut Shell, tx: &mut Tx| {
        let shown = side_open(s);
        if let Some(open) = &mut s.spaces.open {
            open.side = Some(!shown);
        }
        tx.instant();
    });
    if waiting > 0 {
        toggle = toggle.gap(8.0).child(count(waiting));
    }
    if side {
        toggle = toggle.fill(color(CURRENT));
    }
    controls = controls.child(toggle);
    let level = level(seat);
    // At the smallest window the controls fold under the access levels instead of running off.
    let first = row().w_full().gap(10.0).flex_wrap().center_y().child(access_control(&level, set_access, false)).child(el().grow(1.0)).child(controls);
    let os = space.os.as_deref().map_or("Space", os_label);
    let machine = space.machine.as_ref().map(|m| m.name.as_str());
    let mut place = rich(
        match machine {
            Some(name) => format!("{os} on {name}"),
            None => os.to_owned(),
        },
        machine.map_or_else(Vec::new, |name| vec![Span::new(os.len() + 4, os.len() + 4 + name.len()).mono()]),
    )
    .key("space/where")
    .font(SMALL)
    .color(color(MUTED));
    if let Some(cap) = cap(&level) {
        place = place.help(cap);
    }
    let mut second = row()
        .w_full()
        .gap(12.0)
        .center_y()
        .child(text(access_line(&level)).key("space/access/line").font(SMALL).color(color(FAINT)).truncate().min_w(0.0).grow(1.0))
        .child(place);
    let watchers = space.watching.iter().map(|m| (m.member_id.as_str(), m.name.as_str()));
    let driver = space.driver.as_ref().map(|d| d.member_id.as_str());
    if let Some(watching) = watching(watchers, seat.me.as_deref(), driver, seat.driving) {
        second = second.child(text(watching).key("space/watching").font(SMALL).color(color(MUTED)));
    }
    col()
        .key("space/bar")
        .w_full()
        .px(16.0)
        .pt(4.0)
        .pb(10.0)
        .gap(8.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], color(LINE))
        .child(first)
        .child(second)
}

/// Whom the driver can hand the wheel to.
fn hand_off(seat: &Seat) -> El {
    let heirs = seat.heirs();
    let mut list = row()
        .key("space/hand-off/list")
        .w_full()
        .px(16.0)
        .py(10.0)
        .gap(8.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], color(LINE))
        .child(text("Hand off to").font(SMALL).color(color(MUTED)));
    if heirs.is_empty() {
        return list.child(text("No one can take control at this access level.").key("space/hand-off/none").font(SMALL).color(color(FAINT)));
    }
    for heir in heirs {
        let to = heir.member_id.clone();
        list = list.child(button(format!("space/hand-off/{to}"), &heir.name).on_press(move |s: &mut Shell| pass_wheel(s, &to)));
    }
    list
}

/// Whether the side panel shows: as you last set it, else while something waits there.
fn side_open(s: &Shell) -> bool {
    let Some(seat) = Seat::of(s) else { return false };
    seat.open.side.unwrap_or_else(|| seat.waiting() > 0)
}

/// The Space's side panel: requests for control, suggestions, the suggest form, who did what and
/// the Space itself (views/SpaceView.tsx, `SpaceScreen`'s aside).
pub fn side(s: &Shell) -> Option<El> {
    if !side_open(s) {
        return None;
    }
    let seat = Seat::of(s)?;
    let open = seat.open;
    let head = row()
        .key("space/side/head")
        .w_full()
        .h(HEAD_HEIGHT)
        .pl(20.0)
        .pr(12.0)
        .gap(8.0)
        .center_y()
        .child(icon(&icons::BULB, 18.0).color(color(TEXT)))
        .child(text(if seat.live { "Suggestions" } else { "Activity" }).font(TITLE).color(color(TEXT)).grow(1.0))
        .child(icon_button("space/side/close", "Close suggestions", &icons::X, 28.0).on_press_tx(|s: &mut Shell, tx: &mut Tx| {
            if let Some(open) = &mut s.spaces.open {
                open.side = Some(false);
            }
            tx.instant();
        }));
    let mut body = col().key("space/side/body").w_full().grow(1.0).min_h(0.0).px(20.0).pb(20.0).scroll(ScrollSpec { stick_bottom: false });
    if seat.driving && seat.live && !open.requests.is_empty() {
        body = body.child(title("Asking for control"));
        for request in &open.requests {
            let id = request.request_id.clone();
            let no = id.clone();
            body = body.child(
                col()
                    .key(format!("space/request/{id}"))
                    .w_full()
                    .gap(8.0)
                    .pb(12.0)
                    .child(text(format!("{} wants control", request.from.name)).font(BODY).color(color(TEXT)))
                    .child({
                        // Below Ask for control the room refuses a hand-off (spaces.ts requireAtLeast
                        // "drive"), so the request offers only Not now and says why.
                        let mut answers = row().gap(8.0);
                        if seat.space.access >= Access::Drive {
                            answers = answers.child(primary(&format!("space/request/{id}/grant"), "Hand off").on_press(move |s: &mut Shell| answer_request(s, &id, true)));
                        }
                        answers.child(button(format!("space/request/{no}/deny"), "Not now").on_press(move |s: &mut Shell| answer_request(s, &no, false)))
                    })
                    .children((seat.space.access < Access::Drive).then(|| {
                        text("To hand off control, set Teammates can to Ask for control or more.").font(SMALL).color(color(MUTED)).wrap()
                    })),
            );
        }
    }
    body = body.child(suggestions(&seat));
    if seat.live && !seat.driving {
        body = body.child(suggest_form(&seat));
    }
    body = body.child(actions(&seat)).child(this_space(&seat));
    Some(
        col()
            .key("panel")
            .role("complementary")
            .label("Space controls")
            .w(PANEL_WIDTH)
            .h_full()
            .fill(color(SIDEBAR))
            .border_sides([0.0, 0.0, 0.0, 1.0], color(LINE))
            .child(head)
            .child(body),
    )
}

fn suggestions(seat: &Seat) -> El {
    let mut list = col().key("space/suggestions").w_full().child(title("Suggestions"));
    if seat.open.suggestions.is_empty() {
        return list.child(text("None waiting.").key("space/suggestions/none").font(BODY).color(color(FAINT)));
    }
    for suggestion in &seat.open.suggestions {
        let id = suggestion.suggestion_id.clone();
        let mut item = col()
            .key(format!("space/suggestion/{id}"))
            .w_full()
            .gap(6.0)
            .py(10.0)
            .border_sides([0.0, 0.0, 1.0, 0.0], color(LINE))
            .child(text(format!("{} suggests", suggestion.from.name)).font(SMALL).color(color(MUTED)))
            .child(text(suggestion.text.as_str()).key(format!("space/suggestion/{id}/text")).font(BODY).color(color(TEXT)).wrap());
        if seat.driving {
            let (done, dismiss) = (id.clone(), id.clone());
            item = item.child(
                row()
                    .gap(8.0)
                    .pt(4.0)
                    .child(primary(&format!("space/suggestion/{id}/done"), "Done").on_press(move |s: &mut Shell| answer_suggestion(s, &done, true)))
                    .child(button(format!("space/suggestion/{id}/dismiss"), "Dismiss").on_press(move |s: &mut Shell| answer_suggestion(s, &dismiss, false))),
            );
        }
        list = list.child(item);
    }
    list
}

/// The suggest form, for a teammate at Suggest or above.
fn suggest_form(seat: &Seat) -> El {
    let can = seat.space.access >= Access::Suggest;
    let open = seat.open;
    let mut input = field(&open.suggest, "space/suggest/field", "Suggest an action", false)
        .placeholder(if can { "Open Settings, then Deploy" } else { "View only" }, color(FAINT));
    if can {
        input = input
            .on_edit(edit_access(|s: &mut Shell| match s.spaces.open.as_mut() {
                Some(open) => &mut open.suggest,
                None => &mut s.spaces.dropped,
            }))
            .on_submit(|s: &mut Shell, _| suggest(s));
    } else {
        input = input.disabled(true);
    }
    let mut send = with_icon("space/suggest", "Suggest", &icons::BULB, false);
    if can && !open.suggest.text.trim().is_empty() {
        send = send.on_press(suggest);
    } else {
        send = send.disabled(true);
    }
    let mut form = col().key("space/suggest-form").w_full().gap(8.0).child(title("Suggest an action")).child(input).child(row().child(send));
    if !can {
        form = form.child(text("Suggestions require Suggest access or higher.").key("space/suggest/hint").font(SMALL).color(color(FAINT)));
    }
    form
}

/// Who did what: the newest Space actions, as `spaces.actions` lists them.
fn actions(seat: &Seat) -> El {
    /// views/SpaceView.tsx shows the newest 12.
    const SHOWN: usize = 12;
    let mut log = col().key("space/actions").w_full().child(title("Who did what"));
    if seat.open.actions.is_empty() {
        return log.child(text("No Space actions yet.").key("space/actions/none").font(BODY).color(color(FAINT)));
    }
    let now = wall_ms();
    for entry in seat.open.actions.iter().take(SHOWN) {
        let mut said = describe(&entry.action);
        if entry.status == "failed" {
            said.push_str(&format!(", not done: {}", action_fail_text(entry.error.as_deref())));
        }
        let key = format!("space/action/{}", entry.action_id);
        let mut line = text(said.clone()).key(format!("{key}/said")).font(BODY).truncate().min_w(0.0).grow(1.0);
        // A failure's reason can run past the panel; the whole line stays a hover away.
        line = if entry.status == "failed" { line.color(color(MUTED)).help(said) } else { line.color(color(TEXT)) };
        log = log.child(
            row()
                .key(key.clone())
                .w_full()
                .py(4.0)
                .gap(8.0)
                .center_y()
                .child(text(format_time(entry.at, now)).font(SMALL).color(color(FAINT)))
                .child(text(entry.by.name.as_str()).font(WHO).color(color(TEXT)))
                .child(line),
        );
    }
    log
}

/// `This Space`: who shared it, its reference in Cua, and Stop sharing for whoever may.
fn this_space(seat: &Seat) -> El {
    let space = seat.space;
    let shared_by = if seat.sharer() { "you" } else { space.shared_by.name.as_str() };
    let mut block = col()
        .key("space/this")
        .w_full()
        .gap(8.0)
        .child(title("This Space"))
        .child(text(format!("Shared by {shared_by}")).key("space/shared-by").font(BODY).color(color(TEXT)))
        .child(text(space.space_ref.as_str()).key("space/ref").font(BODY.mono()).color(color(MUTED)).wrap());
    if seat.live && (seat.sharer() || seat.owns_machine()) {
        block = block.child(row().child(with_icon("space/stop-sharing", "Stop sharing", &icons::STOP, false).on_press(stop_sharing)));
    }
    block
}
