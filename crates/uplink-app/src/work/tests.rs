use rune::{Env, Key, KeyEvent, Mods, Runtime};
use serde_json::{Value, json};

use super::{Scope, show_sample};
use crate::sample;
use crate::shell::{Shell, view};

fn board(scope: Scope, size: (f32, f32)) -> Runtime<Shell> {
    let mut state = Shell::default();
    state.teams = sample::teams(&["Nuko Nova"]);
    show_sample(&mut state, scope);
    let mut rt = Runtime::new(state, view, size, Env::new(true, 1.0));
    settle(&mut rt);
    rt
}

fn reef() -> Runtime<Shell> {
    board(Scope::Project("p-reef".into()), (1920.0, 1080.0))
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

fn shown_text(rt: &Runtime<Shell>, key: &str) -> String {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key))
        .and_then(|e| e.text)
        .unwrap_or_else(|| panic!("{key} shows no text"))
}

/// Every text drawn inside the element keyed `key`, in order.
fn texts_in(rt: &Runtime<Shell>, key: &str) -> Vec<String> {
    let elements = rt.elements();
    let path = elements
        .iter()
        .find(|e| e.key.as_deref() == Some(key))
        .map(|e| format!("{}/", e.path))
        .unwrap_or_else(|| panic!("{key} is not shown"));
    elements.into_iter().filter(|e| e.path.starts_with(&path)).filter_map(|e| e.text).collect()
}

fn says(rt: &Runtime<Shell>, key: &str, said: &str) -> bool {
    texts_in(rt, key).iter().any(|text| text == said)
}

#[test]
fn sections_show_in_order_and_an_offline_machines_task_sits_apart_under_working() {
    let rt = reef();
    let heads = ["needs_someone", "working", "not_started", "done"].map(|key| top(&rt, &format!("board/{key}/head")));
    assert!(heads.is_sorted(), "{heads:?}");
    assert!(says(&rt, "board/needs_someone/head", "3"));
    // The task on studio-mac, which is offline, is under its own line and out of the count.
    assert!(says(&rt, "board/working/head", "1"));
    assert!(says(&rt, "board/working/offline", "Machine offline: 1"));
    assert!(top(&rt, "task/t-tests") < top(&rt, "board/working/offline"));
    assert!(top(&rt, "board/working/offline") < top(&rt, "task/t-ambience"));
}

#[test]
fn a_card_says_who_it_waits_on_and_what_its_runs_came_to() {
    let rt = reef();
    assert_eq!(shown_text(&rt, "task/t-deploy/note"), "Waiting on you");
    assert_eq!(shown_text(&rt, "task/t-release/note"), "Waiting on Maria");
    assert_eq!(shown_text(&rt, "task/t-crash/note"), "1 of 2 runs failed");
    assert_eq!(shown_text(&rt, "task/t-tests/note"), "Working on build-linux");
    // Someone else's task names its owner; Julio's own don't.
    assert_eq!(shown_text(&rt, "task/t-release/owner"), "Maria");
    assert!(!shown(&rt, "task/t-deploy/owner"));
    // Two stopped runs fold into one chip beside the done one.
    assert!(shown(&rt, "task/t-splash/run/r-splash-3"));
    assert!(!shown(&rt, "task/t-splash/run/r-splash-1"));
    assert!(says(&rt, "task/t-splash/stopped", "+2 stopped"));
}

#[test]
fn pressing_a_card_opens_its_panel_and_close_shuts_it() {
    let mut rt = reef();
    assert!(!shown(&rt, "panel"));
    rt.click("task/t-tiles");
    settle(&mut rt);
    assert!(shown(&rt, "panel"));
    assert_eq!(shown_text(&rt, "task/title"), "Swap in the new tile set");
    assert!(shown(&rt, "task/pull/pr-1"));
    rt.click("task/close");
    settle(&mut rt);
    assert!(!shown(&rt, "panel"));
}

#[test]
fn the_owner_can_keep_a_finished_run_and_settle_once_every_run_is_finished() {
    let mut rt = reef();
    rt.click("task/t-crash");
    settle(&mut rt);
    assert!(shown(&rt, "task/settle"));
    assert!(shown(&rt, "task/run/r-crash-2/keep"));
    // A failed run can't be the result.
    assert!(!shown(&rt, "task/run/r-crash-1/keep"));

    // Maria's task, still waiting: nothing for Julio to keep, nothing to settle.
    rt.click("task/t-release");
    settle(&mut rt);
    assert_eq!(shown_text(&rt, "task/title"), "Plan the 1.4 release");
    assert!(!shown(&rt, "task/settle"));
    assert!(!shown(&rt, "task/run/r-release/keep"));

    // Already settled.
    rt.click("task/t-splash");
    settle(&mut rt);
    assert!(!shown(&rt, "task/settle"));
}

#[test]
fn handoff_history_lists_only_this_tasks_handoffs() {
    let mut rt = reef();
    rt.click("task/t-boss");
    settle(&mut rt);
    assert!(!shown(&rt, "task/handoffs/status"));
    rt.click("task/handoffs");
    settle(&mut rt);
    assert_eq!(shown_text(&rt, "task/handoffs/status"), "Loading handoff history…");
    let mut answer = sample::activity("t-boss");
    answer.as_array_mut().unwrap().insert(0, json!({
        "action": "task.queued", "target": "t-tests", "details": {}, "at": 0.0,
        "actor": null, "accountable": null,
    }));
    // As the room's live answer arrives.
    rt.update(|s, _| s.work.apply_handoffs("t-boss", Ok(answer)));
    settle(&mut rt);
    assert!(says(&rt, "task/handoffs/0", "Run launch requested"));
    assert!(says(&rt, "task/handoffs/1", "Queued for a machine"));
    assert!(!shown(&rt, "task/handoffs/2"));
    rt.click("task/handoffs");
    settle(&mut rt);
    assert!(!shown(&rt, "task/handoffs/entries"));
}

