//! The quick switcher: ⌘K on macOS and Ctrl+K elsewhere, or New message in the sidebar's header.
//! A field over a short list of the team's agents, people and channels and the app's own places,
//! narrowed as you type. Up and Down pick, Return opens, and Escape or a press outside closes it.
//!
//! Nothing here moves (DESIGN.md, Motion): the switcher is used many times a day and mostly from
//! the keyboard, so it is there the frame ⌘K lands, the pick jumps with the key, and it closes
//! at once. Every handler commits with `tx.instant()`.

use rune::{Color, El, Icon, Key, KeyEvent, Spring, TextEdit, TextStyle, Transition, Tx, col, el, icon, row, text, text_input};

use crate::cat::{self, Cat, Eyes};
use crate::icons;
use crate::look::{BODY, CURRENT, FAINT, HOVER, LINE, MUTED, RAISED, REACTED, SMALL, TEXT, color, press_row};
use crate::shell::{Place, Shell};

/// The keys that open the switcher, as a tooltip names them.
#[cfg(target_os = "macos")]
pub(crate) const SHORTCUT: &str = "\u{2318}K";
#[cfg(not(target_os = "macos"))]
pub(crate) const SHORTCUT: &str = "Ctrl+K";

/// How many matches show at once: enough to pick from without scrolling.
const SHOWN: usize = 8;
/// The field's words, a little larger than a row's.
const FIELD: TextStyle = TextStyle::new(15.0, 400.0).lh(22.0);

#[derive(Default)]
pub struct Switcher {
    pub open: bool,
    query: TextEdit,
    /// The match Return opens, counted down the list shown.
    picked: usize,
}

/// Where a match goes.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Target {
    /// Your direct message with an agent or a person, by their member id.
    Member(String),
    /// A channel, by its id.
    Channel(String),
    /// One of the app's own places.
    Place(Place),
}

