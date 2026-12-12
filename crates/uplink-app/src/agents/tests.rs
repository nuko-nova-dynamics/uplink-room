use rune::{Env, Key, KeyEvent, Mods, Runtime};
use serde_json::{Value, json};

use super::{show_sample, show_sample_computer, show_sample_typing};
use crate::cat::Cat;
use crate::inbox::wall_ms;
use crate::look::color;
use crate::sample;
use crate::shell::{Place, Shell, view};

fn shell(scene: fn(&mut Shell)) -> Runtime<Shell> {
    shell_at(scene, (1920.0, 1080.0))
}

fn shell_at(scene: fn(&mut Shell), size: (f32, f32)) -> Runtime<Shell> {
    let mut state = Shell::default();
    state.teams = sample::teams(&["Nuko Nova"]);
    scene(&mut state);
    let mut rt = Runtime::new(state, view, size, Env::new(true, 1.0));
    settle(&mut rt);
    rt
}

fn settle(rt: &mut Runtime<Shell>) {
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
}

fn shown(rt: &Runtime<Shell>, key: &str) -> bool {
    rt.presented(key).is_some()
}

fn label(rt: &Runtime<Shell>, key: &str) -> String {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key))
        .and_then(|e| e.label.or(e.text))
        .unwrap_or_else(|| panic!("{key} says nothing"))
}

fn top(rt: &Runtime<Shell>, key: &str) -> f32 {
    rt.presented(key).unwrap_or_else(|| panic!("{key} is not shown")).0[1]
}

fn press(rt: &mut Runtime<Shell>, key: Key, shift: bool) {
    rt.key(KeyEvent { key, mods: Mods { shift, ..Mods::default() } });
    settle(rt);
}

/// Codex's typing row as `channels.whoIsTyping` answers it, `ago` milliseconds after it typed.
fn typing(rt: &mut Runtime<Shell>, ago: f64, extra: Value) {
    let mut row = json!({ "member": { "memberId": "mcodex0001", "name": "Codex", "kind": "agent" }, "at": wall_ms() - ago });
    if let (Some(row), Some(extra)) = (row.as_object_mut(), extra.as_object()) {
        row.extend(extra.clone());
    }
    rt.update(move |s, _| s.agents.apply_typing("ch-codex", Ok(json!([row]))));
    settle(rt);
}

#[test]
fn agents_list_most_urgent_first_with_what_each_is_on() {
    let rt = shell(show_sample);
    let order = ["mcodex0001", "mhermes001", "mclaude001", "mnote00001"].map(|id| top(&rt, &format!("agents/{id}")));
    assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "waiting, then working, then idle: {order:?}");
    assert_eq!(label(&rt, "agents/mcodex0001"), "Codex, Waiting for you: approve a deploy");
    assert_eq!(label(&rt, "agents/mclaude001"), "Claude Code, Writing level tests");
    assert!(!shown(&rt, "people/mcodex0001"), "agents are listed under Agents, not People");
}

#[test]
fn pressing_an_agent_opens_your_conversation_with_it() {
    let mut rt = shell(show_sample);
    rt.update(|s, _| {
        s.chat.close();
        s.place = Place::Inbox;
    });
    settle(&mut rt);
    rt.click("agents/mcodex0001");
    settle(&mut rt);
    assert!(rt.state.place == Place::Conversation);
    assert_eq!(rt.state.chat.open_id(), Some("ch-codex"));
    assert_eq!(label(&rt, "main/title"), "Codex");
    let row = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("agents/mcodex0001")).expect("Codex's row");
    assert_eq!(row.fill, color(crate::look::CURRENT));
}

#[test]
fn the_header_says_when_the_agents_computer_is_on() {
    let mut rt = shell(show_sample);
    assert_eq!(label(&rt, "main/pill/computer"), "Show Codex's computer");
    rt.update(|s, _| s.agents.apply_live(Ok(json!([]))));
    settle(&mut rt);
    assert!(!shown(&rt, "main/pill/computer"));
}

/// Whether the composer's send button takes presses: it's focusable only with something to send.
fn send_on(rt: &Runtime<Shell>) -> bool {
    rt.elements().into_iter().find(|e| e.key.as_deref() == Some("composer/send")).is_some_and(|e| e.focusable)
}

