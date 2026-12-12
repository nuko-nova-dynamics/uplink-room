use super::{Choice, Device, MUTE_KEYS, Pick, Prefs, TALK_KEYS, default_index, keys_said, named, resolve};
use crate::shell::Shell;

fn device(id: &str, name: &str) -> Device {
    Device { id: id.into(), name: name.into() }
}

fn choice(id: &str, name: &str) -> Choice {
    Choice { id: id.into(), name: name.into() }
}

#[test]
fn the_defaults_clean_up_your_voice_and_leave_push_to_talk_off() {
    let prefs = Prefs::default();
    assert!(prefs.echo_cancellation && prefs.noise_suppression && prefs.auto_gain);
    assert!(!prefs.push_to_talk);
    assert_eq!(prefs.talk_key, TALK_KEYS[0]);
    assert!(!prefs.mute_shortcut, "the mute shortcut is off until picked");
    assert_eq!(prefs.mute_key, MUTE_KEYS[0]);
    assert_eq!((prefs.mic, prefs.speaker, prefs.camera), (None, None, None));
}

#[test]
fn the_settings_read_back_as_kept_and_fill_in_what_is_missing() {
    let mut prefs = Prefs { push_to_talk: true, noise_suppression: false, ..Prefs::default() };
    prefs.mic = Some(choice("mic-usb", "USB microphone"));
    let kept = serde_json::to_value(&prefs).unwrap();
    assert_eq!(kept["pushToTalk"], true);
    assert_eq!(kept["mic"]["name"], "USB microphone");
    assert_eq!(serde_json::from_value::<Prefs>(kept).unwrap(), prefs);
    // Settings kept by an older build, with fewer fields, take the defaults for the rest.
    let older: Prefs = serde_json::from_value(serde_json::json!({ "echoCancellation": false })).unwrap();
    assert_eq!(older, Prefs { echo_cancellation: false, ..Prefs::default() });
}

#[test]
fn a_device_is_found_by_id_and_name_then_by_name_alone() {
    let devices = [device("0", "Built-in camera"), device("1", "USB camera")];
    assert_eq!(resolve(None, &devices), Pick::Default);
    // The same id and name.
    assert_eq!(resolve(Some(&choice("1", "USB camera")), &devices), Pick::Device(&devices[1]));
    // Numbers move as devices come and go: the name wins over an id that now means another.
    assert_eq!(resolve(Some(&choice("0", "USB camera")), &devices), Pick::Device(&devices[1]));
    // Gone: named, so the page can say which.
    assert_eq!(resolve(Some(&choice("2", "Desk camera")), &devices), Pick::Missing("Desk camera"));
}

#[test]
fn a_microphone_is_matched_across_lists_by_its_name() {
    let names = ["Default", "Built-in Microphone", "Default - Yeti Stereo Microphone", "Yeti Stereo Microphone"];
    assert_eq!(named("Built-in microphone", &names), Some(1));
    assert_eq!(named("Yeti Stereo Microphone", &names), Some(3), "the exact name before one that holds it");
    assert_eq!(named("yeti stereo", &names), Some(2));
    assert_eq!(named("Desk microphone", &names), None);
    assert_eq!(named("  ", &names), None);
}

#[test]
fn the_default_device_is_the_one_called_default_else_the_first() {
    assert_eq!(default_index(&["Speakers", "default (Headphones)", "Headphones"]), 1);
    assert_eq!(default_index(&["Speakers", "Headphones"]), 0);
    assert_eq!(default_index(&[]), 0);
}

#[test]
fn every_push_to_talk_shortcut_is_one_rune_can_register() {
    for key in TALK_KEYS {
        let shortcut: rune::Shortcut = key.parse().unwrap_or_else(|_| panic!("{key} parses"));
        assert!(shortcut.keycaps().len() >= 2, "{key} has a modifier");
        assert_ne!(keys_said(key), key, "{key} reads as its keys");
    }
}

#[test]
fn every_mute_shortcut_registers_and_none_is_a_push_to_talk_one() {
    for key in MUTE_KEYS {
        let shortcut: rune::Shortcut = key.parse().unwrap_or_else(|_| panic!("{key} parses"));
        assert!(shortcut.keycaps().len() >= 2, "{key} has a modifier");
        for talk in TALK_KEYS {
            assert_ne!(shortcut, talk.parse::<rune::Shortcut>().unwrap(), "{key} isn't push to talk's {talk}");
        }
    }
}