/// How a match is drawn at the row's start.
enum Look {
    Agent { id: String, state: String },
    Person { id: String },
    Icon(&'static Icon),
}

/// One thing the switcher can open.
pub(crate) struct Entry {
    pub target: Target,
    pub name: String,
    /// A line after the name: what an agent is on, or where someone is.
    detail: Option<String>,
    /// What kind of thing it is, at the row's end.
    kind: &'static str,
    look: Look,
}

/// Everything the switcher can open, in the order it lists them with nothing typed: agents,
/// people, channels, then the app's places.
fn entries(s: &Shell) -> Vec<Entry> {
    let mut all = Vec::new();
    for agent in s.people.agents(&s.chat) {
        all.push(Entry {
            target: Target::Member(agent.member_id.to_owned()),
            name: agent.name.to_owned(),
            detail: (!agent.doing.is_empty()).then(|| agent.doing.clone()),
            kind: "Agent",
            look: Look::Agent { id: agent.member_id.to_owned(), state: agent.state.to_owned() },
        });
    }
    for (id, name, hint) in s.people.others(&s.chat) {
        all.push(Entry { target: Target::Member(id.clone()), name, detail: hint, kind: "Person", look: Look::Person { id } });
    }
    for (id, name, private) in s.chat.channels() {
        all.push(Entry {
            target: Target::Channel(id.to_owned()),
            name: name.to_owned(),
            detail: None,
            kind: if private { "Private channel" } else { "Channel" },
            look: Look::Icon(if private { &icons::LOCK } else { &icons::HASH }),
        });
    }
    for (place, glyph) in [
        (Place::Inbox, &icons::INBOX),
        (Place::Threads, &icons::MESSAGES_SQUARE),
        (Place::Mentions, &icons::AT_SIGN),
        (Place::DirectMessages, &icons::MESSAGE_CIRCLE),
        (Place::Search, &icons::SEARCH),
        (Place::Settings, &icons::SETTINGS),
    ] {
        all.push(Entry { target: Target::Place(place), name: place.label().to_owned(), detail: None, kind: "Go to", look: Look::Icon(glyph) });
    }
    all
}

/// The indices of `names` that match `query`, best first: the whole name, then its start, then
/// the start of one of its words, then anywhere in it, then its letters in order with others
/// between them. Case doesn't count, a leading # or @ is skipped, and matches that rank the same
/// keep their order. Nothing typed matches everything, in order.
pub(crate) fn rank(query: &str, names: &[&str]) -> Vec<usize> {
    let query = query.trim().trim_start_matches(['#', '@']).to_lowercase();
    if query.is_empty() {
        return (0..names.len()).collect();
    }
    let mut scored: Vec<(usize, usize)> = names
        .iter()
        .enumerate()
        .filter_map(|(i, name)| score(&query, &name.to_lowercase()).map(|score| (score, i)))
        .collect();
    scored.sort_by_key(|&(score, i)| (score, i));
    scored.into_iter().map(|(_, i)| i).collect()
}

/// How well `name` matches `query`, both lowercase: lower is better, None is no match.
fn score(query: &str, name: &str) -> Option<usize> {
    if name == query {
        return Some(0);
    }
    if name.starts_with(query) {
        return Some(1);
    }
    let word_start = name
        .match_indices(query)
        .any(|(at, _)| name[..at].chars().next_back().is_some_and(|c| !c.is_alphanumeric()));
    if word_start {
        return Some(2);
    }
    if name.contains(query) {
        return Some(3);
    }
    let mut letters = name.chars();
    query.chars().filter(|c| !c.is_whitespace()).all(|q| letters.any(|c| c == q)).then_some(4)
}

/// The matches shown for what's typed now.
fn matches(s: &Shell) -> Vec<Entry> {
    let mut all: Vec<Option<Entry>> = entries(s).into_iter().map(Some).collect();
    let names: Vec<&str> = all.iter().flatten().map(|e| e.name.as_str()).collect();
    let order = rank(&s.switcher.query.text, &names);
    order.into_iter().take(SHOWN).filter_map(|i| all[i].take()).collect()
}

/// Opens the switcher with an empty field, or closes it when it's open.
pub fn toggle(s: &mut Shell) {
    if s.switcher.open {
        close(s);
    } else {
        open(s);
    }
}

pub fn open(s: &mut Shell) {
    let mut query = TextEdit::new("");
    query.focused = true;
    s.switcher = Switcher { open: true, query, picked: 0 };
}

pub fn close(s: &mut Shell) {
    s.switcher = Switcher::default();
}

/// Closes the switcher at once: Escape, a press outside, and ⌘K again.
fn dismiss(s: &mut Shell, tx: &mut Tx) {
    close(s);
    tx.instant();
}

/// Goes where `target` points, and closes the switcher.
pub(crate) fn go(s: &mut Shell, target: &Target) {
    close(s);
    match target {
        Target::Member(id) => crate::chat::message(s, id),
        Target::Channel(id) => crate::chat::open_conversation(s, id),
        Target::Place(Place::Settings) => crate::settings::open(s),
        Target::Place(Place::Search) => crate::search::open(s),
        Target::Place(place) => {
            s.place = *place;
            s.chat.close();
        }
    }
}

/// The row picked among `shown` matches: the last one when the matches shrank under the pick.
fn picked_of(s: &Shell, shown: usize) -> usize {
    s.switcher.picked.min(shown.saturating_sub(1))
}

/// Opens the match picked, the one the list shows picked.
fn open_picked(s: &mut Shell) {
    let shown = matches(s);
    let picked = picked_of(s, shown.len());
    if let Some(entry) = shown.into_iter().nth(picked) {
        go(s, &entry.target);
    }
}

/// The window's own keys, before anything focused sees them: ⌘K or Ctrl+K opens and closes the
/// switcher wherever focus is.
pub fn key(s: &mut Shell, ev: &KeyEvent, tx: &mut Tx) -> bool {
    // The platform hands ⌘K or Ctrl+K over as a command key; a plain k with the modifier held
    // counts the same.
    let k = match &ev.key {
        Key::Command(c) => c.eq_ignore_ascii_case(&'k'),
        Key::Text(t) => t.eq_ignore_ascii_case("k") && ev.mods.primary(),
        _ => false,
    };
    if k && !ev.mods.shift && !ev.mods.alt {
        toggle(s);
        tx.instant();
        return true;
    }
    false
}

/// Up and Down move the pick, and typing starts it again at the best match. The pick lands on
/// the key, with no fade behind it.
fn steer(s: &mut Shell, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let shown = matches(s).len();
    match ev.key {
        Key::Down => {
            s.switcher.picked = if shown == 0 { 0 } else { (s.switcher.picked + 1) % shown };
            tx.instant();
            true
        }
        Key::Up => {
            s.switcher.picked = if shown == 0 { 0 } else { (s.switcher.picked + shown - 1) % shown };
            tx.instant();
            true
        }
        Key::Text(_) | Key::Backspace | Key::Delete => {
            s.switcher.picked = 0;
            false
        }
        _ => false,
    }
}

/// The switcher over the window, while it's open.
pub fn overlay(s: &Shell) -> Option<[El; 2]> {
    if !s.switcher.open {
        return None;
    }
    let shown = matches(s);
    let picked = picked_of(s, shown.len());
    let field = row()
        .key("switcher/field-row")
        .w_full()
        .h(44.0)
        .px(12.0)
        .gap(10.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], color(LINE))
        .child(icon(&icons::SEARCH, 18.0).color(color(MUTED)))
        .child(
            text_input(&s.switcher.query, FIELD)
                .key("switcher/field")
                .label("Jump to")
                .grow(1.0)
                .color(color(TEXT))
                .placeholder("Jump to a channel, person or agent", color(FAINT))
                .caret(color(TEXT), color(REACTED))
                .on_edit(|s: &mut Shell| &mut s.switcher.query)
                .on_submit(|s: &mut Shell, tx| {
                    open_picked(s);
                    tx.instant();
                }),
        );
    let mut list = col().key("switcher/list").role("listbox").label("Matches").w_full().py(6.0).gap(2.0);
    if shown.is_empty() {
        list = list.child(
            text(format!("Nothing matches \u{201c}{}\u{201d}.", s.switcher.query.text.trim()))
                .key("switcher/none")
                .font(BODY)
                .color(color(MUTED))
                .px(12.0)
                .py(10.0),
        );
    }
    for (i, entry) in shown.into_iter().enumerate() {
        list = list.child(entry_row(i, entry, i == picked));
    }
    let foot = row()
        .key("switcher/foot")
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(16.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], color(LINE))
        .children(["\u{2191}\u{2193} to pick", "Return to open", "Esc to close"].map(|said| text(said).font(SMALL).color(color(FAINT))));
    let panel = col()
        .key("switcher")
        .role("dialog")
        .label("Quick switcher")
        .w(560.0)
        .radius(12.0)
        .clip_rounded(12.0)
        .fill(color(RAISED))
        .border(1.0, color(LINE))
        .modal_tx(true, dismiss)
        .on_key_preview(steer)
        .transition(Transition::none())
        .child(field)
        .child(list)
        .child(foot);
    let scrim = el()
        .key("switcher/scrim")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(Color { a: 0.5, ..color(0x000000) })
        .transition(Transition::none())
        .on_press_tx(dismiss);
    let layer = row()
        .key("switcher/layer")
        .pin(Some(0.0), Some(88.0), Some(0.0), None)
        .justify_center()
        .transition(Transition::none())
        .child(panel);
    Some([scrim, layer])
}

