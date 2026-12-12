//! The decided look, from the custom properties and rules at the top of
//! design/rune-mockup/index.html (issue 79). Colors are the mockup's sRGB hex values.

use rune::color::srgb_decode;
use rune::{Color, El, LoopSpec, TextStyle, col, text};

pub fn color(hex: u32) -> Color {
    let channel = |shift: u32| srgb_decode(((hex >> shift) & 0xff) as f32 / 255.0);
    Color {
        r: channel(16),
        g: channel(8),
        b: channel(0),
        a: 1.0,
    }
}

pub const RAIL: u32 = 0x0d0d0f;
pub const SIDEBAR: u32 = 0x121214;
pub const GROUND: u32 = 0x17171a;
pub const RAISED: u32 = 0x202024;
pub const HOVER: u32 = 0x26262b;
pub const CURRENT: u32 = 0x2c2c32;
pub const LINE: u32 = 0x2a2a30;
pub const TEXT: u32 = 0xececef;
pub const MUTED: u32 = 0xa3a3ab;
pub const FAINT: u32 = 0x8b8b94;
/// `.rail .team.on`: the team you're in.
pub const TEAM_ON: u32 = 0x2f5fd0;

/// `.stage`'s grid columns.
pub const RAIL_WIDTH: f32 = 72.0;
pub const SIDEBAR_WIDTH: f32 = 288.0;
pub const PANEL_WIDTH: f32 = 408.0;
/// `.side .head`, `.mhead` and `.panel .phead`.
pub const HEAD_HEIGHT: f32 = 56.0;

/// `body{font:13px/1.45}`.
const LINE_HEIGHT: f32 = 1.45;
pub const BODY: TextStyle = TextStyle::new(13.0, 400.0).lh(13.0 * LINE_HEIGHT);
/// `.sec`: a sidebar section's heading.
pub const SECTION: TextStyle = TextStyle::new(12.0, 600.0).lh(12.0 * LINE_HEIGHT);
/// `.side .head .name`, `.panel .phead h2` and `.rail .team`.
pub const TITLE: TextStyle = TextStyle::new(15.0, 600.0).lh(15.0 * LINE_HEIGHT);

/// `--on-primary`, `--wait`, `--speak` and `--live`.
pub const ON_PRIMARY: u32 = 0x121214;
pub const WAIT: u32 = 0xf2994a;
pub const SPEAK: u32 = 0x3ecf8e;
pub const LIVE: u32 = 0xc8323a;
/// `.btn.sec2:hover`.
pub const BUTTON_HOVER: u32 = 0x303036;

/// `.col`: the feed's column.
pub const COLUMN_WIDTH: f32 = 780.0;

/// `.bot .who` and `.btn`.
pub const STRONG: TextStyle = TextStyle::new(13.0, 600.0).lh(13.0 * LINE_HEIGHT);
/// `.bot .pre` and `.hint`.
pub const SMALL: TextStyle = TextStyle::new(12.0, 400.0).lh(12.0 * LINE_HEIGHT);
/// `.row .count` and `.msg .tag`.
pub const TAG: TextStyle = TextStyle::new(11.0, 600.0).lh(11.0 * LINE_HEIGHT);
/// `.event > span`: a quiet centered line.
pub const EVENT: TextStyle = TextStyle::new(12.5, 400.0).lh(12.5 * LINE_HEIGHT);

/// The same styles with tabular figures, for counts, times and clocks: digits that all take one
/// width, so a number that changes doesn't shuffle what comes after it.
pub const TAG_NUM: TextStyle = TAG.features("'tnum' 1");
pub const SMALL_NUM: TextStyle = SMALL.features("'tnum' 1");
pub const EVENT_NUM: TextStyle = EVENT.features("'tnum' 1");
pub const BODY_NUM: TextStyle = BODY.features("'tnum' 1");

