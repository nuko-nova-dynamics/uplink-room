//! The call's sound and screen over LiveKit, built with the `livekit` feature: your microphone and
//! speakers through the computer's own audio, with its echo cancellation, noise suppression and
//! gain control, and your screen. A camera's picture and a screen share's own sound need capture
//! the livekit crate doesn't have yet.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use livekit::options::{AudioEncoding, DegradationPreference, VideoCodec, VideoEncoding};
use livekit::prelude::*;
use livekit::webrtc::desktop_capturer::{
    CaptureError, DesktopCaptureSourceType, DesktopCapturer, DesktopCapturerOptions, DesktopFrame,
};
use livekit::webrtc::native::yuv_helper::argb_to_i420;
use livekit::webrtc::video_frame::{I420Buffer, VideoFrame, VideoRotation};
use livekit::webrtc::video_source::native::NativeVideoSource;
use livekit::webrtc::video_source::{RtcVideoSource, VideoResolution};
use tokio::runtime::Handle;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use super::{Share, Voice};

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

/// What the call hears from LiveKit, for the app.
pub(super) enum Heard {
    /// Who's talking now, by member id.
    Speaking(Vec<String>),
    /// LiveKit ended the connection; `for_good` when joining again wouldn't help.
    Ended { for_good: bool },
    /// The screen share stopped on its own, and why.
    ShareEnded(String),
}

pub(super) struct Settings {
    pub voice: Voice,
    pub muted: bool,
    pub deafened: bool,
    pub noise: bool,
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
            echo_cancellation: true,
            noise_suppression: settings.noise,
            auto_gain_control: speech,
            ..AudioProcessingOptions::default()
        })
        .map_err(|e| e.to_string())?;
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
    let (heard, receiver) = unbounded_channel();
    tokio::spawn(relay(events, deaf.clone(), heard.clone()));
    let media = Media { room, audio, mic, deaf, heard, runtime: Handle::current(), sharing: None };
    Ok((media, receiver))
}

/// Passes on who's talking and how the connection ended, and keeps a deafened call silent.
async fn relay(mut events: UnboundedReceiver<RoomEvent>, deaf: Arc<AtomicBool>, heard: UnboundedSender<Heard>) {
    while let Some(event) = events.recv().await {
        let said = match event {
            // A LiveKit identity is `<member>.<participation>` (convex/lib/livekit.ts).
            RoomEvent::ActiveSpeakersChanged { speakers } => Heard::Speaking(
                speakers
                    .iter()
                    .map(|p| p.identity().0.split('.').next().unwrap_or_default().to_owned())
                    .collect(),
            ),
            RoomEvent::TrackSubscribed { track: RemoteTrack::Audio(track), .. } => {
                track.rtc_track().set_enabled(!deaf.load(Ordering::Relaxed));
                continue;
            }
            RoomEvent::Disconnected { reason } => Heard::Ended { for_good: FOR_GOOD.contains(&reason) },
            _ => continue,
        };
        if heard.send(said).is_err() {
            return;
        }
    }
}

impl Media {
    pub(super) fn set_muted(&self, muted: bool) {
        if muted {
            self.mic.mute();
        } else {
            self.mic.unmute();
        }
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

    /// Starts sharing your screen at `share`, or stops with none.
    pub(super) fn share(&mut self, share: Option<Share>) {
        if let Some(stop) = self.sharing.take() {
            stop.store(true, Ordering::Relaxed);
        }
        let Some(share) = share else { return };
        let stop = Arc::new(AtomicBool::new(false));
        self.sharing = Some(stop.clone());
        self.runtime.spawn(publish_screen(self.room.clone(), share, stop, self.heard.clone()));
    }
}

impl Drop for Media {
    fn drop(&mut self) {
        self.share(None);
        let room = self.room.clone();
        self.runtime.spawn(async move {
            let _ = room.close().await;
        });
    }
}

/// Publishes your screen as callQuality.ts `sharePublish` does (VP9, simulcast, the share's
/// bitrate and what gives first), and captures it until `stop`.
async fn publish_screen(room: Arc<Room>, share: Share, stop: Arc<AtomicBool>, heard: UnboundedSender<Heard>) {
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
    let captured = tokio::task::spawn_blocking(move || capture(&source, share, &stop)).await;
    let _ = room.local_participant().unpublish_track(&publication.sid()).await;
    let problem = match captured {
        Ok(Ok(())) => return,
        Ok(Err(problem)) => problem,
        Err(e) => e.to_string(),
    };
    let _ = heard.send(Heard::ShareEnded(problem));
}

/// Captures the screen at the share's frame rate until `stop`. On macOS the system asks which
/// screen, so none is picked here; elsewhere it's the first.
fn capture(source: &NativeVideoSource, share: Share, stop: &AtomicBool) -> Result<(), String> {
    let options = DesktopCapturerOptions::new(DesktopCaptureSourceType::Screen);
    let mut capturer = DesktopCapturer::new(options).ok_or(CAPTURE_REFUSED)?;
    let screen = capturer.get_source_list().into_iter().next();
    let failed = Arc::new(AtomicBool::new(false));
    let (frames, failing) = (source.clone(), failed.clone());
    capturer.start_capture(screen, move |frame| match frame {
        Ok(frame) => send(&frames, &frame),
        Err(CaptureError::Permanent) => failing.store(true, Ordering::Relaxed),
        Err(CaptureError::Temporary) => {}
    });
    let every = Duration::from_secs_f64(1.0 / share.encoding().max_framerate);
    while !stop.load(Ordering::Relaxed) {
        if failed.load(Ordering::Relaxed) {
            return Err(CAPTURE_REFUSED.into());
        }
        capturer.capture_frame();
        std::thread::sleep(every);
    }
    Ok(())
}

/// One captured frame to the share, scaled down to fit it.
fn send(source: &NativeVideoSource, frame: &DesktopFrame) {
    let (width, height) = (frame.width(), frame.height());
    if width < 2 || height < 2 {
        return;
    }
    let mut buffer = I420Buffer::new(width as u32, height as u32);
    let (stride_y, stride_u, stride_v) = buffer.strides();
    let (y, u, v) = buffer.data_mut();
    argb_to_i420(frame.data(), frame.stride(), y, stride_y, u, stride_u, v, stride_v, width, height);
    let (fit_width, fit_height) = fit(width, height);
    let buffer = if (fit_width, fit_height) == (width, height) { buffer } else { buffer.scale(fit_width, fit_height) };
    source.capture_frame(&VideoFrame::new(VideoRotation::VideoRotation0, buffer));
}

/// A frame's size scaled down, never up, to fit the share's, keeping its shape and even.
fn fit(width: i32, height: i32) -> (i32, i32) {
    let (most_width, most_height) = SHARE_SIZE;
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