/// One match: its face or icon, its name and detail, and what kind of thing it is.
fn entry_row(i: usize, entry: Entry, picked: bool) -> El {
    let start = match &entry.look {
        Look::Agent { id, state } => cat::face(Cat::of(id, &entry.name), Eyes::of(state), 24.0),
        Look::Person { id } => crate::chat::face(id, &entry.name, 24.0),
        Look::Icon(glyph) => el().size(24.0, 24.0).center().child(icon(glyph, 18.0).color(color(MUTED))),
    };
    let label = match &entry.detail {
        Some(detail) => format!("{}, {}, {detail}", entry.name, entry.kind),
        None => format!("{}, {}", entry.name, entry.kind),
    };
    let target = entry.target.clone();
    let mut line = row()
        .key(format!("switcher/item/{i}"))
        .role("option")
        .label(label)
        .checked(picked)
        .focusable(true)
        .mx(6.0)
        .min_h(36.0)
        .px(8.0)
        .gap(10.0)
        .center_y()
        .radius(8.0)
        .hover_fill(color(HOVER))
        // The pick's fill lands with the key or the press that moved it.
        .motion(Spring::NONE)
        .on_press_tx(move |s: &mut Shell, tx| {
            go(s, &target);
            tx.instant();
        })
        .child(start)
        .child(text(entry.name).font(BODY).color(color(TEXT)).truncate().a11y_hidden());
    if let Some(detail) = entry.detail {
        line = line.child(text(detail).font(SMALL).color(color(FAINT)).truncate().min_w(0.0).shrink().a11y_hidden());
    }
    line = line.child(el().grow(1.0)).child(text(entry.kind).font(SMALL).color(color(FAINT)).a11y_hidden());
    let line = press_row(line);
    if picked { line.fill(color(CURRENT)) } else { line }
}

/// The switcher open with `query` typed, for headless renders.
pub fn show_sample(s: &mut Shell, query: &str) {
    open(s);
    s.switcher.query = TextEdit::new(query);
    s.switcher.query.focused = true;
}

#[cfg(test)]
mod tests {
    use rune::{Env, Key, KeyEvent, Mods, Runtime};

    use super::{Target, rank};
    use crate::sample;
    use crate::shell::{Place, Shell, view};

