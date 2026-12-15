//! `.pop`: a small panel by the button that opened it, as the mockup draws its menus, and what
//! the ones for channels and Pairs are made of. Each is attached at the shell's root, so no
//! scrolling list clips it, and pressing anywhere else closes it.

use rune::{
    Align, El, Icon, ScrollSpec, Side, TextEdit, TextStyle, Transition, Tx, col, el, icon, row, text, text_input,
};

use crate::look::{
    BODY, FAINT, FIELD_FOCUS, HOVER, LINE, MUTED, RAISED, REACTED, SECTION, SMALL, TEXT, color, motion, press_row,
};
use crate::shell::Shell;

/// A field's words in a popover, as `.input` sets them.
const FIELD: TextStyle = TextStyle::new(14.0, 400.0).lh(20.0);

/// The panel, under `anchor` and lined up with its `align` edge, with a scrim behind it that
/// closes it on a press outside.
pub(crate) fn pop(key: &str, label: &str, anchor: &str, align: Align, close: fn(&mut Shell), children: Vec<El>) -> [El; 2] {
    pop_with_actions(key, label, anchor, align, close, children, None)
}

/// As [`pop`], with `actions` (its Cancel and what it does) under the choices and outside their
/// scroll: in a short window the choices scroll and the buttons stay in view. Inside the scroll,
/// a picker's Share sat below the window's edge with nothing showing it was there.
pub(crate) fn pop_with_actions(
    key: &str,
    label: &str,
    anchor: &str,
    align: Align,
    close: fn(&mut Shell),
    children: Vec<El>,
    actions: Option<El>,
) -> [El; 2] {
    let outside = el()
        .key(format!("{key}/outside"))
        .w_full()
        .h_full()
        .anchored_backdrop(anchor)
        // The catcher is invisible; only the panel moves.
        .transition(Transition::none())
        .on_press(close);
    // It grows out of its button: from the button's edge it lines up with, or its middle.
    let from = match align {
        Align::Start => 0.0,
        Align::Center => 0.5,
        Align::End => 1.0,
    };
    let panel = col()
        .key(key.to_owned())
        .role("dialog")
        .label(label)
        .w(300.0)
        .padding(6.0)
        .radius(12.0)
        .fill(color(RAISED))
        .border(1.0, color(LINE))
        .anchored_fit(anchor, Side::Bottom, align, 6.0)
        .transition(motion::popover(from))
        .transition_motion(motion::POP_IN, motion::POP_OUT)
        // Escape closes it, as a press outside does. Keyboard dismissal is at once.
        .on_escape(move |s: &mut Shell, tx: &mut Tx| {
            close(s);
            tx.instant();
        })
        .child(
            col()
                .w_full()
                .shrink()
                .min_h(0.0)
                .gap(2.0)
                .scroll(ScrollSpec { stick_bottom: false })
                .children(children),
        )
        .children(actions);
    [outside, panel]
}

/// `.pop-title`.
pub(crate) fn title(said: &str) -> El {
    text(said).font(SECTION).color(color(FAINT)).px(8.0).pt(6.0).pb(4.0)
}

/// A line that explains, under a title or a choice.
pub(crate) fn note(key: &str, said: &str) -> El {
    text(said).key(key.to_owned()).font(SMALL).color(color(MUTED)).wrap().w_full().px(8.0).py(4.0)
}

/// A row that does something when pressed: its icon and what it does.
pub(crate) fn item(key: &str, glyph: &'static Icon, label: &str) -> El {
    let item = row()
        .key(key.to_owned())
        .role("button")
        .label(label)
        .focusable(true)
        .w_full()
        .min_h(32.0)
        .px(8.0)
        .gap(10.0)
        .center_y()
        .radius(8.0)
        .hover_group()
        .hover_fill(color(HOVER))
        .child(icon(glyph, 18.0).color(color(MUTED)).group_color(color(TEXT)))
        .child(text(label).font(BODY).color(color(TEXT)).grow(1.0).min_w(0.0).truncate().a11y_hidden());
    press_row(item)
}

/// Someone listed in a popover: their face, their name, and a word after it such as "You".
pub(crate) fn person(id: &str, name: &str, aside: Option<&str>) -> El {
    let mut line = row()
        .label(aside.map_or_else(|| name.to_owned(), |aside| format!("{name}, {aside}")))
        .w_full()
        .min_h(32.0)
        .px(8.0)
        .gap(10.0)
        .center_y()
        .child(crate::chat::face(id, name, 24.0))
        .child(text(name).font(BODY).color(color(TEXT)).grow(1.0).min_w(0.0).truncate().a11y_hidden());
    if let Some(aside) = aside {
        line = line.child(text(aside).font(SMALL).color(color(MUTED)).a11y_hidden());
    }
    line
}

/// `.input`: a one-line field, which `submit` sends with Return.
pub(crate) fn field(
    edit: &TextEdit,
    key: &str,
    label: &str,
    placeholder: &str,
    access: impl for<'a> Fn(&'a mut Shell) -> &'a mut TextEdit + 'static,
    submit: Option<fn(&mut Shell)>,
) -> El {
    let mut input = text_input(edit, FIELD)
        .key(key.to_owned())
        .label(label)
        .w_full()
        .color(color(TEXT))
        .placeholder(placeholder, color(FAINT))
        .caret(color(TEXT), color(REACTED))
        .single_line()
        .on_edit(access);
    if let Some(submit) = submit {
        input = input.on_submit(move |s: &mut Shell, _| submit(s));
    }
    row()
        .w_full()
        .h(36.0)
        .px(12.0)
        .center_y()
        .radius(10.0)
        .fill(color(crate::look::GROUND))
        .border(1.0, color(if edit.focused { FIELD_FOCUS } else { LINE }))
        .child(input)
}

/// `.pop .sep`: sets what you can do apart from what's listed.
pub(crate) fn rule() -> El {
    el().w_full().h(1.0).my(4.0).fill(color(LINE))
}

/// Buttons at a popover's foot, at its end.
pub(crate) fn foot(children: Vec<El>) -> El {
    row().w_full().px(4.0).pt(6.0).pb(2.0).gap(8.0).center_y().justify_end().children(children)
}
