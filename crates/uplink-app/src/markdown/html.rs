//! An HTML page as Markdown, so it draws with the same blocks as a doc: headings, paragraphs,
//! lists, quotes, code, links, tables as simple grids, and images as their alt text.
//!
//! Nothing in the page runs or loads. Scripts, styles, frames, forms' fields and media are
//! left out, every attribute but a link's `href`, an image's `alt`, a list's `start` and a code
//! block's language is ignored, and a link stays a link only to a web page or a mail address.
//! The page's own text is escaped, so it reads as written and never as Markdown or HTML.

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
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr",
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

/// About how deep the page's tags nest, from its text alone: each start tag opens a level and
/// each end tag closes one. It can only read deeper than the page is (an unclosed `<p>`), never
/// shallower, so a page under the limit really is.
fn nesting(source: &str) -> usize {
    let bytes = source.as_bytes();
    let (mut depth, mut most) = (0usize, 0usize);
    let mut i = 0;
    while let Some(at) = bytes[i..].iter().position(|b| *b == b'<') {
        i += at + 1;
        match bytes.get(i) {
            Some(b'/') => depth = depth.saturating_sub(1),
            Some(b) if b.is_ascii_alphabetic() => {
                let name_end = bytes[i..].iter().position(|b| !b.is_ascii_alphanumeric()).map_or(bytes.len(), |n| i + n);
                let name = source[i..name_end].to_ascii_lowercase();
                let tag_end = bytes[name_end..].iter().position(|b| *b == b'>').map_or(bytes.len(), |n| name_end + n);
                let closes_itself = tag_end > 0 && bytes.get(tag_end - 1) == Some(&b'/');
                if !VOID.contains(&name.as_str()) && !closes_itself {
                    depth += 1;
                    most = most.max(depth);
                }
            }
            _ => {}
        }
    }
    most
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
    /// Page text, escaped, with its runs of white space as one space (HTML's own rule).
    fn text(&mut self, text: &str) {
        for c in text.chars() {
            if c.is_ascii_whitespace() {
                self.space();
            } else {
                push_escaped(&mut self.out, c);
            }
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