#[test]
fn the_send_button_takes_the_agents_color_and_return_sends() {
    let mut rt = shell(show_sample);
    assert!(!shown(&rt, "composer/mic"), "no voice messages");
    assert_eq!(label(&rt, "composer/field"), "Message Codex");
    rt.click("composer/field");
    rt.key(KeyEvent { key: Key::Text("Deploy".into()), mods: Mods::default() });
    press(&mut rt, Key::Enter, true);
    rt.key(KeyEvent { key: Key::Text("then tell me".into()), mods: Mods::default() });
    settle(&mut rt);
    assert!(send_on(&rt));
    let send = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("composer/send")).expect("send is shown");
    assert_eq!(send.fill, color(Cat::Codex.color()));
    press(&mut rt, Key::Enter, false);
    assert!(!send_on(&rt), "the composer clears");
    let mut sent = None;
    rt.update(|s, _| sent = s.chat.outbox_bodies().first().cloned());
    assert_eq!(sent.as_deref(), Some("Deploy\nthen tell me"));
}

#[test]
fn delivered_shows_under_your_newest_message_until_the_agent_answers() {
    let mut rt = shell(show_sample);
    assert_eq!(label(&rt, "chat/delivered"), "Delivered");
    assert!(top(&rt, "chat/message/cx-3") < top(&rt, "chat/delivered"));
    let answer = |deliveries: Value, reply: bool| {
        let mut messages = super::sample_messages();
        messages[2]["deliveries"] = deliveries;
        if reply {
            let codex = json!({ "memberId": "mcodex0001", "name": "Codex", "kind": "agent" });
            messages.as_array_mut().into_iter().for_each(|m| {
                m.push(json!({ "messageId": "cx-4", "seq": 4, "author": codex, "body": "Deploying now.", "postedAt": wall_ms() }));
            });
        }
        messages
    };
    // An agent that checks in on its own schedule says when it will see it.
    let waiting = answer(json!([{ "to": { "memberId": "mcodex0001", "name": "Codex", "kind": "agent" }, "via": "checks_in", "status": "waiting" }]), false);
    rt.update(move |s, _| s.chat.apply_messages("ch-codex", Ok(waiting)));
    settle(&mut rt);
    assert_eq!(label(&rt, "chat/delivered/0"), "Codex checks in on its own schedule and sees this when it next checks.");
    assert!(!shown(&rt, "chat/delivered"));
    let replied = answer(json!([]), true);
    rt.update(move |s, _| s.chat.apply_messages("ch-codex", Ok(replied)));
    settle(&mut rt);
    assert!(!shown(&rt, "chat/delivered"));
}

#[test]
fn typing_dots_show_while_the_agent_writes_or_works_on_what_you_sent() {
    let mut rt = shell(show_sample);
    assert!(!shown(&rt, "chat/typing"));
    typing(&mut rt, 1000.0, json!({}));
    assert_eq!(label(&rt, "chat/typing/dots"), "Codex is typing");
    assert!(top(&rt, "chat/delivered") < top(&rt, "chat/typing"));
    // A keystroke already older than fresh when it arrives is a draft left behind.
    typing(&mut rt, 9000.0, json!({}));
    assert!(!shown(&rt, "chat/typing"));
    // Working on a message sent to it shows for as long as the room lists it.
    typing(&mut rt, 60_000.0, json!({ "working": true }));
    assert!(shown(&rt, "chat/typing"));
    // Writing in a thread doesn't show in the conversation.
    typing(&mut rt, 500.0, json!({ "replyTo": "cx-1" }));
    assert!(!shown(&rt, "chat/typing"));
}