    #[test]
    fn nothing_typed_keeps_every_name_in_order() {
        assert_eq!(rank("", &["Codex", "Maria", "general"]), [0, 1, 2]);
        assert_eq!(rank("  ", &["Codex", "Maria"]), [0, 1]);
    }

    #[test]
    fn the_start_of_a_name_ranks_above_the_middle() {
        let names = ["website", "Sam", "general", "Build", "Hermes"];
        assert_eq!(rank("he", &names), [4]);
        // "Sam" starts with s; "website" only has one inside.
        assert_eq!(rank("s", &names), [1, 0, 4]);
    }

    #[test]
    fn ranks_whole_then_start_then_word_then_inside_then_letters() {
        let names = ["reef-runner", "run", "Runbook", "rerun", "Claude Code"];
        assert_eq!(rank("run", &names), [1, 2, 0, 3]);
        // Letters in order, with others between: "cc" is in "Claude Code".
        assert_eq!(rank("cc", &names), [4]);
    }

    #[test]
    fn case_and_a_leading_hash_or_at_dont_count() {
        let names = ["general", "Maria"];
        assert_eq!(rank("#GEN", &names), [0]);
        assert_eq!(rank("@maria", &names), [1]);
    }

    #[test]
    fn no_match_is_an_empty_list() {
        assert!(rank("zzz", &["general", "Maria"]).is_empty());
    }

    fn shell() -> Runtime<Shell> {
        let mut state = Shell::default();
        state.teams = sample::teams(&["Nuko Nova"]);
        crate::people::show_sample(&mut state);
        let mut rt = Runtime::new(state, view, (1320.0, 840.0), Env::new(true, 1.0));
        settle(&mut rt);
        rt
    }

    fn settle(rt: &mut Runtime<Shell>) {
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
    }

    /// Whether the switcher's panel is in the window, leaving aside one fading out.
    fn showing(rt: &Runtime<Shell>) -> bool {
        rt.elements().into_iter().any(|e| e.key.as_deref() == Some("switcher") && !e.exiting)
    }

    fn press(rt: &mut Runtime<Shell>, key: Key) {
        rt.key(KeyEvent { key, mods: Mods::default() });
        settle(rt);
    }

    #[test]
    fn command_k_opens_and_closes_the_switcher() {
        let mut rt = shell();
        let k = KeyEvent { key: Key::Text("k".into()), mods: Mods { cmd: true, ..Mods::default() } };
        rt.update(|s, tx| assert!(super::key(s, &k, tx)));
        settle(&mut rt);
        assert!(showing(&rt));
        rt.update(|s, tx| assert!(super::key(s, &k, tx)));
        settle(&mut rt);
        assert!(!rt.state.switcher.open && !showing(&rt));
        // The platform's own command key does the same.
        let command = KeyEvent { key: Key::Command('k'), mods: Mods { cmd: true, ..Mods::default() } };
        rt.update(|s, tx| assert!(super::key(s, &command, tx)));
        assert!(rt.state.switcher.open);
        rt.update(|s, _| super::close(s));
        // A plain k is typing, not the shortcut.
        let plain = KeyEvent { key: Key::Text("k".into()), mods: Mods::default() };
        rt.update(|s, tx| assert!(!super::key(s, &plain, tx)));
    }

    #[test]
    fn typing_narrows_and_return_opens_the_pick() {
        let mut rt = shell();
        rt.update(|s, _| super::open(s));
        settle(&mut rt);
        rt.key(KeyEvent { key: Key::Text("gen".into()), mods: Mods::default() });
        settle(&mut rt);
        let first = rt.state.switcher.query.text.clone();
        assert_eq!(first, "gen");
        press(&mut rt, Key::Enter);
        assert!(!rt.state.switcher.open);
        assert_eq!(rt.state.place, Place::Conversation);
        assert_eq!(rt.state.chat.open_id(), Some("ch-general"));
    }

    #[test]
    fn return_opens_the_row_shown_picked_after_the_matches_shrink() {
        let mut rt = shell();
        rt.update(|s, _| super::open(s));
        settle(&mut rt);
        rt.key(KeyEvent { key: Key::Text("gen".into()), mods: Mods::default() });
        settle(&mut rt);
        // A pick past the last match, as when a picked row's channel goes away while it's open.
        rt.update(|s, _| s.switcher.picked = super::SHOWN - 1);
        settle(&mut rt);
        press(&mut rt, Key::Enter);
        assert!(!rt.state.switcher.open);
        assert_eq!(rt.state.chat.open_id(), Some("ch-general"));
    }

