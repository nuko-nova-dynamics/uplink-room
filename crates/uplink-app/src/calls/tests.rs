use rune::{Env, Runtime};
use serde_json::{Value, json};
use uplink_core::room::RoomApiError;

use super::{
    CameraQuality, Feed, MAX_REJOINS, NO_SHARE_SOUND, Picker, REMOVED, SHARE_SOUND, SPEAKING_HOLD, Share, Source,
    SourceKind, Sources, Status, beaten, joined, limit_changed, name_sources, parse, sample, sources_listed,
};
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

/// Presses `key` and lets the view catch up.
fn press(rt: &mut Runtime<Shell>, key: &str) {
    rt.click(key);
    settle(rt);
}

/// You in Build with its conversation open, so the stage shows, and the team's `limit`.
fn in_build(limit: Option<&str>) -> Runtime<Shell> {
    let limit = limit.map(str::to_owned);
    shell(move |s| {
        sample::show(s);
        crate::chat::show_sample(s, "ch-build");
        s.calls.live = parse(Ok(sample::live_cameras())).unwrap();
        s.calls.limit = limit;
    })
}

fn camera(rt: &Runtime<Shell>) -> Option<CameraQuality> {
    rt.state.calls.call.as_ref().unwrap().camera
}

fn screen(rt: &Runtime<Shell>) -> (Option<Share>, bool) {
    let call = rt.state.calls.call.as_ref().unwrap();
    (call.screen, call.sound)
}

#[test]
fn camera_and_screen_show_on_your_row_while_on() {
    let mut rt = shell(sample::show);
    press(&mut rt, "call/camera");
    press(&mut rt, "call/camera/on");
    press(&mut rt, "call/screen");
    press(&mut rt, "call/share/start");
    assert_eq!((said(&rt, "call/camera"), said(&rt, "call/screen")), ("Camera on".into(), "Stop sharing".into()));
    assert_eq!(said(&rt, "voice/ch-build/mjulio0001"), "Julio, camera on, sharing their screen, speaking");
}

#[test]
fn the_camera_turns_on_from_its_picker_and_off_at_once() {
    let mut rt = in_build(None);
    press(&mut rt, "call/camera");
    assert!(shown(&rt, "call/camera/picker"));
    assert_eq!(camera(&rt), None);
    // One camera, or none listed yet: no camera to choose, only its quality.
    assert!(!shown(&rt, "call/camera/device/0"));
    press(&mut rt, "call/camera/cancel");
    assert!(!shown(&rt, "call/camera/picker"));
    assert_eq!(camera(&rt), None);
    press(&mut rt, "call/camera");
    press(&mut rt, "call/camera/on");
    assert!(!shown(&rt, "call/camera/picker"));
    assert_eq!(camera(&rt), Some(CameraQuality::P720));
    assert_eq!(said(&rt, "call/camera"), "Camera on");
    assert_eq!(said(&rt, "stage/camera/mjulio0001"), "Julio, you, camera, speaking");
    // Off needs no picker.
    press(&mut rt, "call/camera");
    assert!(!shown(&rt, "call/camera/picker"));
    assert_eq!(camera(&rt), None);
    assert!(!shown(&rt, "stage/camera/mjulio0001"));
}

#[test]
fn several_cameras_are_listed_to_choose_from() {
    let mut rt = shell(sample::show_camera_picker);
    assert!(rt.state.calls.picker == Some(Picker::Camera));
    assert_eq!(said(&rt, "call/camera/device/0"), "Built-in camera");
    press(&mut rt, "call/camera/device/1");
    assert_eq!(rt.state.av.prefs().camera.map(|c| c.id).as_deref(), Some("cam-usb"));
    assert_eq!(super::camera_device(&rt.state).as_deref(), Some("cam-usb"));
    assert!(shown(&rt, "call/camera/picker"));
}

