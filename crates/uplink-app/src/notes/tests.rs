use rune::{Env, Runtime};

use super::sample;
use crate::shell::{Shell, view};

fn shell(scene: impl FnOnce(&mut Shell)) -> Runtime<Shell> {
    let mut state = Shell::default();
    state.teams = crate::sample::teams(&["Nuko Nova"]);
    scene(&mut state);
    let mut rt = Runtime::new(state, view, (1920.0, 1080.0), Env::new(true, 1.0));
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

fn top(rt: &Runtime<Shell>, key: &str) -> f32 {
    rt.presented(key).unwrap_or_else(|| panic!("{key} is not shown")).0[1]
}

fn said(rt: &Runtime<Shell>, key: &str) -> String {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key))
        .and_then(|e| e.text.or(e.label))
        .unwrap_or_else(|| panic!("{key} shows nothing"))
}

/// The texts drawn inside an element.
fn texts_in(rt: &Runtime<Shell>, key: &str) -> Vec<String> {
    let ([x, y, w, h], _) = rt.presented(key).unwrap_or_else(|| panic!("{key} is not shown"));
    rt.elements()
        .into_iter()
        .filter(|e| {
            let [ex, ey, ew, eh] = e.rect;
            ex >= x && ey >= y && ex + ew <= x + w && ey + eh <= y + h
        })
        .filter_map(|e| e.text)
        .collect()
}

/// What a call event says, as a screen reader reads it.
fn event(rt: &Runtime<Shell>, key: &str) -> String {
    let ([x, y, w, h], _) = rt.presented(key).unwrap_or_else(|| panic!("{key} is not shown"));
    rt.elements()
        .into_iter()
        .find(|e| {
            let [ex, ey, ..] = e.rect;
            e.role == "note" && ex >= x && ey >= y && ex < x + w && ey < y + h
        })
        .and_then(|e| e.label)
        .unwrap_or_else(|| panic!("{key} says nothing"))
}

#[test]
fn a_call_shows_among_its_messages_and_quiet_calls_fold_into_one_line() {
    let rt = shell(sample::show);
    // Sam wrote during the standup, so its start and end are lines of their own.
    assert_eq!(event(&rt, "chat/call/c-standup/started"), "Julio started a call");
    assert_eq!(event(&rt, "chat/call/c-standup/ended"), "Call ended after 18 min with Julio, Maria, Sam, Notetaker");
    assert!(top(&rt, "chat/message/b-1") < top(&rt, "chat/call/c-standup/started"));
    assert!(top(&rt, "chat/call/c-standup/started") < top(&rt, "chat/message/b-2"));
    assert!(top(&rt, "chat/message/b-2") < top(&rt, "chat/call/c-standup/ended"));
    assert!(top(&rt, "chat/call/c-standup/ended") < top(&rt, "chat/message/b-notes"));
    // Three calls with nothing said in them, back to back: one line on the first.
    assert_eq!(event(&rt, "chat/call/c-quick-1/ended"), "Maria started 3 calls lasting 1 min each");
    assert!(!shown(&rt, "chat/call/c-quick-1/started"));
    assert!(!shown(&rt, "chat/call/c-quick-2/ended"));
    assert!(!shown(&rt, "chat/call/c-quick-3/ended"));
}

#[test]
fn notes_keep_their_headings_and_have_the_proposed_tasks_under_them() {
    let rt = shell(sample::show);
    let notes = texts_in(&rt, "chat/message/b-notes/body");
    assert!(notes.contains(&"Decisions".to_owned()), "{notes:?}");
    assert!(notes.contains(&"Save slots get tests before the loader ships.".to_owned()), "{notes:?}");
    assert!(top(&rt, "chat/message/b-notes") < top(&rt, "chat/call/c-standup/proposals"));
    assert!(top(&rt, "chat/call/c-standup/proposals") < top(&rt, "chat/message/b-3"));
    assert_eq!(said(&rt, "chat/call/c-standup/pending"), "2 pending");
    assert!(shown(&rt, "chat/proposal/pr-loader/accept"));
    assert!(shown(&rt, "chat/proposal/pr-loader/dismiss"));
    // An answered one says how, and opens its task.
    assert_eq!(said(&rt, "chat/proposal/pr-notes/answered"), "Accepted by Maria");
    assert!(!shown(&rt, "chat/proposal/pr-notes/accept"));
    assert!(shown(&rt, "chat/proposal/pr-notes/open-task"));
}

#[test]
fn without_its_notes_loaded_a_calls_tasks_stay_at_its_end() {
    let rt = shell(|s| {
        sample::show(s);
        let without: Vec<_> = sample::messages().as_array().unwrap().iter().filter(|m| m["messageId"] != "b-notes").cloned().collect();
        s.chat.apply_messages("ch-build", Ok(without.into()));
    });
    assert!(shown(&rt, "chat/call/c-standup/proposals"));
    assert!(top(&rt, "chat/call/c-standup/ended") < top(&rt, "chat/call/c-standup/proposals"));
    assert!(top(&rt, "chat/call/c-standup/proposals") < top(&rt, "chat/message/b-3"));
}

#[test]
fn accepting_in_a_conversation_without_a_project_asks_which_one() {
    let mut rt = shell(sample::show);
    assert!(!shown(&rt, "chat/proposal/pr-loader/projects"));
    rt.update(|s, _| sample::choose(s, "pr-loader"));
    settle(&mut rt);
    assert!(shown(&rt, "chat/proposal/pr-loader/project/p-reef"));
    assert!(shown(&rt, "chat/proposal/pr-loader/project/none"));
    rt.click("chat/proposal/pr-loader/accept");
    settle(&mut rt);
    assert!(!shown(&rt, "chat/proposal/pr-loader/projects"));
}

#[test]
fn the_transcript_opens_in_the_side_panel_and_the_members_take_it_back() {
    let mut rt = shell(sample::show);
    assert!(!shown(&rt, "transcript/head"));
    rt.click("chat/call/c-standup/transcript");
    rt.update(|s, _| {
        if let Some(open) = s.notes.transcript.as_mut().filter(|open| open.call_id == "c-standup") {
            open.transcript = Some(super::parse(Ok(sample::transcript())));
        }
    });
    settle(&mut rt);
    assert_eq!(said(&rt, "panel"), "Transcript");
    assert!(top(&rt, "transcript/line/0") < top(&rt, "transcript/line/1"));
    assert!(texts_in(&rt, "transcript/line/1").contains(&"I'd ship it behind a flag, so the old tiles keep working.".to_owned()));
    assert!(shown(&rt, "transcript/kept"));
    rt.click("main/members");
    settle(&mut rt);
    assert_eq!(said(&rt, "panel"), "Side panel");
    assert!(!shown(&rt, "transcript/head"));
}

#[test]
fn proposals_that_wait_on_you_are_in_the_inbox_by_call() {
    let rt = shell(sample::show_inbox);
    assert_eq!(said(&rt, "inbox/summary/text"), "5 things need you.");
    assert_eq!(said(&rt, "inbox/call/c-standup/said"), "2 tasks from the call in #Build");
    assert_eq!(said(&rt, "inbox/call/c-reef/said"), "A task from the call in #reef-runner");
    assert!(shown(&rt, "inbox/proposal/pr-loader/accept"));
    assert!(shown(&rt, "inbox/proposal/pr-tiles/dismiss"));
    assert!(top(&rt, "inbox/needs-you/t-release") < top(&rt, "inbox/call/c-standup"));
}
