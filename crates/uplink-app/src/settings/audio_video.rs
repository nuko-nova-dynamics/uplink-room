//! Settings, Audio & video: the microphone, speaker and camera calls use, a level meter to test
//! the microphone, a test sound, a look at the camera, how the call cleans up your voice, and push
//! to talk (docs/audio-video.md). Kept on this computer; a call you're in follows at once.

use rune::{El, SurfaceFit, col, el, icon, row, text};

use super::{block, hint, label, on_off, page, panel, steady_button, warn};
use crate::av::{self, CALL_MEDIA, Choice, Device, MUTE_KEYS, Pick, TALK_KEYS};
use crate::icons;
use crate::look::{BODY, FAINT, GROUND, HOVER, LINE, MUTED, PRIMARY, RAISED, SMALL, SPEAK, TEXT, color};
use crate::people::button;
use crate::shell::Shell;

/// The level meter's width, and the camera's look.
const METER_WIDTH: f32 = 240.0;
const PREVIEW: (f32, f32) = (320.0, 180.0);

pub(super) fn view(s: &Shell) -> El {
    let prefs = s.av.prefs();
    let mut panels = Vec::new();
    if let Some(problem) = &s.av.problem {
        panels.push(warn("settings/av/problem", problem));
    }
    panels.push(mic_panel(s, &prefs));
    panels.push(speaker_panel(s, &prefs));
    panels.push(camera_panel(s, &prefs));
    panels.push(talk_panel(&prefs));
    panels.push(mute_panel(&prefs));
    page("Audio & video", None, panels)
}

fn mic_panel(s: &Shell, prefs: &av::Prefs) -> El {
    let av = &s.av;
    let mut pick = block()
        .child(label("Microphone"))
        .child(devices("settings/av/mic", "Microphone", &av.mics, prefs.mic.as_ref(), "System default", av::pick_mic));
    pick = pick.child(hint(&missing_or(&av.mics, prefs.mic.as_ref(), av.listed, "microphones", "Calls use the microphone picked here.")));
    let testing = av.testing;
    let level = (av.level * 100.0).round();
    let meter = el()
        .key("settings/av/mic/level")
        .role("progressbar")
        .label(if testing { format!("Microphone level, {level:.0}%") } else { "Microphone level, not testing".to_owned() })
        .w(METER_WIDTH)
        .h(8.0)
        .radius(4.0)
        .fill(color(GROUND))
        .border(1.0, color(LINE))
        .child(el().w(METER_WIDTH * av.level.clamp(0.0, 1.0)).h(8.0).radius(4.0).fill(color(SPEAK)));
    let shown = if testing { "Stop test" } else { "Test mic" };
    let test = block()
        .child(label("Test your microphone"))
        .child(
            row()
                .key("settings/av/mic/test/row")
                .w_full()
                .gap(12.0)
                .center_y()
                .flex_wrap()
                .child(meter)
                .child(steady_button("settings/av/mic/test", &["Test mic", "Stop test"], shown, false).checked(testing).on_press(av::toggle_test)),
        )
        .child(hint("Speak and watch the bar move. Nothing is recorded or sent."));
    let gain = block()
        .child(label("Automatic input level"))
        .child(on_off("settings/av/gain", "Automatic input level", prefs.auto_gain, Some(|s: &mut Shell, on: bool| av::change(s, |p| p.auto_gain = on))))
        .child(hint("Evens out how loud you sound. To set the level yourself, turn this off and use your system's sound settings."));
    // In a call, the call's own state, which its button changes too.
    let noise_on = crate::calls::noise_now(s).unwrap_or(prefs.noise_suppression);
    let noise = block()
        .child(label("Noise suppression"))
        .child(on_off("settings/av/noise", "Noise suppression", noise_on, Some(|s: &mut Shell, on: bool| av::change(s, |p| p.noise_suppression = on))))
        .child(hint("Cuts steady background noise such as fans and typing. Calls at Music quality start without it."));
    let echo = block()
        .child(label("Echo cancellation"))
        .child(on_off("settings/av/echo", "Echo cancellation", prefs.echo_cancellation, Some(|s: &mut Shell, on: bool| av::change(s, |p| p.echo_cancellation = on))))
        .child(hint("Keeps others from hearing themselves through your speakers. Turn it off only with headphones."));
    panel("settings/av/mic", vec![pick, test, gain, noise, echo])
}