#[test]
fn the_camera_keeps_to_the_teams_quality_limit() {
    // Under Standard, 1080p stays listed but can't be picked, and says why.
    let mut rt = in_build(Some("standard"));
    press(&mut rt, "call/camera");
    assert!(shown(&rt, "call/camera/limit"));
    press(&mut rt, "call/camera/1080p");
    press(&mut rt, "call/camera/on");
    assert_eq!(camera(&rt), Some(CameraQuality::P720));

    // With no limit, 1080p is yours to pick.
    let mut rt = in_build(None);
    press(&mut rt, "call/camera");
    assert!(!shown(&rt, "call/camera/limit"));
    press(&mut rt, "call/camera/1080p");
    press(&mut rt, "call/camera/on");
    assert_eq!(camera(&rt), Some(CameraQuality::P1080));

    // An admin lowering the limit lowers the running camera at once, and the pick comes back
    // when the limit goes up again.
    rt.update(|s, _| {
        s.calls.limit = Some("standard".into());
        limit_changed(s);
    });
    assert_eq!(camera(&rt), Some(CameraQuality::P720));
    assert_eq!(rt.state.calls.camera_quality, CameraQuality::P1080);
    rt.update(|s, _| s.calls.limit = None);
    press(&mut rt, "call/camera");
    press(&mut rt, "call/camera");
    press(&mut rt, "call/camera/on");
    assert_eq!(camera(&rt), Some(CameraQuality::P1080));
}

#[test]
fn a_screen_share_starts_from_its_picker_and_keeps_to_the_teams_quality_limit() {
    let share = |limit: Option<&str>, pick: &str| {
        let mut rt = in_build(limit);
        press(&mut rt, "call/screen");
        assert!(shown(&rt, "call/share/picker"));
        press(&mut rt, pick);
        press(&mut rt, "call/share/start");
        assert!(!shown(&rt, "call/share/picker"));
        screen(&rt).0
    };
    assert_eq!(share(Some("standard"), "call/share/balanced"), Some(Share::Sharp));
    assert_eq!(share(Some("high"), "call/share/balanced"), Some(Share::Balanced));
    assert_eq!(share(None, "call/share/sharp"), Some(Share::Sharp));
    assert_eq!(share(None, "call/share/balanced"), Some(Share::Balanced));

    // Under Standard, Balanced says why it can't be picked.
    let mut rt = in_build(Some("standard"));
    press(&mut rt, "call/screen");
    assert!(shown(&rt, "call/share/limit"));

    // A running Balanced share drops to Sharp when the limit comes down to Standard.
    let mut rt = in_build(None);
    press(&mut rt, "call/screen");
    press(&mut rt, "call/share/start");
    rt.update(|s, _| {
        s.calls.limit = Some("standard".into());
        limit_changed(s);
    });
    assert_eq!(screen(&rt).0, Some(Share::Sharp));
    // Stopping needs no picker.
    press(&mut rt, "call/screen");
    assert_eq!(screen(&rt), (None, false));
    assert!(!shown(&rt, "call/share/picker"));
}

#[test]
fn share_sound_is_picked_in_the_share_picker_where_the_computer_can_send_it() {
    let mut rt = in_build(None);
    press(&mut rt, "call/screen");
    assert_eq!(said(&rt, "call/share/sound"), "Share sound");
    press(&mut rt, "call/share/sound");
    assert_eq!(rt.state.calls.share_sound, SHARE_SOUND);
    press(&mut rt, "call/share/start");
    assert_eq!(screen(&rt), (Some(Share::Balanced), SHARE_SOUND));
    if !SHARE_SOUND {
        press(&mut rt, "call/screen");
        press(&mut rt, "call/screen");
        assert_eq!(said(&rt, "call/share/sound/detail"), NO_SHARE_SOUND);
    }
    // The pick lasts to the next share, and off again means a share without it.
    press(&mut rt, "call/screen");
    assert_eq!(screen(&rt), (None, false));
    press(&mut rt, "call/screen");
    press(&mut rt, "call/share/sound");
    press(&mut rt, "call/share/start");
    assert_eq!(screen(&rt), (Some(Share::Balanced), false));
}

/// What the running share sends: its kind and id, or none for the first screen or the one the
/// computer's own picker asks for.
fn shared(rt: &Runtime<Shell>) -> Option<(SourceKind, u64)> {
    rt.state.calls.call.as_ref().unwrap().shared.as_ref().map(|source| (source.kind, source.id))
}

