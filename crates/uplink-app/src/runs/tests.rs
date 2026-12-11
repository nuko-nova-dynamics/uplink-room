use rune::{Env, Key, KeyEvent, Mods, Runtime};

use super::screen::Screen;
use super::{Access, Typed, group_typed, parse, show_sample_run, show_sample_terminal, show_typed};
use crate::look::{SPEAK, color};
use crate::sample::{self, JULIO};
use crate::shell::{Shell, view};

const MARIA: &str = "mmaria0001";

fn shell(scene: impl FnOnce(&mut Shell)) -> Runtime<Shell> {
    let mut state = Shell::default();
    state.teams = sample::teams(&["Nuko Nova"]);
    scene(&mut state);
    let mut rt = Runtime::new(state, view, (1920.0, 1080.0), Env::new(true, 1.0));
    settle(&mut rt);
    rt
}

fn terminal(driver: &str, access: &str) -> Runtime<Shell> {
    let (driver, access) = (driver.to_owned(), access.to_owned());
    shell(move |s| show_sample_terminal(s, &driver, &access))
}

fn settle(rt: &mut Runtime<Shell>) {
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
}

fn shown(rt: &Runtime<Shell>, key: &str) -> bool {
    rt.presented(key).is_some()
}

fn text(rt: &Runtime<Shell>, key: &str) -> String {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key))
        .and_then(|e| e.text.or(e.label))
        .unwrap_or_else(|| panic!("{key} shows nothing"))
}

fn help(rt: &Runtime<Shell>, key: &str) -> Option<String> {
    rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).and_then(|e| e.help)
}

fn focusable(rt: &Runtime<Shell>, key: &str) -> bool {
    rt.elements().into_iter().any(|e| e.key.as_deref() == Some(key) && e.focusable)
}

fn press(rt: &mut Runtime<Shell>, key: Key, mods: Mods) {
    rt.key(KeyEvent { key, mods });
    rt.frame(0.0);
}

/// What's waiting to go to the terminal, in the order it goes.
fn queued(rt: &mut Runtime<Shell>) -> Vec<String> {
    let mut queue = Vec::new();
    rt.update(|s, _| queue = s.runs.terminal.as_ref().map(|open| open.queue.iter().cloned().collect()).unwrap_or_default());
    queue
}

fn rows(screen: &Screen) -> Vec<String> {
    screen.lines(false).into_iter().map(|line| line.text).collect()
}

#[test]
fn the_run_line_in_a_channel_opens_the_run_in_the_side_panel() {
    let mut rt = shell(|s| crate::chat::show_sample(s, "ch-reef"));
    assert!(!shown(&rt, "run/head"));
    rt.click("chat/message/msg-run/run");
    rt.update(|s, _| {
        if let Some(open) = s.runs.run.as_mut().filter(|open| open.run_id == "r-deploy") {
            open.apply(Ok(sample::run("r-deploy", crate::inbox::wall_ms())));
        }
    });
    settle(&mut rt);
    assert_eq!(text(&rt, "run/title"), "Ship the level loader");
    rt.click("run/close");
    settle(&mut rt);
    assert!(!shown(&rt, "run/head"));
}

#[test]
fn allow_once_and_deny_are_offered_only_to_whoever_drives_the_run() {
    let mut rt = shell(|s| show_sample_run(s, "r-deploy"));
    assert!(shown(&rt, "run/decide/allow"));
    assert!(shown(&rt, "run/decide/deny"));
    rt.update(|s, _| {
        if let Some(run) = s.runs.run.as_mut().and_then(|open| open.run.as_mut()) {
            run.driver = parse(Ok(serde_json::json!({ "memberId": MARIA, "name": "Maria" }))).ok();
        }
    });
    settle(&mut rt);
    assert!(shown(&rt, "run/decide/question"), "the question still shows");
    assert!(!shown(&rt, "run/decide/allow"));
    assert!(!shown(&rt, "run/decide/deny"));
}

#[test]
fn output_is_drawn_as_a_grid_with_its_colors_and_cursor_moves() {
    let mut screen = Screen::default();
    screen.feed("old text\r\n\x1b[2J\x1b[H");
    screen.feed("\x1b[32mok\x1b[0m done\r\nabc\x1b[2Dx");
    let lines = screen.lines(false);
    assert_eq!(rows(&screen)[..3], ["ok done", "axc", ""]);
    let green = lines[0].spans.iter().find(|span| span.start == 0).expect("a span for the green");
    assert_eq!((green.end, green.color), (2, Some(color(SPEAK))));
    assert!(lines[0].spans.iter().all(|span| span.start >= 2 || span.end <= 2), "the rest isn't green");
}

#[test]
fn a_resized_screen_keeps_the_rows_that_fit() {
    let mut screen = Screen::default();
    screen.feed("first\r\nsecond");
    screen.resize(40, 10);
    assert_eq!(screen.size(), (40, 10));
    assert_eq!(rows(&screen)[..2], ["first", "second"]);
}

#[test]
fn the_drivers_keys_go_to_the_terminal_in_order() {
    let mut rt = terminal(JULIO, "suggest");
    assert_eq!(text(&rt, "terminal/keyboard"), "Keyboard on");
    rt.click("terminal/screen");
    press(&mut rt, Key::Text("l".into()), Mods::default());
    press(&mut rt, Key::Text("s".into()), Mods::default());
    press(&mut rt, Key::Enter, Mods::default());
    press(&mut rt, Key::Up, Mods::default());
    press(&mut rt, Key::Command('c'), Mods { ctrl: true, ..Mods::default() });
    assert_eq!(queued(&mut rt), ["l", "s", "\r", "\x1b[A", "\u{3}"]);
}