/// `--primary` and `--link`.
pub const PRIMARY: u32 = 0xececef;
pub const LINK: u32 = 0x7fb2ff;
/// `.btn.pri:hover`.
pub const PRIMARY_HOVER: u32 = 0xd9d9de;
/// `.msg:hover`.
pub const MESSAGE_HOVER: u32 = 0x1b1b1f;
/// `.react[aria-pressed=true]`: a reaction that's yours.
pub const REACTED: u32 = 0x24314a;
/// `.field:focus-within`.
pub const FIELD_FOCUS: u32 = 0x3d3d45;
/// `.ini`: the backgrounds of a face drawn as initials.
pub const FACES: [u32; 3] = [0x3b4a3a, 0x4a3b46, 0x3a4352];

/// `.row.unread`: a conversation with something new in it.
pub const UNREAD: TextStyle = TextStyle::new(13.0, 600.0).lh(13.0 * LINE_HEIGHT);
/// `.msg .meta b`: who wrote a message.
pub const AUTHOR: TextStyle = TextStyle::new(15.0, 600.0).lh(15.0 * LINE_HEIGHT);
/// `.msg p`.
pub const MESSAGE: TextStyle = TextStyle::new(15.0, 400.0).lh(15.0 * 1.5);
/// `.field textarea`.
pub const COMPOSE: TextStyle = TextStyle::new(15.0, 400.0).lh(22.0);

/// `.person`: a member's name over what they're doing, at `line-height:1.3`.
pub const NAME: TextStyle = TextStyle::new(13.0, 600.0).lh(13.0 * 1.3);
pub const DOING: TextStyle = TextStyle::new(12.0, 400.0).lh(12.0 * 1.3);
/// `.person .you`.
pub const YOU: TextStyle = TextStyle::new(11.0, 400.0).lh(11.0 * 1.3);
/// `.live`: the badge on someone sharing their screen.
pub const LIVE_BADGE: TextStyle = TextStyle::new(11.0, 700.0).lh(11.0 * LINE_HEIGHT);
/// `.person.off`: someone offline.
pub const OFFLINE_OPACITY: f32 = 0.55;

/// `.vc` and `.me`: the call and you, at the sidebar's foot.
pub const DOCK: u32 = 0x0f0f11;

/// Motion: what moves, how fast, on which curve (DESIGN.md, Motion).
// The whole set is the app's vocabulary; the dialog, scrim, move and call tokens are for the
// views that later passes bring onto it, so some are not read yet.
#[allow(dead_code)]
pub(crate) mod motion {
    use rune::{Curve, Easing, Edge, Spring, Transition, Vec2};

    // Curves.
    /// Strong ease-out: starts fast, lands soft. Every enter and exit.
    pub const OUT: Easing = Easing::cubic(0.23, 1.0, 0.32, 1.0);
    /// Strong ease-in-out: something already on screen moving to a new place.
    pub const IN_OUT: Easing = Easing::cubic(0.77, 0.0, 0.175, 1.0);
    /// A drawer's curve: the side panel sliding over the main view.
    pub const DRAWER: Easing = Easing::cubic(0.32, 0.72, 0.0, 1.0);

    // Press.
    /// Pill and text buttons shrink this much while pressed.
    pub const PRESS_SCALE: f32 = 0.97;
    /// Round icon buttons, which are small enough to need a little more.
    pub const PRESS_SCALE_ICON: f32 = 0.95;
    /// Down fast, so the press shows on pointer-down.
    pub const PRESS_DOWN: Curve = Curve::tween(0.10, OUT);
    /// Back without bounce (Rune's default release spring bounces).
    pub const PRESS_UP: Curve = Curve::tween(0.16, OUT);

    // State and layout the user changed.
    /// A control's colour or fill that the user flipped: mute, a checkbox, a selected segment.
    pub const STATE: Spring = Spring::new(0.15, 0.0);
    /// Layout the user's press moved: rows closing up, a card growing, a dialog changing height.
    pub const LAYOUT: Spring = Spring::new(0.25, 0.0);
    /// Something on screen moving to a new place: the segmented thumb, setup's step dots.
    pub const MOVE: Curve = Curve::tween(0.22, IN_OUT);