    #[test]
    fn down_moves_the_pick_and_escape_closes() {
        let mut rt = shell();
        rt.update(|s, _| super::open(s));
        settle(&mut rt);
        press(&mut rt, Key::Down);
        assert_eq!(rt.state.switcher.picked, 1);
        press(&mut rt, Key::Up);
        press(&mut rt, Key::Up);
        // Up from the first wraps to the last shown.
        assert_eq!(rt.state.switcher.picked, super::SHOWN - 1);
        press(&mut rt, Key::Escape);
        assert!(!rt.state.switcher.open);
    }

    /// The element `key` as the window shows it now, leaving aside one fading out.
    fn shown(rt: &Runtime<Shell>, key: &str) -> Option<rune::ElementInfo> {
        rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key) && !e.exiting)
    }

    #[test]
    fn command_k_down_and_return_land_on_the_next_frame() {
        let mut rt = shell();
        let k = KeyEvent { key: Key::Command('k'), mods: Mods { cmd: true, ..Mods::default() } };
        rt.update(|s, tx| assert!(super::key(s, &k, tx)));
        rt.frame(1.0 / 60.0);
        let panel = shown(&rt, "switcher").expect("the switcher shows on the frame after the key");
        assert_eq!((panel.opacity, panel.scale), (1.0, 1.0), "no fade or growth in");
        rt.key(KeyEvent { key: Key::Down, mods: Mods::default() });
        rt.frame(1.0 / 60.0);
        let picked = shown(&rt, "switcher/item/1").expect("the second row");
        assert_eq!(picked.fill, crate::look::color(crate::look::CURRENT), "the pick's fill lands with the key");
        assert_eq!(shown(&rt, "switcher/item/0").expect("the first row").fill.a, 0.0, "the old pick lets go at once");
        rt.key(KeyEvent { key: Key::Enter, mods: Mods::default() });
        rt.frame(1.0 / 60.0);
        assert!(
            rt.elements().iter().all(|e| !e.key.as_deref().is_some_and(|k| k.starts_with("switcher"))),
            "nothing of the switcher stays to fade out"
        );
    }

    #[test]
    fn motion_gate() {
        use rune::motion_gate::{self, AllowRow, Job, Run};
        // The gate reads every cut as a pop. Here each one is the design: ⌘K, Up, Down and
        // Return are keyboard actions, and opening a match is navigation (DESIGN.md, Motion).
        const ALLOW: &[AllowRow] = &[
            AllowRow::new("pop-in", "switcher%2F", "switcher/keys", "the switcher is there the frame the key lands").max(2),
            AllowRow::new("pop-out", "switcher%2F", "switcher/keys", "it closes at once on Return").max(2),
            AllowRow::new("ink-overlap", "", "switcher/keys", "the scrim dims the window under the switcher on purpose").max(80),
            AllowRow::new("pop-in", "main", "switcher/keys", "the match opens as a cut").max(6),
            AllowRow::new("pop-out", "main%2Fbody", "switcher/keys", "the place it leaves goes at once").max(1),
            AllowRow::new("jump", "main%2Fhead", "switcher/keys", "the header takes the new place's title at once").max(12),
            AllowRow::new("text-swap", "main%2Ftitle", "switcher/keys", "the header names the new place at once").max(1),
        ];
        fn keys() -> motion_gate::Recording {
            let mut state = Shell::default();
            state.teams = sample::teams(&["Nuko Nova"]);
            crate::people::show_sample(&mut state);
            let mut r = Run::new(Runtime::new(state, view, (1320.0, 840.0), Env::new(true, 1.0)), 120.0);
            r.idle(1.0);
            r.step();
            let k = KeyEvent { key: Key::Command('k'), mods: Mods { cmd: true, ..Mods::default() } };
            r.act("command k", move |rt| rt.update(|s, tx| assert!(super::key(s, &k, tx))));
            r.play(0.3);
            for _ in 0..2 {
                r.act("down", |rt| rt.key(KeyEvent { key: Key::Down, mods: Mods::default() }));
                r.play(0.3);
            }
            r.act("return", |rt| rt.key(KeyEvent { key: Key::Enter, mods: Mods::default() }));
            r.play(0.6);
            r.rec
        }
        motion_gate::gate_rows(vec![("switcher/keys".into(), Box::new(keys) as Job)], ALLOW);
    }

    #[test]
    fn a_place_opens_in_the_main_view() {
        let mut rt = shell();
        rt.update(|s, _| super::go(s, &Target::Place(Place::Mentions)));
        settle(&mut rt);
        assert_eq!(rt.state.place, Place::Mentions);
    }
}