#[test]
fn a_working_agent_says_what_it_is_on_over_the_composer_with_stop() {
    let rt = shell(show_sample);
    assert!(!shown(&rt, "agent/working"), "a waiting agent isn't working");
    let mut rt2 = shell(show_sample_typing);
    assert_eq!(label(&rt2, "agent/working/phrase"), "Deploying the website");
    assert_eq!(label(&rt2, "agent/working/stop"), "Stop Codex");
    assert_eq!(label(&rt2, "composer/field"), "Queue a message for Codex");
    assert!(top(&rt2, "agent/working") < top(&rt2, "composer/field"));
    // With no run of its own the room can stop, there's nothing for Stop to do.
    rt2.update(|s, _| s.agents.apply_live(Ok(json!([]))));
    settle(&mut rt2);
    assert!(shown(&rt2, "agent/working"));
    assert!(!shown(&rt2, "agent/working/stop"));
}

/// The sample run's `runs.live` row, driven by `driver`.
fn drive(rt: &mut Runtime<Shell>, driver: &str) {
    let live = json!([{
        "runId": "r-deploy", "state": "working", "title": "Deploying the website",
        "task": { "taskId": "t-deploy", "title": "Ship the level loader" },
        "driver": { "memberId": driver, "name": "Someone", "kind": "person" },
        "accountable": { "memberId": sample::JULIO, "name": "Julio", "kind": "person" },
        "machine": { "machineId": "m-linux", "name": "build-linux" }, "startedAt": wall_ms(),
    }]);
    rt.update(move |s, _| s.agents.apply_live(Ok(live)));
    settle(rt);
}

#[test]
fn an_agents_computer_shows_its_terminal_beside_the_conversation() {
    let rt = shell(show_sample_computer);
    assert_eq!(label(&rt, "panel"), "Codex's computer");
    assert!(shown(&rt, "composer/field"), "the conversation stays in view");
    let lines: Vec<String> = (0..6).map(|i| label(&rt, &format!("computer/screen/{i}"))).collect();
    assert_eq!(lines.first().map(String::as_str), Some("✓ levels/tiles.test.ts (176 tests)"), "the newest six lines: {lines:?}");
    assert_eq!(lines.last().map(String::as_str), Some("paused: waiting for approval"));
    assert_eq!(label(&rt, "computer/state"), "Working");
    assert_eq!(label(&rt, "computer/machine"), "build-linux");
    assert_eq!(label(&rt, "computer/task"), "Ship the level loader");
    assert!(label(&rt, "computer/started").ends_with("by Julio"));
    assert_eq!(label(&rt, "main/pill/computer"), "Hide Codex's computer");
}

#[test]
fn take_over_opens_the_runs_terminal() {
    let mut rt = shell(show_sample_computer);
    rt.click("computer/take");
    settle(&mut rt);
    assert!(rt.state.place == Place::Terminal);
    assert!(!shown(&rt, "computer/screen"), "the terminal's own panel takes the side");
}

#[test]
fn once_you_hold_its_keyboard_you_hand_it_back_and_it_stays_its_computer() {
    let mut rt = shell(show_sample_computer);
    drive(&mut rt, sample::JULIO);
    assert_eq!(label(&rt, "panel"), "Codex's computer");
    assert!(!shown(&rt, "computer/take"));
    assert_eq!(label(&rt, "computer/hand-back"), "Hand back to Codex");
    drive(&mut rt, "mcodex0001");
    assert!(shown(&rt, "computer/take"));
}

#[test]
fn close_hides_the_computer_and_the_header_dot_brings_it_back() {
    let mut rt = shell(show_sample_computer);
    rt.click("computer/close");
    settle(&mut rt);
    assert!(!shown(&rt, "computer/screen"));
    assert_eq!(label(&rt, "main/pill/computer"), "Show Codex's computer");
    rt.click("main/pill/computer");
    settle(&mut rt);
    assert!(shown(&rt, "computer/screen"));
}

#[test]
fn at_the_smallest_window_the_computer_waits_for_the_header_dot() {
    let mut rt = shell_at(show_sample_computer, (960.0, 600.0));
    assert!(!shown(&rt, "computer/screen"), "the conversation keeps the window");
    rt.click("main/pill/computer");
    settle(&mut rt);
    assert!(shown(&rt, "computer/screen"));
}

#[test]
fn the_computer_goes_when_its_run_ends() {
    let mut rt = shell(show_sample_computer);
    rt.update(|s, _| s.agents.apply_live(Ok(json!([]))));
    settle(&mut rt);
    assert!(!shown(&rt, "computer/screen"));
}