#[test]
fn the_mute_shortcut_is_taken_only_during_a_call_and_toggles_mute() {
    let mut s = Shell::default();
    super::change(&mut s, |p| p.mute_shortcut = true);
    assert_eq!(super::mute_wanted(&s), None, "no call, no shortcut");
    // Pressed outside a call, it does nothing.
    crate::calls::mute_shortcut(&mut s);
    assert!(!crate::calls::silent(&s));
    crate::calls::sample::show(&mut s);
    super::sync_mute(&mut s);
    assert_eq!(super::mute_wanted(&s), Some(MUTE_KEYS[0]));
    let before = crate::calls::silent(&s);
    crate::calls::mute_shortcut(&mut s);
    assert_eq!(crate::calls::silent(&s), !before, "a press mutes or unmutes");
    crate::calls::mute_shortcut(&mut s);
    assert_eq!(crate::calls::silent(&s), before, "and the next press puts it back");
    super::change(&mut s, |p| p.mute_key = MUTE_KEYS[2].to_owned());
    assert_eq!(super::mute_wanted(&s), Some(MUTE_KEYS[2]));
    // Push to talk alongside it takes its own shortcut.
    super::change(&mut s, |p| p.push_to_talk = true);
    assert_eq!(super::talk_wanted(&s), Some(TALK_KEYS[0]));
    assert_eq!(super::mute_wanted(&s), Some(MUTE_KEYS[2]));
    super::change(&mut s, |p| p.mute_shortcut = false);
    assert_eq!(super::mute_wanted(&s), None);
}

#[test]
fn changes_are_kept_on_this_computer() {
    let mut s = Shell::default();
    super::change(&mut s, |p| p.echo_cancellation = false);
    super::pick_mic(&mut s, Some(choice("mic-usb", "USB microphone")));
    let prefs = super::prefs(&mut s);
    assert!(!prefs.echo_cancellation);
    assert_eq!(prefs.mic, Some(choice("mic-usb", "USB microphone")));
    // Read again from the preferences, as at the next start.
    super::load(&mut s);
    assert_eq!(s.av.prefs(), prefs);
}

#[test]
fn the_mic_test_opens_the_microphone_picked_and_a_new_pick_reopens_it() {
    let mut s = Shell::default();
    super::show_sample(&mut s);
    assert_eq!(super::mic_id(&s).as_deref(), Some("mic-usb"));
    super::toggle_test(&mut s);
    assert!(s.av.testing && super::test_open(&s));
    super::pick_mic(&mut s, None);
    assert!(s.av.testing && super::test_open(&s), "the test goes on with the default");
    assert_eq!(super::mic_id(&s), None);
    super::toggle_test(&mut s);
    assert!(!s.av.testing && !super::test_open(&s));
    // A pick that's unplugged opens the default.
    super::pick_mic(&mut s, Some(choice("mic-gone", "Desk microphone")));
    assert_eq!(super::mic_id(&s), None);
}

#[test]
fn push_to_talk_holds_the_microphone_only_during_a_call() {
    let mut s = Shell::default();
    super::change(&mut s, |p| p.push_to_talk = true);
    assert_eq!(super::talk_wanted(&s), None, "no call, no shortcut");
    crate::calls::sample::show(&mut s);
    super::sync_talk(&mut s);
    assert_eq!(super::talk_wanted(&s), Some(TALK_KEYS[0]));
    assert_eq!(crate::calls::talking(&s), Some(false), "quiet until the shortcut is held");
    super::change(&mut s, |p| p.talk_key = TALK_KEYS[3].to_owned());
    assert_eq!(super::talk_wanted(&s), Some(TALK_KEYS[3]));
    super::change(&mut s, |p| p.push_to_talk = false);
    assert_eq!(super::talk_wanted(&s), None);
    assert_eq!(crate::calls::talking(&s), None, "the microphone works as before");
}

#[test]
fn noise_suppression_in_settings_and_on_the_calls_button_are_one() {
    let mut s = Shell::default();
    super::change(&mut s, |p| p.noise_suppression = false);
    crate::calls::sample::show(&mut s);
    assert_eq!(crate::calls::noise_now(&s), Some(false), "a call starts as Settings says");
    super::change(&mut s, |p| p.noise_suppression = true);
    assert_eq!(crate::calls::noise_now(&s), Some(true), "the call follows at once");
}
