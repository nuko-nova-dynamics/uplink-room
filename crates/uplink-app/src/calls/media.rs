//! The call's sound and pictures over LiveKit, built with the `livekit` feature: your microphone
//! and speakers through the computer's own audio, with its echo cancellation, noise suppression
//! and gain control; your camera (`camera`); your screen, with its own sound where the computer
//! can send it (`sound`); and everyone else's camera and screen, turned into pixels for the stage.
//!
//! Everyone else's sound, a share's included, plays through the computer's audio, which is also
//! what its echo cancellation takes away from your microphone, so a share's sound doesn't go back
//! out through it. Your own share's sound leaves out the app's own sound (`sound`), so the call
//! doesn't go back out through it either.

pub(super) mod camera;
mod sound;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use livekit::options::{AudioEncoding, DegradationPreference, VideoCodec, VideoEncoding};
use livekit::prelude::*;
use livekit::webrtc::audio_frame::AudioFrame;
use livekit::webrtc::audio_source::native::NativeAudioSource;
use livekit::webrtc::audio_source::{AudioSourceOptions, RtcAudioSource};
use livekit::webrtc::desktop_capturer::{
    CaptureError, DesktopCaptureSourceType, DesktopCapturer, DesktopCapturerOptions, DesktopFrame,
};
use livekit::webrtc::native::yuv_helper::{argb_to_i420, i420_to_abgr};
use livekit::webrtc::video_frame::{I420Buffer, VideoBuffer, VideoFrame, VideoRotation};
use livekit::webrtc::video_source::native::NativeVideoSource;
use livekit::webrtc::video_source::{RtcVideoSource, VideoResolution};
use livekit::webrtc::video_stream::native::NativeVideoStream;
use rune::Pixels;
use tokio::runtime::Handle;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::task::JoinHandle;

use super::tracks::{InTurn, Supplies};
use super::{Camera, CameraQuality, Feed, Share, Source, SourceKind, Sources, Voice};
use crate::av::{self, Choice};

/// lib/call.tsx, `FINAL_DISCONNECTS`: endings that joining again wouldn't undo.
const FOR_GOOD: [livekit::DisconnectReason; 7] = [
    livekit::DisconnectReason::ClientInitiated,
    livekit::DisconnectReason::DuplicateIdentity,
    livekit::DisconnectReason::ParticipantRemoved,
    livekit::DisconnectReason::RoomDeleted,
    livekit::DisconnectReason::RoomClosed,
    livekit::DisconnectReason::UserRejected,
    livekit::DisconnectReason::UserUnavailable,
];

/// lib/callQuality.ts, `SHARE`: both shares are 1080p at most.
const SHARE_SIZE: (u32, u32) = (1920, 1080);

const CAPTURE_REFUSED: &str =
    "Couldn't capture your screen. Check that Uplink Room may record it in your system's privacy settings.";
/// A window shared that the system stops letting the app capture, most often because it closed.
const WINDOW_GONE: &str = "Couldn't capture the window you shared. It may have closed, so sharing stopped.";
/// The screen or window picked went away between the share picker and the share.
const SOURCE_GONE: &str = "The screen or window you picked isn't there any more. Share again to pick another.";

/// The most of someone else's camera turned into pixels: a tile is never bigger.
const REMOTE_CAMERA: (u32, u32) = (640, 360);
/// The most of your own screen shown back to you, and how often.
const SCREEN_PREVIEW: (u32, u32) = (960, 540);
const SCREEN_PREVIEW_EVERY: Duration = Duration::from_millis(200);

/// How often the call looks again at which microphones and speakers are plugged in.
const DEVICES_EVERY: Duration = Duration::from_secs(3);

/// What the call hears from LiveKit, for the app.
pub(super) enum Heard {
    /// Who's talking now, by member id.
    Speaking(Vec<String>),
    /// LiveKit ended the connection; `for_good` when joining again wouldn't help.
    Ended { for_good: bool },
    /// The screen share stopped on its own, and why.
    ShareEnded(String),
    /// The share's sound stopped on its own, and why; the share goes on.
    SoundEnded(String),
    /// The camera stopped on its own, and why.
    CameraEnded(String),
    /// The cameras on this computer.
    Cameras(Vec<Camera>),
    /// Someone's camera or screen started (its pixels, which change with every frame) or ended
    /// (none). Your own come with no member.
    Video { member: Option<String>, feed: Feed, pixels: Option<Pixels> },
    /// A microphone or speaker picked was unplugged, or couldn't be switched to: what to say.
    Devices(String),
}

/// The camera to turn on.
pub(super) struct CameraWanted {
    /// The camera's id (`Camera::id`), or none for the first.
    pub device: Option<String>,
    pub quality: CameraQuality,
}