/// You in Build with the share picker open, once the computer has listed `sources`.
fn share_picker_listing(sources: Sources) -> Runtime<Shell> {
    let mut rt = in_build(None);
    press(&mut rt, "call/screen");
    rt.update(|s, _| sources_listed(s, sources));
    settle(&mut rt);
    rt
}

#[test]
fn screens_are_numbered_and_windows_go_by_their_title() {
    let screens = vec![(7, String::new()), (9, " HDMI-1 ".into())];
    let windows = vec![(40, "Release notes - Editor".into()), (41, "  ".into()), (42, "Terminal".into())];
    let named = name_sources(screens, windows);
    let screen = |id, name: &str, detail: Option<&str>| Source {
        kind: SourceKind::Screen,
        id,
        name: name.into(),
        detail: detail.map(str::to_owned),
    };
    let window = |id, name: &str| Source { kind: SourceKind::Window, id, name: name.into(), detail: None };
    // A window with no title is left out: nothing would say which window it is.
    assert_eq!(
        named,
        vec![
            screen(7, "Screen 1", None),
            screen(9, "Screen 2", Some("HDMI-1")),
            window(40, "Release notes - Editor"),
            window(42, "Terminal"),
        ]
    );
}

#[test]
fn several_screens_and_windows_are_listed_in_the_share_picker_with_the_first_screen_marked() {
    let rt = share_picker_listing(sample::sources());
    assert!(shown(&rt, "call/share/picker"));
    assert_eq!(said(&rt, "call/share/screen/0"), "Screen 1, DP-1");
    assert_eq!(said(&rt, "call/share/screen/1"), "Screen 2, HDMI-1");
    assert_eq!(said(&rt, "call/share/window/0"), "Release notes - Editor");
    assert_eq!(said(&rt, "call/share/window/2"), "Terminal");
    // Screens before windows, and both before the share's quality.
    assert!(top(&rt, "call/share/screen/1") < top(&rt, "call/share/window/0"));
    assert!(top(&rt, "call/share/window/2") < top(&rt, "call/share/sharp"));
    let picked = rt.state.calls.source_to_send().map(|source| (source.kind, source.id));
    assert_eq!(picked, Some((SourceKind::Screen, 1)));
}

#[test]
fn one_screen_and_no_windows_shares_it_without_a_choice() {
    let one = Sources::Listed(name_sources(vec![(5, String::new())], Vec::new()));
    let mut rt = share_picker_listing(one);
    assert!(!shown(&rt, "call/share/screen/0"));
    assert!(shown(&rt, "call/share/sharp"));
    press(&mut rt, "call/share/start");
    assert_eq!(screen(&rt).0, Some(Share::Balanced));
    assert_eq!(shared(&rt), Some((SourceKind::Screen, 5)));
    // Nothing else to share, so nothing to change to.
    assert!(!shown(&rt, "call/share/change"));
}

#[test]
fn cancelling_the_share_picker_shares_nothing() {
    let mut rt = share_picker_listing(sample::sources());
    press(&mut rt, "call/share/window/1");
    press(&mut rt, "call/share/cancel");
    assert!(!shown(&rt, "call/share/picker"));
    assert_eq!(screen(&rt), (None, false));
    assert_eq!(shared(&rt), None);
    assert!(!shown(&rt, "call/share/what"));
}

#[test]
fn picking_a_window_shares_that_window_and_says_so() {
    let mut rt = share_picker_listing(sample::sources());
    press(&mut rt, "call/share/window/1");
    assert!(shown(&rt, "call/share/picker"));
    press(&mut rt, "call/share/start");
    assert_eq!(screen(&rt).0, Some(Share::Balanced));
    assert_eq!(shared(&rt), Some((SourceKind::Window, 102)));
    assert_eq!(said(&rt, "call/share/what"), "Sharing Build dashboard - Browser");
    // The pick is kept for the next share, while that window is still listed.
    press(&mut rt, "call/screen");
    press(&mut rt, "call/screen");
    press(&mut rt, "call/share/start");
    assert_eq!(shared(&rt), Some((SourceKind::Window, 102)));
}

