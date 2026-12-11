//! Markdown as rich text, with Rune's own Markdown view (`rune_kit::Markdown`, which parses with
//! pulldown-cmark and keeps each source's parse while it's on screen): a message's words in a
//! conversation, a doc in a project's files, and an HTML page turned into the same blocks
//! (`html`).
//!
//! What a message or file says never runs: raw HTML in Markdown draws as the text it is, an
//! HTML page loses its scripts, styles and media on the way, and a link opens only when it goes
//! to a web page, a mail address or one of the app's own places.

mod html;
#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use std::rc::Rc;

use rune::{Color, El, TextStyle, Tx, col, el, text};
use rune_kit::{CodeFrame, Highlight, Markdown, MarkdownStyle, MissingImage};

use crate::desktop::link::SCHEME;
use crate::icons;
use crate::look::{CURRENT, FAINT, LINE, LINK, MESSAGE, MUTED, RAISED, SMALL, TEXT, color};
use crate::shell::{Shell, icon_button};

/// Code in a code block: the mono face at 13 px (DESIGN.md, Scales).
const CODE: TextStyle = TextStyle::new(13.0, 400.0).lh(20.0).mono();

/// `#0f0f11`, a step under the ground the feed sits on, so a code block reads as its own
/// surface in a message and in a doc.
const CODE_FILL: u32 = 0x0f0f11;

/// Whether a link to `url` opens: a web page, a mail address, or a place in the app.
pub fn opens(url: &str) -> bool {
    let scheme = url.split_once(':').map(|(scheme, _)| scheme.to_ascii_lowercase());
    matches!(scheme.as_deref(), Some("http" | "https" | "mailto")) || scheme.as_deref() == Some(SCHEME)
}

/// Opens a link someone pressed in a message or a doc: a web page or mail address in the
/// system's handler, a link to a place in the app there. Anything else does nothing.
pub fn open_link(s: &mut Shell, url: &str, tx: &mut Tx) {
    if !opens(url) {
        return;
    }
    if url.split_once(':').is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case(SCHEME)) {
        crate::desktop::open_url(s, url, tx);
    } else {
        // A link the system can't open has nowhere better to go.
        let _ = tx.open_url(url);
    }
}

/// How Markdown reads in a message: the message's own size, modest headings, and the app's
/// colors.
fn message_style() -> MarkdownStyle {
    let heading = |size: f32| TextStyle::new(size, 600.0).lh(size * 1.45);
    base_style()
        .body_font(MESSAGE)
        .heading_font(1, heading(17.0))
        .heading_font(2, heading(16.0))
        .heading_font(3, heading(15.0))
        .paragraph_margin(0.0, 6.0)
        .heading_margin(1, 10.0, 4.0)
        .heading_margin(2, 10.0, 4.0)
        .heading_margin(3, 8.0, 2.0)
        .heading_margin(4, 8.0, 2.0)
        .code_margin(6.0, 8.0)
        .image_margin(6.0, 6.0)
        .list(24.0, 2.0)
}

/// How Markdown reads as a doc: larger headings and room between blocks.
fn doc_style() -> MarkdownStyle {
    let heading = |size: f32| TextStyle::new(size, 600.0).lh(size * 1.35);
    base_style()
        .body_font(MESSAGE)
        .heading_font(1, heading(24.0))
        .heading_font(2, heading(20.0))
        .heading_font(3, heading(17.0))
        .paragraph_margin(0.0, 12.0)
        .heading_margin(1, 8.0, 12.0)
        .heading_margin(2, 24.0, 10.0)
        .heading_margin(3, 20.0, 8.0)
        .heading_margin(4, 16.0, 6.0)
        .prose_width(720.0)
}

fn base_style() -> MarkdownStyle {
    let quote_text = color(MUTED);
    MarkdownStyle::neutral(true)
        .text(color(TEXT))
        .muted(color(MUTED))
        .link(color(LINK))
        .heading_color(color(TEXT))
        .strong_color(color(TEXT))
        .inline_code_bg(color(CURRENT))
        .inline_code_text(color(TEXT))
        .code_block(color(CODE_FILL), color(LINE))
        .code_block_text(color(TEXT))
        .code_block_font(CODE)
        .code_block_radius(8.0)
        .quote(color(CURRENT), 3.0, 12.0, quote_text)
        .rule(color(LINE))
        .selection(Color { a: 0.35, ..color(LINK) })
}

thread_local! {
    /// Built once: every message and doc on screen draws with the same two.
    static MESSAGE_STYLE: MarkdownStyle = message_style();
    static DOC_STYLE: MarkdownStyle = doc_style();
}