/// The screen share to start.
pub(super) struct ShareWanted {
    pub quality: Share,
    /// With the computer's own sound.
    pub sound: bool,
    /// The screen or window picked in the share picker; none for the first screen, or for the
    /// one the computer's own picker asks for.
    pub source: Option<Source>,
}

pub(super) struct Settings {
    pub voice: Voice,
    pub muted: bool,
    pub deafened: bool,
    pub noise: bool,
    pub echo: bool,
    /// Automatic input level, which a call at Music quality goes without.
    pub auto_gain: bool,
    pub devices: Devices,
}

/// The microphone and speaker the call uses; none is the system's default. The microphone is
/// named as Rune lists it, which Settings tests it with; LiveKit's own list may say it otherwise
/// (`av::named`).
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Devices {
    pub mic: Option<String>,
    pub speaker: Option<Choice>,
}

/// The call's connection, closed when dropped.
pub(super) struct Media {
    room: Arc<Room>,
    audio: PlatformAudio,
    mic: LocalAudioTrack,
    deaf: Arc<AtomicBool>,
    heard: UnboundedSender<Heard>,
    runtime: Handle,
    /// Stops the screen share running now.
    sharing: Option<Arc<AtomicBool>>,
    /// Stops the camera running now.
    filming: Option<Arc<AtomicBool>>,
    /// The camera's captures, each opened once the one before has let go of the device.
    cameras: InTurn,
    /// Whether the call is for speech: Music goes without automatic input level.
    speech: bool,
    /// The microphone and speaker wanted, for the watch that keeps the call on them.
    devices: Sender<Devices>,
}

/// Connects to the call's LiveKit room and publishes your microphone, as callQuality.ts
/// `micOptions` and `voicePublish` set it: Music without noise suppression, gain control, DTX or
/// RED, so music isn't treated as speech.
pub(super) async fn connect(
    url: String,
    token: String,
    settings: Settings,
) -> Result<(Media, UnboundedReceiver<Heard>), String> {
    let speech = settings.voice != Voice::Music;
    let audio = PlatformAudio::new().map_err(|e| format!("Couldn't open your microphone and speakers: {e}"))?;
    audio
        .configure_audio_processing(AudioProcessingOptions {
            echo_cancellation: settings.echo,
            noise_suppression: settings.noise,
            auto_gain_control: speech && settings.auto_gain,
            ..AudioProcessingOptions::default()
        })
        .map_err(|e| e.to_string())?;
    let (heard, receiver) = unbounded_channel();
    // The microphone and speaker are picked before the microphone is published, then watched.
    let mut watch = DeviceWatch::default();
    watch.step(&audio, &settings.devices, &heard);
    let (devices, wanted) = std::sync::mpsc::channel();
    let watching = (audio.clone(), heard.clone());
    let picked = settings.devices.clone();
    std::thread::spawn(move || watch_devices(watching.0, wanted, picked, watch, watching.1));
    let (room, events) = Room::connect(&url, &token, RoomOptions::default())
        .await
        .map_err(|e| format!("Couldn't connect to the call: {e}"))?;
    let room = Arc::new(room);
    let mic = LocalAudioTrack::create_audio_track("microphone", audio.rtc_source());
    let options = TrackPublishOptions {
        source: TrackSource::Microphone,
        audio_encoding: Some(AudioEncoding { max_bitrate: settings.voice.kbps() * 1000 }),
        dtx: speech,
        red: speech,
        ..TrackPublishOptions::default()
    };
    // Muted before it's published, so no sound goes out between publishing and muting.
    if settings.muted {
        mic.mute();
    }
    if let Err(e) = room.local_participant().publish_track(LocalTrack::Audio(mic.clone()), options).await {
        let _ = room.close().await;
        return Err(format!("Couldn't turn on your microphone: {e}"));
    }
    let deaf = Arc::new(AtomicBool::new(settings.deafened));
    tokio::spawn(relay(events, deaf.clone(), heard.clone()));
    let media = Media {
        room,
        audio,
        mic,
        deaf,
        heard,
        runtime: Handle::current(),
        sharing: None,
        filming: None,
        cameras: InTurn::default(),
        speech,
        devices,
    };
    Ok((media, receiver))
}