#[test]
fn what_you_share_changes_while_sharing() {
    let mut rt = share_picker_listing(sample::sources());
    press(&mut rt, "call/share/start");
    assert_eq!(shared(&rt), Some((SourceKind::Screen, 1)));
    assert_eq!(said(&rt, "call/share/what"), "Sharing Screen 1");
    press(&mut rt, "call/share/change");
    assert_eq!(said(&rt, "call/share/picker"), "Change what you share");
    press(&mut rt, "call/share/screen/1");
    press(&mut rt, "call/share/start");
    assert_eq!(screen(&rt).0, Some(Share::Balanced));
    assert_eq!(shared(&rt), Some((SourceKind::Screen, 2)));
    assert_eq!(said(&rt, "call/share/what"), "Sharing Screen 2");
    // The team's limit coming down keeps what's shared.
    rt.update(|s, _| {
        s.calls.limit = Some("standard".into());
        limit_changed(s);
    });
    assert_eq!(screen(&rt).0, Some(Share::Sharp));
    assert_eq!(shared(&rt), Some((SourceKind::Screen, 2)));
    // A window that closed since is no longer listed: the next share falls back to the first screen.
    press(&mut rt, "call/screen");
    rt.update(|s, _| s.calls.source = Some((SourceKind::Window, 999)));
    press(&mut rt, "call/screen");
    press(&mut rt, "call/share/start");
    assert_eq!(shared(&rt), Some((SourceKind::Screen, 1)));
}

#[test]
fn where_the_computer_asks_which_screen_the_share_picker_says_so() {
    let mut rt = share_picker_listing(Sources::SystemPicks);
    assert!(shown(&rt, "call/share/system-picks"));
    assert!(!shown(&rt, "call/share/screen/0"));
    press(&mut rt, "call/share/start");
    assert_eq!(screen(&rt).0, Some(Share::Balanced));
    assert_eq!(shared(&rt), None);
    // Still listing: the picker says so, and Share sends the first screen as before.
    let rt = share_picker_listing(Sources::Listing);
    assert!(shown(&rt, "call/share/listing"));
}

#[test]
fn the_stage_shows_cameras_and_screens_only_while_there_are_some() {
    // Voice alone takes no tiles.
    let rt = shell(|s| {
        sample::show(s);
        crate::chat::show_sample(s, "ch-reef");
    });
    assert!(!shown(&rt, "stage"));
    let mut rt = in_build(None);
    rt.update(|s, _| {
        for p in s.calls.live.iter_mut().flat_map(|live| live.participants.iter_mut()) {
            p.camera = false;
        }
    });
    settle(&mut rt);
    assert!(!shown(&rt, "stage"));

    // Cameras side by side, the one talking marked.
    let rt = shell(sample::show_cameras);
    assert_eq!(said(&rt, "stage/camera/mmaria0001"), "Maria, camera, speaking");
    assert!(shown(&rt, "stage/camera/mmaria0001/speaking"));
    assert_eq!(said(&rt, "stage/camera/msam00001"), "Sam, camera");
    assert!(top(&rt, "stage/camera/mjulio0001") == top(&rt, "stage/camera/msam00001"));
    assert!(!shown(&rt, "stage/camera/mnote00001"));

    // A shared screen leads, with the cameras under it.
    let mut rt = shell(sample::show_screen);
    assert_eq!(said(&rt, "stage/screen/mmaria0001"), "Maria's screen");
    assert!(top(&rt, "stage/screen/mmaria0001") < top(&rt, "stage/camera/mmaria0001"));
    // The stage is only over the call's own conversation.
    rt.update(|s, _| crate::chat::show_sample(s, "ch-reef"));
    settle(&mut rt);
    assert!(!shown(&rt, "stage"));
}

