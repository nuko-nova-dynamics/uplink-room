//! An HTML page as Markdown, so it draws with the same blocks as a doc: headings, paragraphs,
//! lists, quotes, code, links, tables as simple grids, and images as their alt text.
//!
//! Nothing in the page runs or loads. Scripts, styles, frames, forms' fields and media are
//! left out, every attribute but a link's `href`, an image's `alt`, a list's `start` and a code
//! block's language is ignored, and a link stays a link only to a web page or a mail address.
//! The page's own text is escaped, so it reads as written and never as Markdown or HTML.

use std::collections::HashMap;

use ego_tree::NodeRef;
use scraper::{Html, Node};

/// How deep the page's blocks nest before the rest of a branch reads as one paragraph, as
/// Rune's Markdown flattens past its own bound. It keeps a page of a million nested `div`s
/// from running out of stack.
const MOST_DEPTH: usize = 48;

/// What an image's address becomes: a name that loads nothing.
pub(super) const PICTURE: &str = "#picture";

/// Elements whose content is never shown.
const HIDDEN: &[&str] = &[
    "head", "script", "style", "noscript", "template", "iframe", "frame", "frameset", "object", "embed", "applet",
    "svg", "math", "canvas", "audio", "video", "source", "track", "input", "select", "textarea", "option", "datalist",
    "meta", "link", "base", "title", "param", "map", "area", "dialog",
];

/// Elements that start a block of their own (the rest read inline).
const BLOCKS: &[&str] = &[
    "html", "body", "div", "p", "section", "article", "main", "header", "footer", "nav", "aside", "address", "form",
    "fieldset", "legend", "figure", "figcaption", "details", "summary", "center", "h1", "h2", "h3", "h4", "h5", "h6",
    "ul", "ol", "menu", "dir", "li", "dl", "dt", "dd", "blockquote", "pre", "listing", "xmp", "plaintext", "hr",
    "table", "caption", "thead", "tbody", "tfoot", "tr", "td", "th", "hgroup", "search",
];

/// A page this large, or nested this deep, isn't converted: the HTML parser's time grows with
/// the square of the nesting, and a page made to nest thousands deep would hold the app up.
const MOST_BYTES: usize = 2 * 1024 * 1024;
const MOST_NESTING: usize = 512;

/// What shows in place of a page too large or too deep to convert.
pub(super) const TOO_MUCH: &str = "This page is too large or nests too deeply to show as text.";

/// Void elements, which never nest.
const VOID: &[&str] = &[
    "area", "base", "basefont", "bgsound", "br", "col", "embed", "frame", "hr", "img", "input", "keygen", "link", "meta",
    "param", "source", "track", "wbr",
];

/// HTML's "special" elements: an end tag for any other element can't close past one of them.
const SPECIAL: &[&str] = &[
    "address", "applet", "area", "article", "aside", "base", "basefont", "bgsound", "blockquote", "body", "br", "button",
    "caption", "center", "col", "colgroup", "dd", "details", "dir", "div", "dl", "dt", "embed", "fieldset",
    "figcaption", "figure", "footer", "form", "frame", "frameset", "h1", "h2", "h3", "h4", "h5", "h6", "head", "header",
    "hgroup", "hr", "html", "iframe", "img", "input", "keygen", "li", "link", "listing", "main", "marquee", "menu",
    "meta", "nav", "noembed", "noframes", "noscript", "object", "ol", "p", "param", "plaintext", "pre", "script",
    "search", "section", "select", "source", "style", "summary", "table", "tbody", "td", "template", "textarea",
    "tfoot", "th", "thead", "title", "tr", "track", "ul", "wbr", "xmp",
];

/// Where HTML's "in scope" search for an open element stops.
const SCOPE: &[&str] = &["applet", "caption", "html", "table", "td", "th", "marquee", "object", "template"];

/// Start tags that close an open `p` first (HTML leaves `table` out in quirks mode, so it's
/// left out here: the count then reads deeper, never shallower).
const CLOSES_P: &[&str] = &[
    "address", "article", "aside", "blockquote", "center", "details", "dialog", "dir", "div", "dl", "fieldset",
    "figcaption", "figure", "footer", "header", "hgroup", "main", "menu", "nav", "ol", "p", "search", "section",
    "summary", "ul", "h1", "h2", "h3", "h4", "h5", "h6", "pre", "listing", "form", "plaintext", "hr", "xmp", "li", "dd",
    "dt",
];

/// Elements whose content is text up to their own end tag (outside SVG and MathML).
const RAW_TEXT: &[&str] = &["script", "style", "xmp", "iframe", "noembed", "noframes", "textarea", "title"];

/// Elements that start HTML again inside SVG or MathML.
const INTEGRATION: &[&str] = &["foreignobject", "desc", "title", "mi", "mo", "mn", "ms", "mtext", "annotation-xml"];

