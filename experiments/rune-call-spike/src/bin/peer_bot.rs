//! Deterministic LiveKit peer bot for verifying `rune-call-spike` end-to-end.
//! Publishes an animated 640x360@30fps video stream and a 440Hz audio tone, and subscribes
//! to every track published by the Rune spike (mic, camera, screen share video, screen share audio),
//! reporting real verified frame counts, resolutions, and RMS levels.

#[path = "../media.rs"]
mod media;

use clap::Parser;
use futures_util::StreamExt;
use livekit::options::{TrackPublishOptions, VideoCodec};
use livekit::prelude::*;
use livekit::track::{LocalAudioTrack, LocalTrack, LocalVideoTrack, RemoteTrack, TrackSource};
use livekit::webrtc::audio_frame::AudioFrame;
use livekit::webrtc::audio_source::native::NativeAudioSource;
use livekit::webrtc::audio_stream::native::NativeAudioStream;
use livekit::webrtc::prelude::{
    AudioSourceOptions, RtcAudioSource, RtcVideoSource, VideoBuffer, VideoFrame, VideoResolution,
    VideoRotation,
};
use livekit::webrtc::video_source::native::NativeVideoSource;
use livekit::webrtc::video_stream::native::NativeVideoStream;
use parking_lot::Mutex;
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

#[derive(Parser, Debug)]
struct Args {
    #[arg(long, env = "LIVEKIT_URL", default_value = "ws://127.0.0.1:7880")]
    url: String,
    #[arg(long, default_value = "uplink-rune-spike")]
    room: String,
    #[arg(long, default_value = "peer-bot")]
    identity: String,
    #[arg(long, env = "LIVEKIT_API_KEY", default_value = "devkey")]
    api_key: String,
    #[arg(long, env = "LIVEKIT_API_SECRET", default_value = "secret")]
    api_secret: String,
    #[arg(long, default_value_t = 30)]
    duration_secs: u64,
}

#[derive(Default, Debug, Clone)]
struct TrackStat {
    kind: String,
    frames: u64,
    last_res: String,
    last_rms: f32,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    let token = media::mint_dev_token(
        &args.api_key,
        &args.api_secret,
        &args.room,
        &args.identity,
        "Peer Bot",
    )?;

    let (room, mut events) = Room::connect(&args.url, &token, RoomOptions::default()).await?;
    println!("[peer-bot] connected to '{}' as '{}'", room.name(), args.identity);

    // Publish animated 640x360@30fps video.
    let video_source = NativeVideoSource::new(
        VideoResolution {
            width: 640,
            height: 360,
        },
        false,
    );
    let video_track = LocalVideoTrack::create_video_track(
        "peer-camera",
        RtcVideoSource::Native(video_source.clone()),
    );
    room.local_participant()
        .publish_track(
            LocalTrack::Video(video_track),
            TrackPublishOptions {
                source: TrackSource::Camera,
                video_codec: VideoCodec::VP8,
                ..Default::default()
            },
        )
        .await?;

    // Publish 440Hz sine wave audio.
    let audio_source = NativeAudioSource::new(AudioSourceOptions::default(), 48_000, 1, 100);
    let audio_track = LocalAudioTrack::create_audio_track(
        "peer-mic",
        RtcAudioSource::Native(audio_source.clone()),
    );
    room.local_participant()
        .publish_track(
            LocalTrack::Audio(audio_track),
            TrackPublishOptions {
                source: TrackSource::Microphone,
                ..Default::default()
            },
        )
        .await?;

    // Video producer loop (30fps).
    tokio::spawn(async move {
        let mut tick = 0u64;
        let mut interval = tokio::time::interval(Duration::from_millis(33));
        loop {
            interval.tick().await;
            let bgra = media::render_test_pattern_bgra(640, 360, tick, 0);
            let i420 = media::bgra_to_i420(&bgra, 640 * 4, 640, 360);
            video_source.capture_frame(&VideoFrame {
                rotation: VideoRotation::VideoRotation0,
                timestamp_us: (tick * 33_333) as i64,
                frame_metadata: None,
                buffer: i420,
            });
            tick += 1;
        }
    });

    // Audio producer loop (10ms frames, 440Hz gentle sine).
    tokio::spawn(async move {
        let mut phase = 0.0f32;
        let mut buf = vec![0i16; 480];
        let mut interval = tokio::time::interval(Duration::from_millis(10));
        loop {
            interval.tick().await;
            for s in &mut buf {
                *s = ((phase.sin() * 0.08) * i16::MAX as f32) as i16;
                phase += std::f32::consts::TAU * 440.0 / 48_000.0;
                if phase > std::f32::consts::TAU {
                    phase -= std::f32::consts::TAU;
                }
            }
            let frame = AudioFrame {
                data: Cow::Borrowed(&buf),
                sample_rate: 48_000,
                num_channels: 1,
                samples_per_channel: 480,
            };
            let _ = audio_source.capture_frame(&frame).await;
        }
    });

    let stats: Arc<Mutex<BTreeMap<String, TrackStat>>> = Arc::new(Mutex::new(BTreeMap::new()));
    let stats_print = stats.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(2));
        loop {
            interval.tick().await;
            let snap = stats_print.lock().clone();
            if !snap.is_empty() {
                println!("[peer-bot] received tracks: {snap:?}");
            }
        }
    });

    let deadline = tokio::time::sleep(Duration::from_secs(args.duration_secs));
    tokio::pin!(deadline);

    loop {
        tokio::select! {
            _ = &mut deadline => {
                let snap = stats.lock().clone();
                println!("PEER_BOT_FINAL_STATS {snap:?}");
                break;
            }
            Some(ev) = events.recv() => {
                if let RoomEvent::TrackSubscribed { track, publication, participant } = ev {
                    let key = format!("{}:{:?}", participant.identity(), publication.source());
                    println!("[peer-bot] subscribed to {key}");
                    match track {
                        RemoteTrack::Video(vt) => {
                            let s = stats.clone();
                            tokio::spawn(async move {
                                let mut stream = NativeVideoStream::new(vt.rtc_track());
                                while let Some(frame) = stream.next().await {
                                    let b = frame.buffer.to_i420();
                                    let mut map = s.lock();
                                    let entry = map.entry(key.clone()).or_insert_with(|| TrackStat {
                                        kind: "video".into(),
                                        ..Default::default()
                                    });
                                    entry.frames += 1;
                                    entry.last_res = format!("{}x{}", b.width(), b.height());
                                }
                            });
                        }
                        RemoteTrack::Audio(at) => {
                            let s = stats.clone();
                            tokio::spawn(async move {
                                let mut stream = NativeAudioStream::new(at.rtc_track(), 48_000, 1);
                                while let Some(frame) = stream.next().await {
                                    let rms = media::rms_i16(&frame.data);
                                    let mut map = s.lock();
                                    let entry = map.entry(key.clone()).or_insert_with(|| TrackStat {
                                        kind: "audio".into(),
                                        ..Default::default()
                                    });
                                    entry.frames += 1;
                                    entry.last_rms = rms;
                                }
                            });
                        }
                    }
                }
            }
        }
    }

    let _ = room.close().await;
    Ok(())
}