/// Passes on who's talking, everyone else's cameras and screens, and how the connection ended,
/// and keeps a deafened call silent.
async fn relay(mut events: UnboundedReceiver<RoomEvent>, deaf: Arc<AtomicBool>, heard: UnboundedSender<Heard>) {
    let mut watching: HashMap<TrackSid, JoinHandle<()>> = HashMap::new();
    let supplies: Arc<Mutex<Supplies<TrackSid>>> = Arc::default();
    while let Some(event) = events.recv().await {
        let said = match event {
            RoomEvent::ActiveSpeakersChanged { speakers } => {
                Heard::Speaking(speakers.iter().map(|p| member(&p.identity())).collect())
            }
            RoomEvent::TrackSubscribed { track: RemoteTrack::Audio(track), .. } => {
                track.rtc_track().set_enabled(!deaf.load(Ordering::Relaxed));
                continue;
            }
            RoomEvent::TrackSubscribed { track: RemoteTrack::Video(track), publication, participant } => {
                let Some(feed) = feed(publication.source()) else { continue };
                let who = member(&participant.identity());
                let sid = publication.sid();
                let watch = tokio::spawn(watch(track, sid, who, feed, supplies.clone(), heard.clone()));
                if let Some(old) = watching.insert(publication.sid(), watch) {
                    old.abort();
                }
                continue;
            }
            RoomEvent::TrackUnsubscribed { track: RemoteTrack::Video(_), publication, .. } => {
                if let Some(watch) = watching.remove(&publication.sid()) {
                    watch.abort();
                }
                // The member may still send the same feed from another device.
                if !shown_instead(&supplies, &publication.sid(), &heard) {
                    break;
                }
                continue;
            }
            RoomEvent::Disconnected { reason } => Heard::Ended { for_good: FOR_GOOD.contains(&reason) },
            _ => continue,
        };
        if heard.send(said).is_err() {
            break;
        }
    }
    for (_, watch) in watching {
        watch.abort();
    }
}

/// The member a LiveKit identity is for: an identity is `<member>.<participation>`
/// (convex/lib/livekit.ts).
fn member(identity: &ParticipantIdentity) -> String {
    identity.0.split('.').next().unwrap_or_default().to_owned()
}

/// Which of a person's pictures a track is.
fn feed(source: TrackSource) -> Option<Feed> {
    match source {
        TrackSource::Camera => Some(Feed::Camera),
        TrackSource::Screenshare => Some(Feed::Screen),
        _ => None,
    }
}

/// Tells the app what the stage shows once `track` ends, if that changes; false once the app is
/// gone.
fn shown_instead(supplies: &Mutex<Supplies<TrackSid>>, track: &TrackSid, heard: &UnboundedSender<Heard>) -> bool {
    let mut supplies = supplies.lock().unwrap_or_else(|e| e.into_inner());
    match supplies.ended(track) {
        Some((member, feed, pixels)) => heard.send(Heard::Video { member: Some(member), feed, pixels }).is_ok(),
        None => true,
    }
}

/// Turns someone's camera or screen into pixels for the stage, frame by frame, until it ends.
async fn watch(
    track: RemoteVideoTrack,
    sid: TrackSid,
    member: String,
    feed: Feed,
    supplies: Arc<Mutex<Supplies<TrackSid>>>,
    heard: UnboundedSender<Heard>,
) {
    let mut stream = NativeVideoStream::new(track.rtc_track());
    let most = if feed == Feed::Camera { REMOTE_CAMERA } else { SHARE_SIZE };
    let mut pixels: Option<Pixels> = None;
    while let Some(frame) = stream.next().await {
        let mut buffer = frame.buffer.to_i420();
        let Some((width, height, rgba)) = rgba(&mut buffer, most, false) else { continue };
        match &pixels {
            Some(pixels) => pixels.set(width, height, rgba),
            None => {
                let shown = Pixels::from_rgba(width, height, rgba);
                pixels = Some(shown.clone());
                // Held while sending, so the app hears of tracks in the order they're kept.
                let mut supplies = supplies.lock().unwrap_or_else(|e| e.into_inner());
                supplies.started(sid.clone(), &member, feed, shown.clone());
                let started = Heard::Video { member: Some(member.clone()), feed, pixels: Some(shown) };
                if heard.send(started).is_err() {
                    return;
                }
            }
        }
    }
    shown_instead(&supplies, &sid, &heard);
}

/// A frame as RGBA pixels, scaled down to fit `most`, and mirrored if asked (your own camera, as a
/// mirror shows you).
fn rgba(buffer: &mut I420Buffer, most: (u32, u32), mirror: bool) -> Option<(u32, u32, Vec<u8>)> {
    let (width, height) = (buffer.width() as i32, buffer.height() as i32);
    if width < 2 || height < 2 {
        return None;
    }
    let (fit_width, fit_height) = fit(width, height, most);
    let scaled;
    let buffer: &I420Buffer = if (fit_width, fit_height) == (width, height) {
        buffer
    } else {
        scaled = buffer.scale(fit_width, fit_height);
        &scaled
    };
    let (width, height) = (buffer.width(), buffer.height());
    let (stride_y, stride_u, stride_v) = buffer.strides();
    let (y, u, v) = buffer.data();
    let mut rgba = vec![0; (width * height * 4) as usize];
    // libyuv's "ABGR" is R, G, B, A in memory.
    i420_to_abgr(y, stride_y, u, stride_u, v, stride_v, &mut rgba, width * 4, width as i32, height as i32);
    if mirror {
        for row in rgba.chunks_exact_mut(width as usize * 4) {
            let pixels = row.len() / 4;
            for x in 0..pixels / 2 {
                for byte in 0..4 {
                    row.swap(x * 4 + byte, (pixels - 1 - x) * 4 + byte);
                }
            }
        }
    }
    Some((width, height, rgba))
}

