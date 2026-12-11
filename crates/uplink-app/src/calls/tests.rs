use rune::{Env, Runtime};
use serde_json::{Value, json};
use uplink_core::room::RoomApiError;

use super::{MAX_REJOINS, REMOVED, Share, Status, beaten, joined, parse, sample};
use crate::shell::{Place, Shell, view};

fn shell(scene: impl FnOnce(&mut Shell)) -> Runtime<Shell> {
    let mut state = Shell::default();
    state.teams = crate::sample::teams(&["Nuko Nova"]);
    scene(&mut state);
    let mut rt = Runtime::new(state, view, (1920.0, 1400.0), Env::new(true, 1.0));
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
        .and_then(|e| e.label.or(e.text))
        .unwrap_or_else(|| panic!("{key} shows nothing"))
}

/// What the room answers for a join in `call`.
fn join_answer(call: &str) -> Value {
    json!({ "callId": call, "participationId": format!("p-{call}"), "callQuality": "standard", "url": "", "token": "" })
}

fn refused(code: &str) -> Result<Value, RoomApiError> {
    Err(RoomApiError { code: code.into(), message: String::new(), status: 400 })
}

#[test]
fn voice_rooms_list_who_is_in_each_call_with_what_they_have_on() {
    let rt = shell(sample::show_team);
    // The room with a call comes first, with everyone in it under it.
    assert!(top(&rt, "voice/ch-build") < top(&rt, "voice/ch-reef"));
    assert!(top(&rt, "voice/ch-build") < top(&rt, "voice/ch-build/mmaria0001"));
    assert!(top(&rt, "voice/ch-build/mnote00001") < top(&rt, "voice/ch-reef"));
    assert_eq!(said(&rt, "voice/ch-build"), "#Build, join call with Julio, Maria, Notetaker");
    assert_eq!(said(&rt, "voice/ch-build/mmaria0001"), "Maria, camera on, sharing their screen");
    assert_eq!(said(&rt, "voice/ch-build/mnote00001"), "Notetaker, muted");
    assert_eq!(said(&rt, "voice/ch-reef"), "#reef-runner, join voice");
    // A direct message is a room only while it has a call.
    assert!(!shown(&rt, "voice/ch-maria"));
}

#[test]
fn many_rooms_fold_after_five_and_a_big_call_after_five_people() {
    let rt = shell(|s| {
        sample::show_team(s);
        let mut live = sample::live();
        let people: Vec<Value> = (0..7)
            .map(|i| json!({ "memberId": format!("m{i}"), "name": format!("Person {i}"), "kind": "person" }))
            .collect();
        live.as_array_mut().unwrap().push(json!({ "callId": "call-dm", "channelId": "ch-maria", "participants": people }));
        s.calls.live = parse(Ok(live)).unwrap();
    });
    // Build and the direct message with a call, then the first channels: six rooms, five shown.
    assert!(shown(&rt, "voice/ch-maria"));
    assert!(!shown(&rt, "voice/ch-design"));
    assert_eq!(said(&rt, "voice/all"), "All voice rooms (6)");
    assert!(shown(&rt, "voice/ch-maria/m4"));
    assert!(!shown(&rt, "voice/ch-maria/m5"));
    assert_eq!(said(&rt, "voice/ch-maria/more"), "and 2 more");
    let mut rt = rt;
    rt.click("voice/all");
    settle(&mut rt);
    assert!(shown(&rt, "voice/ch-design"));
    assert_eq!(said(&rt, "voice/all"), "Show less");
}

#[test]
fn joining_a_room_opens_it_and_shows_the_call_until_you_disconnect() {
    let mut rt = shell(sample::show_team);
    assert!(!shown(&rt, "call"));
    rt.click("voice/ch-reef");
    rt.update(|s, _| joined(s, s.calls.generation, Ok(join_answer("call-reef"))));
    settle(&mut rt);
    assert!(rt.state.place == Place::Conversation && rt.state.chat.is_open("ch-reef"));
    assert_eq!(said(&rt, "call/where"), "reef-runner in Nuko Nova");
    assert_eq!(said(&rt, "voice/ch-reef"), "#reef-runner, in this call");
    assert_eq!(said(&rt, "voice/ch-build"), "#Build, switch your call here, with Julio, Maria, Notetaker");
    rt.click("call/disconnect");
    settle(&mut rt);
    assert!(!shown(&rt, "call"));
    assert_eq!(said(&rt, "voice/ch-reef"), "#reef-runner, join voice");
}

