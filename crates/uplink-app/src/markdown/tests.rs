use rune_kit::markdown::{Block, Inline, parse};

use super::html::{PICTURE, TOO_MUCH, nesting, to_markdown};
use super::{PAGES_KEPT, Pages, escape, opens};

/// The blocks an HTML page reads as.
fn page(html: &str) -> Vec<Block> {
    parse(&to_markdown(html))
}

fn para(block: &Block) -> &Inline {
    match block {
        Block::Para(inline) => inline,
        other => panic!("not a paragraph: {other:?}"),
    }
}

fn items(block: &Block) -> (Option<u64>, &Vec<Vec<Block>>) {
    match block {
        Block::List { start, items } => (*start, items),
        other => panic!("not a list: {other:?}"),
    }
}

/// Every text in the blocks, in order.
fn texts(blocks: &[Block]) -> Vec<String> {
    let mut out = Vec::new();
    for block in blocks {
        match block {
            Block::Para(inline) | Block::Heading(_, inline) => out.push(inline.text.clone()),
            Block::Code(code) | Block::Diff(code) | Block::Mermaid(code) => out.push(code.clone()),
            Block::List { items, .. } => items.iter().for_each(|item| out.extend(texts(item))),
            Block::Quote(inner) => out.extend(texts(inner)),
            Block::Table(table) => {
                out.extend(table.head.iter().map(|cell| cell.text.clone()));
                out.extend(table.rows.iter().flatten().map(|cell| cell.text.clone()));
            }
            Block::Image { alt, .. } => out.push(alt.clone()),
            Block::Rule => {}
        }
    }
    out
}

/// Every link destination in the blocks.
fn links(blocks: &[Block]) -> Vec<String> {
    let of = |inline: &Inline| inline.links.iter().map(|(_, _, url)| url.clone()).collect::<Vec<_>>();
    let mut out = Vec::new();
    for block in blocks {
        match block {
            Block::Para(inline) | Block::Heading(_, inline) => out.extend(of(inline)),
            Block::List { items, .. } => items.iter().for_each(|item| out.extend(links(item))),
            Block::Quote(inner) => out.extend(links(inner)),
            Block::Table(table) => table.head.iter().chain(table.rows.iter().flatten()).for_each(|cell| out.extend(of(cell))),
            _ => {}
        }
    }
    out
}

#[test]
fn a_pages_headings_paragraphs_and_inline_styles_read_as_blocks() {
    let blocks = page("<h1>Reef  Runner</h1><p>A <b>fast</b>\n   game, <em>calm</em> at heart.</p><h3>Soon</h3>");
    assert!(matches!(&blocks[0], Block::Heading(1, inline) if inline.text == "Reef Runner"));
    let line = para(&blocks[1]);
    assert_eq!(line.text, "A fast game, calm at heart.");
    assert_eq!(line.spans.len(), 2, "bold and italic: {:?}", line.spans);
    assert!(matches!(&blocks[2], Block::Heading(3, inline) if inline.text == "Soon"));
}

#[test]
fn a_pages_lists_nest_and_keep_their_numbers() {
    let blocks = page("<ul><li>Made by four</li><li>Platforms:<ol start=\"3\"><li>Windows</li><li>Linux</li></ol></li><li>Soon</li></ul>");
    assert_eq!(blocks.len(), 1);
    let (start, list) = items(&blocks[0]);
    assert_eq!(start, None);
    assert_eq!(list.len(), 3);
    assert_eq!(para(&list[0][0]).text, "Made by four");
    assert_eq!(para(&list[1][0]).text, "Platforms:");
    let (start, inner) = items(&list[1][1]);
    assert_eq!(start, Some(3));
    assert_eq!(texts(&inner.concat()), ["Windows", "Linux"]);
    assert_eq!(para(&list[2][0]).text, "Soon");
}

#[test]
fn lists_side_by_side_stay_two_lists() {
    let blocks = page("<ul><li>one</li></ul><ul><li>two</li></ul><ol><li>three</li></ol><ol><li>four</li></ol>");
    assert_eq!(blocks.len(), 4, "{blocks:?}");
}

#[test]
fn a_pages_code_keeps_its_lines_and_characters() {
    let blocks = page("<pre><code class=\"language-rust\">fn main() {\n    if a < b &amp;&amp; c { *d = `e`; }\n}\n</code></pre>");
    match &blocks[..] {
        [Block::Code(code)] => assert_eq!(code.trim_end(), "fn main() {\n    if a < b && c { *d = `e`; }\n}"),
        other => panic!("not one code block: {other:?}"),
    }
    let inline = page("<p>Run <code>cargo  test</code> and <code>a`b</code>.</p>");
    let line = para(&inline[0]);
    // Inline code sits between direction isolates and narrow spaces, which read as nothing.
    let shown: String = line.text.chars().filter(|c| !matches!(c, '\u{2066}'..='\u{2069}' | '\u{202f}')).collect();
    assert_eq!(shown, "Run cargo test and a`b.");
}