/// HTML elements that end SVG or MathML when they start in it, so `/>` doesn't close them.
const BREAKOUT: &[&str] = &[
    "b", "big", "blockquote", "body", "br", "center", "code", "dd", "div", "dl", "dt", "em", "embed", "font", "h1",
    "h2", "h3", "h4", "h5", "h6", "head", "hr", "i", "img", "li", "listing", "menu", "meta", "nobr", "ol", "p", "pre",
    "ruby", "s", "small", "span", "strong", "strike", "sub", "sup", "table", "tt", "u", "ul", "var",
];

/// The page `source` as Markdown.
pub fn to_markdown(source: &str) -> String {
    if source.len() > MOST_BYTES || nesting(source) > MOST_NESTING {
        return TOO_MUCH.to_owned();
    }
    let page = Html::parse_document(source);
    let blocks = blocks(page.tree.root(), 0);
    let mut out = String::new();
    write_blocks(&mut out, &blocks);
    out
}

/// About how deep the page's elements nest, from its text alone, in time that grows with the
/// page's length only. It reads the tags as HTML's tokenizer does (comments, quoted attributes,
/// and the text of `script`, `style` and `textarea` hold no tags) and keeps the open elements
/// as HTML's tree builder does: an end tag closes its element and those open inside it, and the
/// end tags HTML lets a page leave out are implied (a `<li>` closes the item before it, a `<p>`
/// or a `<div>` closes an open paragraph, a `<td>` the cell before it, and so on).
///
/// Where it can't follow HTML exactly it keeps an element open that HTML might close, so it
/// reads deeper than the page, not shallower, but for the `html` and `body` HTML adds itself.
/// It stops counting past [`MOST_NESTING`].
pub(super) fn nesting(source: &str) -> usize {
    let bytes = source.as_bytes();
    let mut open = Open::default();
    let mut most = 0;
    let mut i = 0;
    while let Some(at) = bytes[i..].iter().position(|b| *b == b'<') {
        i += at + 1;
        let foreign = open.in_foreign();
        match bytes.get(i) {
            Some(b'!') => i = after_declaration(bytes, i + 1, foreign),
            Some(b'?') => i = after(bytes, i, b">"),
            Some(b'/') => match bytes.get(i + 1) {
                Some(b) if b.is_ascii_alphabetic() => {
                    let Some((name, end, _)) = tag(source, i + 1) else { break };
                    i = end;
                    end_tag(&mut open, &name);
                }
                Some(b'>') => i += 2,
                Some(_) => i = after(bytes, i, b">"),
                None => break,
            },
            Some(b) if b.is_ascii_alphabetic() => {
                let Some((name, end, closes_itself)) = tag(source, i) else { break };
                i = end;
                if foreign {
                    if !closes_itself || BREAKOUT.contains(&name.as_str()) {
                        open.push(name);
                    }
                } else {
                    start_tag(&mut open, &name, closes_itself);
                    if name == "plaintext" {
                        // The rest of the page is its text.
                        return most.max(open.len());
                    }
                    if open.last() == Some(name.as_str()) && RAW_TEXT.contains(&name.as_str()) {
                        let Some(end) = raw_text_end(bytes, i, &name) else { break };
                        i = end;
                    }
                }
                most = most.max(open.len());
                if most > MOST_NESTING {
                    return most;
                }
            }
            _ => {}
        }
    }
    most
}

/// The kinds of element the tree builder's searches for an open element stop at.
#[derive(Clone, Copy)]
enum Stop {
    /// [`SCOPE`]: "in scope".
    Scope,
    /// In button scope: [`SCOPE`] and `button`.
    Button,
    /// In list item scope: [`SCOPE`], `ol` and `ul`.
    ListItem,
    /// In table scope: `html`, `table` and `template`.
    Table,
    /// Any element of [`SPECIAL`].
    Special,
    /// A special element but `address`, `div` and `p` (where looking for an item to close stops).
    Item,
}

const STOPS: usize = 6;

/// The open elements, innermost last, kept so each search for one takes about the same time
/// however many are open.
#[derive(Default)]
struct Open {
    names: Vec<String>,
    /// For each open element, the index of the innermost of each [`Stop`] at or under it.
    stops: Vec<[Option<usize>; STOPS]>,
    /// For each open element, whether what opens in it is SVG or MathML.
    foreign: Vec<bool>,
    /// Where each name is open, innermost last.
    at: HashMap<String, Vec<usize>>,
}

impl Open {
    fn len(&self) -> usize {
        self.names.len()
    }

    fn last(&self) -> Option<&str> {
        self.names.last().map(String::as_str)
    }

    fn in_foreign(&self) -> bool {
        self.foreign.last().copied().unwrap_or(false)
    }

