use rune::{Env, Key, KeyEvent, Mods, Runtime};
use serde_json::json;

use super::{Link, Outcome, Permission, Status, Step, show_sample, show_sample_done, tools};
use crate::account::apply_me;
use crate::sample;
use crate::shell::{Place, Shell, view};

fn run(state: Shell) -> Runtime<Shell> {
    let mut rt = Runtime::new(state, view, (1320.0, 840.0), Env::new(true, 1.0));
    settle(&mut rt);
    rt
}

fn settle(rt: &mut Runtime<Shell>) {
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
}

fn at(step: Step) -> Runtime<Shell> {
    let mut state = Shell::default();
    state.teams = sample::teams(&["Nuko Nova"]);
    show_sample(&mut state, step);
    run(state)
}

fn press(rt: &mut Runtime<Shell>, key: &str) {
    rt.click(key);
    settle(rt);
}

fn shown(rt: &Runtime<Shell>, key: &str) -> bool {
    rt.presented(key).is_some()
}

fn said(rt: &Runtime<Shell>, key: &str) -> String {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key))
        .and_then(|e| e.text.or(e.label))
        .unwrap_or_else(|| panic!("{key} says nothing"))
}

fn step(rt: &mut Runtime<Shell>) -> Option<Step> {
    let mut step = None;
    rt.update(|s, _| step = s.setup.step);
    step
}

fn escape(rt: &mut Runtime<Shell>) {
    rt.key(KeyEvent { key: Key::Escape, mods: Mods::default() });
    settle(rt);
}

fn me(teams: serde_json::Value) -> serde_json::Value {
    json!({ "personId": "p1", "name": "Julio Rivera", "teams": teams })
}

#[test]
fn signed_in_in_no_team_asks_for_one_and_escape_leaves_it_open() {
    let mut rt = run(Shell::default());
    rt.update(|s, _| apply_me(s, &me(json!([]))));
    settle(&mut rt);
    assert_eq!(step(&mut rt), Some(Step::Team));
    assert!(shown(&rt, "setup/team/name") && shown(&rt, "setup/team/invite"));
    escape(&mut rt);
    assert_eq!(step(&mut rt), Some(Step::Team));
}

#[test]
fn a_computer_without_its_first_run_setup_greets_you_by_first_name() {
    let mut rt = run(Shell::default());
    rt.update(|s, _| apply_me(s, &me(json!([{ "teamId": "t1", "name": "Nuko Nova", "memberId": "m1" }]))));
    settle(&mut rt);
    assert_eq!(step(&mut rt), Some(Step::Welcome));
    assert_eq!(said(&rt, "setup/title"), "Hi Julio.");
    assert!(said(&rt, "setup/lead").contains("Welcome to Nuko Nova."));
}

#[test]
fn the_steps_run_forward_and_back_without_permissions_off_a_mac() {
    let mut rt = at(Step::Welcome);
    rt.update(|s, _| s.setup.permissions.clear());
    settle(&mut rt);
    assert!(!shown(&rt, "setup/back"));
    assert_eq!(said(&rt, "setup/dots"), "Step 1 of 4");
    press(&mut rt, "setup/next");
    assert_eq!(step(&mut rt), Some(Step::Machine));
    press(&mut rt, "setup/back");
    assert_eq!(step(&mut rt), Some(Step::Welcome));
}

#[test]
fn a_mac_gets_the_permissions_step_after_the_welcome() {
    let mut rt = at(Step::Welcome);
    assert_eq!(said(&rt, "setup/dots"), "Step 1 of 5");
    press(&mut rt, "setup/next");
    assert_eq!(step(&mut rt), Some(Step::Permissions));
}

#[test]
fn a_permission_still_off_offers_skip_and_its_system_settings_pane() {
    let mut rt = at(Step::Permissions);
    assert_eq!(said(&rt, "setup/permission/microphone/status"), "Allowed");
    assert!(!shown(&rt, "setup/permission/microphone/act"));
    assert_eq!(said(&rt, "setup/permission/screen/status"), "Off");
    assert_eq!(said(&rt, "setup/permission/screen/act"), "Open Screen Recording in System Settings");
    assert!(shown(&rt, "setup/skip"));

    rt.update(|s, _| {
        s.setup.permissions = vec![(Permission::Microphone, Status::Allowed), (Permission::ScreenRecording, Status::Allowed)];
    });
    settle(&mut rt);
    assert!(!shown(&rt, "setup/skip"));
    assert_eq!(said(&rt, "setup/next"), "Continue");
}

