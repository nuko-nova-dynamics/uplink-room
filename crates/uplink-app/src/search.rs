//! Search: message text across every channel, private channel and direct message you can see,
//! narrowed by where, who, when and what a message has, best match first or newest first. A
//! result opens its conversation at the message. Live from `messages.search`, a page at a time.

use std::collections::HashMap;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use rune::{
    Align, El, ScrollSpec, Side, Span, TextEdit, TextStyle, Transition, Tx, col, edit_access, el, icon, rich, row,
    text, text_input,
};
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::chat::{self, face, mentions};
use crate::icons;
use crate::inbox::{button, format_time, wall_ms};
use crate::look::{
    BODY, COLUMN_WIDTH, CURRENT, FAINT, HOVER, LINE, LINK, MESSAGE_HOVER, MUTED, RAISED, REACTED, SMALL, SMALL_NUM,
    STRONG, TAG, TEXT, TITLE, color, grouped, motion, press_row, pressable,
};
use crate::room::{Answer, Room, Watch};
use crate::shell::{Place, Shell, nav};

/// `.pill` holding the search field, as the main view's header centers it.
const FIELD: TextStyle = TextStyle::new(14.0, 400.0).lh(20.0);
const FIELD_WIDTH: f32 = 480.0;
/// The widest a filter pill's value gets before it truncates.
const VALUE_WIDTH: f32 = 220.0;
/// A result's words: a line of the message around what matched.
const EXCERPT: TextStyle = TextStyle::new(14.0, 400.0).lh(14.0 * 1.45);
/// How much of a message comes before its first match, and how much is shown at most, in bytes
/// (lib/chat.ts, `searchExcerpt`).
const BEFORE: usize = 60;
const LENGTH: usize = 200;
const DAY_MS: f64 = 86_400_000.0;

#[derive(Default)]
pub struct Search {
    team: Option<String>,
    /// What's written in the search field.
    field: TextEdit,
    filters: Filters,
    newest: bool,
    /// The filter whose choices are open.
    menu: Option<Filter>,
    /// The search the results are for: what was searched for when Enter was pressed, with the
    /// filters and order since.
    searched: Option<Spec>,
    /// Its pages of results: the first, then one more for each "More results".
    pages: Vec<Page>,
    /// Counts searches, so an answer to one before isn't taken for this one's.
    generation: u64,
}

#[derive(Clone, Default, PartialEq)]
struct Filters {
    channel: Option<String>,
    author: Option<String>,
    when: When,
    /// The start of a recent stretch, fixed when it was picked.
    since: Option<f64>,
    has: Option<Has>,
}

