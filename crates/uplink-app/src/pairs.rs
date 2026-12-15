//! Pairs (ADR 0027, ADR 0034): private conversations with people outside your teams, and their
//! runs and agents. A Pair is outside every team, so the sidebar shows the same ones in each. You
//! start one and pass on a pair code, or join one with a code someone passed on. A Pair opens in
//! the conversation view, without threads, and its header makes codes and lists who's in it.

use std::time::Duration;

use rune::{Align, Current, El, TextEdit, Tx, WakeKey, el, icon, row, text};
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::chat::{self, PairRoom, face};
use crate::icons;
use crate::inbox::{count, wall_ms};
use crate::look::{
    BODY, CURRENT, FAINT, HOVER, MUTED, SMALL, SMALL_NUM, TEXT, TITLE, UNREAD, color, motion, press_row, pressable, spinning,
};
use crate::people::button;
use crate::pop::{self, foot, item, note, person, pop, title};
use crate::room::Answer;
use crate::shell::{Place, Shell, confirm as confirmed, confirming, icon_button, nav, section_with};

/// How long a pair code works, as the room says (packages/backend/convex/lib/pairs.ts:36,
/// `PAIR_CODE_MS`).
const CODE_MINUTES: u32 = 10;
/// Wakes the countdown of a code that's showing.
const TICK: WakeKey = WakeKey::new(6);

#[derive(Default)]
pub struct Pairs {
    /// Your Pairs, newest first (`pairs.list`), none before the first answer.
    list: Option<Vec<Pair>>,
    /// Whether the watch has answered since this sign-in: its first answer is what was already
    /// waiting, and makes no sound.
    listed: bool,
    watch: Option<crate::room::Watch>,
    /// Which sign-in the watch is for, counted from the app's start, so what the last sign-in's
    /// watch sent just before it stopped is dropped.
    sign_in: u32,
    /// The section's +: starting a Pair or joining one.
    start: Option<Start>,
    /// The open Pair's newest code, while it shows.
    code: Option<Code>,
    /// Who's in the open Pair, while it shows.
    people: Option<People>,
    /// The time the countdown last showed.
    now_ms: f64,
    /// While the room makes a New Pair, so a second press makes no second Pair.
    creating: bool,
}

enum Start {
    /// With why a new Pair couldn't be made, once it couldn't.
    Menu { problem: Option<String> },
    Join { field: Box<TextEdit>, busy: bool, problem: Option<String> },
}

enum Code {
    Asking,
    Made { code: String, expires_at: f64 },
    Failed,
}

#[derive(Default)]
struct People {
    /// Leaving or ending, asked once more.
    confirm: Option<Ending>,
    problem: Option<String>,
}

#[derive(Clone, Copy, PartialEq)]
enum Ending {
    Leave,
    End,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pair {
    pair_id: String,
    people: Vec<Person>,
    #[serde(default)]
    runs: Vec<Run>,
    #[serde(default)]
    agents: Vec<Agent>,
    #[serde(default)]
    unread: usize,
    #[serde(default)]
    seq: f64,
    ended_at: Option<f64>,
    /// "ended", or "too_few_people" when everyone but one left.
    end_reason: Option<String>,
}

#[derive(Clone, Deserialize)]
struct Person {
    id: String,
    name: String,
    #[serde(default)]
    you: bool,
}

#[derive(Clone, Deserialize)]
struct Run {
    id: String,
    label: String,
}

#[derive(Clone, Deserialize)]
struct Agent {
    id: String,
    name: String,
    /// The person it answers for, by their id in the Pair.
    person: Option<String>,
}

impl Pair {
    fn others(&self) -> impl Iterator<Item = &Person> {
        self.people.iter().filter(|p| !p.you)
    }

    fn ended(&self) -> bool {
        self.ended_at.is_some()
    }

    /// Its name: who else is in it, as a direct message is named after who it's with
    /// (lib/pairs.ts, `pairTitle`).
    fn title(&self) -> String {
        let others: Vec<&str> = self.others().map(|p| p.name.as_str()).collect();
        match others.as_slice() {
            [] => "Waiting for someone to join".into(),
            [one] => (*one).into(),
            [one, two] => format!("{one} and {two}"),
            [one, two, rest @ ..] => format!("{one}, {two} and {} more", rest.len()),
        }
    }

    /// The line shown where you'd write once it ended (lib/pairs.ts, `pairEndedLine`).
    fn ended_line(&self) -> Option<String> {
        self.ended_at?;
        Some(if self.end_reason.as_deref() == Some("too_few_people") {
            "This Pair ended when only one person remained. History is read-only.".into()
        } else {
            "This Pair has ended. History is read-only.".into()
        })
    }

    /// Under its name in the header: whether its runs are live.
    fn live_line(&self) -> String {
        match self.runs.len() {
            _ if self.ended() => "Ended".into(),
            0 => "No live runs".into(),
            1 => "1 run live".into(),
            n => format!("{n} runs live"),
        }
    }