fn speaker_panel(s: &Shell, prefs: &av::Prefs) -> El {
    let av = &s.av;
    let mut pick = block().child(label("Speaker"));
    if CALL_MEDIA {
        pick = pick
            .child(devices("settings/av/speaker", "Speaker", &av.speakers, prefs.speaker.as_ref(), "System default", av::pick_speaker))
            .child(hint(&missing_or(&av.speakers, prefs.speaker.as_ref(), av.listed, "speakers", "Calls play through the speaker picked here.")));
    } else {
        pick = pick.child(hint("This build has no call sound, so there's no speaker to pick.").key("settings/av/speaker/none"));
    }
    pick = pick.child(hint("To change how loud calls are, use your system's volume."));
    let said = if CALL_MEDIA {
        "Plays through your system's default output at the Sounds volume, which may not be the speaker picked above."
    } else {
        "Plays through your system's default output at the Sounds volume."
    };
    let test = block()
        .child(label("Test sound"))
        .child(row().child(
            button("settings/av/speaker/test", "Play test sound", false).on_press(|s: &mut Shell| crate::sounds::preview(s, crate::sounds::Sound::Joined)),
        ))
        .child(hint(said));
    panel("settings/av/speaker", vec![pick, test])
}

fn camera_panel(s: &Shell, prefs: &av::Prefs) -> El {
    let av = &s.av;
    let mut pick = block().child(label("Camera"));
    if !CALL_MEDIA {
        pick = pick.child(hint("This build has no call video, so there's no camera to pick.").key("settings/av/camera/none"));
        return panel("settings/av/camera", vec![pick]);
    }
    pick = pick
        .child(devices("settings/av/camera", "Camera", &av.cameras, prefs.camera.as_ref(), "First camera", av::pick_camera))
        .child(hint(&missing_or(&av.cameras, prefs.camera.as_ref(), av.listed, "cameras", "Calls use the camera picked here.")));
    // In a call with your camera on, the call's own picture: a camera may take one capture at a time.
    let call_camera = crate::calls::camera_on(s);
    let picture = if call_camera { crate::calls::own_camera(s) } else { av.preview.clone() };
    let mut look = el().key("settings/av/camera/preview").role("img").label("Your camera").size(PREVIEW.0, PREVIEW.1).radius(10.0).fill(color(RAISED));
    look = match picture {
        Some(pixels) => look.pixels_fit(&pixels, SurfaceFit::Fill),
        None => {
            let said = if av.previewing || call_camera { "Opening your camera" } else { "Preview is off" };
            look.center().child(
                col()
                    .gap(6.0)
                    .center()
                    .child(icon(&icons::VIDEO_OFF, 22.0).color(color(FAINT)))
                    .child(text(said).font(SMALL).color(color(MUTED)).a11y_hidden()),
            )
        }
    };
    let mut preview = block().child(label("Preview")).child(look);
    if call_camera {
        preview = preview.child(hint("Your camera is on in the call: this is what it sends."));
    } else {
        let shown = if av.previewing { "Stop preview" } else { "Preview" };
        preview = preview
            .child(row().child(steady_button("settings/av/camera/look", &["Preview", "Stop preview"], shown, false).checked(av.previewing).on_press(av::toggle_preview)))
            .child(hint("Only you see the preview. It stops when you leave this page."));
    }
    panel("settings/av/camera", vec![pick, preview])
}

fn talk_panel(prefs: &av::Prefs) -> El {
    let mut blocks = vec![
        block()
            .child(label("Push to talk"))
            .child(on_off("settings/av/talk", "Push to talk", prefs.push_to_talk, Some(|s: &mut Shell, on: bool| av::change(s, |p| p.push_to_talk = on))))
            .child(hint("In calls, your microphone stays off until you hold the shortcut, whichever app is in front.")),
    ];
    if prefs.push_to_talk {
        let keys: Vec<El> = TALK_KEYS
            .iter()
            .map(|&key| {
                let on = prefs.talk_key == key;
                let said = av::keys_said(key);
                button(&format!("settings/av/talk/key/{key}"), &said, on).role("radio").checked(on).on_press(move |s: &mut Shell| {
                    av::change(s, |p| p.talk_key = key.to_owned());
                })
            })
            .collect();
        blocks.push(
            block()
                .child(label("Shortcut"))
                .child(row().key("settings/av/talk/keys").role("radiogroup").label("Shortcut").w_full().gap(8.0).flex_wrap().children(keys))
                .child(hint("Taken from other apps only while you're in a call.")),
        );
    }
    panel("settings/av/talk", blocks)
}