#[derive(Clone, PartialEq)]
struct Spec {
    query: String,
    filters: Filters,
    newest: bool,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum When {
    #[default]
    Any,
    Today,
    Week,
    Month,
}

#[derive(Clone, Copy, PartialEq)]
enum Has {
    Attachment,
    Link,
}

#[derive(Clone, Copy, PartialEq)]
enum Filter {
    Channel,
    Author,
    When,
    Has,
    Order,
}

struct Page {
    /// The cursor it was asked for with: none for the first page.
    cursor: Option<String>,
    answer: Option<Result<Found, String>>,
    watch: Option<Watch>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Found {
    results: Vec<Hit>,
    cursor: Option<String>,
    is_done: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Hit {
    message_id: String,
    author: Author,
    #[serde(default)]
    body: String,
    reply_to: Option<String>,
    #[serde(default)]
    attachments: Vec<Value>,
    posted_at: f64,
    channel: Where,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Author {
    member_id: String,
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Where {
    channel_id: String,
    /// "channel", "private" or "direct".
    kind: String,
    name: String,
}

impl When {
    fn label(self) -> &'static str {
        match self {
            When::Any => "Any time",
            When::Today => "Today",
            When::Week => "Past 7 days",
            When::Month => "Past 30 days",
        }
    }

    /// The stretch's start, from now: today's midnight here, or a week or a month back.
    fn start(self, now_ms: f64) -> Option<f64> {
        match self {
            When::Any => None,
            When::Today => {
                let zone = TimeZone::system();
                let today = Timestamp::from_millisecond(now_ms as i64).ok()?.to_zoned_datetime(zone.clone()).date();
                let midnight = today.at(0, 0, 0, 0).to_zoned_datetime(zone).ok()?;
                Some(midnight.timestamp().as_millisecond() as f64)
            }
            When::Week => Some(now_ms - 7.0 * DAY_MS),
            When::Month => Some(now_ms - 30.0 * DAY_MS),
        }
    }
}

impl Has {
    fn arg(self) -> &'static str {
        match self {
            Has::Attachment => "attachment",
            Has::Link => "link",
        }
    }
}

impl Filter {
    fn key(self) -> &'static str {
        match self {
            Filter::Channel => "search/filter/channel",
            Filter::Author => "search/filter/from",
            Filter::When => "search/filter/when",
            Filter::Has => "search/filter/has",
            Filter::Order => "search/filter/order",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Filter::Channel => "Channel",
            Filter::Author => "From",
            Filter::When => "When",
            Filter::Has => "Has",
            Filter::Order => "Order",
        }
    }
}

impl Spec {
    /// `messages.search`'s arguments for one page.
    fn args(&self, team: &str, cursor: Option<&str>) -> Map<String, Value> {
        let mut args = Map::new();
        args.insert("teamId".into(), Value::String(team.into()));
        args.insert("query".into(), Value::String(self.query.clone()));
        if let Some(channel) = &self.filters.channel {
            args.insert("channelId".into(), Value::String(channel.clone()));
        }
        if let Some(author) = &self.filters.author {
            args.insert("authorId".into(), Value::String(author.clone()));
        }
        if let Some(since) = self.filters.since {
            args.insert("from".into(), Value::from(since));
        }
        if let Some(has) = self.filters.has {
            args.insert("has".into(), Value::String(has.arg().into()));
        }
        if self.newest {
            args.insert("sort".into(), Value::String("newest".into()));
        }
        args.insert("cursor".into(), cursor.map_or(Value::Null, |c| Value::String(c.into())));
        args
    }
}

impl Search {
    /// Starts over for `team`: a search is one team's.
    pub fn show_team(&mut self, team: Option<String>) {
        *self = Search {
            team,
            generation: self.generation + 1,
            ..Search::default()
        };
    }

    /// The results shown, across the pages answered so far.
    fn hits(&self) -> impl Iterator<Item = &Hit> {
        self.pages.iter().filter_map(|p| p.answer.as_ref()?.as_ref().ok()).flat_map(|f| &f.results)
    }

    /// The cursor for the page after the last, while there is one.
    fn next(&self) -> Option<&str> {
        let found = self.pages.last()?.answer.as_ref()?.as_ref().ok()?;
        let cursor = found.cursor.as_deref().filter(|_| !found.is_done)?;
        (!self.pages.iter().any(|p| p.cursor.as_deref() == Some(cursor))).then_some(cursor)
    }