#[test]
fn only_links_to_web_pages_and_mail_stay_links() {
    let blocks = page(
        "<p><a href=\"https://example.com/a?b=1\">site</a> <a href=\"mailto:press@example.com\">mail</a> \
         <a href=\"javascript:alert(1)\">js</a> <a href=\"java\tscript:alert(1)\">tab</a> \
         <a href=\" JAVASCRIPT:alert(1)\">caps</a> <a href=\"data:text/html,hi\">data</a> \
         <a href=\"/relative\">here</a> <a href=\"#top\">top</a> <a href=\"https://x.test/a>b\">angle</a></p>",
    );
    assert_eq!(links(&blocks), ["https://example.com/a?b=1", "mailto:press@example.com", "https://x.test/a%3Eb"]);
    assert_eq!(para(&blocks[0]).text, "site mail js tab caps data here top angle");
}

#[test]
fn a_pages_text_reads_as_written_and_never_as_markdown() {
    let said = "*not bold* _nor this_ # not a heading [x](https://y.test) <b>tag</b> 1. \\ `tick` | pipe ~~no~~";
    let html = format!("<p>{}</p>", said.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;"));
    let blocks = page(&html);
    assert_eq!(blocks.len(), 1);
    let line = para(&blocks[0]);
    assert_eq!(line.text, said);
    assert!(line.spans.is_empty() && line.links.is_empty(), "{line:?}");
    // A line of its own that looks like a list, a rule or a heading stays text too.
    let lines = page("<p>1. one<br>- two<br>---<br># three</p>");
    assert_eq!(texts(&lines), ["1. one\n- two\n---\n# three"]);
}

#[test]
fn a_malicious_page_shows_nothing_active() {
    let html = r#"<html><head><title>T</title><script>steal()</script><style>p{}</style>
        <meta http-equiv="refresh" content="0;url=https://evil.test"></head>
        <body onload="steal()"><p onclick="steal()">Hello <a href="javascript:steal()" onmouseover="steal()">there</a></p>
        <img src="https://evil.test/pixel.png" onerror="steal()" alt="A pixel">
        <iframe src="https://evil.test"></iframe><object data="x.swf">flash</object>
        <svg><script>steal()</script><text>svg text</text></svg>
        <form action="https://evil.test"><input value="secret"><textarea>typed</textarea><button>Send</button></form>
        <noscript>no script</noscript><template><p>later</p></template>
        <script>document.write("<p>written</p>")</script></body></html>"#;
    let markdown = to_markdown(html);
    for gone in ["steal", "evil", "secret", "typed", "svg text", "flash", "written", "later", "no script", "<", ">"] {
        assert!(!markdown.contains(gone), "{gone:?} in {markdown:?}");
    }
    let blocks = parse(&markdown);
    assert!(links(&blocks).is_empty());
    let shown = texts(&blocks);
    assert!(shown.iter().any(|t| t == "Hello there"), "{shown:?}");
    assert!(shown.iter().any(|t| t == "Send"), "{shown:?}");
    assert!(
        blocks.iter().any(|b| matches!(b, Block::Image { src, alt, .. } if src == PICTURE && alt == "A pixel")),
        "the image is a placeholder with its alt text: {blocks:?}"
    );
}

#[test]
fn a_pages_tables_quotes_and_rules_read_as_blocks() {
    let blocks = page(
        "<table><thead><tr><th>Edition</th><th>Price</th></tr></thead><tbody>\
         <tr><td>Standard</td><td>$14.99</td></tr><tr><td>Deluxe | soundtrack</td></tr></tbody></table>\
         <blockquote><p>Calm.</p><p>Fast.</p></blockquote><hr><dl><dt>Team</dt><dd>Four people</dd></dl>",
    );
    let Block::Table(table) = &blocks[0] else { panic!("not a table: {:?}", blocks[0]) };
    assert_eq!(table.head.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(), ["Edition", "Price"]);
    assert_eq!(table.rows[0].iter().map(|c| c.text.as_str()).collect::<Vec<_>>(), ["Standard", "$14.99"]);
    assert_eq!(table.rows[1][0].text, "Deluxe | soundtrack");
    assert!(matches!(&blocks[1], Block::Quote(inner) if texts(inner) == ["Calm.", "Fast."]));
    assert!(matches!(blocks[2], Block::Rule));
    assert_eq!(texts(&blocks[3..]), ["Team", "Four people"]);
}

#[test]
fn a_deeply_nested_page_converts_or_says_it_cant() {
    let nest = |depth: usize| {
        format!("{}deep text{}", "<div><ul><li><blockquote>".repeat(depth), "</blockquote></li></ul></div>".repeat(depth))
    };
    // Deeper than the blocks nest, but not too deep to read: the rest reads as one paragraph.
    let markdown = to_markdown(&nest(100));
    assert!(markdown.contains("deep text"), "{markdown}");
    // Too deep to parse quickly: it says so at once, and the source still shows it.
    let started = std::time::Instant::now();
    assert_eq!(to_markdown(&nest(20_000)), TOO_MUCH);
    assert!(started.elapsed().as_secs_f32() < 1.0);
}

/// How deep the elements of `html` nest once HTML has parsed it.
fn parsed_depth(html: &str) -> usize {
    let page = scraper::Html::parse_document(html);
    let (mut depth, mut most) = (0, 0);
    for edge in page.tree.root().traverse() {
        match edge {
            ego_tree::iter::Edge::Open(node) if node.value().is_element() => {
                depth += 1;
                most = most.max(depth);
            }
            ego_tree::iter::Edge::Close(node) if node.value().is_element() => depth -= 1,
            _ => {}
        }
    }
    most
}

#[test]
fn end_tags_html_lets_a_page_leave_out_dont_count_as_nesting() {
    let pages = [
        format!("<ul>{}</ul>", "<li>An item".repeat(2_000)),
        format!("<dl>{}</dl>", "<dt>Term<dd>Meaning".repeat(1_000)),
        format!("<div>{}</div>", "<p>A paragraph".repeat(2_000)),
        "<p>Before a list<ul><li>One<li>Two</ul>".repeat(1_000),
        format!("<table>{}</table>", "<tr><td>A<td>B<th>C".repeat(1_000)),
        format!("<table><thead><tr><th>A{}</table>", "<tbody><tr><td>B".repeat(1_000)),
        format!("<select>{}</select>", "<optgroup label=x><option>A<option>B".repeat(1_000)),
        "<h1>One<h2>Two<h3>Three".repeat(1_000),
        "<p><a href=\"https://example.com\">a link<a href=\"https://example.com\">another</a>".repeat(1_000),
        format!("<svg>{}</svg>", "<path d=\"M0 0\"/><circle r=\"1\"/>".repeat(1_000)),
    ];
    for page in &pages {
        assert!(nesting(page) <= 8, "{} deep: {}", nesting(page), &page[..60]);
        assert_ne!(to_markdown(page), TOO_MUCH, "{}", &page[..60]);
    }
}

#[test]
fn the_nesting_count_reads_no_shallower_than_html_parses() {
    // Pages made to look shallow to a count that only matches `<` and `</`, each as deep as
    // HTML parses it.
    let tricks = [
        "<div></span>",
        "<div><!-- </div> -->",
        "<div><!-- </div> --!>",
        "<div title=\"</div>\">",
        "<div title='</div>'>",
        "<div/>",
        "<div><style></div></style>",
        "<div><textarea></div></textarea>",
        "<div><title></div></title>",
        "<div><script><!--<script></script></div></script>",
        "<span><div></span>",
        "<b><div></b>",
        "<li><div></li>",
        "<table><tr><td><table><tr><td>",
        "<svg><foreignObject><x-a/>",
        "<svg><desc><x-a/>",
        "<ul><li><ul><li>",
        "<p><button><p>",
        "<p><table><p>",
        "<form><div></form>",
        "<div><form><div></form>",
    ];
    for trick in tricks {
        let page = trick.repeat(60);
        let (counted, parsed) = (nesting(&page), parsed_depth(&page));
        // HTML adds `html` and `body` itself.
        assert!(counted + 2 >= parsed, "{trick}: counted {counted}, parsed {parsed}");
        if parsed >= 60 {
            assert_eq!(to_markdown(&trick.repeat(1_000)), TOO_MUCH, "{trick}");
        }
    }
}

#[test]
fn counting_a_large_page_takes_little_time() {
    // 500 open elements, then a tag that looks among them, again and again.
    let pages = [
        format!("{}{}", "<span>".repeat(500), "</x>".repeat(400_000)),
        format!("{}{}", "<i>".repeat(500), "<br>".repeat(400_000)),
        format!("{}{}", "<div>".repeat(500), "<li>".repeat(400_000)),
        format!("<svg>{}", "<g>".repeat(500) + &"<!---->".repeat(250_000)),
    ];
    for page in &pages {
        let started = std::time::Instant::now();
        nesting(page);
        // Without optimizations: one that walked the open elements for each tag took minutes.
        assert!(started.elapsed().as_secs_f32() < 5.0, "took {:?}", started.elapsed());
    }
}

#[test]
fn a_messages_markdown_reads_as_blocks() {
    let blocks = parse(
        "## Fixes\n\n1. Serve **AVIF**\n2. Lazy load\n   - the table\n   - the FAQ\n\n```ts\nconst a = 1;\n```\n\n\
         See [the report](https://example.com/r) and `docs/perf.md`.\n\n> Quoted",
    );
    assert!(matches!(&blocks[0], Block::Heading(2, inline) if inline.text == "Fixes"));
    let (start, list) = items(&blocks[1]);
    assert_eq!(start, Some(1));
    assert_eq!(texts(&list[1][1..]), ["the table", "the FAQ"]);
    assert!(matches!(&blocks[2], Block::Code(code) if code.trim_end() == "const a = 1;"));
    assert_eq!(links(&blocks[3..4]), ["https://example.com/r"]);
    assert!(matches!(&blocks[4], Block::Quote(_)));
}

#[test]
fn an_escaped_name_reads_as_written() {
    let blocks = parse(&format!("hi @{}", escape("Reef_bot *2* [x]")));
    let line = para(&blocks[0]);
    assert_eq!(line.text, "hi @Reef_bot *2* [x]");
    assert!(line.spans.is_empty() && line.links.is_empty());
}

#[test]
fn links_open_only_to_web_pages_mail_and_the_apps_own_places() {
    for url in ["https://example.com", "HTTP://example.com", "mailto:a@example.com", "uplink-room://open/team/t"] {
        assert!(opens(url), "{url}");
    }
    for url in ["javascript:alert(1)", "file:///etc/hosts", "data:text/html,x", "/relative", "#top", "vbscript:x", ""] {
        assert!(!opens(url), "{url}");
    }
}

#[test]
fn spaces_at_an_inline_elements_edges_keep_the_words_apart() {
    let line = |html: &str| plain(&texts(&page(html)).join("\n"));
    assert_eq!(line("<p>Read<a href=\"https://example.com\"> the guide </a>now</p>"), "Read the guide now");
    assert_eq!(line("<p>Read<a href=\"javascript:x\"> the guide </a>now</p>"), "Read the guide now");
    assert_eq!(line("<p>A<b> fast </b>game, <em>calm </em>at<i> heart</i>.</p>"), "A fast game, calm at heart.");
    assert_eq!(line("<p>Run<code> ls -a </code>now, <b><i> twice</i></b>.</p>"), "Run ls -a now, twice.");
    assert_eq!(line("<p>Read <a href=\"https://example.com\"> the guide </a> now</p>"), "Read the guide now");
    assert_eq!(line("<p><a href=\"https://example.com\"> Start </a></p>"), "Start");
}

#[test]
fn a_long_list_converts_quickly() {
    let list = format!("<ul>{}</ul>", "<li>a</li>".repeat(100_000));
    let started = std::time::Instant::now();
    let markdown = to_markdown(&list);
    assert_eq!(markdown.lines().count(), 100_000);
    assert!(started.elapsed().as_secs_f32() < 5.0, "took {:?}", started.elapsed());
}

#[test]
fn a_pipe_in_a_table_cells_code_stays_in_the_cell() {
    let blocks = page(
        "<table><tr><th>Command</th></tr><tr><td><code>ls | wc</code></td></tr>\
         <tr><td><a href=\"https://example.com/a|b\">a | b</a></td></tr></table>",
    );
    let Block::Table(table) = &blocks[0] else { panic!("not a table: {:?}", blocks[0]) };
    assert_eq!(table.head.len(), 1);
    assert_eq!(plain(&table.rows[0][0].text), "ls | wc");
    assert_eq!(table.rows[1][0].text, "a | b");
    assert_eq!(links(&blocks), ["https://example.com/a|b"]);
}

#[test]
fn a_conversation_of_many_html_messages_converts_each_once() {
    let mut pages = Pages::default();
    let mut converted = 0;
    // Every HTML message of a long conversation, drawn on one rebuild and again on the next.
    for _ in 0..3 {
        for hash in 0..200 {
            pages.get_or_convert(hash, || {
                converted += 1;
                "page".into()
            });
        }
    }
    assert_eq!(converted, 200);
}

#[test]
fn past_the_bound_the_page_used_longest_ago_goes() {
    let mut pages = Pages::default();
    let keep = |pages: &mut Pages, hash: u64| pages.get_or_convert(hash, || format!("{hash}").into());
    for hash in 0..PAGES_KEPT as u64 {
        keep(&mut pages, hash);
    }
    // Page 0 is used again, so page 1 is the one used longest ago.
    keep(&mut pages, 0);
    keep(&mut pages, 10_000);
    assert_eq!(pages.pages.len(), PAGES_KEPT);
    assert!(pages.pages.contains_key(&0));
    assert!(!pages.pages.contains_key(&1));
}

/// Text without the thin spaces and direction marks a code span is drawn with.
fn plain(text: &str) -> String {
    text.chars().filter(|c| !matches!(c, '\u{202f}' | '\u{2066}' | '\u{2069}')).collect()
}