/// In the call from two devices, what the other one sends shows beside what this one does: the
/// room's flags for you are for both devices together.
#[test]
fn what_you_send_from_another_device_shows_on_its_own_tile() {
    const JULIO: &str = "mjulio0001";
    let mine = |s: &mut Shell, camera: bool, screen: bool| {
        for p in s.calls.live.iter_mut().flat_map(|live| live.participants.iter_mut()) {
            p.camera = p.member_id == JULIO && camera;
            p.screen = p.member_id == JULIO && screen;
        }
    };
    // Your laptop shares its screen and camera; this device sends nothing.
    let mut rt = in_build(None);
    rt.update(|s, _| mine(s, true, true));
    settle(&mut rt);
    assert_eq!(said(&rt, "stage/screen/mjulio0001/elsewhere"), "Your screen from another device");
    assert_eq!(said(&rt, "stage/camera/mjulio0001/elsewhere"), "Julio, you, camera, from another device");
    assert!(!shown(&rt, "stage/screen/mjulio0001"));
    assert!(!shown(&rt, "stage/camera/mjulio0001"));

    // Its pictures come from LiveKit under your member, and stay apart from this device's own.
    let frame = |side: u32| rune::Pixels::from_rgba(side, side, vec![0; (side * side * 4) as usize]);
    press(&mut rt, "call/camera");
    press(&mut rt, "call/camera/on");
    rt.update(|s, _| {
        s.calls.video_arrived(None, Feed::Camera, Some(frame(2)));
        s.calls.video_arrived(Some(JULIO.into()), Feed::Camera, Some(frame(4)));
        s.calls.video_arrived(Some(JULIO.into()), Feed::Screen, Some(frame(6)));
    });
    settle(&mut rt);
    assert!(shown(&rt, "stage/camera/mjulio0001") && shown(&rt, "stage/camera/mjulio0001/elsewhere"));
    assert_eq!(rt.state.calls.video(JULIO, Feed::Camera).map(|p| p.size()), Some((2, 2)));
    assert_eq!(rt.state.calls.video("mjulio0001/elsewhere", Feed::Camera).map(|p| p.size()), Some((4, 4)));

    // The laptop stops: its tiles go with its pictures.
    rt.update(|s, _| {
        s.calls.video_arrived(Some(JULIO.into()), Feed::Camera, None);
        s.calls.video_arrived(Some(JULIO.into()), Feed::Screen, None);
        mine(s, true, false);
    });
    settle(&mut rt);
    assert!(shown(&rt, "stage/camera/mjulio0001"));
    assert!(!shown(&rt, "stage/camera/mjulio0001/elsewhere"));
    assert!(!shown(&rt, "stage/screen/mjulio0001/elsewhere"));

    // This device's camera off: until the room answers, its flag may still be this camera's.
    press(&mut rt, "call/camera");
    assert!(!shown(&rt, "stage"));
}

#[test]
fn pictures_come_and_go_with_their_tracks() {
    let mut rt = shell(sample::show_cameras);
    assert!(rt.state.calls.video("msam00001", Feed::Camera).is_some());
    rt.update(|s, _| s.calls.set_video("msam00001", Feed::Camera, None));
    assert!(rt.state.calls.video("msam00001", Feed::Camera).is_none());
    // A new track replaces the old picture rather than adding a second.
    rt.update(|s, _| {
        s.calls.set_video("mmaria0001", Feed::Camera, Some(sample::camera_frame(0, 0)));
        s.calls.set_video("mmaria0001", Feed::Camera, Some(sample::camera_frame(0, 0)));
    });
    assert_eq!(rt.state.calls.videos.iter().filter(|v| v.member == "mmaria0001").count(), 1);
    // Leaving the call clears them all.
    press(&mut rt, "call/disconnect");
    assert!(rt.state.calls.videos.is_empty());
}