    fn push(&mut self, name: String) {
        let index = self.names.len();
        let mut stops = self.stops.last().copied().unwrap_or([None; STOPS]);
        let n = name.as_str();
        let scope = SCOPE.contains(&n);
        let special = SPECIAL.contains(&n);
        for (stop, kind) in [
            (Stop::Scope, scope),
            (Stop::Button, scope || n == "button"),
            (Stop::ListItem, scope || matches!(n, "ol" | "ul")),
            (Stop::Table, matches!(n, "html" | "table" | "template")),
            (Stop::Special, special),
            (Stop::Item, special && !matches!(n, "address" | "div" | "p")),
        ] {
            if kind {
                stops[stop as usize] = Some(index);
            }
        }
        let foreign = match n {
            "svg" | "math" => true,
            n if INTEGRATION.contains(&n) => false,
            _ => self.in_foreign(),
        };
        self.stops.push(stops);
        self.foreign.push(foreign);
        self.at.entry(name.clone()).or_default().push(index);
        self.names.push(name);
    }

    /// Closes the elements open from `len` in.
    fn truncate(&mut self, len: usize) {
        while self.names.len() > len {
            let Some(name) = self.names.pop() else { break };
            if let Some(at) = self.at.get_mut(&name) {
                at.pop();
            }
        }
        self.stops.truncate(len);
        self.foreign.truncate(len);
    }

    /// Closes the innermost element named one of `names` and those open inside it, if no
    /// element of the kind `stop` is open inside it.
    fn close(&mut self, names: &[&str], stop: Stop) {
        let target = names.iter().filter_map(|name| self.at.get(*name).and_then(|at| at.last().copied())).max();
        let Some(target) = target else { return };
        let stopped_at = self.stops.last().and_then(|stops| stops[stop as usize]);
        if stopped_at.is_none_or(|at| at <= target) {
            self.truncate(target);
        }
    }

    fn close_if_current(&mut self, names: &[&str]) {
        if self.last().is_some_and(|name| names.contains(&name)) {
            self.truncate(self.len() - 1);
        }
    }
}

/// A start tag `name` (lowercase) opening, after the end tags it implies.
fn start_tag(open: &mut Open, name: &str, closes_itself: bool) {
    const HEADINGS: &[&str] = &["h1", "h2", "h3", "h4", "h5", "h6"];
    match name {
        "li" => open.close(&["li"], Stop::Item),
        "dd" | "dt" => open.close(&["dd", "dt"], Stop::Item),
        "td" | "th" => {
            open.close(&["td", "th"], Stop::Table);
            implied_row(open, true);
        }
        "tr" => {
            open.close(&["tr"], Stop::Table);
            implied_row(open, false);
        }
        "tbody" | "thead" | "tfoot" => open.close(&["tbody", "thead", "tfoot"], Stop::Table),
        "option" => open.close_if_current(&["option"]),
        "optgroup" => {
            open.close_if_current(&["option"]);
            open.close_if_current(&["optgroup"]);
        }
        "rb" | "rp" | "rt" | "rtc" => open.close_if_current(&["rb", "rp", "rt", "rtc"]),
        // A link or `nobr` inside another closes it, when nothing special sits between them.
        "a" | "nobr" => open.close(&[name], Stop::Special),
        "button" => open.close(&["button"], Stop::Scope),
        _ => {}
    }
    if CLOSES_P.contains(&name) {
        open.close(&["p"], Stop::Button);
    }
    if HEADINGS.contains(&name) {
        open.close_if_current(HEADINGS);
    }
    // `<html>`, `<head>` and `<body>` add nothing: HTML makes one of each whatever the page says.
    // `/>` closes no HTML element (a void one never opens), only `<svg/>` and `<math/>`.
    let closed = closes_itself && matches!(name, "svg" | "math");
    if !closed && !VOID.contains(&name) && !matches!(name, "html" | "head" | "body") {
        open.push(name.to_owned());
    }
}

/// An end tag `name` (lowercase): it closes its element and those open inside it, where HTML
/// would find it open, and is ignored where it wouldn't.
fn end_tag(open: &mut Open, name: &str) {
    match name {
        "html" | "head" | "body" | "br" => {}
        "p" => open.close(&["p"], Stop::Button),
        "li" => open.close(&["li"], Stop::ListItem),
        "td" | "th" | "tr" | "tbody" | "thead" | "tfoot" | "table" => open.close(&[name], Stop::Table),
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => open.close(&["h1", "h2", "h3", "h4", "h5", "h6"], Stop::Scope),
        // HTML takes a form out of the open elements without closing what is open inside it, so
        // the count only drops it when nothing is: otherwise it keeps the form, reading one deeper.
        "form" => open.close_if_current(&["form"]),
        name if SPECIAL.contains(&name) => open.close(&[name], Stop::Scope),
        // Any other element, a link or `b` among them: not past a special element.
        name => open.close(&[name], Stop::Special),
    }
}