    // Overlays.
    pub const POP_IN: Curve = Curve::tween(0.15, OUT);
    pub const POP_OUT: Curve = Curve::tween(0.10, OUT);
    pub const DIALOG_IN: Curve = Curve::tween(0.20, OUT);
    pub const DIALOG_OUT: Curve = Curve::tween(0.14, OUT);
    pub const SCRIM_IN: Curve = Curve::tween(0.20, OUT);
    pub const SCRIM_OUT: Curve = Curve::tween(0.14, OUT);
    /// The side panel. It closes at once, so it has no exit curve.
    pub const PANEL_IN: Curve = Curve::tween(0.24, DRAWER);
    pub const TOAST_IN: Curve = Curve::tween(0.25, OUT);
    pub const TOAST_OUT: Curve = Curve::tween(0.18, OUT);
    /// Something the user opened or added in place: a fold, a new row, a reaction.
    pub const REVEAL_IN: Curve = Curve::tween(0.18, OUT);
    pub const REVEAL_OUT: Curve = Curve::tween(0.15, OUT);
    /// One icon or label replacing another in the same place: Copy to Copied, mic to send.
    pub const SWAP: Curve = Curve::tween(0.12, OUT);

    // Feedback.
    /// How long a confirmation (Copied, Saved, Allowed) stays before it goes back, in seconds.
    pub const CONFIRM_HOLD: f64 = 1.6;
    /// How long a load must take before its loading line shows, in seconds.
    pub const LOADING_DELAY: f64 = 0.4;
    /// One spin of a loading mark, in seconds.
    pub const SPIN: f64 = 0.9;
    /// Digits rolling when the user changed a count, in seconds (rune_kit::RollingText).
    pub const COUNT_ROLL: f32 = 0.36;
    /// The speaking ring coming and going in a call.
    pub const SPEAKING: Spring = Spring::new(0.12, 0.0);
    /// The gap between items in the rare staggers (setup), in seconds.
    pub const STAGGER: f32 = 0.05;

    // Transitions (functions: Transition has no const constructors).
    /// A popover growing out of its trigger. `x` is where the trigger is along its top edge:
    /// 0.0 for Align::Start, 0.5 for Align::Center, 1.0 for Align::End.
    pub fn popover(x: f32) -> Transition {
        Transition::asymmetric(Transition::scale_anchor(0.96, Vec2::new(x, 0.0)), Transition::opacity())
    }
    /// A dialog, centred.
    pub fn dialog() -> Transition {
        Transition::asymmetric(Transition::scale(0.97), Transition::opacity())
    }
    /// The side panel over the main view, from the window's right edge.
    pub fn panel_over() -> Transition {
        Transition::asymmetric(Transition::move_edge(Edge::Trailing), Transition::opacity())
    }
    /// The side panel beside the main view: a short slide, so the eye finds it.
    pub fn panel_beside() -> Transition {
        Transition::asymmetric(Transition::offset(16.0, 0.0).combined(Transition::opacity()), Transition::opacity())
    }
    /// A toast at the top of the window, dropping in from above.
    pub fn toast() -> Transition {
        Transition::asymmetric(Transition::offset(0.0, -8.0).combined(Transition::opacity()), Transition::opacity())
    }
    /// Something opened or added in place. Its exit holds its space and closes it up, so rows
    /// below slide up instead of jumping. (`asymmetric` keeps the insertion's layout rule, so
    /// `hold_layout` goes on the pair, not on the exit alone.)
    pub fn reveal() -> Transition {
        Transition::asymmetric(Transition::offset(0.0, -4.0).combined(Transition::opacity()), Transition::opacity())
            .hold_layout()
    }
    /// A new small chip (a reaction you added).
    pub fn chip() -> Transition {
        Transition::asymmetric(Transition::scale(0.9), Transition::opacity())
    }
}

/// A button that answers on pointer-down: it shrinks a little and comes back without bounce.
/// `icon` is for a round icon button, which needs a little more to show. Call it only on an
/// enabled button: a disabled one must not look pressable.
pub(crate) fn pressable(e: El, icon: bool) -> El {
    e.press_scale(if icon { motion::PRESS_SCALE_ICON } else { motion::PRESS_SCALE })
        .press_motion(motion::PRESS_DOWN, motion::PRESS_UP)
}