fn mute_panel(prefs: &av::Prefs) -> El {
    let mut blocks = vec![
        block()
            .child(label("Mute shortcut"))
            .child(on_off("settings/av/mute", "Mute shortcut", prefs.mute_shortcut, Some(|s: &mut Shell, on: bool| av::change(s, |p| p.mute_shortcut = on))))
            .child(hint("In calls, the shortcut mutes or unmutes you, whichever app is in front.")),
    ];
    if prefs.mute_shortcut {
        let keys: Vec<El> = MUTE_KEYS
            .iter()
            .map(|&key| {
                let on = prefs.mute_key == key;
                let said = av::keys_said(key);
                button(&format!("settings/av/mute/key/{key}"), &said, on).role("radio").checked(on).on_press(move |s: &mut Shell| {
                    av::change(s, |p| p.mute_key = key.to_owned());
                })
            })
            .collect();
        blocks.push(
            block()
                .child(label("Shortcut"))
                .child(row().key("settings/av/mute/keys").role("radiogroup").label("Mute shortcut").w_full().gap(8.0).flex_wrap().children(keys))
                .child(hint("Taken from other apps only while you're in a call. None of these is a push to talk shortcut, so both can be on.")),
        );
    }
    panel("settings/av/mute-shortcut", blocks)
}

/// What to say under a device list: that the device picked isn't plugged in, that none are, or
/// `otherwise`.
fn missing_or(devices: &[Device], chosen: Option<&Choice>, listed: bool, kind: &str, otherwise: &str) -> String {
    match av::resolve(chosen, devices) {
        Pick::Missing(name) if listed => format!("{name} isn't connected. The system default stands in until it's back."),
        _ if listed && devices.is_empty() => format!("No {kind} found on this computer."),
        _ => otherwise.to_owned(),
    }
}

/// The devices to pick from, the system's default first, as one choice each. A device picked
/// that isn't plugged in stays listed, marked, so it can be seen and changed.
fn devices(key: &str, said: &str, devices: &[Device], chosen: Option<&Choice>, default: &str, pick: fn(&mut Shell, Option<Choice>)) -> El {
    let picked = av::resolve(chosen, devices);
    let mut list = col().key(format!("{key}/devices")).role("radiogroup").label(said).w_full().gap(2.0);
    list = list.child(option(&format!("{key}/default"), default, None, picked == Pick::Default).on_press(move |s: &mut Shell| pick(s, None)));
    for (i, device) in devices.iter().enumerate() {
        let on = picked == Pick::Device(device);
        let choice = device.choice();
        list = list.child(option(&format!("{key}/device/{i}"), &device.name, None, on).on_press(move |s: &mut Shell| pick(s, Some(choice.clone()))));
    }
    if let Pick::Missing(name) = picked {
        list = list.child(option(&format!("{key}/missing"), name, Some("Not connected"), true));
    }
    list
}

/// One choice in a list: a round mark and its name, as a device or the team's call quality limit.
pub(super) fn option(key: &str, said: &str, detail: Option<&str>, picked: bool) -> El {
    let mut mark = el().size(16.0, 16.0).center().radius(8.0).border(1.5, color(if picked { PRIMARY } else { FAINT }));
    if picked {
        mark = mark.child(el().size(8.0, 8.0).radius(4.0).fill(color(PRIMARY)));
    }
    let mut words = row().grow(1.0).min_w(0.0).gap(8.0).center_y().child(text(said).font(BODY).color(color(TEXT)).truncate().min_w(0.0).a11y_hidden());
    if let Some(detail) = detail {
        words = words.child(text(detail).font(SMALL).color(color(MUTED)).a11y_hidden());
    }
    let label = detail.map_or_else(|| said.to_owned(), |detail| format!("{said}, {detail}"));
    row()
        .key(key.to_owned())
        .role("radio")
        .label(label)
        .checked(picked)
        .focusable(true)
        .w_full()
        .min_h(32.0)
        .px(8.0)
        .gap(10.0)
        .center_y()
        .radius(8.0)
        .hover_fill(color(HOVER))
        .child(mark)
        .child(words)
}