#[test]
fn a_watchers_keys_stay_in_the_app() {
    let mut rt = terminal(MARIA, "drive");
    assert_eq!(text(&rt, "terminal/keyboard"), "Keyboard off: Maria is in control");
    rt.click("terminal/screen");
    press(&mut rt, Key::Text("l".into()), Mods::default());
    press(&mut rt, Key::Enter, Mods::default());
    assert!(queued(&mut rt).is_empty());
}

#[test]
fn whoever_started_the_terminal_picks_the_level_up_to_the_machines_limit() {
    let mut rt = terminal(JULIO, "suggest");
    rt.update(|s, _| {
        if let Some(t) = s.runs.terminal.as_mut().and_then(|open| open.terminal.as_mut())
            && let Some(machine) = &mut t.machine
        {
            machine.most_open_access = Some(Access::Drive);
        }
    });
    settle(&mut rt);
    assert!(focusable(&rt, "terminal/access/watch"));
    assert!(focusable(&rt, "terminal/access/drive"));
    assert!(!focusable(&rt, "terminal/access/open"));
    assert_eq!(help(&rt, "terminal/access/open").as_deref(), Some("build-linux allows at most Ask for control."));
}

#[test]
fn everyone_else_reads_the_level_rather_than_picking_it() {
    let mut rt = terminal(MARIA, "drive");
    rt.update(|s, _| {
        if let Some(t) = s.runs.terminal.as_mut().and_then(|open| open.terminal.as_mut()) {
            t.started_by.member_id = MARIA.into();
        }
        s.runs.machines = None;
    });
    settle(&mut rt);
    assert!(!shown(&rt, "terminal/access/watch"));
    assert_eq!(text(&rt, "terminal/access/level"), "Ask for control");
    assert_eq!(text(&rt, "terminal/access/line"), "You can ask Maria for control.");
}

#[test]
fn the_level_decides_between_taking_control_and_asking_for_it() {
    let mut rt = terminal(MARIA, "drive");
    rt.update(|s, _| s.runs.machines = None);
    settle(&mut rt);
    assert!(!shown(&rt, "terminal/take"));
    rt.click("terminal/ask");
    settle(&mut rt);
    assert_eq!(text(&rt, "terminal/ask"), "Asked for control");

    let mut rt = terminal(MARIA, "open");
    assert!(shown(&rt, "terminal/take"));
    assert!(!shown(&rt, "terminal/ask"));

    // Below Ask for control only whoever started it can take it back.
    rt.update(|s, _| {
        if let Some(t) = s.runs.terminal.as_mut().and_then(|open| open.terminal.as_mut()) {
            t.access = Access::Suggest;
            t.started_by.member_id = MARIA.into();
        }
        s.runs.machines = None;
    });
    settle(&mut rt);
    assert!(!shown(&rt, "terminal/take"));
    assert!(!shown(&rt, "terminal/ask"));
}

#[test]
fn the_driver_sends_edits_or_dismisses_a_suggestion() {
    let mut rt = terminal(JULIO, "suggest");
    assert!(shown(&rt, "terminal/request/wr-1/grant"), "Sam's request for control waits too");
    assert!(shown(&rt, "terminal/suggestion/sg-1/send"));
    assert!(shown(&rt, "terminal/suggestion/sg-1/dismiss"));
    assert!(!shown(&rt, "terminal/suggest-form"), "the driver types, rather than suggesting");
    rt.click("terminal/suggestion/sg-1/edit");
    settle(&mut rt);
    assert!(shown(&rt, "terminal/suggestion/sg-1/field"));
    assert!(!shown(&rt, "terminal/suggestion/sg-1/edit"));
}

#[test]
fn teammates_suggest_at_suggest_or_above_and_only_watch_below_it() {
    let mut rt = terminal(MARIA, "suggest");
    assert!(!shown(&rt, "terminal/suggestion/sg-1/send"));
    assert!(!shown(&rt, "terminal/request/wr-1/grant"), "requests for control are the driver's");
    assert!(shown(&rt, "terminal/suggest/field"));
    assert!(!shown(&rt, "terminal/suggest/hint"));

    rt.update(|s, _| {
        if let Some(t) = s.runs.terminal.as_mut().and_then(|open| open.terminal.as_mut()) {
            t.access = Access::Watch;
        }
    });
    settle(&mut rt);
    assert_eq!(text(&rt, "terminal/suggest/hint"), "Suggestions require Suggest access or higher.");
}

#[test]
fn keystrokes_close_together_read_as_one_line_in_who_typed_what() {
    let typed = |data: &str, at: f64, by: &str| -> Typed {
        parse(Ok(serde_json::json!({ "data": data, "at": at, "by": { "memberId": by, "name": by } }))).unwrap()
    };
    // Newest first, as the room pages them.
    let log = [
        typed("\u{3}", 30_000.0, JULIO),
        typed("ls\r", 2_000.0, MARIA),
        typed("t\r", 1_500.0, JULIO),
        typed("gi", 1_000.0, JULIO),
    ];
    let shown: Vec<_> = group_typed(&log).iter().map(|entry| show_typed(&entry.data)).collect();
    assert_eq!(shown, ["^C", "ls↵", "git↵"]);
}