impl Media {
    pub(super) fn set_muted(&self, muted: bool) {
        mute(&self.runtime, &self.mic, muted);
    }

    /// Silences everyone else's sound here, and the sound of anyone who joins while it lasts.
    pub(super) fn set_deafened(&self, deafened: bool) {
        self.deaf.store(deafened, Ordering::Relaxed);
        for participant in self.room.remote_participants().values() {
            for publication in participant.track_publications().values() {
                if let Some(RemoteTrack::Audio(track)) = publication.track() {
                    track.rtc_track().set_enabled(!deafened);
                }
            }
        }
    }

    pub(super) fn set_noise(&self, on: bool) -> Result<(), String> {
        self.audio.set_noise_suppression(on, false).map_err(|e| e.to_string())
    }

    pub(super) fn set_echo(&self, on: bool) -> Result<(), String> {
        self.audio.set_echo_cancellation(on, false).map_err(|e| e.to_string())
    }

    /// Automatic input level, which stays off in a call at Music quality.
    pub(super) fn set_auto_gain(&self, on: bool) -> Result<(), String> {
        self.audio.set_auto_gain_control(on && self.speech, false).map_err(|e| e.to_string())
    }

    /// Moves the call to the microphone and speaker `devices`, now and whenever they're plugged
    /// in again.
    pub(super) fn set_devices(&self, devices: Devices) {
        let _ = self.devices.send(devices);
    }

    /// Starts sharing your screen as `wanted`, or stops with none.
    pub(super) fn share(&mut self, wanted: Option<ShareWanted>) {
        if let Some(stop) = self.sharing.take() {
            stop.store(true, Ordering::Relaxed);
        }
        let Some(wanted) = wanted else { return };
        let stop = Arc::new(AtomicBool::new(false));
        self.sharing = Some(stop.clone());
        self.runtime.spawn(publish_screen(self.room.clone(), wanted, stop, self.heard.clone()));
    }

    /// Turns your camera on as `wanted`, or off with none. Another camera or quality is the old one
    /// off and the new one on.
    pub(super) fn camera(&mut self, wanted: Option<CameraWanted>) {
        if let Some(stop) = self.filming.take() {
            stop.store(true, Ordering::Relaxed);
        }
        let Some(wanted) = wanted else { return };
        let stop = Arc::new(AtomicBool::new(false));
        self.filming = Some(stop.clone());
        // Another camera or quality opens once the one before has closed: a camera still in use
        // may refuse a second capture, which would turn it off rather than change it.
        let publishing = publish_camera(self.room.clone(), wanted, stop, self.heard.clone());
        self.cameras.spawn(&self.runtime, publishing);
    }

    /// Lists the cameras on this computer, for the camera picker.
    pub(super) fn list_cameras(&self) {
        let heard = self.heard.clone();
        self.runtime.spawn_blocking(move || {
            // A list that fails is an empty one: the picker then turns on the first camera, and
            // opening it says what went wrong.
            let _ = heard.send(Heard::Cameras(camera::list().unwrap_or_default()));
        });
    }
}

/// Mutes or unmutes your microphone's track. LiveKit tells the room about it from a Tokio task
/// (its publication's mute handler calls `tokio::spawn`), and the app calls this from the UI
/// thread, which has no runtime: without entering the call's, muting panicked and quit the app.
fn mute(runtime: &Handle, mic: &LocalAudioTrack, muted: bool) {
    let _entered = runtime.enter();
    if muted {
        mic.mute();
    } else {
        mic.unmute();
    }
}

impl Drop for Media {
    fn drop(&mut self) {
        self.share(None);
        self.camera(None);
        let room = self.room.clone();
        self.runtime.spawn(async move {
            let _ = room.close().await;
        });
    }
}