#[test]
fn an_answer_for_a_join_you_moved_on_from_is_left_alone() {
    let mut rt = shell(sample::show_team);
    rt.click("voice/ch-reef");
    let first = rt.state.calls.generation;
    settle(&mut rt);
    rt.click("voice/ch-general");
    rt.update(move |s, _| joined(s, first, Ok(join_answer("call-reef"))));
    settle(&mut rt);
    let call = rt.state.calls.call.as_ref().unwrap();
    assert_eq!((call.channel_id.as_str(), call.status), ("ch-general", Status::Joining));
}

#[test]
fn deafen_silences_you_too_and_unmuting_undeafens() {
    let mut rt = shell(sample::show);
    rt.click("me/mute");
    settle(&mut rt);
    assert_eq!(said(&rt, "me/mute"), "Unmute");
    assert_eq!(said(&rt, "voice/ch-build/mjulio0001"), "Julio, muted");
    rt.click("me/mute");
    settle(&mut rt);
    rt.click("me/deafen");
    settle(&mut rt);
    assert_eq!((said(&rt, "me/mute"), said(&rt, "me/deafen")), ("Unmute".into(), "Undeafen".into()));
    assert_eq!(said(&rt, "voice/ch-build/mjulio0001"), "Julio, muted, deafened");
    rt.click("me/mute");
    settle(&mut rt);
    assert_eq!((said(&rt, "me/mute"), said(&rt, "me/deafen")), ("Mute".into(), "Deafen".into()));
}

#[test]
fn camera_and_screen_show_on_your_row_while_on() {
    let mut rt = shell(sample::show);
    rt.click("call/camera");
    settle(&mut rt);
    rt.click("call/screen");
    settle(&mut rt);
    assert_eq!((said(&rt, "call/camera"), said(&rt, "call/screen")), ("Camera on".into(), "Stop sharing".into()));
    assert_eq!(said(&rt, "voice/ch-build/mjulio0001"), "Julio, camera on, sharing their screen, speaking");
}

#[test]
fn a_screen_share_keeps_to_the_teams_quality_limit() {
    let share = |limit: Option<&str>| {
        let mut rt = shell(|s| {
            sample::show(s);
            s.calls.limit = limit.map(str::to_owned);
        });
        rt.click("call/screen");
        rt.state.calls.call.as_ref().unwrap().screen
    };
    assert_eq!(share(Some("standard")), Some(Share::Sharp));
    assert_eq!(share(Some("high")), Some(Share::Balanced));
    assert_eq!(share(None), Some(Share::Balanced));
}

#[test]
fn a_dropped_join_rejoins_a_few_times_then_ends() {
    let mut rt = shell(sample::show);
    for _ in 0..MAX_REJOINS {
        rt.update(|s, _| beaten(s, s.calls.generation, refused("conflict")));
        let call = rt.state.calls.call.as_ref().unwrap();
        assert_eq!((call.channel_id.as_str(), call.status), ("ch-build", Status::Reconnecting));
    }
    rt.update(|s, _| beaten(s, s.calls.generation, refused("conflict")));
    settle(&mut rt);
    assert!(!shown(&rt, "call"));
    assert!(!shown(&rt, "voice/problem"));
}

#[test]
fn a_join_refused_for_good_ends_the_call_and_says_so() {
    let mut rt = shell(sample::show);
    rt.update(|s, _| beaten(s, s.calls.generation, refused("not_found")));
    settle(&mut rt);
    assert!(!shown(&rt, "call"));
    assert_eq!(said(&rt, "voice/problem"), REMOVED);
}

#[test]
fn a_failed_heartbeat_keeps_the_call() {
    let mut rt = shell(sample::show);
    rt.update(|s, _| beaten(s, s.calls.generation, refused("unavailable")));
    settle(&mut rt);
    assert!(shown(&rt, "call"));
}

#[test]
fn an_ask_to_join_rings_until_declined() {
    let mut rt = shell(sample::show_ring);
    assert_eq!(said(&rt, "ring/who"), "Maria asks you to join");
    assert_eq!(said(&rt, "ring/where"), "reef-runner");
    rt.click("ring/decline");
    settle(&mut rt);
    assert!(!shown(&rt, "ring"));
}

#[test]
fn joining_from_an_ask_moves_you_into_that_call() {
    let mut rt = shell(sample::show_ring);
    rt.click("ring/join");
    rt.update(|s, _| joined(s, s.calls.generation, Ok(join_answer("call-reef"))));
    settle(&mut rt);
    assert_eq!(said(&rt, "call/where"), "reef-runner in Nuko Nova");
    assert!(!shown(&rt, "ring"));
}

#[test]
fn asking_to_join_lists_teammates_not_in_the_call() {
    let mut rt = shell(sample::show);
    rt.click("call/invite");
    settle(&mut rt);
    assert!(shown(&rt, "call/invite/mcodex0001"));
    assert!(!shown(&rt, "call/invite/mmaria0001"));
    assert!(!shown(&rt, "call/invite/mjulio0001"));
}
