//! Audio and video on this computer: the microphone, speaker and camera calls use, how the call
//! cleans up your voice, push to talk, and the checks Settings, Audio & video runs (a level meter
//! for the microphone, a test sound, a look at the camera). The choices are kept on this
//! computer; a call applies them as it joins and as they change while it lasts (docs/audio-video.md).
//!
//! Microphones are listed by Rune, which also opens one for the meter. Speakers and cameras are
//! listed through the call's own audio and camera code, built with the `livekit` feature: without
//! it calls have no sound or pictures, so there's nothing to pick.

use std::time::{Duration, Instant};

use rune::{AudioInputConfig, AudioInputStream, GlobalShortcutEvent, Pixels, Shortcut, ShortcutError, ShortcutId, ShortcutPhase, Tx, WakeKey};
use serde::{Deserialize, Serialize};

use crate::settings::Section;
use crate::shell::{Place, Shell};

/// Where the settings are kept in the app's preferences.
const KEY: &str = "audioVideo";

/// The wake that moves the level meter and the camera's look.
const METER: WakeKey = WakeKey::new(12);
const METER_EVERY: Duration = Duration::from_millis(100);
/// The wake that lists the devices again, so one plugged in or out shows.
const LIST: WakeKey = WakeKey::new(13);
const LIST_EVERY: Duration = Duration::from_secs(3);

/// Whether this build lists speakers and cameras: they come from the call's sound and pictures.
pub const CALL_MEDIA: bool = cfg!(feature = "livekit");

/// The shortcuts push to talk offers. A global shortcut needs a modifier, so each has two, and
/// none is a key typed on its own.
pub const TALK_KEYS: [&str; 4] = ["ctrl+shift+space", "ctrl+alt+space", "alt+shift+space", "ctrl+alt+m"];

/// The shortcuts the mute shortcut offers: each with a modifier, and none of `TALK_KEYS`, so
/// both can be on at once.
pub const MUTE_KEYS: [&str; 3] = ["ctrl+shift+m", "alt+shift+m", "ctrl+alt+u"];

/// A device picked, by its id and its name, so one that's gone can still be named.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub id: String,
    pub name: String,
}

/// A device on this computer, as the system lists it now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub id: String,
    pub name: String,
}

impl Device {
    pub fn choice(&self) -> Choice {
        Choice { id: self.id.clone(), name: self.name.clone() }
    }
}

/// The audio and video settings, kept on this computer. A device left unpicked is the system's
/// default (the first camera).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Prefs {
    pub mic: Option<Choice>,
    pub speaker: Option<Choice>,
    pub camera: Option<Choice>,
    pub echo_cancellation: bool,
    pub noise_suppression: bool,
    /// Automatic input level: the call evens out how loud you sound.
    pub auto_gain: bool,
    pub push_to_talk: bool,
    /// The push to talk shortcut, one of `TALK_KEYS`, as Rune writes it.
    pub talk_key: String,
    /// A shortcut that mutes and unmutes you in a call, from any app.
    pub mute_shortcut: bool,
    /// The mute shortcut, one of `MUTE_KEYS`, as Rune writes it.
    pub mute_key: String,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            mic: None,
            speaker: None,
            camera: None,
            echo_cancellation: true,
            noise_suppression: true,
            auto_gain: true,
            push_to_talk: false,
            talk_key: TALK_KEYS[0].to_owned(),
            mute_shortcut: false,
            mute_key: MUTE_KEYS[0].to_owned(),
        }
    }
}