/// What a press on a code block's Copy button copies, with the button.
fn code_frame(key: &str) -> impl Fn(El, &CodeFrame<'_>) -> El + 'static {
    let key = key.to_owned();
    move |card, code| {
        let source = code.source.to_owned();
        let copy = icon_button(&format!("{key}/code/{}/copy", code.index), "Copy code", &icons::COPY, 24.0)
            .fill(color(RAISED))
            .on_press_tx(move |_: &mut Shell, tx| tx.copy(source.clone()));
        col()
            .key(format!("{key}/code/{}", code.index))
            .w_full()
            .hover_group()
            .child(card)
            .child(el().pin(None, Some(18.0), Some(8.0), None).group_opacity(0.0, 1.0).child(copy))
    }
}

/// The shared parts of a message's and a doc's Markdown.
fn markdown(key: &str, source: &str) -> Markdown {
    let mut hash = DefaultHasher::new();
    key.hash(&mut hash);
    Markdown::new(source)
        // Raw HTML reads as the text it is, never as markup.
        .html_as_text(true)
        .link_targets(opens)
        .on_link_tx(open_link)
        .missing_image(MissingImage::Glyph)
        .scroll_wide(true)
        .code_frame(code_frame(key))
        .code_frame_key(hash.finish())
}

/// A message's words as Markdown: `source` with its mentions (byte ranges into it) in the link
/// color, and `edited` after its last line.
pub fn message(key: &str, source: &str, mentions: &[Range<usize>], edited: bool) -> El {
    let marks = mentions
        .iter()
        .map(|range| (range.clone(), Highlight::new().fg(color(LINK)).bg(Color::TRANSPARENT).pad(0.0)));
    let mut view = markdown(key, source)
        // A chat's line break is a line break.
        .hard_breaks(true)
        .highlights(marks);
    if edited {
        view = view.trailing_on_last_line(6.0, text("(edited)").font(SMALL).color(color(FAINT)));
    }
    MESSAGE_STYLE.with(|style| view.render(style)).key(key.to_owned()).w_full()
}

/// A doc's Markdown, selectable as one text.
pub fn doc(key: &str, source: &str) -> El {
    let view = markdown(key, source).selectable(true);
    DOC_STYLE.with(|style| view.render(style)).key(key.to_owned()).w_full()
}

/// How many converted pages are kept: every HTML message a conversation loads (it loads at most
/// 200, `chat::MOST`) and the page open in a project's files, with room to spare.
const PAGES_KEPT: usize = 256;

/// Converted pages, by a hash of their HTML, each with when it was last used, so a page on
/// screen converts once and not every frame. Past [`PAGES_KEPT`] the page used longest ago goes.
#[derive(Default)]
struct Pages {
    pages: HashMap<u64, (Rc<str>, u64)>,
    /// Counts each use, to order them.
    uses: u64,
}

impl Pages {
    fn get_or_convert(&mut self, hash: u64, convert: impl FnOnce() -> Rc<str>) -> Rc<str> {
        self.uses += 1;
        let now = self.uses;
        if let Some((markdown, used)) = self.pages.get_mut(&hash) {
            *used = now;
            return markdown.clone();
        }
        if self.pages.len() >= PAGES_KEPT {
            let oldest = self.pages.iter().min_by_key(|(_, (_, used))| *used).map(|(hash, _)| *hash);
            if let Some(oldest) = oldest {
                self.pages.remove(&oldest);
            }
        }
        let markdown = convert();
        self.pages.insert(hash, (markdown.clone(), now));
        markdown
    }
}

thread_local! {
    static PAGES: RefCell<Pages> = RefCell::new(Pages::default());
}

/// An HTML page as Markdown (see `html`), converted once while it's on screen.
pub fn from_html(page: &str) -> Rc<str> {
    let mut hash = DefaultHasher::new();
    page.hash(&mut hash);
    let hash = hash.finish();
    PAGES.with(|pages| pages.borrow_mut().get_or_convert(hash, || html::to_markdown(page).into()))
}

/// A mention at the start of `text`, `<@memberId>` or `<@run:runId>` (lib/chat.ts, `TOKEN`): its
/// id, whether it names a run, and its length. Markdown reads one as plain text, so an HTML
/// page's text keeps it as written (see `html`) for the chat to name.
pub fn mention_token(text: &str) -> Option<(&str, bool, usize)> {
    let after = text.strip_prefix("<@")?;
    let (run, id) = match after.strip_prefix("run:") {
        Some(id) => (true, id),
        None => (false, after),
    };
    let len = id.bytes().take_while(|b| b.is_ascii_digit() || b.is_ascii_lowercase()).count();
    if !(8..=64).contains(&len) || !id[len..].starts_with('>') {
        return None;
    }
    Some((&id[..len], run, text.len() - id.len() + len + 1))
}

/// Where Markdown shows `source` as written, so an escape there would show: its code spans and
/// code blocks, and raw HTML (which the views draw as text).
pub fn verbatim(source: &str) -> Vec<Range<usize>> {
    use pulldown_cmark::{Event, Options, Parser, Tag};
    // Rune's Markdown view parses with these.
    let options = Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS;
    Parser::new_ext(source, options)
        .into_offset_iter()
        .filter(|(event, _)| {
            matches!(
                event,
                Event::Code(_) | Event::Html(_) | Event::InlineHtml(_) | Event::Start(Tag::CodeBlock(_) | Tag::HtmlBlock)
            )
        })
        .map(|(_, range)| range)
        .collect()
}

/// Writes `text` into Markdown as itself: its ASCII punctuation escaped.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        html::push_escaped(&mut out, c);
    }
    out
}