/// A cell or row straight in a table gets the `tbody` (and a cell the `tr`) HTML adds for it.
fn implied_row(open: &mut Open, cell: bool) {
    if open.last() == Some("table") {
        open.push("tbody".to_owned());
    }
    if cell && open.last().is_some_and(|name| matches!(name, "tbody" | "thead" | "tfoot")) {
        open.push("tr".to_owned());
    }
}

/// HTML's white space between a tag's parts.
fn tag_space(b: u8) -> bool {
    matches!(b, b'\t' | b'\n' | b'\x0c' | b'\r' | b' ')
}

/// The tag whose name starts at `from`: its name in lowercase, where it ends, and whether it
/// ends in `/>`. `None` when the page ends inside it (HTML drops such a tag).
fn tag(source: &str, from: usize) -> Option<(String, usize, bool)> {
    let bytes = source.as_bytes();
    let name_end = bytes[from..].iter().position(|b| tag_space(*b) || matches!(b, b'/' | b'>')).map_or(bytes.len(), |n| from + n);
    let name = source[from..name_end].to_ascii_lowercase();
    let mut j = name_end;
    let skip_space = |j: &mut usize| {
        while bytes.get(*j).is_some_and(|b| tag_space(*b)) {
            *j += 1;
        }
    };
    loop {
        skip_space(&mut j);
        match *bytes.get(j)? {
            b'>' => return Some((name, j + 1, false)),
            b'/' => {
                if bytes.get(j + 1) == Some(&b'>') {
                    return Some((name, j + 2, true));
                }
                j += 1;
            }
            _ => {
                // An attribute's name (its first character may be anything, `=` too), then
                // perhaps `=` and its value, quoted or not.
                j += 1;
                while bytes.get(j).is_some_and(|b| !tag_space(*b) && !matches!(b, b'/' | b'>' | b'=')) {
                    j += 1;
                }
                skip_space(&mut j);
                if bytes.get(j) == Some(&b'=') {
                    j += 1;
                    skip_space(&mut j);
                    match *bytes.get(j)? {
                        quote @ (b'"' | b'\'') => j += 2 + bytes[j + 1..].iter().position(|b| *b == quote)?,
                        b'>' => return Some((name, j + 1, false)),
                        _ => {
                            while bytes.get(j).is_some_and(|b| !tag_space(*b) && *b != b'>') {
                                j += 1;
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Where the text after `from` continues past the first `end`, or the page's end.
fn after(bytes: &[u8], from: usize, end: &[u8]) -> usize {
    find(bytes, from, end).map_or(bytes.len(), |at| at + end.len())
}

fn find(bytes: &[u8], from: usize, what: &[u8]) -> Option<usize> {
    bytes.get(from..)?.windows(what.len()).position(|w| w == what).map(|at| from + at)
}

/// Where a `<!` declaration whose body starts at `from` ends: a comment at its `-->` (or
/// `--!>`, or at once for `<!-->`), CDATA in SVG or MathML at its `]]>`, anything else at `>`.
fn after_declaration(bytes: &[u8], from: usize, foreign: bool) -> usize {
    let rest = &bytes[from.min(bytes.len())..];
    if let Some(body) = rest.strip_prefix(b"--") {
        if body.starts_with(b">") {
            return from + 3;
        }
        if body.starts_with(b"->") {
            return from + 4;
        }
        // The first `--` followed by `>` or `!>`.
        let mut j = from + 2;
        while let Some(at) = find(bytes, j, b"--") {
            match bytes.get(at + 2) {
                Some(b'>') => return at + 3,
                Some(b'!') if bytes.get(at + 3) == Some(&b'>') => return at + 4,
                _ => j = at + 1,
            }
        }
        return bytes.len();
    }
    if foreign && rest.starts_with(b"[CDATA[") {
        return after(bytes, from, b"]]>");
    }
    after(bytes, from, b">")
}

/// Where the text of a raw text element `name` that starts at `from` ends: at its end tag,
/// which the next round reads. `None` if it runs to the page's end. A script's text follows
/// HTML's rules for `<!--` and `<script>` inside it, which can hide a `</script>`.
fn raw_text_end(bytes: &[u8], from: usize, name: &str) -> Option<usize> {
    if name != "script" {
        return end_tag_at(bytes, from, name);
    }
    #[derive(PartialEq)]
    enum State {
        Data,
        Escaped,
        DoubleEscaped,
    }
    let mut state = State::Data;
    let mut i = from;
    loop {
        let at = i + bytes.get(i..)?.iter().position(|b| matches!(b, b'<' | b'-'))?;
        let rest = &bytes[at..];
        let next = match state {
            State::Data if rest.starts_with(b"<!--") => {
                state = State::Escaped;
                // `<!--` also begins the `-->` that may end it at once.
                at + 2
            }
            State::Data | State::Escaped if is_end_tag(rest, "script") => return Some(at),
            State::Escaped if rest.starts_with(b"-->") => {
                state = State::Data;
                at + 3
            }
            State::Escaped if is_start_tag(rest, "script") => {
                state = State::DoubleEscaped;
                at + 7
            }
            State::DoubleEscaped if rest.starts_with(b"-->") => {
                state = State::Data;
                at + 3
            }
            State::DoubleEscaped if is_end_tag(rest, "script") => {
                state = State::Escaped;
                at + 8
            }
            _ => at + 1,
        };
        i = next;
    }
}

/// Where the next end tag `name` after `from` starts.
fn end_tag_at(bytes: &[u8], from: usize, name: &str) -> Option<usize> {
    let mut i = from;
    loop {
        let at = i + bytes.get(i..)?.iter().position(|b| *b == b'<')?;
        if is_end_tag(&bytes[at..], name) {
            return Some(at);
        }
        i = at + 1;
    }
}

/// Whether `rest` starts with `</name` and then white space, `/` or `>`, in any case.
fn is_end_tag(rest: &[u8], name: &str) -> bool {
    rest.starts_with(b"</") && names_tag(&rest[2..], name)
}

/// Whether `rest` starts with `<name` and then white space, `/` or `>`, in any case.
fn is_start_tag(rest: &[u8], name: &str) -> bool {
    rest.starts_with(b"<") && names_tag(&rest[1..], name)
}

fn names_tag(rest: &[u8], name: &str) -> bool {
    rest.len() > name.len()
        && rest[..name.len()].eq_ignore_ascii_case(name.as_bytes())
        && (tag_space(rest[name.len()]) || matches!(rest[name.len()], b'/' | b'>'))
}

/// A block of the page, its inline text already Markdown.
#[derive(Debug)]
enum Block {
    Para(String),
    Heading(u8, String),
    Code { lang: Option<String>, code: String },
    List { start: Option<u64>, items: Vec<Vec<Block>> },
    Quote(Vec<Block>),
    Rule,
    Table(Vec<Vec<String>>),
}

fn name(node: NodeRef<'_, Node>) -> Option<&str> {
    node.value().as_element().map(|e| e.name())
}

fn attr<'a>(node: NodeRef<'a, Node>, key: &str) -> Option<&'a str> {
    node.value().as_element().and_then(|e| e.attr(key))
}

fn hidden(name: &str) -> bool {
    HIDDEN.contains(&name)
}

/// The blocks under `node`: its inline children gather into paragraphs between its blocks.
fn blocks(node: NodeRef<'_, Node>, depth: usize) -> Vec<Block> {
    let mut out = Vec::new();
    let mut para = Inline::default();
    if depth > MOST_DEPTH {
        para.text(&flat_text(node));
        para.flush(&mut out);
        return out;
    }
    for child in node.children() {
        match child.value() {
            Node::Text(text) => para.text(text),
            Node::Element(element) => {
                let tag = element.name();
                if hidden(tag) {
                    continue;
                }
                if !BLOCKS.contains(&tag) {
                    inline(child, &mut para, depth + 1);
                    continue;
                }
                para.flush(&mut out);
                block(child, tag, &mut out, depth + 1);
            }
            _ => {}
        }
    }
    para.flush(&mut out);
    out
}

/// A block element's blocks, added to `out`.
fn block(node: NodeRef<'_, Node>, tag: &str, out: &mut Vec<Block>, depth: usize) {
    match tag {
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
            let level = tag.as_bytes()[1] - b'0';
            let mut text = Inline::default();
            inline_children(node, &mut text, depth);
            let said = text.finish().replace("\\\n", " ");
            if !said.is_empty() {
                out.push(Block::Heading(level, said));
            }
        }
        "ul" | "ol" | "menu" | "dir" => {
            let start = if tag == "ol" {
                Some(attr(node, "start").and_then(|s| s.trim().parse::<u64>().ok()).unwrap_or(1).min(999_999_999))
            } else {
                None
            };
            let mut items = Vec::new();
            let mut loose = Vec::new();
            for child in node.children() {
                if name(child) == Some("li") {
                    if !loose.is_empty() {
                        items.push(std::mem::take(&mut loose));
                    }
                    items.push(blocks(child, depth + 1));
                } else if child.value().is_element() && name(child).is_some_and(hidden) {
                    continue;
                } else {
                    // Text or elements straight in a list read as an item of their own.
                    loose.extend(blocks_of(child, depth + 1));
                }
            }
            if !loose.is_empty() {
                items.push(loose);
            }
            if !items.is_empty() {
                out.push(Block::List { start, items });
            }
        }
        "blockquote" => {
            let inner = blocks(node, depth);
            if !inner.is_empty() {
                out.push(Block::Quote(inner));
            }
        }
        "pre" | "listing" | "xmp" | "plaintext" => {
            let lang = language(node);
            let mut code = flat_text(node);
            // A newline straight after `<pre>` isn't part of it (HTML's parsing rules).
            if code.starts_with('\n') {
                code.remove(0);
            }
            let code = code.trim_end_matches(['\n', ' ', '\t']).to_owned();
            if !code.is_empty() {
                out.push(Block::Code { lang, code });
            }
        }
        "hr" => out.push(Block::Rule),
        "table" => {
            let rows = table(node, depth);
            if !rows.is_empty() {
                out.push(Block::Table(rows));
            }
        }
        "dt" => {
            let mut text = Inline::default();
            inline_children(node, &mut text, depth);
            let said = text.finish();
            if !said.is_empty() {
                out.push(Block::Para(format!("**{said}**")));
            }
        }
        _ => out.extend(blocks(node, depth)),
    }
}

/// The blocks a single node makes, whether it's text, inline or a block.
fn blocks_of(node: NodeRef<'_, Node>, depth: usize) -> Vec<Block> {
    let mut out = Vec::new();
    match node.value() {
        Node::Text(text) => {
            let mut para = Inline::default();
            para.text(text);
            para.flush(&mut out);
        }
        Node::Element(element) => {
            let tag = element.name();
            if BLOCKS.contains(&tag) {
                block(node, tag, &mut out, depth);
            } else {
                let mut para = Inline::default();
                inline(node, &mut para, depth);
                para.flush(&mut out);
            }
        }
        _ => {}
    }
    out
}

/// A code block's language, from `class="language-rust"` (or `lang-rust`) on the `<pre>` or
/// the `<code>` in it: letters, digits and `+-_#.` only.
fn language(pre: NodeRef<'_, Node>) -> Option<String> {
    let code = pre.children().find(|c| name(*c) == Some("code"));
    [Some(pre), code].into_iter().flatten().find_map(|node| {
        let class = attr(node, "class")?;
        class.split_ascii_whitespace().find_map(|word| {
            let lang = word.strip_prefix("language-").or_else(|| word.strip_prefix("lang-"))?;
            let ok = !lang.is_empty()
                && lang.len() <= 32
                && lang.chars().all(|c| c.is_ascii_alphanumeric() || "+-_#.".contains(c));
            ok.then(|| lang.to_owned())
        })
    })
}

/// A table's rows, each a list of its cells' inline Markdown, the header first: the rows in
/// the table itself or its sections, not those of a table nested in a cell.
fn table(node: NodeRef<'_, Node>, depth: usize) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    for child in node.children() {
        match name(child) {
            Some("tr") => rows.push(child),
            Some("thead" | "tbody" | "tfoot") => rows.extend(child.children().filter(|row| name(*row) == Some("tr"))),
            _ => {}
        }
    }
    rows.into_iter()
        .map(|row| {
            row.children()
                .filter(|cell| matches!(name(*cell), Some("td" | "th")))
                .map(|cell| {
                    let mut text = Inline::default();
                    inline_children(cell, &mut text, depth + 1);
                    // A cell is one line: its breaks read as spaces.
                    pipes_escaped(&text.finish().replace("\\\n", " ").replace('\n', " "))
                })
                .collect::<Vec<_>>()
        })
        .filter(|cells| !cells.is_empty())
        .collect()
}

/// A cell's Markdown with every `|` that would end the cell escaped. The page's own text is
/// escaped already, but a code span's or a link's `|` is written as is, and a table row splits
/// on it even there (GFM reads `\|` as `|` inside a cell's code span).
fn pipes_escaped(cell: &str) -> String {
    let mut out = String::with_capacity(cell.len());
    let mut backslashes = 0;
    for c in cell.chars() {
        if c == '|' && backslashes % 2 == 0 {
            out.push('\\');
        }
        backslashes = if c == '\\' { backslashes + 1 } else { 0 };
        out.push(c);
    }
    out
}

/// Every text under `node`, as written, without recursing (a page may nest deeply).
fn flat_text(node: NodeRef<'_, Node>) -> String {
    let mut out = String::new();
    let mut skip_until: Option<ego_tree::NodeId> = None;
    for edge in node.traverse() {
        match edge {
            ego_tree::iter::Edge::Open(n) => {
                if skip_until.is_some() {
                    continue;
                }
                match n.value() {
                    Node::Text(text) => out.push_str(text),
                    Node::Element(e) if hidden(e.name()) => skip_until = Some(n.id()),
                    Node::Element(e) if e.name() == "br" => out.push('\n'),
                    _ => {}
                }
            }
            ego_tree::iter::Edge::Close(n) => {
                if skip_until == Some(n.id()) {
                    skip_until = None;
                }
            }
        }
    }
    out
}

/// A paragraph's Markdown as it's gathered: text escaped, white space collapsed.
#[derive(Default)]
struct Inline {
    out: String,
    /// Whether white space came before anything was written, so an element this gathers for
    /// can keep that space outside itself (`Read<a> the guide</a>` reads "Read the guide").
    lead: bool,
}

impl Inline {
    /// Page text, escaped, with its runs of white space as one space (HTML's own rule). A
    /// mention stays as written, for the chat to show as the name it stands for.
    fn text(&mut self, text: &str) {
        let mut rest = text;
        while let Some(c) = rest.chars().next() {
            if let Some((_, _, len)) = super::mention_token(rest) {
                self.out.push_str(&rest[..len]);
                rest = &rest[len..];
                continue;
            }
            if c.is_ascii_whitespace() {
                self.space();
            } else {
                push_escaped(&mut self.out, c);
            }
            rest = &rest[c.len_utf8()..];
        }
    }

    /// One space between words: none at a line's start or after another, and before anything
    /// is written it's kept as [`Inline::lead`].
    fn space(&mut self) {
        if self.out.is_empty() {
            self.lead = true;
        } else if !self.out.ends_with([' ', '\n']) {
            self.out.push(' ');
        }
    }

    /// Markdown of its own, as is.
    fn raw(&mut self, markdown: &str) {
        self.out.push_str(markdown);
    }

    /// A line break.
    fn line_break(&mut self) {
        let trimmed = self.out.trim_end_matches(' ').len();
        self.out.truncate(trimmed);
        if !self.out.is_empty() && !self.out.ends_with('\n') {
            self.out.push_str("\\\n");
        }
    }

    /// What was gathered, trimmed, without a break at its end (a lone `\` would show).
    fn finish(self) -> String {
        let mut said = self.out;
        loop {
            let kept = said.trim_end_matches(' ').len();
            said.truncate(kept);
            match said.strip_suffix("\\\n") {
                Some(rest) => said.truncate(rest.len()),
                None => break,
            }
        }
        said.trim().to_owned()
    }

    /// Ends the paragraph, adding it to `out` if it has anything in it.
    fn flush(&mut self, out: &mut Vec<Block>) {
        let said = std::mem::take(self).finish();
        if !said.is_empty() {
            out.push(Block::Para(said));
        }
    }
}

/// An inline element's Markdown, added to `para`.
fn inline(node: NodeRef<'_, Node>, para: &mut Inline, depth: usize) {
    let Some(tag) = name(node) else {
        if let Node::Text(text) = node.value() {
            para.text(text);
        }
        return;
    };
    if hidden(tag) {
        return;
    }
    if depth > MOST_DEPTH {
        para.text(&flat_text(node));
        return;
    }
    match tag {
        "br" => para.line_break(),
        "img" => {
            let alt = attr(node, "alt").map(str::trim).filter(|alt| !alt.is_empty()).unwrap_or("Image");
            let mut said = String::new();
            for c in alt.chars().filter(|c| !c.is_control()) {
                push_escaped(&mut said, c);
            }
            // Never the page's address: nothing is fetched, and Rune draws the broken-image
            // glyph and the alt text in its place.
            para.raw(&format!("![{said}]({PICTURE})"));
        }
        "code" | "kbd" | "samp" | "tt" | "var" => {
            let text = flat_text(node);
            let code: String = text.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
            if text.starts_with(|c: char| c.is_ascii_whitespace()) {
                para.space();
            }
            if !code.is_empty() {
                para.raw(&code_span(&code));
                if text.ends_with(|c: char| c.is_ascii_whitespace()) {
                    para.space();
                }
            }
        }
        "strong" | "b" => wrap(node, para, depth, "**"),
        "em" | "i" | "cite" | "dfn" => wrap(node, para, depth, "*"),
        "del" | "s" | "strike" => wrap(node, para, depth, "~~"),
        "a" => {
            let mut text = Inline::default();
            inline_children(node, &mut text, depth);
            // The link's outer spaces sit outside it, so the words around it stay apart.
            if text.lead {
                para.space();
            }
            let trailing = text.out.ends_with(' ');
            let said = text.finish();
            match attr(node, "href").and_then(safe_link) {
                Some(url) if !said.is_empty() => para.raw(&format!("[{said}](<{url}>)")),
                _ => para.raw(&said),
            }
            if trailing && !said.is_empty() {
                para.space();
            }
        }
        // A block inside an inline element (a `<div>` in a `<span>`) still starts a line.
        tag if BLOCKS.contains(&tag) => {
            para.line_break();
            inline_children(node, para, depth);
            para.line_break();
        }
        _ => inline_children(node, para, depth),
    }
}

fn inline_children(node: NodeRef<'_, Node>, para: &mut Inline, depth: usize) {
    for child in node.children() {
        inline(child, para, depth + 1);
    }
}

/// `node`'s Markdown between `mark`s, with its outer spaces outside them so the marks hold.
fn wrap(node: NodeRef<'_, Node>, para: &mut Inline, depth: usize, mark: &str) {
    let mut text = Inline::default();
    inline_children(node, &mut text, depth);
    let raw = text.out;
    let said = raw.trim();
    if text.lead || raw.starts_with(' ') {
        para.space();
    }
    if said.is_empty() {
        return;
    }
    para.raw(&format!("{mark}{said}{mark}"));
    if raw.ends_with(' ') {
        para.space();
    }
}

/// `code` as an inline code span, fenced by more backticks than it has in a row.
fn code_span(code: &str) -> String {
    let longest = longest_run(code, '`');
    let fence = "`".repeat(longest + 1);
    let pad = if code.starts_with('`') || code.ends_with('`') { " " } else { "" };
    format!("{fence}{pad}{code}{pad}{fence}")
}

fn longest_run(text: &str, of: char) -> usize {
    let (mut longest, mut run) = (0, 0);
    for c in text.chars() {
        run = if c == of { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    longest
}

/// Writes `c` so Markdown reads it as itself: ASCII punctuation is escaped.
pub(super) fn push_escaped(out: &mut String, c: char) {
    if c.is_ascii_punctuation() {
        out.push('\\');
    }
    out.push(c);
}

/// A link's address if it goes to a web page or mail (`http:`, `https:`, `mailto:`), ready to
/// sit in `<…>`. Anything else (`javascript:`, `data:`, `file:`, a page-relative path) isn't a
/// link here. Tabs and newlines inside are dropped first, as a browser drops them, so they
/// can't hide a scheme.
pub(super) fn safe_link(href: &str) -> Option<String> {
    let cleaned: String = href.trim().chars().filter(|c| !c.is_ascii_whitespace() && !c.is_control()).collect();
    if !super::opens(&cleaned) {
        return None;
    }
    let mut url = String::with_capacity(cleaned.len());
    for c in cleaned.chars() {
        match c {
            '<' => url.push_str("%3C"),
            '>' => url.push_str("%3E"),
            '\\' => url.push_str("%5C"),
            c => url.push(c),
        }
    }
    Some(url)
}

/// The blocks as Markdown, a blank line between each.
fn write_blocks(out: &mut String, blocks: &[Block]) {
    // Lists side by side alternate their markers, or Markdown would read them as one.
    let mut lists = 0;
    for (i, block) in blocks.iter().enumerate() {
        if i > 0 {
            out.push_str("\n\n");
        }
        if matches!(block, Block::List { .. }) {
            lists += 1;
        } else {
            lists = 0;
        }
        write_block(out, block, lists % 2 == 0);
    }
}

fn write_block(out: &mut String, block: &Block, other_marker: bool) {
    match block {
        Block::Para(said) => out.push_str(said),
        Block::Heading(level, said) => {
            out.push_str(&"#".repeat(usize::from(*level)));
            out.push(' ');
            out.push_str(said);
        }
        Block::Code { lang, code } => {
            let fence = "`".repeat(longest_run(code, '`').max(2) + 1);
            out.push_str(&fence);
            if let Some(lang) = lang {
                out.push_str(lang);
            }
            out.push('\n');
            out.push_str(code);
            out.push('\n');
            out.push_str(&fence);
        }
        Block::List { start, items } => {
            // An item of several blocks makes the list loose: a blank line between items.
            let loose = items.iter().any(|item| item.len() > 1);
            for (n, item) in items.iter().enumerate() {
                if n > 0 {
                    out.push('\n');
                    if loose {
                        out.push('\n');
                    }
                }
                let marker = match start {
                    Some(start) => format!("{}{} ", start + n as u64, if other_marker { ')' } else { '.' }),
                    None => format!("{} ", if other_marker { '*' } else { '-' }),
                };
                let mut inner = String::new();
                write_blocks(&mut inner, item);
                out.push_str(&marker);
                let pad = " ".repeat(marker.len());
                for (i, line) in inner.split('\n').enumerate() {
                    if i > 0 {
                        out.push('\n');
                        if !line.is_empty() {
                            out.push_str(&pad);
                        }
                    }
                    out.push_str(line);
                }
            }
        }
        Block::Quote(inner) => {
            let mut said = String::new();
            write_blocks(&mut said, inner);
            for (i, line) in said.split('\n').enumerate() {
                if i > 0 {
                    out.push('\n');
                }
                out.push('>');
                if !line.is_empty() {
                    out.push(' ');
                    out.push_str(line);
                }
            }
        }
        Block::Rule => out.push_str("---"),
        Block::Table(rows) => {
            let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
            let line = |cells: &[String]| {
                let mut line = String::from("|");
                for i in 0..columns {
                    line.push(' ');
                    line.push_str(cells.get(i).map_or("", String::as_str));
                    line.push_str(" |");
                }
                line
            };
            out.push_str(&line(&rows[0]));
            out.push('\n');
            out.push('|');
            out.push_str(&" --- |".repeat(columns));
            for row in &rows[1..] {
                out.push('\n');
                out.push_str(&line(row));
            }
        }
    }
}
