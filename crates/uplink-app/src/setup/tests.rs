use rune::{Env, Key, KeyEvent, Mods, Runtime};
use serde_json::json;

use super::{Link, Outcome, Permission, Status, Step, sample_preview, show_sample, show_sample_done, show_sample_invite, tools};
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
fn add_a_team_on_the_rail_opens_the_team_step_beside_your_teams_and_not_now_closes_it() {
    let mut state = Shell::default();
    state.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
    let mut rt = run(state);
    assert_eq!(step(&mut rt), None);
    press(&mut rt, "rail/add-team");
    assert_eq!(step(&mut rt), Some(Step::Team));
    assert!(shown(&rt, "setup/team/name") && shown(&rt, "setup/team/invite"));
    rt.update(|s, _| apply_me(s, &me(json!([{ "teamId": "t1", "name": "Nuko Nova", "memberId": "m1" }]))));
    settle(&mut rt);
    assert_eq!(step(&mut rt), Some(Step::Team), "a reload of your teams leaves it open");
    assert_eq!(said(&rt, "setup/next"), "Not now");
    press(&mut rt, "setup/next");
    assert_eq!(step(&mut rt), None);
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

fn invite(preview: serde_json::Value, teams: &[&str]) -> Runtime<Shell> {
    let mut state = Shell::default();
    state.teams = sample::teams(teams);
    show_sample_invite(&mut state, Some(preview));
    run(state)
}

fn paste(rt: &mut Runtime<Shell>, pasted: &str) {
    rt.update(|s, _| s.setup.invite = rune::TextEdit::new(pasted));
    settle(rt);
    press(rt, "setup/team/join");
}

#[test]
fn a_pasted_join_link_is_looked_up_by_its_token() {
    let mut rt = run(Shell::default());
    rt.update(|s, _| apply_me(s, &me(json!([]))));
    settle(&mut rt);
    assert_eq!(said(&rt, "setup/title"), "Make or join a team");
    paste(&mut rt, "https://uplink.example.com/invite#uri_0123456789abcdef");
    let mut token = None;
    rt.update(|s, _| token = s.setup.joining.as_ref().map(|j| j.token.clone()));
    assert_eq!(token.as_deref(), Some("uri_0123456789abcdef"));
    assert!(!shown(&rt, "setup/problem"));
}

#[test]
fn something_pasted_that_isnt_an_invite_says_what_to_paste() {
    let mut rt = at(Step::Team);
    paste(&mut rt, "see you at 3");
    assert!(said(&rt, "setup/problem").starts_with("That isn't an invite link or code."));
    let mut joining = true;
    rt.update(|s, _| joining = s.setup.joining.is_some());
    assert!(!joining);
}

#[test]
fn a_join_link_opened_before_your_teams_load_shows_once_they_do() {
    let mut rt = run(Shell::default());
    rt.update(|s, _| super::open_invite(s, "uri_0123456789abcdef".into()));
    settle(&mut rt);
    assert_eq!(step(&mut rt), None, "not signed in yet: it waits");
    rt.update(|s, _| apply_me(s, &me(json!([]))));
    settle(&mut rt);
    assert_eq!(step(&mut rt), Some(Step::Join), "the invite comes before making a team");
    assert_eq!(said(&rt, "setup/lead"), "Checking the invite…");
    assert_eq!(said(&rt, "setup/next"), "Checking");
}

#[test]
fn a_valid_invite_names_the_team_and_who_invited_you() {
    let rt = invite(sample_preview(), &[]);
    assert_eq!(said(&rt, "setup/title"), "Join Reef Lab?");
    assert_eq!(said(&rt, "setup/lead"), "Maria invited you to join as a member.");
    assert_eq!(said(&rt, "setup/join/for"), "For julio@example.com");
    assert!(said(&rt, "setup/join/expires").starts_with("Expires "));
    assert_eq!(said(&rt, "setup/next"), "Join the team");
    assert_eq!(said(&rt, "setup/join/away"), "Back");
}

#[test]
fn a_refused_join_says_why_and_offers_try_again() {
    let mut rt = invite(sample_preview(), &[]);
    rt.update(|s, _| s.setup.busy = true);
    settle(&mut rt);
    assert_eq!(said(&rt, "setup/next"), "Joining");
    rt.update(|s, _| super::joined(s, Err("This invite expired. Ask whoever invited you for a new one.".into())));
    settle(&mut rt);
    assert_eq!(said(&rt, "setup/problem"), "This invite expired. Ask whoever invited you for a new one.");
    assert_eq!(said(&rt, "setup/next"), "Try again");
}

#[test]
fn joining_with_an_invite_since_replaced_or_put_away_leaves_the_one_shown_alone() {
    let mut rt = invite(sample_preview(), &[]);
    let first = "uri_0123456789abcdef";
    rt.update(|s, _| {
        s.setup.busy = true;
        super::open_invite(s, "uri_fedcba9876543210".into());
        super::accepted(s, first, Ok(json!("t-reef")));
    });
    settle(&mut rt);
    let mut shown_now = (None, None);
    rt.update(|s, _| shown_now = (s.setup.joining.as_ref().map(|j| j.token.clone()), s.setup.joined.clone()));
    assert_eq!(shown_now, (Some("uri_fedcba9876543210".to_owned()), None), "the newer invite stays, and no team opens");
    rt.update(|s, _| super::accepted(s, first, Err("This invite was already used.".into())));
    settle(&mut rt);
    assert!(!shown(&rt, "setup/problem"), "the older invite's refusal isn't the newer one's");
    rt.update(|s, _| super::accepted(s, "uri_fedcba9876543210", Err("This invite was already used.".into())));
    settle(&mut rt);
    assert_eq!(said(&rt, "setup/problem"), "This invite was already used.");

    let mut rt = invite(sample_preview(), &["Nuko Nova"]);
    escape(&mut rt);
    rt.update(|s, _| super::accepted(s, first, Err("This invite was already used.".into())));
    settle(&mut rt);
    assert_eq!(step(&mut rt), None, "an invite put away stays away");
}

#[test]
fn making_a_team_leaves_an_invite_opened_meanwhile_alone() {
    let mut rt = at(Step::Team);
    rt.update(|s, _| {
        s.setup.busy = true;
        super::open_invite(s, "uri_fedcba9876543210".into());
        super::made(s, None, Ok(json!("t-new")));
    });
    settle(&mut rt);
    let mut shown_now = (None, None);
    rt.update(|s, _| shown_now = (s.setup.joining.as_ref().map(|j| j.token.clone()), s.setup.joined.clone()));
    assert_eq!(shown_now, (Some("uri_fedcba9876543210".to_owned()), None), "the invite stays, and the new team doesn't open over it");
    rt.update(|s, _| super::made(s, None, Err("Couldn't make the team.".into())));
    settle(&mut rt);
    assert!(!shown(&rt, "setup/problem"), "making the team's refusal isn't the invite's");

    let mut rt = at(Step::Team);
    rt.update(|s, _| super::made(s, None, Err("Couldn't make the team.".into())));
    settle(&mut rt);
    assert_eq!(said(&rt, "setup/problem"), "Couldn't make the team.");
}

#[test]
fn an_invite_for_another_account_offers_signing_in_again() {
    let mut preview = sample_preview();
    preview["account"] = json!("other");
    preview["signedInAs"] = json!("p…@example.org");
    let rt = invite(preview, &[]);
    assert_eq!(said(&rt, "setup/title"), "This invite is for another account");
    assert_eq!(said(&rt, "setup/lead"), "It's for j…@example.com, and you're signed in as p…@example.org.");
    assert_eq!(said(&rt, "setup/next"), "Sign in again");
}

#[test]
fn an_expired_used_or_revoked_invite_says_whom_to_ask_and_offers_no_join() {
    for (state, title) in [("expired", "This invite expired"), ("used", "This invite was already used"), ("revoked", "This invite was revoked")] {
        let mut preview = sample_preview();
        preview["state"] = json!(state);
        let rt = invite(preview, &[]);
        assert_eq!(said(&rt, "setup/title"), title);
        assert!(said(&rt, "setup/lead").contains("Ask Maria for a new"), "{state}");
        assert!(!shown(&rt, "setup/next"), "{state}");
    }
    let rt = invite(json!({ "state": "invalid" }), &[]);
    assert_eq!(said(&rt, "setup/title"), "This invite doesn't work");
}

#[test]
fn an_invite_to_a_team_you_are_in_opens_it() {
    let mut preview = sample_preview();
    preview["alreadyMember"] = json!(true);
    preview["teamId"] = json!("t-reef");
    let mut state = Shell::default();
    state.teams = sample::teams(&["Nuko Nova", "Reef Lab"]);
    state.teams[1].id = "t-reef".into();
    show_sample_invite(&mut state, Some(preview));
    let mut rt = run(state);
    assert_eq!(said(&rt, "setup/title"), "You're already in Reef Lab");
    press(&mut rt, "setup/next");
    assert_eq!(step(&mut rt), None);
    assert_eq!(rt.state.team, 1);
}

#[test]
fn putting_an_invite_away_goes_back_to_making_a_team_or_closes() {
    let mut rt = invite(sample_preview(), &[]);
    escape(&mut rt);
    assert_eq!(step(&mut rt), Some(Step::Join), "with no team, Escape doesn't close it");
    press(&mut rt, "setup/join/away");
    assert_eq!(step(&mut rt), Some(Step::Team));

    let mut rt = invite(sample_preview(), &["Nuko Nova"]);
    assert_eq!(said(&rt, "setup/join/away"), "Not now");
    escape(&mut rt);
    assert_eq!(step(&mut rt), None);
    let mut joining = true;
    rt.update(|s, _| joining = s.setup.joining.is_some());
    assert!(!joining, "the token isn't kept once the invite is put away");
}

#[test]
fn the_team_just_made_or_joined_opens_when_your_teams_load() {
    let mut rt = run(Shell::default());
    rt.update(|s, _| {
        s.setup.step = Some(Step::Join);
        s.setup.joined = Some("t2".into());
        apply_me(s, &me(json!([
            { "teamId": "t1", "name": "Nuko Nova", "memberId": "m1" },
            { "teamId": "t2", "name": "Reef Lab", "memberId": "m2" },
        ])));
    });
    settle(&mut rt);
    assert_eq!(rt.state.team, 1);
    assert_eq!(step(&mut rt), Some(Step::Welcome), "a computer without its first-run setup gets it next");
    assert!(said(&rt, "setup/lead").contains("Welcome to Reef Lab."));
}

/// The keys Tab visits from the start of the dialog, in order.
fn tab_order(rt: &mut Runtime<Shell>, presses: usize) -> Vec<String> {
    let mut order = Vec::new();
    for _ in 0..presses {
        rt.key(KeyEvent { key: Key::Tab, mods: Mods::default() });
        settle(rt);
        if let Some(key) = rt.elements().into_iter().find(|e| e.focused && !e.exiting).and_then(|e| e.key) {
            order.push(key);
        }
    }
    order
}

#[test]
fn tab_goes_through_the_form_in_reading_order() {
    // The name field has focus as the step opens; Tab goes on through the buttons as they read,
    // then back round to the field.
    let mut rt = at(Step::Machine);
    let order = tab_order(&mut rt, 4);
    assert_eq!(order, ["setup/skip", "setup/back", "setup/next", "setup/machine/name"]);
}

#[test]
fn all_set_comes_in_line_by_line() {
    let mut state = Shell::default();
    state.teams = sample::teams(&["Nuko Nova"]);
    show_sample(&mut state, Step::Agents);
    state.setup.link = Link::Linked("Julio's Mac".into());
    let mut rt = run(state);
    rt.click("setup/next");
    // A few frames in, each line is further along than the one after it.
    for _ in 0..4 {
        rt.frame(1.0 / 120.0);
    }
    let shown = |rt: &Runtime<Shell>, i: usize| rt.presented(&format!("setup/done/{i}")).expect("the line shows").1;
    let (first, last) = (shown(&rt, 0), shown(&rt, 2));
    assert!(first > last, "the first line leads the last: {first} against {last}");
    settle(&mut rt);
    assert!(shown(&rt, 2) > 0.99, "and all three land");
}

/// The motion gate: each step slides in from the side it comes from, the dots move with it, and
/// the last step's lines come in one after another.
#[test]
fn motion_gate() {
    use rune::motion_gate::{self, AllowRow, Job, Recording, Run};

    const ALLOW: &[AllowRow] = &[
        // The step's own button names what the new step does; it changes with the whole step.
        AllowRow::new("text-swap", "setup%2Fnext", "setup/steps", "the step's button names the new step's action, with the step").max(2),
        AllowRow::new("text-swap", "setup%2Fnext", "setup/done", "the step's button names the new step's action, with the step").max(1),
        // The old step goes the frame the new one comes in from the side, so the two never overlap.
        AllowRow::new("pop-out", "setup%2Fstep%2F", "setup/steps", "the new step replaces the old in place as it slides in").max(4),
        AllowRow::new("pop-out", "setup%2Fstep%2F", "setup/done", "the new step replaces the old in place as it slides in").max(1),
        // All set's box shows whole so that its lines, each with its own entrance, come in one by one.
        AllowRow::new("pop-in", "setup%2Fstep%2FDone", "setup/done", "the box shows at once; what is in it comes in line by line").max(1),
    ];

    fn app(scene: fn(&mut Shell)) -> Run<Shell> {
        let mut state = Shell::default();
        state.teams = sample::teams(&["Nuko Nova"]);
        scene(&mut state);
        let mut r = Run::new(Runtime::new(state, view, (1320.0, 840.0), Env::new(true, 1.0)), 120.0);
        r.idle(1.0);
        r.step();
        r
    }

    /// Continue twice, Back once, Continue again: Welcome, the linked computer, the agent tools.
    fn steps() -> Recording {
        let mut r = app(|s| {
            show_sample(s, Step::Welcome);
            s.setup.permissions.clear();
            s.setup.link = Link::Linked("Julio's Mac".into());
        });
        for (what, key) in [("continue", "setup/next"), ("continue", "setup/next"), ("back", "setup/back"), ("continue", "setup/next")] {
            r.act(what, |rt| Run::tap(rt, key));
            r.play(0.6);

        }
        r.rec
    }

    /// From the agent tools to All set: its three lines come in one after another.
    fn done() -> Recording {
        let mut r = app(|s| {
            show_sample(s, Step::Agents);
            s.setup.link = Link::Linked("Julio's Mac".into());
            s.setup.tools = [Outcome::Done, Outcome::Done, Outcome::Not, Outcome::Not];
        });
        r.act("continue", |rt| Run::tap(rt, "setup/next"));
        r.play(0.8);
        r.rec
    }

    motion_gate::gate_rows(vec![("setup/steps".into(), Box::new(steps) as Job), ("setup/done".into(), Box::new(done) as Job)], ALLOW);
}

/// Opened from the Dock, the app has macOS's short PATH, so the programs it runs look where a
/// terminal would: the login shell's folders first, then the app's own, the usual ones and the
/// common installers' (Claude Code's ~/.local/bin, Homebrew's), each once.
#[test]
fn the_programs_the_app_runs_find_what_a_terminal_finds() {
    let shell = ["/Users/sam/.local/bin".to_string(), "/opt/homebrew/bin".into(), "/usr/bin".into()];
    let usual = ["/usr/local/bin".to_string(), "/usr/bin".into(), "/bin".into()];
    let path = tools::merged_path(&shell, "/usr/bin:/bin:/usr/sbin:/sbin", &usual, Some("/Users/sam"));
    let dirs: Vec<&str> = path.split(':').collect();
    assert_eq!(&dirs[..3], ["/Users/sam/.local/bin", "/opt/homebrew/bin", "/usr/bin"]);
    assert!(dirs.contains(&"/usr/local/bin") && dirs.contains(&"/Users/sam/.claude/local"));
    let mut unique = dirs.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), dirs.len(), "each folder once: {path}");

    // A login shell that didn't answer still leaves Claude Code's and Homebrew's folders.
    let path = tools::merged_path(&[], "/usr/bin:/bin", &usual, Some("/Users/sam"));
    assert!(path.split(':').any(|d| d == "/Users/sam/.local/bin"));
    assert!(path.split(':').any(|d| d == "/opt/homebrew/bin"));
}