#[test]
fn a_microphone_never_asked_for_gets_macos_own_prompt() {
    let mut rt = at(Step::Permissions);
    rt.update(|s, _| s.setup.permissions[0].1 = Status::NotAsked);
    settle(&mut rt);
    assert_eq!(said(&rt, "setup/permission/microphone/status"), "Not requested");
    assert_eq!(said(&rt, "setup/permission/microphone/act"), "Allow the Microphone");
}

#[test]
fn an_unlinked_computer_is_linked_by_the_name_in_the_form() {
    let rt = at(Step::Machine);
    assert!(shown(&rt, "setup/machine/name"));
    assert_eq!(said(&rt, "setup/next"), "Link this computer");
    assert!(shown(&rt, "setup/skip"));
}

#[test]
fn replacing_a_pairing_asks_first_and_can_be_kept() {
    let mut rt = at(Step::Machine);
    rt.update(|s, _| s.setup.link = Link::Paired("Studio Mac".into()));
    settle(&mut rt);
    assert!(!shown(&rt, "setup/skip"));
    press(&mut rt, "setup/machine/replace");
    assert!(said(&rt, "setup/machine/warning").starts_with("Replace pairing for Studio Mac?"));
    assert!(!shown(&rt, "setup/next"));
    press(&mut rt, "setup/machine/keep");
    assert!(shown(&rt, "setup/machine/linked"));
    press(&mut rt, "setup/machine/replace");
    press(&mut rt, "setup/machine/confirm");
    assert!(shown(&rt, "setup/machine/name"));
}

#[test]
fn a_link_that_could_not_be_read_is_retried_before_linking() {
    let mut rt = at(Step::Machine);
    rt.update(|s, _| s.setup.link = Link::Unknown("Could not read bridge.json.".into()));
    settle(&mut rt);
    assert!(said(&rt, "setup/machine/unknown").contains("(Could not read bridge.json)"));
    assert!(shown(&rt, "setup/machine/retry"));
    assert!(!shown(&rt, "setup/machine/name"));
}

#[test]
fn an_agent_tool_that_failed_says_why_and_can_be_tried_again() {
    let mut rt = at(Step::Agents);
    rt.update(|s, _| s.setup.tools[2] = Outcome::Failed("codex isn't on PATH.".into()));
    settle(&mut rt);
    assert_eq!(said(&rt, "setup/tool/codex/line"), "codex isn't on PATH.");
    assert_eq!(said(&rt, "setup/tool/codex/act"), "Try again: Codex");
    assert_eq!(said(&rt, "setup/tool/skill/act"), "Install: The uplink skill");
}

#[test]
fn the_last_step_sums_up_and_opens_the_inbox() {
    let mut state = Shell::default();
    state.teams = sample::teams(&["Nuko Nova"]);
    state.place = Place::Threads;
    show_sample_done(&mut state);
    let mut rt = run(state);
    assert_eq!(said(&rt, "setup/done/machine"), "Linked as Julio's Mac.");
    assert_eq!(said(&rt, "setup/done/permissions"), "1 of 2 call permissions allowed.");
    assert_eq!(said(&rt, "setup/done/agents"), "2 of 4 agent tools added.");
    press(&mut rt, "setup/next");
    assert_eq!(step(&mut rt), None);
    assert!(!shown(&rt, "setup"));
    let mut inbox = false;
    rt.update(|s, _| inbox = s.place == Place::Inbox);
    assert!(inbox);
}

#[test]
fn escape_skips_the_rest_of_the_first_run_setup() {
    let mut rt = at(Step::Machine);
    escape(&mut rt);
    assert_eq!(step(&mut rt), None);
}

#[test]
fn a_program_that_failed_is_explained_by_its_last_words() {
    let uplink = "Opening the browser\n{\"ok\":false,\"error\":{\"code\":\"harness_missing\",\"message\":\"codex isn't on PATH.\"}}\n";
    assert_eq!(tools::why(uplink), "codex isn't on PATH.");
    assert_eq!(tools::why("Bridge command failed: That code has expired.\n"), "That code has expired.");
    assert_eq!(tools::why("\n"), "It stopped without saying why.");
}
