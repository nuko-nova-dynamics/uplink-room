//! The one look for a view with nothing in it yet, and for one still loading: an icon in a round
//! raised well, a line on what goes here, and the one thing to do about it.

use rune::{Align, El, Icon, col, el, icon, text};

use crate::icons;
use crate::look::{BODY, MUTED, RAISED, STRONG, TEXT, color, spinning};

/// How wide the words run, so they read as one short paragraph in a wide view.
const WIDTH: f32 = 360.0;

/// A view with nothing in it yet: `glyph`, `title`, `said` under it, and `action` when there's a
/// thing to do about it. Centered in the space it's given.
pub(crate) fn state(key: &str, glyph: &'static Icon, title: &str, said: &str, action: Option<El>) -> El {
    with_mark(key, icon(glyph, 22.0).color(color(MUTED)), title, said, action)
}

fn with_mark(key: &str, mark: El, title: &str, said: &str, action: Option<El>) -> El {
    let mut column = col()
        .key(key.to_owned())
        .role("status")
        .label(if said.is_empty() { title.to_owned() } else { format!("{title} {said}") })
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .padding(24.0)
        .gap(10.0)
        .center()
        .child(
            el().size(48.0, 48.0)
                .radius(24.0)
                .center()
                .fill(color(RAISED))
                .child(mark),
        )
        .child(
            text(title)
                .key(format!("{key}/title"))
                .font(STRONG)
                .color(color(TEXT))
                .align(Align::Center)
                .wrap()
                .max_w(WIDTH)
                .a11y_hidden(),
        );
    if !said.is_empty() {
        column = column.child(
            text(said)
                .key(format!("{key}/said"))
                .font(BODY)
                .color(color(MUTED))
                .align(Align::Center)
                .wrap()
                .max_w(WIDTH)
                .a11y_hidden(),
        );
    }
    if let Some(action) = action {
        column = column.child(el().mt(4.0).child(action));
    }
    column
}

/// A view waiting on the room: the loading mark and what it's waiting for.
pub(crate) fn loading(key: &str, said: &str) -> El {
    // The mark turns, so a slow load still reads as working (held still under Reduce Motion).
    with_mark(key, spinning(icon(&icons::LOADING, 22.0).color(color(MUTED))), said, "", None)
}