#[test]
fn handoff_history_that_cant_be_read_leaves_the_rest_of_the_task() {
    let mut rt = reef();
    rt.click("task/t-boss");
    rt.click("task/handoffs");
    rt.update(|s, _| s.work.apply_handoffs("t-boss", Err("offline".into())));
    settle(&mut rt);
    assert_eq!(shown_text(&rt, "task/handoffs/status"), "Couldn't load handoff history.");
    assert!(shown(&rt, "task/plan/needs"));
    assert!(shown(&rt, "task/runs/empty"));
}

#[test]
fn completed_history_shows_newest_first_a_page_at_a_time() {
    // Tall enough that every page is on screen to press.
    let mut rt = board(Scope::Project("p-reef".into()), (1920.0, 4000.0));
    rt.click("board/history");
    settle(&mut rt);
    assert_eq!(shown_text(&rt, "board/history/status"), "Loading completed tasks…");
    let template = sample::closed_tasks()[0].clone();
    let closed: Vec<Value> = (0..30)
        .map(|i| {
            let mut task = template.clone();
            task["taskId"] = json!(format!("t-old-{i}"));
            task["closedAt"] = json!(1_000_000.0 * f64::from(i));
            task
        })
        .collect();
    rt.update(|s, _| s.work.apply_history(Ok(Value::Array(closed))));
    settle(&mut rt);
    assert!(top(&rt, "task/t-old-29") < top(&rt, "task/t-old-28"));
    assert!(shown(&rt, "task/t-old-5"));
    assert!(!shown(&rt, "task/t-old-4"));
    assert_eq!(shown_text(&rt, "board/history/shown"), "25 completed tasks shown");
    rt.click("board/history/more");
    settle(&mut rt);
    assert!(shown(&rt, "task/t-old-0"));
    assert_eq!(shown_text(&rt, "board/history/shown"), "30 completed tasks shown");
    assert!(says(&rt, "board/history/more", "All completed tasks loaded"));
}

#[test]
fn a_project_row_opens_its_board_and_no_project_shows_the_tasks_without_one() {
    let mut rt = reef();
    rt.click("project/p-site");
    settle(&mut rt);
    assert_eq!(shown_text(&rt, "main/title"), "Website");
    rt.update(|s, _| s.work.apply_board(Ok(json!([]))));
    settle(&mut rt);
    assert_eq!(shown_text(&rt, "board/empty/text"), "No open tasks in Website.");

    rt.click("project/none");
    settle(&mut rt);
    assert_eq!(shown_text(&rt, "main/title"), "No project");
    // The room answers with the team's whole board; only the tasks without a project show.
    let mut team = sample::board(Some("p-reef"));
    team.as_array_mut().unwrap().extend(sample::board(None).as_array().unwrap().iter().cloned());
    rt.update(|s, _| s.work.apply_board(Ok(team)));
    settle(&mut rt);
    assert!(shown(&rt, "task/t-domain"));
    assert!(!shown(&rt, "task/t-tiles"));
}

#[test]
fn new_task_shows_a_title_field_that_escape_drops() {
    let mut rt = reef();
    rt.click("board/new-task");
    settle(&mut rt);
    assert!(shown(&rt, "board/new/field"));
    rt.key(KeyEvent { key: Key::Escape, mods: Mods::default() });
    settle(&mut rt);
    assert!(!shown(&rt, "board/new/field"));
}

#[test]
fn the_members_button_takes_the_panel_from_an_open_task() {
    let mut rt = reef();
    rt.click("task/t-tiles");
    settle(&mut rt);
    assert!(shown(&rt, "task/close"));
    rt.click("main/members");
    settle(&mut rt);
    assert!(!shown(&rt, "task/close"));
    assert!(shown(&rt, "panel/close"));
}

#[test]
fn a_task_edit_stays_open_until_the_room_takes_it_and_keeps_later_words() {
    let mut rt = reef();
    rt.click("task/t-tiles");
    settle(&mut rt);
    rt.click("task/edit");
    settle(&mut rt);
    let title = |rt: &Runtime<Shell>| rt.state.work.task.as_ref().unwrap().edit.as_ref().map(|(t, _)| t.text.clone());
    let sent = (title(&rt).unwrap(), String::new());

    // A press of Save with no room to answer leaves the edit as it was.
    rt.click("task/edit/save");
    settle(&mut rt);
    assert_eq!(title(&rt).as_ref(), Some(&sent.0));

    // Words written before the room answers stay for the next save.
    rt.update(|s, _| s.work.task.as_mut().unwrap().edit.as_mut().unwrap().0 = rune::TextEdit::new("Tiles, again"));
    let earlier = sent.clone();
    rt.update(move |s, _| {
        let open = s.work.task.as_mut().unwrap();
        open.saving = true;
        open.saved_edit(&earlier);
    });
    assert_eq!(title(&rt).as_deref(), Some("Tiles, again"));
    // That save is done, so the next one may go.
    assert!(!rt.state.work.task.as_ref().unwrap().saving);

    // The room taking what the editor holds closes it.
    let description = rt.state.work.task.as_ref().unwrap().edit.as_ref().unwrap().1.text.clone();
    rt.update(move |s, _| s.work.task.as_mut().unwrap().saved_edit(&("Tiles, again".into(), description)));
    settle(&mut rt);
    assert!(title(&rt).is_none());
    assert!(!shown(&rt, "task/edit/save"));
}