/// A member on two devices may send their camera from both: when one track ends, the stage shows
/// the other's picture rather than none.
#[test]
fn a_picture_sent_from_another_device_stays_when_one_track_ends() {
    use super::tracks::Supplies;
    let picture = |side: u32| rune::Pixels::from_rgba(side, side, vec![0; (side * side * 4) as usize]);
    let size = |shown: Option<(String, Feed, Option<rune::Pixels>)>| {
        shown.map(|(member, feed, pixels)| (member, feed, pixels.map(|p| p.size())))
    };
    let mut rt = shell(sample::show_cameras);
    let mut supplies = Supplies::default();
    let started = |rt: &mut Runtime<Shell>, supplies: &mut Supplies<&str>, track, side| {
        let pixels = picture(side);
        supplies.started(track, "msam00001", Feed::Camera, pixels.clone());
        rt.update(|s, _| s.calls.set_video("msam00001", Feed::Camera, Some(pixels)));
    };
    started(&mut rt, &mut supplies, "phone", 2);
    started(&mut rt, &mut supplies, "laptop", 4);
    supplies.started("maria", "mmaria0001", Feed::Camera, picture(6));
    supplies.started("sam-screen", "msam00001", Feed::Screen, picture(8));

    // The laptop's camera ends: the phone's picture shows again.
    let shown = supplies.ended(&"laptop");
    assert_eq!(size(shown.clone()), Some(("msam00001".into(), Feed::Camera, Some((2, 2)))));
    let (member, feed, pixels) = shown.unwrap();
    rt.update(|s, _| s.calls.set_video(&member, feed, pixels));
    assert_eq!(rt.state.calls.video("msam00001", Feed::Camera).map(|p| p.size()), Some((2, 2)));

    // An older track ending while a newer one shows changes nothing, and neither does a track
    // that never sent a picture.
    started(&mut rt, &mut supplies, "laptop", 4);
    assert!(supplies.ended(&"phone").is_none());
    assert!(supplies.ended(&"tablet").is_none());

    // The last one ending clears the picture, and only that member's camera.
    assert_eq!(size(supplies.ended(&"laptop")), Some(("msam00001".into(), Feed::Camera, None)));
    assert_eq!(size(supplies.ended(&"maria")), Some(("mmaria0001".into(), Feed::Camera, None)));
    assert_eq!(size(supplies.ended(&"sam-screen")), Some(("msam00001".into(), Feed::Screen, None)));
}

/// Some cameras give themselves to one capture at a time, and a capture lets go of its camera a
/// little after it's told to stop: the next capture opens only once it has.
#[test]
fn a_new_camera_capture_opens_once_the_one_before_lets_go() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::channel;
    use std::time::Duration;

    use super::tracks::InTurn;

    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_time().build().unwrap();
    let in_use = Arc::new(AtomicBool::new(false));
    let mut cameras = InTurn::default();

    // The first capture holds the camera until a while after it's stopped.
    let stop = Arc::new(AtomicBool::new(false));
    let (opened, is_open) = channel();
    let (first_use, first_stop) = (in_use.clone(), stop.clone());
    cameras.spawn(runtime.handle(), async move {
        first_use.store(true, Ordering::SeqCst);
        let _ = opened.send(());
        while !first_stop.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        first_use.store(false, Ordering::SeqCst);
    });
    is_open.recv_timeout(Duration::from_secs(5)).unwrap();

    // Stopped, and the next one asked for at once (a lower quality, say).
    stop.store(true, Ordering::SeqCst);
    let second_use = in_use.clone();
    let (got, result) = channel();
    cameras.spawn(runtime.handle(), async move {
        let _ = got.send(!second_use.swap(true, Ordering::SeqCst));
    });
    assert_eq!(result.recv_timeout(Duration::from_secs(5)), Ok(true), "the camera was still in use");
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