/// Where a device picked stands among those listed now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick<'a> {
    /// None picked: the system's default.
    Default,
    /// Connected: this one.
    Device(&'a Device),
    /// Picked but not connected, by its name: the default stands in for it.
    Missing(&'a str),
}

/// Finds the device `chosen` among `devices`: the same id and name, else the same name, since
/// some systems number their devices and the numbers move as one is plugged in or out.
pub fn resolve<'a>(chosen: Option<&'a Choice>, devices: &'a [Device]) -> Pick<'a> {
    let Some(chosen) = chosen else { return Pick::Default };
    devices
        .iter()
        .find(|d| d.id == chosen.id && d.name == chosen.name)
        .or_else(|| devices.iter().find(|d| d.name == chosen.name))
        .map_or(Pick::Missing(&chosen.name), Pick::Device)
}

/// Which of `names` (as another part of the system lists its devices) is the device called
/// `wanted`: the same name, else one that holds it ("Default - USB Mic" for "USB Mic"), case
/// aside.
#[cfg_attr(not(feature = "livekit"), allow(dead_code))]
pub fn named(wanted: &str, names: &[&str]) -> Option<usize> {
    let wanted = wanted.trim().to_lowercase();
    if wanted.is_empty() {
        return None;
    }
    let names: Vec<String> = names.iter().map(|n| n.trim().to_lowercase()).collect();
    names.iter().position(|n| *n == wanted).or_else(|| names.iter().position(|n| n.contains(&wanted)))
}

/// Which of `names` stands for the system's default device, to go back to it in a call: the one
/// called "Default" or "default (…)" where the system lists one, else the first.
#[cfg_attr(not(feature = "livekit"), allow(dead_code))]
pub fn default_index(names: &[&str]) -> usize {
    names.iter().position(|n| n.trim().to_lowercase().starts_with("default")).unwrap_or(0)
}

/// A push to talk shortcut as its keys read on this computer: ⌃⇧Space on a Mac, Ctrl+Shift+Space
/// elsewhere.
pub fn keys_said(key: &str) -> String {
    match key.parse::<Shortcut>() {
        Ok(shortcut) => shortcut.keycaps().join(if cfg!(target_os = "macos") { "" } else { "+" }),
        Err(_) => key.to_owned(),
    }
}

/// What Settings, Audio & video holds while it shows, and push to talk's shortcut.
#[derive(Default)]
pub struct AudioVideo {
    /// None until read from the preferences.
    prefs: Option<Prefs>,
    /// The devices on this computer, as last listed.
    pub mics: Vec<Device>,
    pub speakers: Vec<Device>,
    pub cameras: Vec<Device>,
    /// Whether the devices have been listed since the page opened, and when last asked.
    pub listed: bool,
    listing: bool,
    asked: Option<Instant>,
    /// The microphone open for the meter while "Test mic" is on, and its level from 0 to 1.
    test: Option<AudioInputStream>,
    pub testing: bool,
    pub level: f32,
    /// Your camera's picture while "Preview" is on, once it arrives.
    pub previewing: bool,
    pub preview: Option<Pixels>,
    #[cfg(feature = "livekit")]
    camera: Option<crate::calls::CameraPreview>,
    /// The last preview's capture, which the next preview waits on: a camera may be held by one
    /// capture at a time, and a capture lets go of it a moment after it's told to stop.
    #[cfg(feature = "livekit")]
    capture: Option<std::thread::JoinHandle<()>>,
    /// What went wrong with the meter, the preview or push to talk, said on the page.
    pub problem: Option<String>,
    /// Counts each test and preview started, so one that opens after it was stopped is dropped.
    generation: u64,
    talk: Grab,
    mute: Grab,
    /// The call's audio, held while the page shows to list the speakers.
    #[cfg(feature = "livekit")]
    audio: Option<livekit::prelude::PlatformAudio>,
}

/// A global shortcut the app takes only during a call: push to talk's, or the mute shortcut.
#[derive(Default)]
struct Grab {
    /// The shortcut registered or being registered.
    wanted: Option<String>,
    id: Option<ShortcutId>,
    generation: u64,
}

impl AudioVideo {
    /// The settings, or the defaults before they're read.
    pub fn prefs(&self) -> Prefs {
        self.prefs.clone().unwrap_or_default()
    }
}

/// Reads the settings from this computer's preferences.
pub fn load(s: &mut Shell) {
    let prefs = crate::setup::prefs(s).get::<Prefs>(KEY).unwrap_or_default();
    s.av.prefs = Some(prefs);
}

/// The settings, read first if they haven't been.
pub fn prefs(s: &mut Shell) -> Prefs {
    if s.av.prefs.is_none() {
        load(s);
    }
    s.av.prefs()
}

/// Changes the settings with `change`, keeps them, and hands what changed to the call.
pub fn change(s: &mut Shell, change: impl FnOnce(&mut Prefs)) {
    let before = prefs(s);
    let mut after = before.clone();
    change(&mut after);
    if crate::setup::prefs(s).set(KEY, &after).is_err() {
        eprintln!("av: couldn't save the audio and video settings");
    }
    s.av.prefs = Some(after.clone());
    crate::calls::prefs_changed(s, &before, &after);
    if before.mic != after.mic && s.av.testing {
        stop_test(s);
        start_test(s);
    }
    if before.camera != after.camera && s.av.previewing {
        stop_preview(s);
        start_preview(s);
    }
    sync_talk(s);
    sync_mute(s);
}

/// The page is showing.
fn showing(s: &Shell) -> bool {
    s.place == Place::Settings && s.settings.section == Section::AudioVideo
}

/// Runs at the start of every frame: lists the devices every few seconds and moves the meter
/// while the page shows, stops the test and the preview once it's gone, and keeps push to talk's
/// shortcut registered only during a call.
pub fn poll(s: &mut Shell, tx: &mut Tx) -> bool {
    sync_talk(s);
    sync_mute(s);
    if !showing(s) {
        let open = s.av.testing || s.av.previewing || s.av.listed;
        if open {
            stop_test(s);
            stop_preview(s);
            s.av.listed = false;
            s.av.problem = None;
            #[cfg(feature = "livekit")]
            {
                s.av.audio = None;
            }
        }
        return false;
    }
    let mut changed = false;
    if !s.av.listing && s.av.asked.is_none_or(|at| at.elapsed() >= LIST_EVERY) {
        list(s);
    }
    tx.wake_after_key(LIST, LIST_EVERY);
    if let Some(test) = &s.av.test {
        let level = test.level().meter().clamp(0.0, 1.0);
        if (level - s.av.level).abs() >= 0.01 {
            s.av.level = level;
            changed = true;
        }
        tx.wake_after_key(METER, METER_EVERY);
    }
    #[cfg(feature = "livekit")]
    if let Some(camera) = s.av.camera.as_mut() {
        match camera.take() {
            Some(Ok(pixels)) => {
                s.av.preview = Some(pixels);
                changed = true;
            }
            Some(Err(problem)) => {
                let_go(s);
                s.av.previewing = false;
                s.av.preview = None;
                s.av.problem = Some(problem);
                changed = true;
            }
            None => {}
        }
        if s.av.preview.is_none() && s.av.camera.is_some() {
            tx.wake_after_key(METER, METER_EVERY);
        }
    }
    changed
}

/// Lists the devices off the UI thread, and shows them once listed. Nothing lists without the
/// app (tests and headless renders show sample devices).
fn list(s: &mut Shell) {
    s.av.asked = Some(Instant::now());
    let Some(handle) = crate::setup::handle(s) else { return };
    s.av.listing = true;
    #[cfg(feature = "livekit")]
    let audio = s.av.audio.clone();
    std::thread::spawn(move || {
        let mics = rune::list_audio_input_devices().into_iter().map(|d| Device { id: d.id, name: d.name }).collect();
        #[cfg(feature = "livekit")]
        let (speakers, cameras, audio) = {
            let audio = audio.or_else(|| livekit::prelude::PlatformAudio::new().ok());
            let speakers = audio.as_ref().map_or_else(Vec::new, |audio| {
                audio.playout_devices().map(|d| Device { id: d.id.as_str().to_owned(), name: d.name }).collect()
            });
            (speakers, crate::calls::list_cameras(), audio)
        };
        #[cfg(not(feature = "livekit"))]
        let (speakers, cameras) = (Vec::new(), Vec::new());
        handle.update(move |s, _| {
            s.av.listing = false;
            if !showing(s) {
                return;
            }
            #[cfg(feature = "livekit")]
            {
                s.av.audio = audio;
            }
            listed(s, mics, speakers, cameras);
        });
    });
}

/// The devices as listed now.
pub fn listed(s: &mut Shell, mics: Vec<Device>, speakers: Vec<Device>, cameras: Vec<Device>) {
    let av = &mut s.av;
    av.mics = mics;
    av.speakers = speakers;
    av.cameras = cameras;
    av.listed = true;
}

/// Sample devices for headless renders and tests: two microphones, two speakers and two cameras
/// (none listed without the call's media), with a USB microphone picked.
pub fn show_sample(s: &mut Shell) {
    let device = |id: &str, name: &str| Device { id: id.into(), name: name.into() };
    let mics = vec![device("mic-built-in", "Built-in microphone"), device("mic-usb", "USB microphone")];
    let (speakers, cameras) = if CALL_MEDIA {
        (
            vec![device("out-built-in", "Built-in speakers"), device("out-headphones", "Headphones")],
            vec![device("cam-built-in", "Built-in camera"), device("cam-usb", "USB camera")],
        )
    } else {
        (Vec::new(), Vec::new())
    };
    listed(s, mics, speakers, cameras);
    s.av.asked = Some(Instant::now());
    let mut prefs = s.av.prefs();
    prefs.mic = Some(Choice { id: "mic-usb".into(), name: "USB microphone".into() });
    s.av.prefs = Some(prefs);
}

/// The microphone to open: its id, or none for the system's default.
pub fn mic_id(s: &Shell) -> Option<String> {
    match resolve(s.av.prefs().mic.as_ref(), &s.av.mics) {
        Pick::Device(device) => Some(device.id.clone()),
        Pick::Default | Pick::Missing(_) => None,
    }
}

/// "Test mic": opens the microphone picked for the meter, or closes it.
pub fn toggle_test(s: &mut Shell) {
    if s.av.testing {
        stop_test(s);
    } else {
        start_test(s);
    }
}

fn start_test(s: &mut Shell) {
    s.av.generation += 1;
    s.av.testing = true;
    s.av.level = 0.0;
    s.av.problem = None;
    let generation = s.av.generation;
    let device = mic_id(s);
    let open = move || {
        let mut config = AudioInputConfig::new(48_000, 1);
        if let Some(device) = device {
            config = config.device_id(device);
        }
        open_input(config).map_err(|e| format!("Couldn't open your microphone: {e}"))
    };
    let opened = move |s: &mut Shell, opened: Result<AudioInputStream, String>| {
        if s.av.generation != generation || !s.av.testing {
            return;
        }
        match opened {
            Ok(stream) => s.av.test = Some(stream),
            Err(problem) => {
                s.av.testing = false;
                s.av.problem = Some(problem);
            }
        }
    };
    // Opening may wait on the system's microphone permission, so it's done off the UI thread.
    match crate::setup::handle(s) {
        Some(handle) => {
            std::thread::spawn(move || {
                let result = open();
                handle.update(move |s, _| opened(s, result));
            });
        }
        None => opened(s, open()),
    }
}

/// Tests can't open a real microphone: theirs is a silent one.
#[cfg(test)]
fn open_input(config: AudioInputConfig) -> Result<AudioInputStream, rune::AudioInputError> {
    AudioInputStream::open_silent(config)
}

#[cfg(not(test))]
fn open_input(config: AudioInputConfig) -> Result<AudioInputStream, rune::AudioInputError> {
    AudioInputStream::open(config)
}

fn stop_test(s: &mut Shell) {
    s.av.generation += 1;
    if let Some(test) = s.av.test.take() {
        test.stop();
    }
    s.av.testing = false;
    s.av.level = 0.0;
}

/// Whether the meter's microphone is open now, for tests.
#[cfg(test)]
pub fn test_open(s: &Shell) -> bool {
    s.av.test.is_some()
}

/// "Preview": shows your camera on the page, or stops. In a call with your camera on, the page
/// shows the call's own picture instead, since a camera may take only one capture at a time.
pub fn toggle_preview(s: &mut Shell) {
    if s.av.previewing {
        stop_preview(s);
    } else {
        start_preview(s);
    }
}

fn start_preview(s: &mut Shell) {
    s.av.previewing = true;
    s.av.problem = None;
    #[cfg(feature = "livekit")]
    if !crate::calls::camera_on(s) {
        let device = crate::calls::camera_device(s);
        let before = s.av.capture.take();
        s.av.camera = Some(crate::calls::CameraPreview::start(device, before));
    }
}

fn stop_preview(s: &mut Shell) {
    #[cfg(feature = "livekit")]
    let_go(s);
    s.av.previewing = false;
    s.av.preview = None;
}

/// Stops the camera's preview, keeping its capture for the next preview to wait on.
#[cfg(feature = "livekit")]
fn let_go(s: &mut Shell) {
    if let Some(camera) = s.av.camera.take() {
        s.av.capture = camera.stop();
    }
}

/// Picks the microphone (none for the system's default).
pub fn pick_mic(s: &mut Shell, device: Option<Choice>) {
    change(s, |p| p.mic = device);
}

pub fn pick_speaker(s: &mut Shell, device: Option<Choice>) {
    change(s, |p| p.speaker = device);
}

pub fn pick_camera(s: &mut Shell, device: Option<Choice>) {
    change(s, |p| p.camera = device);
}

/// Registers push to talk's shortcut while you're in a call with it on, and lets it go
/// otherwise, so the keys are taken from other apps only while they're needed.
fn sync_talk(s: &mut Shell) {
    let prefs = s.av.prefs();
    let wanted = (prefs.push_to_talk && crate::calls::in_call(s)).then_some(prefs.talk_key);
    if wanted == s.av.talk.wanted {
        return;
    }
    let talk = &mut s.av.talk;
    talk.generation += 1;
    talk.wanted = wanted.clone();
    let old = talk.id.take();
    let handle = crate::setup::handle(s);
    if let (Some(old), Some(handle)) = (old, handle.clone()) {
        std::thread::spawn(move || {
            let _ = handle.unregister_shortcut(old);
        });
    }
    let Some(key) = wanted else {
        crate::calls::push_to_talk(s, None);
        return;
    };
    // Quiet until the shortcut is held, from the moment it's asked for.
    crate::calls::push_to_talk(s, Some(false));
    let Some(handle) = handle else { return };
    let generation = s.av.talk.generation;
    let Ok(shortcut) = key.parse::<Shortcut>() else {
        talk_failed(s, &key, &ShortcutError::InvalidAccelerator(key.clone()), None);
        return;
    };
    // Registering may wait on the desktop's consent (Wayland's portal), so it's done off the UI
    // thread.
    std::thread::spawn(move || {
        let held = |s: &mut Shell, event: GlobalShortcutEvent, _: &mut Tx| {
            crate::calls::push_to_talk(s, Some(event.phase == ShortcutPhase::Pressed));
        };
        let result = handle.register_hold_shortcut_named(shortcut.clone(), "push-to-talk", "Push to talk", held);
        let owner = if result == Err(ShortcutError::Conflict) { handle.shortcut_owner(&shortcut) } else { None };
        let late = handle.clone();
        handle.update(move |s, _| {
            if s.av.talk.generation != generation {
                if let Ok(id) = result {
                    std::thread::spawn(move || {
                        let _ = late.unregister_shortcut(id);
                    });
                }
                return;
            }
            match result {
                Ok(id) => s.av.talk.id = Some(id),
                Err(error) => talk_failed(s, &key, &error, owner),
            }
        });
    });
}

/// The shortcut couldn't be registered: the microphone works as without push to talk, and
/// Settings and the call say why.
fn talk_failed(s: &mut Shell, key: &str, error: &ShortcutError, owner: Option<String>) {
    crate::calls::push_to_talk(s, None);
    let why = why_not(key, error, owner);
    let problem = format!("Push to talk is off for this call: {why}. Pick another shortcut in Settings, Audio & video.");
    s.av.problem = Some(problem.clone());
    crate::calls::note(s, problem);
}

/// Registers the mute shortcut while you're in a call with it on, and lets it go otherwise, as
/// push to talk's. Each press mutes or unmutes you, as the user bar's mute button does.
fn sync_mute(s: &mut Shell) {
    let prefs = s.av.prefs();
    let wanted = (prefs.mute_shortcut && crate::calls::in_call(s)).then_some(prefs.mute_key);
    if wanted == s.av.mute.wanted {
        return;
    }
    let mute = &mut s.av.mute;
    mute.generation += 1;
    mute.wanted = wanted.clone();
    let old = mute.id.take();
    let handle = crate::setup::handle(s);
    if let (Some(old), Some(handle)) = (old, handle.clone()) {
        std::thread::spawn(move || {
            let _ = handle.unregister_shortcut(old);
        });
    }
    let (Some(key), Some(handle)) = (wanted, handle) else { return };
    let generation = s.av.mute.generation;
    let Ok(shortcut) = key.parse::<Shortcut>() else {
        mute_failed(s, &key, &ShortcutError::InvalidAccelerator(key.clone()), None);
        return;
    };
    std::thread::spawn(move || {
        let pressed = |s: &mut Shell, _: &mut Tx| crate::calls::mute_shortcut(s);
        let result = handle.register_shortcut_named(shortcut.clone(), "toggle-mute", "Mute or unmute", pressed);
        let owner = if result == Err(ShortcutError::Conflict) { handle.shortcut_owner(&shortcut) } else { None };
        let late = handle.clone();
        handle.update(move |s, _| {
            if s.av.mute.generation != generation {
                if let Ok(id) = result {
                    std::thread::spawn(move || {
                        let _ = late.unregister_shortcut(id);
                    });
                }
                return;
            }
            match result {
                Ok(id) => s.av.mute.id = Some(id),
                Err(error) => mute_failed(s, &key, &error, owner),
            }
        });
    });
}

/// Why a shortcut couldn't be registered, in words.
fn why_not(key: &str, error: &ShortcutError, owner: Option<String>) -> String {
    let said = keys_said(key);
    match (error, owner) {
        (ShortcutError::Conflict, Some(owner)) => format!("{said} is in use by {owner}"),
        (ShortcutError::Conflict, None) => format!("{said} is in use by another app"),
        (ShortcutError::PermissionDenied, _) => format!("{said} wasn't allowed by your desktop"),
        (ShortcutError::Unsupported, _) => "this desktop doesn't support global shortcuts".to_owned(),
        _ => format!("{said} couldn't be set up"),
    }
}

/// The mute shortcut couldn't be registered: the mute button still works, and Settings and the
/// call say why.
fn mute_failed(s: &mut Shell, key: &str, error: &ShortcutError, owner: Option<String>) {
    let problem = format!("The mute shortcut is off for this call: {}. Pick another in Settings, Audio & video.", why_not(key, error, owner));
    s.av.problem = Some(problem.clone());
    crate::calls::note(s, problem);
}

/// The mute shortcut as registered now, for tests.
#[cfg(test)]
pub fn mute_wanted(s: &Shell) -> Option<&str> {
    s.av.mute.wanted.as_deref()
}

/// Whether push to talk's shortcut is registered now, for tests.
#[cfg(test)]
pub fn talk_wanted(s: &Shell) -> Option<&str> {
    s.av.talk.wanted.as_deref()
}

#[cfg(test)]
mod tests;