/// A wide row that answers on pointer-down by darkening: a row scaled down would move its far
/// edge by many points, which reads as a jump.
pub(crate) fn press_row(e: El) -> El {
    e.press_fill(color(CURRENT)).press_motion(motion::PRESS_DOWN, motion::PRESS_UP)
}

/// A count as a badge shows it: capped, so a big one doesn't push its row apart.
pub(crate) fn badge_count(n: usize) -> String {
    if n > 99 { "99+".to_owned() } else { n.to_string() }
}

/// A number in a sentence, its thousands grouped: 1284 is "1,284".
pub(crate) fn grouped(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// A label that changes (Save, Saving) without the button changing size: every label it can show
/// sits in one cell, as wide as the widest, and only `shown` is seen and read out.
pub(crate) fn steady_label(labels: &[&str], shown: usize, font: TextStyle, ink: Color) -> El {
    let mut cell = col().items_center();
    for (i, label) in labels.iter().enumerate() {
        let line = text(*label).font(font).color(ink);
        cell = cell.child(if i == shown { line } else { line.h(0.0).opacity(0.0).a11y_hidden() });
    }
    // The words swap in place: if the stacked labels' heights sprang, the shown one would drift
    // up and down while it changes.
    cell.motion(rune::Spring::NONE)
}

/// A loading mark that turns. Under Reduce Motion Rune holds a rotation at its first pose.
pub(crate) fn spinning(e: El) -> El {
    e.looping(LoopSpec::rotation(motion::SPIN))
}

thread_local! {
    /// rune_kit's look, which `RollingText` asks for even when its font and colour are given.
    static KIT: rune_kit::Kit = rune_kit::Kit::neutral(true);
}

/// A slider from 0 to 1 in steps of 5%, its label read out but not shown and `said` the value
/// read out. `change` gets each value as it's dragged, `done` true where the drag ends.
pub(crate) fn slider<S: 'static>(key: &str, value: f32, label: &str, said: String, change: impl Fn(&mut S, f32, bool) + 'static) -> El {
    let slider = rune_kit::Slider::new(key, value).range(0.0..=1.0).step(0.05).label(label).hide_label().value_text(said).width(240.0).on_change(change);
    KIT.with(|kit| slider.build(kit))
}

/// A number that rolls its digits when it changes, for a count the user changed themselves.
pub(crate) fn rolling(key: String, said: String, font: TextStyle, ink: Color) -> El {
    KIT.with(|kit| rune_kit::RollingText::new(key, said).font(font).color(ink).duration(motion::COUNT_ROLL).build(kit))
}

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime};

    use super::{BODY, TEXT, badge_count, color, grouped, steady_label};

    #[test]
    fn counts_cap_and_numbers_group() {
        assert_eq!(badge_count(0), "0");
        assert_eq!(badge_count(99), "99");
        assert_eq!(badge_count(100), "99+");
        assert_eq!(grouped(7), "7");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(1284), "1,284");
        assert_eq!(grouped(1_000_000), "1,000,000");
    }

    #[test]
    fn a_steady_label_keeps_its_size_whichever_it_shows() {
        let size = |shown: usize| {
            fn view(shown: &usize, _: &mut rune::Cx<usize>) -> rune::El {
                rune::row().items_start().child(steady_label(&["Save", "Saving"], *shown, BODY, color(TEXT)).key("label"))
            }
            let mut rt = Runtime::new(shown, view, (400.0, 200.0), Env::new(true, 1.0));
            rt.frame(1.0 / 60.0);
            let ([_, _, w, h], _) = rt.presented("label").expect("label is shown");
            (w, h)
        };
        assert_eq!(size(0), size(1));
        assert!(size(0).1 < BODY.line_px() * 1.5, "one line tall: {:?} {}", size(0), BODY.line_px());
    }
}