/// A camera opens smooth first, then at the smallest size that fills the quality, then in the
/// format that's least work.
#[cfg(feature = "livekit")]
#[test]
fn a_camera_opens_in_the_mode_that_fits_its_quality_best() {
    use super::media::camera::{Mode, Pixel, choose};
    let mode = |width, height, fps, pixel| Mode { width, height, fps, pixel };
    let modes = [
        mode(640, 480, 30, Pixel::Yuyv),
        mode(1280, 720, 10, Pixel::Yuyv),
        mode(1280, 720, 30, Pixel::Mjpeg),
        mode(1920, 1080, 5, Pixel::Yuyv),
        mode(1920, 1080, 30, Pixel::Mjpeg),
        mode(1920, 1080, 60, Pixel::Mjpeg),
        mode(3840, 2160, 30, Pixel::Mjpeg),
    ];
    // 720p: the 30 fps MJPEG at that size, not the choppy YUYV nor anything bigger.
    assert_eq!(choose(&modes, (1280, 720)), Some(mode(1280, 720, 30, Pixel::Mjpeg)));
    // 1080p: 30 fps rather than 60, and not 4K.
    assert_eq!(choose(&modes, (1920, 1080)), Some(mode(1920, 1080, 30, Pixel::Mjpeg)));
    // A camera too small for the quality sends its biggest smooth picture.
    let small = [mode(320, 240, 30, Pixel::Yuyv), mode(640, 480, 30, Pixel::Mjpeg), mode(640, 480, 30, Pixel::Nv12)];
    assert_eq!(choose(&small, (1280, 720)), Some(mode(640, 480, 30, Pixel::Nv12)));
    // A camera with only choppy modes still opens.
    let choppy = [mode(1280, 720, 15, Pixel::Yuyv)];
    assert_eq!(choose(&choppy, (1280, 720)), Some(mode(1280, 720, 15, Pixel::Yuyv)));
    assert_eq!(choose(&[], (1280, 720)), None);
}

/// Speech that stops for a breath keeps its ring; it lets go only once the quiet lasts.
#[test]
fn someone_who_pauses_keeps_their_ring_until_the_quiet_lasts() {
    use std::time::{Duration, Instant};
    let mut calls = super::Calls::default();
    let start = Instant::now();
    let at = |ms: u64| start + Duration::from_millis(ms);
    let maria = || vec!["mmaria0001".to_owned()];
    assert!(!calls.hear_speaking(maria(), at(0)));
    assert_eq!(calls.speaking, maria());
    // LiveKit hears her stop: she still shows speaking, and the caller is told to check back.
    assert!(calls.hear_speaking(vec![], at(100)));
    assert_eq!(calls.speaking, maria());
    // She goes on before the hold is up: nothing to let go.
    assert!(!calls.hear_speaking(maria(), at(250)));
    calls.settle_speaking(at(100) + SPEAKING_HOLD);
    assert_eq!(calls.speaking, maria());
    // She stops for good: once the hold is up, the ring goes.
    assert!(calls.hear_speaking(vec![], at(400)));
    calls.settle_speaking(at(400) + SPEAKING_HOLD / 2);
    assert_eq!(calls.speaking, maria());
    calls.settle_speaking(at(400) + SPEAKING_HOLD);
    assert!(calls.speaking.is_empty());
}