    fn room(&self) -> PairRoom {
        PairRoom {
            id: self.pair_id.clone(),
            title: self.title(),
            unread: if self.ended() { 0 } else { self.unread },
            seq: self.seq,
            people: self.people.iter().map(|p| (p.id.clone(), p.name.clone())).collect(),
            you: self.people.iter().find(|p| p.you).map(|p| p.id.clone()),
            ended: self.ended_line(),
        }
    }
}

/// Watches your Pairs, once signed in. A Pair is outside every team, so one watch serves all.
pub fn watch(s: &mut Shell) {
    if s.pairs.watch.is_some() {
        return;
    }
    let Some(room) = &s.room else { return };
    let sign_in = s.pairs.sign_in;
    s.pairs.watch = Some(room.watch("pairs.list", Map::new(), move |s, _, answer| listed(s, sign_in, answer)));
}

/// What the watch for sign-in `sign_in` sent: dropped once you've signed in again since.
fn listed(s: &mut Shell, sign_in: u32, answer: Answer) {
    if s.pairs.sign_in == sign_in {
        apply_list(s, answer);
    }
}

/// Signed in again, maybe as someone else: your Pairs are forgotten and their watch stops, and the
/// next team opened watches them again with the new sign-in.
pub fn forget(s: &mut Shell) {
    s.pairs = Pairs { sign_in: s.pairs.sign_in.wrapping_add(1), ..Pairs::default() };
    sync(s);
}

/// The room's list of your Pairs, with a sound for a new message in one after the first list.
pub(crate) fn apply_list(s: &mut Shell, answer: Answer) {
    if let Ok(list) = answer.and_then(|v| serde_json::from_value::<Vec<Pair>>(v).map_err(|e| e.to_string())) {
        let before = s.pairs.listed.then(|| s.chat.pair_counts());
        s.pairs.listed = true;
        s.pairs.list = Some(list);
        hand_over(s);
        if let Some(before) = before {
            let after = s.chat.pair_counts();
            chat::chime(s, &before, &after);
        }
        chat::pairs_changed(s);
    }
}

/// Hands the conversation view your Pairs as they are now.
fn sync(s: &mut Shell) {
    hand_over(s);
    chat::pairs_changed(s);
}

fn hand_over(s: &mut Shell) {
    let rooms = s.pairs.list.iter().flatten().map(Pair::room).collect();
    s.chat.set_pairs(rooms);
}

/// Puts a Pair the room just answered with first in the list, until `pairs.list` has it.
fn add(s: &mut Shell, pair: Pair) {
    let list = s.pairs.list.get_or_insert_with(Vec::new);
    list.retain(|p| p.pair_id != pair.pair_id);
    list.insert(0, pair);
    sync(s);
}

fn open_pair(s: &mut Shell, pair_id: &str) {
    s.pairs.code = None;
    s.pairs.people = None;
    chat::open_conversation(s, pair_id);
}

/// The open Pair, as the list has it.
fn open(s: &Shell) -> Option<&Pair> {
    let id = s.chat.open_pair()?;
    s.pairs.list.iter().flatten().find(|p| p.pair_id == id)
}

/// The sidebar's Pairs: the section's heading with its +, then each Pair with who else is in it,
/// or with none, a row that starts one.
pub fn sidebar(s: &Shell) -> Vec<El> {
    let add = icon_button("section/pairs/add", "Start or join a Pair", &icons::PLUS, 22.0).on_press(toggle_start);
    let mut rows = vec![section_with("pairs", "Pairs", add)];
    let Some(list) = &s.pairs.list else { return rows };
    if list.is_empty() {
        rows.push(
            pop::item("pairs/empty", &icons::LINK, "Pair with someone's run").on_press(toggle_start),
        );
        return rows;
    }
    let open = s.chat.open_pair().filter(|_| s.place == Place::Conversation);
    for pair in list {
        let on = open == Some(pair.pair_id.as_str());
        let new = s.chat.unread(&pair.pair_id);
        let unread = new > 0;
        let title = pair.title();
        let mut label = title.clone();
        if pair.ended() {
            label.push_str(", ended");
        } else if unread {
            label.push_str(&format!(", {new} unread"));
        }
        let lead = match pair.others().next() {
            Some(other) => face(&other.id, &other.name, 24.0),
            None => el().size(24.0, 24.0).center().child(icon(&icons::LINK, 18.0).color(color(MUTED))),
        };
        let id = pair.pair_id.clone();
        let tint = color(if pair.ended() { MUTED } else { TEXT });
        let mut row = row()
            .key(format!("pair/{}", pair.pair_id))
            .role("button")
            .label(label)
            .focusable(true)
            .w_full()
            .min_h(32.0)
            .px(8.0)
            .py(5.0)
            .gap(10.0)
            .center_y()
            .radius(8.0)
            .hover_fill(color(HOVER))
            .on_press_tx(nav(move |s: &mut Shell| open_pair(s, &id)))
            .child(lead)
            .child(
                text(title)
                    .font(if unread { UNREAD } else { BODY })
                    .color(tint)
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate()
                    .a11y_hidden(),
            );
        if unread {
            row = row.child(count(new));
        }
        if on {
            row = row.current(Current::Page).fill(color(CURRENT));
        }
        rows.push(press_row(row));
    }
    rows
}

fn toggle_start(s: &mut Shell) {
    s.pairs.start = if s.pairs.start.is_some() { None } else { Some(Start::Menu { problem: None }) };
}

/// The open Pair's header: who else is in it, its name, and whether its runs are live.
pub fn head(s: &Shell) -> (Option<El>, Option<El>) {
    let Some(pair) = open(s) else { return (None, None) };
    let title = pair.title();
    let faces = row().gap(-6.0).children(pair.others().take(3).map(|p| face(&p.id, &p.name, 24.0)));
    let start = row()
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .label(format!("Pair with {title}"))
        .child(faces)
        .child(text(title).key("main/title").font(BODY).color(color(TEXT)).truncate().min_w(0.0).shrink())
        .child(text(pair.live_line()).key("pairs/live").font(SMALL).color(color(MUTED)));
    (Some(start), None)
}

/// The open Pair's buttons at the header's end: Make a code while it's live, and who's in it.
pub fn actions(s: &Shell) -> Vec<El> {
    let Some(pair) = open(s).filter(|_| s.place == Place::Conversation) else { return Vec::new() };
    let mut actions = Vec::new();
    if !pair.ended() {
        actions.push(pressable(
            row()
                .key("pairs/code")
                .role("button")
                .label("Make a code")
                .focusable(true)
                .checked(s.pairs.code.is_some())
                .h(32.0)
                .px(14.0)
                .gap(6.0)
                .center_y()
                .radius(99.0)
                .fill(color(HOVER))
                .hover_fill(color(crate::look::BUTTON_HOVER))
                .on_press(toggle_code)
                .child(icon(&icons::LINK, 16.0).color(color(TEXT)))
                .child(text("Make a code").font(crate::look::STRONG).color(color(TEXT)).a11y_hidden()),
            false,
        ));
    }
    let n = pair.people.len();
    actions.push(pressable(
        row()
            .key("pairs/people")
            .role("button")
            .label(format!("Who's in this Pair, {n} {}", if n == 1 { "person" } else { "people" }))
            .focusable(true)
            .checked(s.pairs.people.is_some())
            .h(32.0)
            .px(8.0)
            .gap(6.0)
            .center_y()
            .radius(99.0)
            .hover_group()
            .hover_fill(color(HOVER))
            .on_press(|s: &mut Shell| {
                s.pairs.people = if s.pairs.people.is_some() { None } else { Some(People::default()) };
            })
            .child(icon(&icons::USERS, 16.0).color(color(MUTED)).group_color(color(TEXT)))
            .child(text(n.to_string()).font(SMALL_NUM).color(color(MUTED)).group_color(color(TEXT)).a11y_hidden()),
        false,
    ));
    actions
}

/// The popovers this module shows, for the shell's root.
pub fn overlays(s: &Shell) -> Vec<El> {
    let mut shown = Vec::new();
    if let Some(start) = &s.pairs.start {
        shown.extend(start_pop(start, s.pairs.creating));
    }
    if let (Some(code), Some(_)) = (&s.pairs.code, open(s)) {
        shown.extend(code_pop(code, s.pairs.now_ms.max(wall_ms()), confirming(s, COPY)));
    }
    if let (Some(people), Some(pair)) = (&s.pairs.people, open(s)) {
        shown.extend(people_pop(people, pair));
    }
    shown
}

fn start_pop(start: &Start, creating: bool) -> [El; 2] {
    let items = match start {
        Start::Menu { problem } => {
            let mut items = vec![
                title("Pairs"),
                note("pairs/intro", "Private conversation across teams. Each side sees only this Pair."),
                item("pairs/new", &icons::PLUS, if creating { "Making a Pair\u{2026}" } else { "New Pair" }).on_press(create),
                item("pairs/join", &icons::LINK, "Join with a code").on_press(|s: &mut Shell| {
                    let mut field = TextEdit::new("");
                    field.focused = true;
                    s.pairs.start = Some(Start::Join { field: Box::new(field), busy: false, problem: None });
                }),
            ];
            if let Some(problem) = problem {
                items.push(note("pairs/new/problem", problem));
            }
            items
        }
        Start::Join { field, busy, problem } => {
            let mut join_button = button("pairs/join/confirm", "Join", true);
            if !read_code(&field.text).is_empty() && !busy {
                join_button = join_button.on_press(join);
            } else {
                join_button = join_button.disabled(true).opacity(0.5);
            }
            vec![
                title("Join with a code"),
                row().w_full().px(4.0).py(4.0).child(pop::field(
                    field,
                    "pairs/join/code",
                    "Pair code",
                    "RIVER-4821-MAPLE-0937",
                    |s| match &mut s.pairs.start {
                        Some(Start::Join { field, .. }) => field,
                        _ => unreachable!("the code is typed only while joining"),
                    },
                    Some(join),
                )),
                match problem {
                    Some(problem) => note("pairs/join/problem", problem),
                    None => note("pairs/join/hint", &format!("Single-use code, valid for {CODE_MINUTES} minutes.")),
                },
                foot(vec![
                    button("pairs/join/back", "Back", false).on_press(|s: &mut Shell| s.pairs.start = Some(Start::Menu { problem: None })),
                    join_button,
                ]),
            ]
        }
    };
    pop("pairs/start", "Start or join a Pair", "section/pairs/add", Align::Start, |s| s.pairs.start = None, items)
}

/// A typed or pasted code in its own shape: capitals, words and digits joined by hyphens
/// (lib/pairs.ts, `readCode`).
fn read_code(raw: &str) -> String {
    raw.to_uppercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

/// Makes a Pair with only you in it (`pairs.create`), and opens it with its first code showing.
fn create(s: &mut Shell) {
    let Some(room) = &s.room else { return };
    if s.pairs.creating {
        return;
    }
    s.pairs.creating = true;
    room.call("pairs.create", Map::new(), |s, _, answer| created(s, answer));
}

fn created(s: &mut Shell, answer: Answer) {
    s.pairs.creating = false;
    let pair = match answer.and_then(|v| serde_json::from_value::<Pair>(v).map_err(|e| e.to_string())) {
        Ok(pair) => pair,
        Err(problem) => {
            s.pairs.start = Some(Start::Menu { problem: Some(problem) });
            return;
        }
    };
    let id = pair.pair_id.clone();
    s.pairs.start = None;
    add(s, pair);
    open_pair(s, &id);
    ask_code(s);
}

/// Joins a Pair with the code typed (`pairs.join`), and opens it.
fn join(s: &mut Shell) {
    let Some(Start::Join { field, busy, problem }) = &mut s.pairs.start else { return };
    let code = read_code(&field.text);
    if code.is_empty() || *busy {
        return;
    }
    *busy = true;
    *problem = None;
    let Some(room) = &s.room else { return };
    let mut args = Map::new();
    args.insert("code".into(), Value::String(code));
    room.call("pairs.join", args, |s, _, answer| joined(s, answer));
}

/// The room's answer to a code: the Pair, which opens, or why the code didn't work.
fn joined(s: &mut Shell, answer: Answer) {
    match answer.and_then(|v| serde_json::from_value::<Pair>(v).map_err(|e| e.to_string())) {
        Ok(pair) => {
            let id = pair.pair_id.clone();
            s.pairs.start = None;
            add(s, pair);
            open_pair(s, &id);
        }
        Err(said) => {
            if let Some(Start::Join { busy, problem, .. }) = &mut s.pairs.start {
                *busy = false;
                *problem = Some(said);
            }
        }
    }
}

fn toggle_code(s: &mut Shell) {
    if s.pairs.code.take().is_none() {
        ask_code(s);
    }
}

/// Asks the room for a fresh code for the open Pair (`pairs.code`). Each opening makes a new
/// one: the room shows a code once.
fn ask_code(s: &mut Shell) {
    s.pairs.code = Some(Code::Asking);
    let (Some(room), Some(id)) = (&s.room, s.chat.open_pair()) else { return };
    let mut args = Map::new();
    args.insert("pairId".into(), Value::String(id.to_owned()));
    let asked = id.to_owned();
    room.call("pairs.code", args, move |s, _, answer| made_code(s, &asked, answer));
}

fn made_code(s: &mut Shell, pair_id: &str, answer: Answer) {
    if s.chat.open_pair() != Some(pair_id) || s.pairs.code.is_none() {
        return;
    }
    s.pairs.now_ms = wall_ms();
    s.pairs.code = Some(match answer {
        Ok(made) => match (made["code"].as_str(), made["expiresAt"].as_f64()) {
            (Some(code), Some(expires_at)) => Code::Made { code: code.to_owned(), expires_at },
            _ => Code::Failed,
        },
        Err(_) => Code::Failed,
    });
}

/// "9:42" until a code expires, or none once it has (lib/pairs.ts, `codeTimeLeft`).
fn time_left(expires_at: f64, now_ms: f64) -> Option<String> {
    let left = ((expires_at - now_ms) / 1000.0).ceil();
    (left > 0.0).then(|| format!("{}:{:02}", (left / 60.0).floor(), left % 60.0))
}

/// The pair code's copy button, which `shell::confirm` names while it says it copied.
const COPY: &str = "pairs/code/copy";

/// Copies the pair code. For a moment after, its icon is a check (`shell::confirm`): the two
/// icons are keyed apart, so the copy icon fades out as the check fades in, and back.
fn copy_button(code: String, copied: bool) -> El {
    let (glyph, which) = if copied { (&icons::CHECK, "check") } else { (&icons::COPY, "copy") };
    let button = el()
        .key(COPY)
        .role("button")
        .label(if copied { "Copied" } else { "Copy code" })
        .focusable(true)
        .size(28.0, 28.0)
        .center()
        .radius(14.0)
        .hover_group()
        .hover_fill(color(HOVER))
        .help("Copy code")
        .on_press_tx(move |s: &mut Shell, tx| {
            tx.copy(code.clone());
            confirmed(s, tx, COPY);
        })
        .child(
            icon(glyph, 18.0)
                .key(format!("{COPY}/icon/{which}"))
                .color(color(if copied { TEXT } else { MUTED }))
                .group_color(color(TEXT))
                .transition_motion(motion::SWAP, motion::SWAP),
        );
    pressable(button, true)
}

/// A line that's waiting on the room, its mark turning.
fn waiting(key: &str, said: &str) -> El {
    row()
        .w_full()
        .px(8.0)
        .py(4.0)
        .gap(8.0)
        .center_y()
        .child(spinning(icon(&icons::LOADING, 14.0).color(color(MUTED))))
        .child(text(said).key(key.to_owned()).font(SMALL).color(color(MUTED)).wrap().grow(1.0).min_w(0.0))
}

fn code_pop(code: &Code, now_ms: f64, copied: bool) -> [El; 2] {
    let mut items = vec![title("Pair code")];
    let left = match code {
        Code::Made { expires_at, .. } => time_left(*expires_at, now_ms),
        _ => None,
    };
    match (code, &left) {
        (Code::Asking, _) => items.push(waiting("pairs/code/status", "Creating code\u{2026}")),
        (Code::Failed, _) => items.push(note("pairs/code/status", "Couldn't create code. Try again.")),
        (Code::Made { code, .. }, Some(left)) => {
            items.push(
                row()
                    .w_full()
                    .px(8.0)
                    .py(4.0)
                    .gap(8.0)
                    .center_y()
                    .child(
                        text(code.as_str())
                            .key("pairs/code/text")
                            .label(format!("Pair code {}", code.split('-').collect::<Vec<_>>().join(" ")))
                            .font(TITLE)
                            .color(color(TEXT))
                            .grow(1.0)
                            .min_w(0.0)
                            .wrap(),
                    )
                    .child(copy_button(code.clone(), copied)),
            );
            // The countdown's digits keep their width as it ticks.
            items.push(
                text(format!("Works once and expires in {left}. You won't see it again."))
                    .key("pairs/code/left")
                    .font(SMALL_NUM)
                    .color(color(MUTED))
                    .wrap()
                    .w_full()
                    .px(8.0)
                    .py(4.0),
            );
            items.push(
                text(format!(
                    "Give it to the person who should join. They run uplink pair {code} in their session, or use Join with a code in the app."
                ))
                .font(SMALL)
                .color(color(FAINT))
                .wrap()
                .w_full()
                .px(8.0)
                .py(4.0),
            );
        }
        (Code::Made { .. }, None) => items.push(note("pairs/code/status", "Code expired.")),
    }
    if matches!(code, Code::Failed) || (matches!(code, Code::Made { .. }) && left.is_none()) {
        items.push(foot(vec![button("pairs/code/new", "New code", true).on_press(ask_code)]));
    }
    pop("pairs/code/pop", "Pair code", "pairs/code", Align::End, |s| s.pairs.code = None, items)
}

fn people_pop(people: &People, pair: &Pair) -> [El; 2] {
    let mut items = vec![title("People")];
    items.extend(pair.people.iter().map(|p| person(&p.id, &p.name, p.you.then_some("You")).key(format!("pairs/person/{}", p.id))));
    if pair.runs.is_empty() {
        let said = if pair.ended() { "Runs left when this Pair ended." } else { "No live runs." };
        items.push(note("pairs/runs/none", said));
    } else {
        items.push(title("Live runs"));
        items.extend(pair.runs.iter().map(|run| {
            row()
                .key(format!("pairs/run/{}", run.id))
                .w_full()
                .min_h(32.0)
                .px(8.0)
                .gap(10.0)
                .center_y()
                .child(el().size(24.0, 24.0).center().child(icon(&icons::TERMINAL, 16.0).color(color(MUTED))))
                .child(text(run.label.as_str()).font(BODY).color(color(TEXT)).grow(1.0).min_w(0.0).truncate())
                .child(text("Live").font(SMALL).color(color(MUTED)))
        }));
    }
    if !pair.agents.is_empty() {
        items.push(title("Agents"));
        for agent in &pair.agents {
            let whose = agent
                .person
                .as_ref()
                .and_then(|id| pair.people.iter().find(|p| &p.id == id))
                .map(|p| format!("{}'s", p.name));
            items.push(person(&agent.id, &agent.name, whose.as_deref()));
        }
    }
    if let Some(problem) = &people.problem {
        items.push(note("pairs/people/problem", problem));
    }
    match people.confirm {
        Some(ending) => {
            let (ask, yes) = match ending {
                Ending::End => (
                    "End this Pair for everyone? Its runs leave, its codes stop working and nobody can write in it. Everyone can still read it.",
                    "End Pair",
                ),
                Ending::Leave => (
                    "Leave this Pair? You can't read it after, and your runs in it leave with you. If one person is left, it ends.",
                    "Leave",
                ),
            };
            items.push(note("pairs/ending/ask", ask));
            items.push(foot(vec![
                button("pairs/ending/cancel", "Cancel", false).on_press(|s: &mut Shell| confirm(s, None)),
                button("pairs/ending/confirm", yes, true).on_press(move |s: &mut Shell| end(s, ending)),
            ]));
        }
        None => {
            items.push(pop::rule());
            items.push(
                item("pairs/leave", &icons::EXIT, "Leave this Pair").on_press(|s: &mut Shell| confirm(s, Some(Ending::Leave))),
            );
            if !pair.ended() {
                items.push(
                    item("pairs/end", &icons::STOP, "End this Pair for everyone")
                        .on_press(|s: &mut Shell| confirm(s, Some(Ending::End))),
                );
            }
        }
    }
    pop("pairs/people/pop", &format!("Who's in the Pair with {}", pair.title()), "pairs/people", Align::End, |s| s.pairs.people = None, items)
}

fn confirm(s: &mut Shell, ending: Option<Ending>) {
    if let Some(people) = &mut s.pairs.people {
        *people = People { confirm: ending, problem: None };
    }
}

/// Leaves the open Pair (`pairs.leave`), or ends it for everyone (`pairs.end`).
fn end(s: &mut Shell, ending: Ending) {
    let (Some(room), Some(id)) = (&s.room, s.chat.open_pair()) else { return };
    let mut args = Map::new();
    args.insert("pairId".into(), Value::String(id.to_owned()));
    let function = if ending == Ending::Leave { "pairs.leave" } else { "pairs.end" };
    let pair = id.to_owned();
    room.call(function, args, move |s, _, answer| ended(s, &pair, ending, answer));
}

/// The room's answer to leaving or ending: a Pair you left is gone for you, and the Inbox shows in
/// its place; one you ended stays, to read.
fn ended(s: &mut Shell, pair_id: &str, ending: Ending, answer: Answer) {
    if let Err(problem) = answer {
        if let Some(people) = &mut s.pairs.people {
            people.problem = Some(problem);
        }
        return;
    }
    s.pairs.people = None;
    if ending == Ending::Leave {
        if let Some(list) = &mut s.pairs.list {
            list.retain(|p| p.pair_id != pair_id);
        }
        if s.chat.open_pair() == Some(pair_id) {
            s.chat.close();
            s.place = Place::Inbox;
        }
        sync(s);
    }
}

/// Keeps a showing code's countdown to the second.
pub fn poll(s: &mut Shell, tx: &mut Tx) -> bool {
    if !matches!(s.pairs.code, Some(Code::Made { .. })) {
        return false;
    }
    let now_ms = wall_ms();
    let changed = (now_ms / 1000.0).floor() != (s.pairs.now_ms / 1000.0).floor();
    s.pairs.now_ms = now_ms;
    tx.wake_after_key(TICK, Duration::from_secs(1));
    changed
}

/// Fills the sidebar's Pairs with sample data, for headless renders and tests.
pub fn show_sample(s: &mut Shell) {
    apply_list(s, Ok(crate::sample::pairs()));
}

/// Opens the sample Pair with its messages, for headless renders.
pub fn show_sample_pair(s: &mut Shell) {
    show_sample(s);
    open_pair(s, "pair-ana");
    s.chat.apply_pair_messages("pair-ana", Ok(crate::sample::pair_messages()));
}

/// Shows a fresh code for the open Pair, for headless renders.
pub fn show_sample_code(s: &mut Shell) {
    s.pairs.code = Some(Code::Asking);
    let expires_at = wall_ms() + f64::from(CODE_MINUTES) * 60_000.0 - 18_000.0;
    made_code(s, "pair-ana", Ok(serde_json::json!({ "code": "RIVER-4821-MAPLE-0937", "pairId": "pair-ana", "expiresAt": expires_at })));
}

/// Opens the section's + popover, for headless renders.
pub fn show_sample_start(s: &mut Shell) {
    s.pairs.start = Some(Start::Menu { problem: None });
}

#[cfg(test)]
mod tests {
    use rune::{Env, Key, KeyEvent, Mods, Runtime};
    use serde_json::json;

    use super::{Ending, Start, read_code, time_left};
    use crate::shell::{Place, Shell, view};
    use crate::{pairs, people, sample};

    fn settle(rt: &mut Runtime<Shell>) {
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
    }

    fn app() -> Runtime<Shell> {
        let mut state = Shell::default();
        state.teams = sample::teams(&["Nuko Nova"]);
        people::show_sample(&mut state);
        pairs::show_sample(&mut state);
        let mut rt = Runtime::new(state, view, (1920.0, 1080.0), Env::new(true, 1.0));
        settle(&mut rt);
        rt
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

    fn join_text(s: &Shell) -> String {
        match &s.pairs.start {
            Some(super::Start::Join { field, .. }) => field.text.clone(),
            _ => panic!("not joining"),
        }
    }

    fn open_ana(rt: &mut Runtime<Shell>) {
        rt.click("pair/pair-ana");
        rt.update(|s, _| s.chat.apply_pair_messages("pair-ana", Ok(sample::pair_messages())));
        settle(rt);
    }

    /// The room's list with one Pair, `pair-x`, with `unread` new messages up to `seq`.
    fn one_pair(unread: usize, seq: f64) -> serde_json::Value {
        let people = json!([{ "id": "pp-julio", "name": "Julio", "you": true }, { "id": "pp-ana", "name": "Ana Ruiz" }]);
        json!([{ "pairId": "pair-x", "seq": seq, "unread": unread, "people": people }])
    }

    fn played(s: &Shell) -> &[crate::sounds::Sound] {
        &s.sounds.player.played
    }

    #[test]
    fn a_new_message_in_a_pair_chimes_after_the_first_list() {
        let mut s = Shell::default();
        crate::sounds::change(&mut s, |p| p.follow_system = false);
        s.people.window_focus(false);
        pairs::apply_list(&mut s, Ok(one_pair(2, 4.0)));
        assert!(played(&s).is_empty(), "the first list is what was already waiting");
        pairs::apply_list(&mut s, Ok(one_pair(2, 4.0)));
        assert!(played(&s).is_empty());
        pairs::apply_list(&mut s, Ok(one_pair(3, 5.0)));
        assert_eq!(played(&s), [crate::sounds::Sound::Message]);
    }

    #[test]
    fn the_pair_youre_looking_at_is_quiet_but_not_behind_a_terminal() {
        let mut s = Shell::default();
        crate::sounds::change(&mut s, |p| p.follow_system = false);
        s.people.window_focus(true);
        pairs::apply_list(&mut s, Ok(one_pair(0, 1.0)));
        super::open_pair(&mut s, "pair-x");
        assert!(s.place == Place::Conversation);
        pairs::apply_list(&mut s, Ok(one_pair(1, 2.0)));
        assert!(played(&s).is_empty(), "you see it arrive");
        // A terminal over the conversation keeps it open for Back, but you don't see it.
        s.place = Place::Terminal;
        pairs::apply_list(&mut s, Ok(one_pair(2, 3.0)));
        assert_eq!(played(&s), [crate::sounds::Sound::Message]);
    }

    #[test]
    fn the_sidebar_lists_each_pair_by_who_else_is_in_it() {
        let rt = app();
        assert_eq!(label(&rt, "pair/pair-ana"), "Ana Ruiz, 2 unread");
        assert_eq!(label(&rt, "pair/pair-ended"), "Sam Lee, ended");
        assert_eq!(label(&rt, "pair/pair-crew"), "Kim Ono, Tom Berg and 1 more");
        assert_eq!(label(&rt, "pair/pair-new"), "Waiting for someone to join");
    }

    #[test]
    fn a_pair_opens_in_the_conversation_view_with_runs_under_their_label() {
        let mut rt = app();
        open_ana(&mut rt);
        assert!(rt.state.place == Place::Conversation);
        assert_eq!(shown_text(&rt, "main/title"), "Ana Ruiz");
        assert_eq!(shown_text(&rt, "pairs/live"), "1 run live");
        assert!(rt.presented("chat/message/pm-2").is_some());
        assert!(rt.presented("chat/message/pm-2/reply").is_none(), "a Pair has no threads");
        assert_eq!(label(&rt, "pair/pair-ana"), "Ana Ruiz", "reading it marks it read");
    }

    #[test]
    fn an_ended_pair_says_so_where_you_would_write() {
        let mut rt = app();
        rt.click("pair/pair-ended");
        settle(&mut rt);
        assert_eq!(shown_text(&rt, "composer/ended"), "This Pair ended when only one person remained. History is read-only.");
        assert!(rt.presented("composer/field").is_none());
        assert!(rt.presented("pairs/code").is_none(), "an ended Pair makes no codes");
    }

    #[test]
    fn joining_with_a_code_opens_the_pair_or_says_why_not() {
        let mut rt = app();
        rt.click("section/pairs/add");
        settle(&mut rt);
        rt.click("pairs/join");
        settle(&mut rt);
        rt.key(KeyEvent { key: Key::Text(" river 4821 maple-0937".into()), mods: Mods::default() });
        rt.frame(0.0);
        assert_eq!(read_code(&join_text(&rt.state)), "RIVER-4821-MAPLE-0937");
        rt.update(|s, _| pairs::joined(s, Err("That pair code is wrong, was used already, or is more than 10 minutes old.".into())));
        settle(&mut rt);
        assert!(shown_text(&rt, "pairs/join/problem").starts_with("That pair code is wrong"));
        let pair = json!({ "pairId": "pair-kim", "people": [{ "id": "pk-1", "name": "Kim Ono" }, { "id": "pk-2", "name": "Julio", "you": true }], "seq": 0 });
        rt.update(move |s, _| pairs::joined(s, Ok(pair)));
        settle(&mut rt);
        assert!(rt.presented("pairs/start").is_none());
        assert_eq!(shown_text(&rt, "main/title"), "Kim Ono");
    }

    #[test]
    fn new_pair_makes_one_pair_however_often_it_is_pressed_while_the_room_answers() {
        let mut rt = app();
        rt.update(|s, _| {
            s.pairs.start = Some(Start::Menu { problem: None });
            s.pairs.creating = true;
        });
        settle(&mut rt);
        assert_eq!(label(&rt, "pairs/new"), "Making a Pair\u{2026}");
        let made = json!({ "pairId": "pair-mine", "people": [{ "id": "pm-me", "name": "Julio", "you": true }], "seq": 0 });
        rt.update(move |s, _| pairs::created(s, Ok(made)));
        settle(&mut rt);
        assert!(!rt.state.pairs.creating);
        assert_eq!(shown_text(&rt, "main/title"), "Waiting for someone to join");
    }

    #[test]
    fn a_new_pair_opens_with_its_code_and_how_long_it_works() {
        let mut rt = app();
        let made = json!({ "pairId": "pair-mine", "people": [{ "id": "pm-me", "name": "Julio", "you": true }], "seq": 0 });
        rt.update(move |s, _| pairs::created(s, Ok(made)));
        settle(&mut rt);
        assert_eq!(shown_text(&rt, "main/title"), "Waiting for someone to join");
        assert_eq!(shown_text(&rt, "pairs/code/status"), "Creating code\u{2026}");
        let expires = crate::inbox::wall_ms() + 9.0 * 60_000.0 + 30_000.0;
        rt.update(move |s, _| pairs::made_code(s, "pair-mine", Ok(json!({ "code": "RIVER-4821-MAPLE-0937", "expiresAt": expires }))));
        settle(&mut rt);
        assert_eq!(shown_text(&rt, "pairs/code/text"), "RIVER-4821-MAPLE-0937");
        assert!(shown_text(&rt, "pairs/code/left").starts_with("Works once and expires in 9:"));
        assert_eq!(time_left(1_000.0, 2_000.0), None);
        assert_eq!(time_left(61_000.0, 0.0).as_deref(), Some("1:01"));
    }

    #[test]
    fn leaving_a_pair_takes_it_out_of_the_sidebar_after_asking_once_more() {
        let mut rt = app();
        open_ana(&mut rt);
        rt.click("pairs/people");
        settle(&mut rt);
        rt.click("pairs/leave");
        settle(&mut rt);
        assert!(shown_text(&rt, "pairs/ending/ask").starts_with("Leave this Pair?"));
        rt.update(|s, _| pairs::ended(s, "pair-ana", Ending::Leave, Ok(json!(null))));
        settle(&mut rt);
        assert!(rt.presented("pair/pair-ana").is_none());
        assert!(rt.state.place == Place::Inbox);
    }

    #[test]
    fn signing_in_again_forgets_your_pairs_and_drops_what_the_last_watch_sent() {
        let mut rt = app();
        assert!(rt.presented("pair/pair-ana").is_some());
        let mut before = 0;
        rt.update(|s, _| {
            before = s.pairs.sign_in;
            pairs::forget(s);
        });
        settle(&mut rt);
        assert!(rt.presented("pair/pair-ana").is_none(), "the last sign-in's Pairs aren't shown");
        rt.update(|s, _| {
            assert!(s.pairs.watch.is_none(), "the next team opened watches them again");
            assert!(s.chat.open_pair().is_none());
            super::listed(s, before, Ok(sample::pairs()));
        });
        settle(&mut rt);
        assert!(rt.presented("pair/pair-ana").is_none(), "an answer from the last sign-in's watch is dropped");
        rt.update(|s, _| super::listed(s, before + 1, Ok(sample::pairs())));
        settle(&mut rt);
        assert!(rt.presented("pair/pair-ana").is_some());
    }
}