/// Keeps the call on the microphone and speaker wanted, looking again every few seconds: one
/// unplugged gives way to the system's default, said once, and one plugged back in is used again.
/// Ends once the call's connection is gone.
fn watch_devices(audio: PlatformAudio, wanted: Receiver<Devices>, mut devices: Devices, mut watch: DeviceWatch, heard: UnboundedSender<Heard>) {
    loop {
        match wanted.recv_timeout(DEVICES_EVERY) {
            Ok(new) => devices = new,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        // Several changes at once come to the last.
        while let Ok(new) = wanted.try_recv() {
            devices = new;
        }
        watch.step(&audio, &devices, &heard);
    }
}

/// Which microphone and speaker the call is on (by LiveKit's id; none is the default), and
/// whether one picked was missing when last looked at.
#[derive(Default)]
struct DeviceWatch {
    mic: Option<Option<String>>,
    speaker: Option<Option<String>>,
    mic_missing: bool,
    speaker_missing: bool,
}

impl DeviceWatch {
    fn step(&mut self, audio: &PlatformAudio, devices: &Devices, heard: &UnboundedSender<Heard>) {
        let mics: Vec<RecordingDeviceInfo> = audio.recording_devices().collect();
        let names: Vec<&str> = mics.iter().map(|d| d.name.as_str()).collect();
        let found = devices.mic.as_deref().and_then(|name| av::named(name, &names)).map(|i| &mics[i]);
        let target = found.map(|d| d.id.as_str().to_owned());
        // At first nothing was picked by this call, and the system's default stands as it is.
        if self.mic.as_ref() != Some(&target) && (self.mic.is_some() || target.is_some()) {
            let switched = match found {
                Some(device) => audio.switch_recording_device(&device.id),
                None => audio.switch_recording_device_by_index(av::default_index(&names)),
            };
            if let (Err(e), Some(name)) = (switched, devices.mic.as_deref()) {
                let _ = heard.send(Heard::Devices(format!("Couldn't switch to your microphone, {name}: {e}")));
            }
        }
        self.mic = Some(target);
        let missing = devices.mic.is_some() && found.is_none();
        if missing && !self.mic_missing
            && let Some(name) = &devices.mic
        {
            let _ = heard.send(Heard::Devices(format!("Your microphone, {name}, isn't connected. The call uses the system default until it's back.")));
        }
        self.mic_missing = missing;

        let speakers: Vec<av::Device> =
            audio.playout_devices().map(|d| av::Device { id: d.id.as_str().to_owned(), name: d.name }).collect();
        let found = match av::resolve(devices.speaker.as_ref(), &speakers) {
            av::Pick::Device(device) => Some(device),
            av::Pick::Default | av::Pick::Missing(_) => None,
        };
        let target = found.map(|d| d.id.clone());
        if self.speaker.as_ref() != Some(&target) && (self.speaker.is_some() || target.is_some()) {
            let switched = match found {
                Some(device) => audio.switch_playout_device(&PlayoutDeviceId::from_unchecked_guid(&device.id)),
                None => {
                    let names: Vec<&str> = speakers.iter().map(|d| d.name.as_str()).collect();
                    audio.switch_playout_device_by_index(av::default_index(&names))
                }
            };
            if let (Err(e), Some(speaker)) = (switched, &devices.speaker) {
                let _ = heard.send(Heard::Devices(format!("Couldn't switch to your speaker, {}: {e}", speaker.name)));
            }
        }
        self.speaker = Some(target);
        let missing = devices.speaker.is_some() && found.is_none();
        if missing && !self.speaker_missing
            && let Some(speaker) = &devices.speaker
        {
            let _ = heard.send(Heard::Devices(format!("Your speaker, {}, isn't connected. The call uses the system default until it's back.", speaker.name)));
        }
        self.speaker_missing = missing;
    }
}

/// Your camera outside a call, for Settings to show: its pictures, mirrored, as `Heard::Video`
/// with no member, until `stop`, or `Heard::CameraEnded` with why it stopped. It opens the camera
/// once `before`, the capture of the preview before it, has let go of it, which some cameras give
/// to one capture at a time; the thread it returns ends once this capture has let go too.
pub(super) fn preview_camera(device: Option<String>, stop: Arc<AtomicBool>, before: Option<std::thread::JoinHandle<()>>) -> (UnboundedReceiver<Heard>, std::thread::JoinHandle<()>) {
    let (heard, receiver) = unbounded_channel();
    let thread = std::thread::spawn(move || {
        if let Some(before) = before {
            let _ = before.join();
        }
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let (width, height) = CameraQuality::P720.size();
        // A video source starts a Tokio task (libwebrtc's black-frame keepalive), and this thread,
        // started from Settings, has no runtime: without one the source panicked and the preview
        // stayed on "Opening your camera". Nothing is published, so the task needn't run; the
        // runtime only lets it start, and goes with the thread.
        let runtime = match tokio::runtime::Builder::new_current_thread().build() {
            Ok(runtime) => runtime,
            Err(e) => {
                let _ = heard.send(Heard::CameraEnded(format!("Couldn't open your camera: {e}")));
                return;
            }
        };
        let _entered = runtime.enter();
        // Nothing is published: the frames go nowhere but the preview.
        let source = NativeVideoSource::new(VideoResolution { width, height }, false);
        let (opened, is_open) = tokio::sync::oneshot::channel();
        let captured = camera::capture(device.as_deref(), CameraQuality::P720, &source, &stop, opened, &heard);
        drop(is_open);
        if let Err(problem) = captured
            && !stop.load(Ordering::Relaxed)
        {
            let _ = heard.send(Heard::CameraEnded(problem));
        }
    });
    (receiver, thread)
}

/// Publishes your screen as callQuality.ts `sharePublish` does (VP9, simulcast, the share's
/// bitrate and what gives first), with its sound if wanted, and captures it until `stop`.
async fn publish_screen(room: Arc<Room>, wanted: ShareWanted, stop: Arc<AtomicBool>, heard: UnboundedSender<Heard>) {
    let share = wanted.quality;
    let (width, height) = SHARE_SIZE;
    let source = NativeVideoSource::new(VideoResolution { width, height }, true);
    let track = LocalVideoTrack::create_video_track("screen", RtcVideoSource::Native(source.clone()));
    let options = TrackPublishOptions {
        source: TrackSource::Screenshare,
        video_codec: VideoCodec::VP9,
        video_encoding: Some(share.encoding()),
        degradation_preference: Some(share.degradation()),
        simulcast: true,
        ..TrackPublishOptions::default()
    };
    let publication = match room.local_participant().publish_track(LocalTrack::Video(track), options).await {
        Ok(publication) => publication,
        Err(e) => {
            let _ = heard.send(Heard::ShareEnded(format!("Couldn't share your screen: {e}")));
            return;
        }
    };
    let sound = wanted.sound.then(|| tokio::spawn(publish_sound(room.clone(), stop.clone(), heard.clone())));
    let preview = heard.clone();
    let capturing = stop.clone();
    let picked = wanted.source;
    let captured =
        tokio::task::spawn_blocking(move || capture(&source, share, picked.as_ref(), &capturing, &preview)).await;
    // A share that failed stops its sound too.
    stop.store(true, Ordering::Relaxed);
    if let Some(sound) = sound {
        let _ = sound.await;
    }
    let _ = room.local_participant().unpublish_track(&publication.sid()).await;
    let problem = match captured {
        Ok(Ok(())) => return,
        Ok(Err(problem)) => problem,
        Err(e) => e.to_string(),
    };
    let _ = heard.send(Heard::ShareEnded(problem));
}

/// Publishes the computer's own sound alongside the share, as callQuality.ts `shareAudioPublish`
/// does (Opus stereo at 128 kbps, no DTX or RED, as for music), until `stop`.
async fn publish_sound(room: Arc<Room>, stop: Arc<AtomicBool>, heard: UnboundedSender<Heard>) {
    // The sound is the computer's as it plays: no echo cancellation, noise suppression or gain.
    let source = NativeAudioSource::new(AudioSourceOptions::default(), sound::RATE, sound::CHANNELS, 100);
    let track = LocalAudioTrack::create_audio_track("screen-sound", RtcAudioSource::Native(source.clone()));
    let options = TrackPublishOptions {
        source: TrackSource::ScreenshareAudio,
        audio_encoding: Some(AudioEncoding { max_bitrate: 128_000 }),
        dtx: false,
        red: false,
        ..TrackPublishOptions::default()
    };
    let publication = match room.local_participant().publish_track(LocalTrack::Audio(track), options).await {
        Ok(publication) => publication,
        Err(e) => {
            let _ = heard.send(Heard::SoundEnded(format!("Couldn't share your computer's sound: {e}")));
            return;
        }
    };
    let (chunks, mut heard_chunks) = unbounded_channel::<Vec<i16>>();
    let capturing = stop.clone();
    let captured = tokio::task::spawn_blocking(move || sound::capture(&chunks, &capturing));
    while let Some(chunk) = heard_chunks.recv().await {
        let frame = AudioFrame {
            samples_per_channel: chunk.len() as u32 / sound::CHANNELS,
            data: chunk.into(),
            sample_rate: sound::RATE,
            num_channels: sound::CHANNELS,
        };
        if source.capture_frame(&frame).await.is_err() {
            break;
        }
    }
    let captured = captured.await;
    let _ = room.local_participant().unpublish_track(&publication.sid()).await;
    let problem = match captured {
        Ok(Ok(())) => return,
        Ok(Err(problem)) => problem,
        Err(e) => e.to_string(),
    };
    if !stop.load(Ordering::Relaxed) {
        let _ = heard.send(Heard::SoundEnded(problem));
    }
}

/// Publishes your camera as callQuality.ts `cameraOptions` does (VP8, simulcast, LiveKit's preset
/// for its quality, 30 fps) once it opens, and captures it until `stop`.
async fn publish_camera(room: Arc<Room>, wanted: CameraWanted, stop: Arc<AtomicBool>, heard: UnboundedSender<Heard>) {
    // Turned off again before the one before it closed.
    if stop.load(Ordering::Relaxed) {
        return;
    }
    let quality = wanted.quality;
    let (width, height) = quality.size();
    let source = NativeVideoSource::new(VideoResolution { width, height }, false);
    let (opened, is_open) = tokio::sync::oneshot::channel();
    let (frames, capturing, previews) = (source.clone(), stop.clone(), heard.clone());
    let captured = tokio::task::spawn_blocking(move || {
        camera::capture(wanted.device.as_deref(), quality, &frames, &capturing, opened, &previews)
    });
    // Published once it opens, so a camera the system refuses never shows as on in the room.
    let publication = if is_open.await.is_ok() {
        let track = LocalVideoTrack::create_video_track("camera", RtcVideoSource::Native(source));
        let options = TrackPublishOptions {
            source: TrackSource::Camera,
            video_codec: VideoCodec::VP8,
            video_encoding: Some(quality.encoding()),
            simulcast: true,
            ..TrackPublishOptions::default()
        };
        match room.local_participant().publish_track(LocalTrack::Video(track), options).await {
            Ok(publication) => Some(publication),
            Err(e) => {
                stop.store(true, Ordering::Relaxed);
                let _ = captured.await;
                let _ = heard.send(Heard::CameraEnded(format!("Couldn't turn on your camera: {e}")));
                return;
            }
        }
    } else {
        None
    };
    let captured = captured.await;
    if let Some(publication) = publication {
        let _ = room.local_participant().unpublish_track(&publication.sid()).await;
    }
    let problem = match captured {
        Ok(Ok(())) => return,
        Ok(Err(problem)) => problem,
        Err(e) => e.to_string(),
    };
    if !stop.load(Ordering::Relaxed) {
        let _ = heard.send(Heard::CameraEnded(problem));
    }
}

/// Whether the computer's own picker asks which screen or window to share, so the share picker
/// lists none: on macOS, ScreenCaptureKit's picker (the capturer's default, which libwebrtc
/// lists nothing for to choose from), and on Linux under Wayland, the desktop portal's, which
/// libwebrtc lists as one untitled placeholder. libwebrtc's `IsRunningUnderWayland` reads the
/// same two variables.
fn system_picks() -> bool {
    if cfg!(target_os = "macos") {
        return true;
    }
    let wayland = std::env::var("XDG_SESSION_TYPE").is_ok_and(|kind| kind.starts_with("wayland"))
        && std::env::var_os("WAYLAND_DISPLAY").is_some();
    cfg!(target_os = "linux") && wayland
}

/// The screens and windows a share can send, for the share picker. Blocks while the system lists
/// them. The capture library gives no thumbnail of a screen or window without capturing it, so
/// the picker lists them by name.
pub(super) fn sources() -> Sources {
    if system_picks() {
        return Sources::SystemPicks;
    }
    let list = |kind| {
        DesktopCapturer::new(DesktopCapturerOptions::new(kind))
            .map(|capturer| capturer.get_source_list().into_iter().map(|s| (s.id(), s.title())).collect())
            .unwrap_or_default()
    };
    let screens = list(DesktopCaptureSourceType::Screen);
    let windows = list(DesktopCaptureSourceType::Window);
    Sources::Listed(super::name_sources(screens, windows))
}

/// Captures the screen or window `picked` at the share's frame rate until `stop`, and shows it
/// back to you now and then. With none picked it's the first screen, or on macOS and under
/// Wayland whatever the computer's own picker asks for (`system_picks`).
fn capture(
    source: &NativeVideoSource,
    share: Share,
    picked: Option<&Source>,
    stop: &AtomicBool,
    heard: &UnboundedSender<Heard>,
) -> Result<(), String> {
    let kind = match picked.map(|p| p.kind) {
        Some(SourceKind::Window) => DesktopCaptureSourceType::Window,
        Some(SourceKind::Screen) | None => DesktopCaptureSourceType::Screen,
    };
    let refused = if kind == DesktopCaptureSourceType::Window { WINDOW_GONE } else { CAPTURE_REFUSED };
    let mut capturer = DesktopCapturer::new(DesktopCapturerOptions::new(kind)).ok_or(refused)?;
    let listed = capturer.get_source_list();
    let screen = match picked {
        Some(picked) => Some(listed.into_iter().find(|s| s.id() == picked.id).ok_or(SOURCE_GONE)?),
        None => listed.into_iter().next(),
    };
    let failed = Arc::new(AtomicBool::new(false));
    let (frames, failing, previews) = (source.clone(), failed.clone(), heard.clone());
    let mut preview = Preview::default();
    capturer.start_capture(screen, move |frame| match frame {
        Ok(frame) => {
            let mut buffer = send(&frames, &frame);
            if let Some(buffer) = buffer.as_mut() {
                preview.show(buffer, &previews);
            }
        }
        Err(CaptureError::Permanent) => failing.store(true, Ordering::Relaxed),
        Err(CaptureError::Temporary) => {}
    });
    let every = Duration::from_secs_f64(1.0 / share.encoding().max_framerate);
    while !stop.load(Ordering::Relaxed) {
        if failed.load(Ordering::Relaxed) {
            return Err(refused.into());
        }
        capturer.capture_frame();
        std::thread::sleep(every);
    }
    Ok(())
}

/// Your own screen as you share it, a few times a second.
#[derive(Default)]
struct Preview {
    pixels: Option<Pixels>,
    last: Option<Instant>,
}

impl Preview {
    fn show(&mut self, buffer: &mut I420Buffer, heard: &UnboundedSender<Heard>) {
        if self.last.is_some_and(|last| last.elapsed() < SCREEN_PREVIEW_EVERY) {
            return;
        }
        self.last = Some(Instant::now());
        let Some((width, height, rgba)) = rgba(buffer, SCREEN_PREVIEW, false) else { return };
        match &self.pixels {
            Some(pixels) => pixels.set(width, height, rgba),
            None => {
                let pixels = Pixels::from_rgba(width, height, rgba);
                self.pixels = Some(pixels.clone());
                let _ = heard.send(Heard::Video { member: None, feed: Feed::Screen, pixels: Some(pixels) });
            }
        }
    }
}

/// One captured frame to the share, scaled down to fit it; the frame as sent.
fn send(source: &NativeVideoSource, frame: &DesktopFrame) -> Option<I420Buffer> {
    let (width, height) = (frame.width(), frame.height());
    if width < 2 || height < 2 {
        return None;
    }
    let mut buffer = I420Buffer::new(width as u32, height as u32);
    let (stride_y, stride_u, stride_v) = buffer.strides();
    let (y, u, v) = buffer.data_mut();
    argb_to_i420(frame.data(), frame.stride(), y, stride_y, u, stride_u, v, stride_v, width, height);
    let (fit_width, fit_height) = fit(width, height, SHARE_SIZE);
    let buffer = if (fit_width, fit_height) == (width, height) { buffer } else { buffer.scale(fit_width, fit_height) };
    source.capture_frame(&VideoFrame::new(VideoRotation::VideoRotation0, &buffer));
    Some(buffer)
}

/// A frame's size scaled down, never up, to fit `most`, keeping its shape and even.
fn fit(width: i32, height: i32, most: (u32, u32)) -> (i32, i32) {
    let (most_width, most_height) = most;
    let scale = (most_width as f64 / width as f64).min(most_height as f64 / height as f64);
    if scale >= 1.0 {
        return (width, height);
    }
    let even = |n: f64| (n as i32 / 2 * 2).max(2);
    (even(width as f64 * scale), even(height as f64 * scale))
}

impl Voice {
    /// callQuality.ts, `VOICE`: Opus at this bitrate.
    fn kbps(self) -> u64 {
        match self {
            Voice::Standard => 48,
            Voice::High => 96,
            Voice::Music => 128,
        }
    }
}

impl Share {
    /// callQuality.ts, `SHARE`: the frame rate, and the bitrate from its `preset` rule for VP9.
    fn encoding(self) -> VideoEncoding {
        match self {
            Share::Sharp => VideoEncoding { max_bitrate: 2_100_000, max_framerate: 15.0 },
            Share::Balanced => VideoEncoding { max_bitrate: 4_300_000, max_framerate: 30.0 },
        }
    }

    /// callQuality.ts, `SHARE`: Sharp keeps its resolution and drops frames; Balanced gives some
    /// of each.
    fn degradation(self) -> DegradationPreference {
        match self {
            Share::Sharp => DegradationPreference::MaintainResolution,
            Share::Balanced => DegradationPreference::Balanced,
        }
    }
}

impl CameraQuality {
    /// callQuality.ts, `cameraOptions`: LiveKit's `VideoPresets.h720` and `h1080`.
    fn size(self) -> (u32, u32) {
        match self {
            CameraQuality::P720 => (1280, 720),
            CameraQuality::P1080 => (1920, 1080),
        }
    }

    fn encoding(self) -> VideoEncoding {
        match self {
            CameraQuality::P720 => VideoEncoding { max_bitrate: 1_700_000, max_framerate: 30.0 },
            CameraQuality::P1080 => VideoEncoding { max_bitrate: 3_000_000, max_framerate: 30.0 },
        }
    }
}