    fn apply(&mut self, generation: u64, page: usize, answer: Answer) {
        if generation != self.generation {
            return;
        }
        let Some(page) = self.pages.get_mut(page) else { return };
        page.answer = Some(answer.and_then(|v| serde_json::from_value::<Found>(v).map_err(|e| e.to_string())));
    }
}

/// Opens Search in the main view, ready to type in, with the last search's results.
pub fn open(s: &mut Shell) {
    s.place = Place::Search;
    s.chat.close();
    s.search.field.focused = true;
}

/// Searches for what's written, with the filters and order picked. Nothing is searched for
/// until something is written (`messages.search` wants at least one word).
fn run(s: &mut Shell) {
    let query = s.search.field.text.trim().to_owned();
    if !query.is_empty() {
        search_for(s, query);
    } else {
        // An empty search shows nothing, not the last search's results under an empty field.
        s.search.searched = None;
        s.search.pages.clear();
    }
}

/// Searches for `query` with the filters and order picked, from the first page.
fn search_for(s: &mut Shell, query: String) {
    let search = &mut s.search;
    search.menu = None;
    search.generation += 1;
    search.searched = Some(Spec {
        query,
        filters: search.filters.clone(),
        newest: search.newest,
    });
    search.pages.clear();
    load(s, None);
}

/// Changes a filter, and searches again if something has been searched for.
fn narrow(s: &mut Shell, change: impl FnOnce(&mut Search)) {
    change(&mut s.search);
    s.search.menu = None;
    if let Some(query) = s.search.searched.as_ref().map(|searched| searched.query.clone()) {
        search_for(s, query);
    }
}

/// Asks for one page of the search's results, live.
fn load(s: &mut Shell, cursor: Option<String>) {
    let search = &mut s.search;
    let index = search.pages.len();
    search.pages.push(Page { cursor: cursor.clone(), answer: None, watch: None });
    let (Some(room), Some(team), Some(spec)) = (&s.room, &search.team, &search.searched) else { return };
    let generation = search.generation;
    let args = spec.args(team, cursor.as_deref());
    search.pages[index].watch = Some(watch(room, args, generation, index));
}

fn watch(room: &Room, args: Map<String, Value>, generation: u64, page: usize) -> Watch {
    room.watch("messages.search", args, move |s, _, answer| s.search.apply(generation, page, answer))
}

/// The main view's header while Search is open: the field, centered as `.pill` is.
pub fn head(search: &Search) -> (Option<El>, Option<El>) {
    let field = text_input(&search.field, FIELD)
        .key("search/field")
        .label("Search messages")
        .w_full()
        .color(color(TEXT))
        .placeholder("Search messages", color(FAINT))
        .caret(color(TEXT), color(REACTED))
        .on_edit(edit_access(|s: &mut Shell| &mut s.search.field))
        .on_submit(|s: &mut Shell, tx| {
            run(s);
            tx.instant();
        });
    let pill = row()
        .key("search/box")
        .role("search")
        .w(FIELD_WIDTH)
        .h(38.0)
        .pl(12.0)
        .pr(14.0)
        .gap(8.0)
        .center_y()
        .radius(99.0)
        .fill(color(RAISED))
        .border(1.0, color(LINE))
        .child(icon(&icons::SEARCH, 18.0).color(color(MUTED)))
        .child(col().grow(1.0).min_w(0.0).child(field));
    (None, Some(pill))
}

/// What Search shows under its header: what was searched for, the filters, and the results.
pub fn view(s: &Shell) -> El {
    let search = &s.search;
    let mut column = col().key("search/column").w_full().max_w(COLUMN_WIDTH).gap(12.0);
    if let Some(searched) = &search.searched {
        column = column.child(
            text(format!("Messages with \u{201c}{}\u{201d}", searched.query))
                .key("search/query")
                .font(TITLE)
                .color(color(TEXT))
                .wrap(),
        );
    }
    column = column.child(filters(s));
    column = match &search.searched {
        None => column.child(quiet("search/empty", "Search messages across channels and direct messages.")),
        Some(searched) => column.children(results(s, searched)),
    };
    let mut body = col()
        .key("search")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(
            col()
                .key("search/feed")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .pt(20.0)
                .px(24.0)
                .pb(24.0)
                .items_center()
                .scroll(ScrollSpec { stick_bottom: false })
                .child(column),
        );
    if let Some(filter) = search.menu {
        // Pressing anywhere else closes the choices.
        body = body
            .child(
                el().key("search/menu/outside")
                    .w_full()
                    .h_full()
                    .anchored_backdrop(filter.key())
                    // It draws nothing, so it must not go on catching presses while the menu fades.
                    .transition(Transition::none())
                    .on_press(|s: &mut Shell| s.search.menu = None),
            )
            .child(menu(s, filter).on_escape(|s: &mut Shell, tx| {
                s.search.menu = None;
                tx.instant();
            }));
    }
    body
}

/// A quiet line, as `.event` centers one.
fn quiet(key: &str, said: &str) -> El {
    row()
        .w_full()
        .my(14.0)
        .justify_center()
        .child(text(said).key(key.to_owned()).font(BODY).color(color(MUTED)).wrap())
}

/// Each filter as a pill showing what it's set to, which opens its choices, and Clear.
fn filters(s: &Shell) -> El {
    let search = &s.search;
    let filters = &search.filters;
    let places = s.chat.places();
    let channel = filters
        .channel
        .as_ref()
        .map(|id| places.iter().find(|(p, _)| p == id).map_or("A channel", |(_, label)| label.as_str()))
        .unwrap_or("Everywhere");
    let author = filters
        .author
        .as_ref()
        .map(|id| s.chat.names().get(id).map_or("Someone", String::as_str))
        .unwrap_or("Anyone");
    let has = match filters.has {
        None => "Any message",
        Some(Has::Attachment) => "With attachments",
        Some(Has::Link) => "With links",
    };
    let order = if search.newest { "Newest first" } else { "Best match first" };
    let mut line = row()
        .key("search/filters")
        .role("group")
        .label("Narrow the search")
        .w_full()
        .gap(8.0)
        .flex_wrap()
        .child(pill(search, Filter::Channel, channel, filters.channel.is_some()))
        .child(pill(search, Filter::Author, author, filters.author.is_some()))
        .child(pill(search, Filter::When, filters.when.label(), filters.when != When::Any))
        .child(pill(search, Filter::Has, has, filters.has.is_some()))
        .child(pill(search, Filter::Order, order, search.newest));
    if *filters != Filters::default() {
        line = line.child(
            button("search/clear".into(), "Clear").on_press_tx(|s: &mut Shell, tx| pick(s, tx, |s| s.filters = Filters::default())),
        );
    }
    line
}

/// Picks a choice or clears the filters. The results it asks for replace the ones shown at
/// once, as results do while typing: a new search is not news to watch arrive.
fn pick(s: &mut Shell, tx: &mut Tx, change: impl FnOnce(&mut Search)) {
    narrow(s, change);
    tx.instant();
}

/// A filter's pill: what it's set to and a chevron, bright once it narrows the search. Its fill
/// follows what it's set to quickly (`motion::STATE`), and it shrinks a little on pointer-down.
fn pill(search: &Search, filter: Filter, value: &str, set: bool) -> El {
    let open = search.menu == Some(filter);
    let tint = color(if set || open { TEXT } else { MUTED });
    let pill = row()
        .key(filter.key())
        .role("button")
        .label(format!("{}: {value}", filter.label()))
        .focusable(true)
        .h(32.0)
        .pl(14.0)
        .pr(10.0)
        .gap(6.0)
        .center_y()
        .radius(99.0)
        .fill(color(if set { CURRENT } else { RAISED }))
        .border(1.0, color(LINE))
        .hover_group()
        .hover_fill(color(HOVER))
        .motion(motion::STATE)
        .on_press(move |s: &mut Shell| {
            s.search.menu = if s.search.menu == Some(filter) { None } else { Some(filter) };
        })
        // A long channel or member name truncates, so one pill never takes a whole line.
        .child(text(value).font(STRONG).color(tint).group_color(color(TEXT)).max_w(VALUE_WIDTH).truncate().a11y_hidden())
        .child(icon(&icons::CHEVRON_DOWN, 14.0).color(tint).group_color(color(TEXT)));
    pressable(pill.expanded(open), false)
}

/// A filter's choices, under its pill. Picking one searches again.
fn menu(s: &Shell, filter: Filter) -> El {
    let search = &s.search;
    let filters = &search.filters;
    let choices: Vec<El> = match filter {
        Filter::Channel => {
            let mut places = s.chat.places();
            places.sort_by_key(|(_, label)| label.to_lowercase());
            std::iter::once((None, "Everywhere".to_owned()))
                .chain(places.into_iter().map(|(id, label)| (Some(id), label)))
                .enumerate()
                .map(|(i, (id, label))| {
                    let on = filters.channel == id;
                    choice(filter, i, &label, on, move |s| s.filters.channel = id.clone())
                })
                .collect()
        }
        Filter::Author => {
            let mut members: Vec<(&String, &String)> = s.chat.names().iter().collect();
            members.sort_by_key(|(_, name)| name.to_lowercase());
            std::iter::once((None, "Anyone".to_owned()))
                .chain(members.into_iter().map(|(id, name)| (Some(id.clone()), name.clone())))
                .enumerate()
                .map(|(i, (id, name))| {
                    let on = filters.author == id;
                    choice(filter, i, &name, on, move |s| s.filters.author = id.clone())
                })
                .collect()
        }
        Filter::When => [When::Any, When::Today, When::Week, When::Month]
            .into_iter()
            .enumerate()
            .map(|(i, when)| {
                choice(filter, i, when.label(), filters.when == when, move |s| {
                    s.filters.when = when;
                    s.filters.since = when.start(wall_ms());
                })
            })
            .collect(),
        Filter::Has => [(None, "Any message"), (Some(Has::Attachment), "With attachments"), (Some(Has::Link), "With links")]
            .into_iter()
            .enumerate()
            .map(|(i, (has, label))| choice(filter, i, label, filters.has == has, move |s| s.filters.has = has))
            .collect(),
        Filter::Order => [(false, "Best match first"), (true, "Newest first")]
            .into_iter()
            .enumerate()
            .map(|(i, (newest, label))| choice(filter, i, label, search.newest == newest, move |s| s.newest = newest))
            .collect(),
    };
    col()
        .key("search/menu")
        .role("menu")
        .label(filter.label())
        .min_w(220.0)
        .max_w(320.0)
        .max_h(360.0)
        .padding(4.0)
        .radius(12.0)
        .fill(color(RAISED))
        .border(1.0, color(LINE))
        .anchored_fit(filter.key(), Side::Bottom, Align::Start, 6.0)
        // It grows out of its pill's start, as every popover does (DESIGN.md, Motion).
        .transition(motion::popover(0.0))
        .transition_motion(motion::POP_IN, motion::POP_OUT)
        .child(col().w_full().shrink().min_h(0.0).scroll(ScrollSpec { stick_bottom: false }).children(choices))
}

fn choice(filter: Filter, i: usize, label: &str, on: bool, choose: impl Fn(&mut Search) + 'static) -> El {
    let mut row = row()
        .key(format!("{}/{i}", filter.key()))
        .role("menuitemradio")
        .label(label)
        .focusable(true)
        .checked(on)
        .w_full()
        .min_h(32.0)
        .px(10.0)
        .gap(10.0)
        .center_y()
        .radius(8.0)
        .hover_fill(color(HOVER))
        .on_press_tx(move |s: &mut Shell, tx| pick(s, tx, &choose))
        .child(text(label).font(BODY).color(color(TEXT)).grow(1.0).min_w(0.0).truncate().a11y_hidden());
    if on {
        row = row.child(icon(&icons::CHECK, 14.0).color(color(TEXT)));
    }
    press_row(row)
}

/// The results so far, how many and in what order, and More results while there are more.
fn results(s: &Shell, searched: &Spec) -> Vec<El> {
    let search = &s.search;
    let mut items = Vec::new();
    if let Some(Err(problem)) = search.pages.iter().find_map(|p| p.answer.as_ref().filter(|a| a.is_err())) {
        items.push(quiet("search/problem", problem));
        return items;
    }
    let hits: Vec<&Hit> = search.hits().collect();
    let first = search.pages.first().and_then(|p| p.answer.as_ref());
    if hits.is_empty() {
        let said = if first.is_some() {
            format!("No messages match \u{201c}{}\u{201d}.", searched.query)
        } else {
            "Searching\u{2026}".to_owned()
        };
        items.push(quiet("search/status", &said));
        return items;
    }
    let shown = if hits.len() == 1 { "1 result shown".to_owned() } else { format!("{} results shown", grouped(hits.len())) };
    let order = if searched.newest { "newest first" } else { "best match first" };
    items.push(text(format!("{shown}, {order}")).key("search/count").font(SMALL).color(color(FAINT)));
    items.push(
        col()
            .key("search/results")
            .w_full()
            .children(hits.iter().map(|hit| result(s.chat.names(), &searched.query, hit))),
    );
    let loading = search.pages.last().is_some_and(|p| p.answer.is_none());
    if loading {
        items.push(quiet("search/status", "Loading more results\u{2026}"));
    } else if let Some(next) = search.next() {
        let next = next.to_owned();
        items.push(
            row().w_full().justify_center().child(
                button("search/more".into(), "More results").on_press(move |s: &mut Shell| load(s, Some(next.clone()))),
            ),
        );
    } else if search.pages.len() > 1 {
        items.push(quiet("search/status", "No more results."));
    }
    items
}

/// One result: who wrote it, where and when, and the words around what matched. Pressing it
/// opens its conversation at the message.
fn result(names: &HashMap<String, String>, query: &str, hit: &Hit) -> El {
    let place = match hit.channel.kind.as_str() {
        "direct" => "Direct message".to_owned(),
        "private" => hit.channel.name.clone(),
        _ => format!("#{}", hit.channel.name),
    };
    let mut head = row()
        .w_full()
        .gap(8.0)
        .center_y()
        // The name and the place give way before the time and the tags after them.
        .child(text(hit.author.name.as_str()).font(STRONG).color(color(TEXT)).truncate().min_w(0.0).shrink())
        .child(text(place.as_str()).font(SMALL).color(color(MUTED)).min_w(0.0).truncate());
    if hit.reply_to.is_some() {
        head = head.child(
            el().radius(4.0).fill(color(RAISED)).px(6.0).py(1.0).child(text("In a thread").font(TAG).color(color(MUTED))),
        );
    }
    head = head.child(text(format_time(hit.posted_at, wall_ms())).font(SMALL_NUM).color(color(FAINT)));
    if !hit.attachments.is_empty() {
        head = head.child(
            row()
                .gap(4.0)
                .center_y()
                .child(icon(&icons::PAPERCLIP, 14.0).color(color(FAINT)))
                .child(text(grouped(hit.attachments.len())).font(SMALL_NUM).color(color(FAINT))),
        );
    }
    let (said, spans) = excerpt(&hit.body, query, names);
    let (channel, message) = (hit.channel.channel_id.clone(), hit.message_id.clone());
    let line = row()
        .key(format!("search/result/{}", hit.message_id))
        .role("button")
        .label(format!("{}, {place}: {said}", hit.author.name))
        .focusable(true)
        .w_full()
        .px(8.0)
        .py(10.0)
        .gap(12.0)
        .radius(10.0)
        .hover_fill(color(MESSAGE_HOVER))
        // Opening a result is navigation: the conversation is simply there.
        .on_press_tx(nav(move |s: &mut Shell| chat::open_at(s, &channel, &message)))
        .child(face(&hit.author.member_id, &hit.author.name, 24.0))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(head)
                .child(rich(said, spans).key(format!("search/result/{}/body", hit.message_id)).font(EXCERPT).color(color(TEXT)).w_full()),
        );
    press_row(line)
}

/// A result's words: the message on one line with its mentions as names, cut to show its first
/// match with some of what comes before ("…" where it was cut), the matches marked. A mention is
/// never cut in half (lib/chat.ts, `searchExcerpt`).
fn excerpt(body: &str, query: &str, names: &HashMap<String, String>) -> (String, Vec<Span>) {
    let line = body.split_whitespace().collect::<Vec<_>>().join(" ");
    let (said, named) = mentions(&line, names, &[]);
    let words: Vec<&str> = query.split_whitespace().collect();
    let hits = matches(&said, &words);
    let mut from = 0;
    if let Some(&(start, _)) = hits.first()
        && start > BEFORE
    {
        from = floor(&said, start - BEFORE);
        if let Some(space) = said[from..start].find(' ') {
            from += space + 1;
        }
    }
    let mut to = floor(&said, (from + LENGTH).min(said.len()));
    if to < said.len()
        && let Some(space) = said[..to].rfind(' ')
        && space > from.max(hits.first().map_or(0, |h| h.1))
    {
        to = space;
    }
    for &(start, end) in &named {
        if start < from && end > from {
            from = start;
        }
        if start < to && end > to {
            to = end;
        }
    }
    let mut out = String::new();
    if from > 0 {
        out.push('\u{2026}');
    }
    let offset = out.len() as isize - from as isize;
    out.push_str(&said[from..to]);
    if to < said.len() {
        out.push('\u{2026}');
    }
    let shift = |at: usize| (at as isize + offset) as usize;
    let inside = |&&(start, end): &&(usize, usize)| end > from && start < to;
    let range = |(start, end): (usize, usize)| Span::new(shift(start.max(from)), shift(end.min(to)));
    let mut spans: Vec<Span> = named.iter().filter(inside).map(|&r| range(r).color(color(LINK))).collect();
    spans.extend(hits.iter().filter(inside).map(|&r| range(r).color(color(TEXT)).bg(color(REACTED), 2.0).bold()));
    spans.sort_by_key(|s| s.start);
    (out, spans)
}

/// Where each word starts a word in `said`, matched as a prefix and ignoring case, as the room's
/// full-text search matches.
fn matches(said: &str, words: &[&str]) -> Vec<(usize, usize)> {
    let mut hits = Vec::new();
    let mut prev: Option<char> = None;
    for (at, c) in said.char_indices() {
        if prev.is_none_or(|p| !p.is_alphanumeric())
            && let Some(len) = words.iter().filter_map(|w| prefix_len(&said[at..], w)).max()
        {
            hits.push((at, at + len));
        }
        prev = Some(c);
    }
    hits
}

/// How many bytes of `hay` `word` matches at its start, ignoring case.
fn prefix_len(hay: &str, word: &str) -> Option<usize> {
    let mut chars = hay.char_indices();
    for w in word.chars() {
        let (_, h) = chars.next()?;
        if !h.to_lowercase().eq(w.to_lowercase()) {
            return None;
        }
    }
    Some(chars.next().map_or(hay.len(), |(at, _)| at))
}

/// The nearest char boundary at or before `at`.
fn floor(s: &str, mut at: usize) -> usize {
    while !s.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// Searches the sample conversations for `query`, for headless renders: the field, the search
/// and its first page as the room answers it.
pub fn show_sample(s: &mut Shell, query: &str) {
    chat::show_sample_channels(s);
    s.search.team = s.team_id().map(str::to_owned);
    open(s);
    s.search.field = TextEdit::new(query);
    run(s);
    let generation = s.search.generation;
    s.search.apply(generation, 0, Ok(crate::sample::search_results()));
}

/// Opens one of the filters' choices, for headless renders.
pub fn show_sample_menu(s: &mut Shell) {
    s.search.menu = Some(Filter::Channel);
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use rune::{Env, Key, KeyEvent, Mods, Runtime};
    use serde_json::json;

    use super::{excerpt, show_sample};
    use crate::chat;
    use crate::sample;
    use crate::shell::{Place, Shell, view};

    fn settle(rt: &mut Runtime<Shell>) {
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
    }

    fn app() -> Runtime<Shell> {
        let mut state = Shell::default();
        state.teams = sample::teams(&["Nuko Nova"]);
        chat::show_sample_channels(&mut state);
        state.search.show_team(state.team_id().map(str::to_owned));
        let mut rt = Runtime::new(state, view, (1920.0, 1080.0), Env::new(true, 1.0));
        settle(&mut rt);
        rt
    }

    /// Searches the sample conversations for "test run", with the first page as the room answers it.
    fn searched(rt: &mut Runtime<Shell>) {
        rt.update(|s, _| show_sample(s, "test run"));
        settle(rt);
    }

    fn label(rt: &Runtime<Shell>, key: &str) -> String {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .and_then(|e| e.label)
            .unwrap_or_else(|| panic!("{key} has no label"))
    }

    fn shown_text(rt: &Runtime<Shell>, key: &str) -> String {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .and_then(|e| e.text)
            .unwrap_or_else(|| panic!("{key} shows no text"))
    }

    /// The arguments the search last asked the room for, for its first page.
    fn asked(rt: &Runtime<Shell>) -> serde_json::Map<String, serde_json::Value> {
        let search = &rt.state.search;
        search.searched.as_ref().expect("nothing searched").args(search.team.as_deref().unwrap(), None)
    }

    #[test]
    fn typing_and_pressing_return_searches_and_lists_each_result_with_where_it_is() {
        let mut rt = app();
        rt.click("sidebar/search");
        settle(&mut rt);
        assert!(rt.state.place == Place::Search);
        assert_eq!(shown_text(&rt, "search/empty"), "Search messages across channels and direct messages.");
        rt.key(KeyEvent { key: Key::Text("test run".into()), mods: Mods::default() });
        rt.key(KeyEvent { key: Key::Enter, mods: Mods::default() });
        settle(&mut rt);
        assert_eq!(asked(&rt)["query"], "test run");
        assert_eq!(shown_text(&rt, "search/query"), "Messages with \u{201c}test run\u{201d}");
        let generation = rt.state.search.generation;
        rt.update(move |s, _| s.search.apply(generation, 0, Ok(sample::search_results())));
        settle(&mut rt);
        assert_eq!(shown_text(&rt, "search/count"), "5 results shown, best match first");
        assert!(label(&rt, "search/result/dm-run").starts_with("Sam, Direct message: "));
        assert!(label(&rt, "search/result/msg-notes").starts_with("Maria, #general: "));
    }

    #[test]
    fn an_answer_to_an_earlier_search_is_not_shown_for_a_later_one() {
        let mut rt = app();
        searched(&mut rt);
        let earlier = rt.state.search.generation;
        rt.update(|s, _| super::run(s));
        rt.update(move |s, _| s.search.apply(earlier, 0, Ok(json!({ "results": [], "cursor": null, "isDone": true }))));
        settle(&mut rt);
        assert_eq!(shown_text(&rt, "search/status"), "Searching\u{2026}");
    }

    #[test]
    fn picking_a_filter_searches_again_narrowed_and_clear_widens_it() {
        let mut rt = app();
        searched(&mut rt);
        rt.click("search/filter/channel");
        settle(&mut rt);
        assert!(rt.presented("search/menu").is_some());
        let general = rt
            .elements()
            .into_iter()
            .find(|e| e.label.as_deref() == Some("#general") && e.key.as_deref().is_some_and(|k| k.starts_with("search/filter/channel/")))
            .and_then(|e| e.key)
            .expect("#general is a choice");
        rt.click(&general);
        settle(&mut rt);
        assert!(rt.presented("search/menu").is_none());
        assert_eq!(asked(&rt)["channelId"], "ch-general");
        assert_eq!(label(&rt, "search/filter/channel"), "Channel: #general");
        rt.click("search/filter/order");
        settle(&mut rt);
        rt.click("search/filter/order/1");
        settle(&mut rt);
        assert_eq!(asked(&rt)["sort"], "newest");
        rt.click("search/clear");
        settle(&mut rt);
        assert!(asked(&rt).get("channelId").is_none());
        assert_eq!(asked(&rt)["sort"], "newest", "Clear keeps the order");
    }

    #[test]
    fn more_results_asks_for_the_next_page_and_adds_it_below() {
        let mut rt = app();
        searched(&mut rt);
        let generation = rt.state.search.generation;
        let first = json!({ "results": sample::search_results()["results"].as_array().unwrap()[..1], "cursor": "1", "isDone": false });
        rt.update(move |s, _| s.search.apply(generation, 0, Ok(first)));
        settle(&mut rt);
        rt.click("search/more");
        settle(&mut rt);
        assert_eq!(rt.state.search.pages[1].cursor.as_deref(), Some("1"));
        let rest = json!({ "results": sample::search_results()["results"].as_array().unwrap()[1..], "cursor": null, "isDone": true });
        rt.update(move |s, _| s.search.apply(generation, 1, Ok(rest)));
        settle(&mut rt);
        assert_eq!(shown_text(&rt, "search/count"), "5 results shown, best match first");
        assert_eq!(shown_text(&rt, "search/status"), "No more results.");
        assert!(rt.presented("search/more").is_none());
    }

    #[test]
    fn a_result_opens_its_conversation_at_the_message_and_a_reply_in_its_thread() {
        let mut rt = app();
        searched(&mut rt);
        rt.click("search/result/reply-1");
        rt.update(|s, _| {
            s.chat.apply_messages("ch-reef", Ok(sample::messages("ch-reef")));
            chat::apply_around(s, "reply-1", Ok(sample::around("reply-1")));
            chat::show_sample_thread(s);
        });
        settle(&mut rt);
        assert!(rt.state.place == Place::Conversation);
        assert_eq!(shown_text(&rt, "main/title"), "reef-runner");
        assert_eq!(label(&rt, "panel"), "Thread");
        assert!(rt.presented("thread/message/reply-1").is_some());
    }

    #[test]
    fn a_result_older_than_the_newest_messages_shows_the_ones_around_it() {
        let mut rt = app();
        searched(&mut rt);
        rt.click("search/result/msg-notes");
        rt.update(|s, _| {
            s.chat.apply_messages("ch-general", Ok(json!([])));
            chat::apply_around(s, "msg-notes", Ok(sample::around("msg-notes")));
        });
        settle(&mut rt);
        assert!(rt.presented("chat/message/msg-notes").is_some());
        rt.click("chat/newest");
        settle(&mut rt);
        assert!(rt.presented("chat/message/msg-notes").is_none());
    }

    #[test]
    fn an_excerpt_starts_near_the_first_match_and_names_mentions() {
        let names = HashMap::from([("mjulio0001".to_owned(), "Julio".to_owned())]);
        let body = format!("{} <@mjulio0001> the release notes are ready", "word ".repeat(30));
        let (said, spans) = excerpt(&body, "release", &names);
        assert!(said.starts_with('\u{2026}'));
        assert!(said.ends_with("@Julio the release notes are ready"));
        let hit = spans.iter().find(|s| s.bg.is_some()).expect("the match is marked");
        assert_eq!(&said[hit.start as usize..hit.end as usize], "release");
    }
}