#[cfg(test)]
mod tests {
    use super::super::Section;
    use super::super::tests::{app, settle, shown_text};

    #[test]
    fn the_page_lists_the_devices_with_the_microphone_picked() {
        let rt = app(Section::AudioVideo);
        assert_eq!(shown_text(&rt, "settings/title"), "Audio & video");
        assert!(rt.presented("settings/nav/audio-video").is_some());
        for key in ["settings/av/mic", "settings/av/speaker", "settings/av/camera", "settings/av/talk", "settings/av/mic/level", "settings/av/mic/test"] {
            assert!(rt.presented(key).is_some(), "{key} shows");
        }
        assert_eq!(shown_text(&rt, "settings/av/mic/device/1"), "USB microphone");
        assert_eq!(crate::av::mic_id(&rt.state).as_deref(), Some("mic-usb"));
        if crate::av::CALL_MEDIA {
            assert!(rt.presented("settings/av/speaker/device/1").is_some());
            assert!(rt.presented("settings/av/camera/preview").is_some());
        } else {
            assert!(rt.presented("settings/av/speaker/none").is_some());
            assert!(rt.presented("settings/av/camera/none").is_some());
        }
    }

    #[test]
    fn picking_a_microphone_keeps_it_and_the_default_unpicks_it() {
        let mut rt = app(Section::AudioVideo);
        rt.click("settings/av/mic/device/0");
        settle(&mut rt);
        assert_eq!(rt.state.av.prefs().mic.map(|m| m.name).as_deref(), Some("Built-in microphone"));
        rt.click("settings/av/mic/default");
        settle(&mut rt);
        assert_eq!(rt.state.av.prefs().mic, None);
    }

    #[test]
    fn a_microphone_unplugged_stays_listed_and_says_so() {
        let mut rt = app(Section::AudioVideo);
        rt.update(|s, _| {
            let mics = vec![crate::av::Device { id: "mic-built-in".into(), name: "Built-in microphone".into() }];
            crate::av::listed(s, mics, Vec::new(), Vec::new());
        });
        settle(&mut rt);
        assert_eq!(shown_text(&rt, "settings/av/mic/missing"), "USB microphone, Not connected");
    }

    #[test]
    fn the_mic_test_opens_the_microphone_and_stops() {
        let mut rt = app(Section::AudioVideo);
        rt.click("settings/av/mic/test");
        settle(&mut rt);
        assert!(rt.state.av.testing);
        assert!(crate::av::test_open(&rt.state));
        assert_eq!(shown_text(&rt, "settings/av/mic/test"), "Stop test");
        rt.click("settings/av/mic/test");
        settle(&mut rt);
        assert!(!rt.state.av.testing);
        assert!(!crate::av::test_open(&rt.state));
    }

    #[test]
    fn the_switches_are_kept() {
        let mut rt = app(Section::AudioVideo);
        rt.click("settings/av/echo/off");
        rt.click("settings/av/noise/off");
        rt.click("settings/av/gain/off");
        settle(&mut rt);
        let prefs = rt.state.av.prefs();
        assert!(!prefs.echo_cancellation && !prefs.noise_suppression && !prefs.auto_gain);
    }

    #[test]
    fn push_to_talk_offers_its_shortcuts_once_on() {
        let mut rt = app(Section::AudioVideo);
        assert!(rt.presented("settings/av/talk/keys").is_none());
        rt.click("settings/av/talk/on");
        settle(&mut rt);
        assert!(rt.state.av.prefs().push_to_talk);
        rt.click("settings/av/talk/key/ctrl+alt+m");
        settle(&mut rt);
        assert_eq!(rt.state.av.prefs().talk_key, "ctrl+alt+m");
    }

    #[test]
    fn the_mute_shortcut_is_off_until_picked_and_offers_its_own_keys() {
        let mut rt = app(Section::AudioVideo);
        assert!(rt.presented("settings/av/mute").is_some());
        assert!(rt.presented("settings/av/mute/keys").is_none());
        rt.click("settings/av/mute/on");
        settle(&mut rt);
        assert!(rt.state.av.prefs().mute_shortcut);
        rt.click("settings/av/mute/key/alt+shift+m");
        settle(&mut rt);
        assert_eq!(rt.state.av.prefs().mute_key, "alt+shift+m");
    }
}