#[test]
fn motion_gate() {
    use std::time::{Duration, Instant};

    use rune::motion_gate::{self, AllowRow, Job, Recording, Run};

    const ALLOW: &[AllowRow] = &[
        // Joining opens the room's conversation, and going somewhere is a cut (R12): the header
        // and the body change at once, and the sidebar's list gives the rising panel its room.
        AllowRow::new("jump", "main%2Fhead", "call/join", "opening the call's conversation is navigation, a cut").max(12),
        // Its header's notification level (notify::level) comes in with it.
        AllowRow::new("pop-in", "main%2F", "call/join", "opening the call's conversation is navigation, a cut").max(5),
        AllowRow::new("pop-out", "main%2Fbody", "call/join", "opening the call's conversation is navigation, a cut").max(1),
        AllowRow::new("text-swap", "main%2Ftitle", "call/join", "opening the call's conversation is navigation, a cut").max(1),
        AllowRow::new("jump", "sidebar%2Fscroller", "call/join", "the list above the panel shortens at once; the panel itself rises").max(3),
        // Joining crosses over to Voice connected in place: both words show for a moment.
        AllowRow::new("ink-overlap", "call%2Fstatus", "call/join", "the status words cross over in place for 120 ms").max(1),
    ];

    fn app(scene: fn(&mut Shell)) -> Run<Shell> {
        let mut state = Shell::default();
        state.teams = crate::sample::teams(&["Nuko Nova"]);
        scene(&mut state);
        let mut r = Run::new(Runtime::new(state, view, (1320.0, 840.0), Env::new(true, 1.0)), 120.0);
        r.idle(1.0);
        r.step();
        r
    }

    /// Maria talks, pauses, talks: three times within a second, as LiveKit reports it. Her ring
    /// must not blink, and goes softly once she stops for good.
    fn speaking() -> Recording {
        let mut r = app(|s| {
            sample::show(s);
            s.calls.speaking.clear();
            crate::chat::open(s, "ch-build");
        });
        let start = Instant::now();
        let at = move |secs: f64| start + Duration::from_secs_f64(secs);
        for i in 0..3 {
            let t = i as f64 * 0.3;
            r.rt.update(move |s, _| {
                s.calls.hear_speaking(vec!["mmaria0001".into()], at(t));
            });
            r.play(0.15);
            r.rt.update(move |s, _| {
                s.calls.hear_speaking(Vec::new(), at(t + 0.15));
            });
            r.play(0.15);
        }
        r.play(0.2);
        r.rt.update(move |s, _| s.calls.settle_speaking(at(0.75) + SPEAKING_HOLD));
        r.play(0.8);
        r.rec
    }

    /// Pressing a voice room: its conversation opens at once and the Voice connected panel rises
    /// with Joining, then the room's answer turns it to Voice connected.
    fn join() -> Recording {
        let mut r = app(sample::show_team);
        r.act("tap Build", |rt| Run::tap(rt, "voice/ch-build"));
        r.play(0.4);
        r.rt.update(|s, tx| {
            tx.animated();
            joined(s, s.calls.generation, Ok(sample::join_answer()));
        });
        r.play(0.6);
        r.act("leave", |rt| Run::tap(rt, "call/disconnect"));
        r.play(0.6);
        r.rec
    }

    /// Maria asks you to join: her ask slides in, then you decline and it fades.
    fn ring() -> Recording {
        let mut r = app(sample::show_team);
        r.rt.update(|s, tx| {
            tx.animated();
            sample::show_ring(s);
        });
        r.play(0.6);
        r.act("decline", |rt| Run::tap(rt, "ring/decline"));
        r.play(0.5);
        r.rec
    }

    motion_gate::gate_rows(
        vec![
            ("call/speaking".into(), Box::new(speaking) as Job),
            ("call/join".into(), Box::new(join) as Job),
            ("call/ring".into(), Box::new(ring) as Job),
        ],
        ALLOW,
    );
}

#[test]
fn a_camera_settings_listed_since_the_picker_is_the_one_that_opens() {
    let mut s = Shell::default();
    sample::show_camera_picker(&mut s);
    s.calls.cameras.truncate(1);
    // Settings lists the cameras again after a USB one is plugged in, and it's picked there.
    let device = |id: &str, name: &str| crate::av::Device { id: id.into(), name: name.into() };
    crate::av::listed(&mut s, Vec::new(), Vec::new(), vec![device("cam-built-in", "Built-in camera"), device("cam-usb", "USB camera")]);
    crate::av::pick_camera(&mut s, Some(crate::av::Choice { id: "cam-usb".into(), name: "USB camera".into() }));
    assert_eq!(super::camera_device(&s).as_deref(), Some("cam-usb"));
    assert_eq!(super::camera_missing(&s), None);
}

#[test]
fn noise_suppression_turns_on_in_a_music_call_that_started_without_it() {
    let mut s = Shell::default();
    sample::show_team(&mut s);
    super::start(&mut s, "ch-build", None, Status::Joining, true);
    let answer = json!({ "callId": "call-build", "participationId": "p-julio", "callQuality": "music", "url": "", "token": "" });
    let generation = s.calls.generation;
    joined(&mut s, generation, Ok(answer));
    assert!(crate::av::prefs(&mut s).noise_suppression, "Settings keeps it on");
    assert_eq!(super::noise_now(&s), Some(false), "music starts without it");
    super::toggle_noise(&mut s);
    assert_eq!(super::noise_now(&s), Some(true), "the call's button turns it on");
    super::toggle_noise(&mut s);
    assert_eq!(super::noise_now(&s), Some(false));
    assert!(!crate::av::prefs(&mut s).noise_suppression);
    // And from Settings, which shows the call's.
    super::set_noise(&mut s, true);
    assert_eq!(super::noise_now(&s), Some(true));
}
