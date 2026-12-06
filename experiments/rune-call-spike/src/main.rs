mod capture;
mod media;

use clap::Parser;
use futures_util::StreamExt;
use livekit::options::{TrackPublishOptions, VideoCodec};
use livekit::prelude::*;
use livekit::track::{LocalAudioTrack, LocalTrack, LocalVideoTrack, RemoteTrack, TrackSource};
use livekit::webrtc::audio_source::native::NativeAudioSource;
use livekit::webrtc::audio_stream::native::NativeAudioStream;
use livekit::webrtc::prelude::{AudioSourceOptions, RtcAudioSource, RtcVideoSource, VideoResolution};
use livekit::webrtc::video_source::native::NativeVideoSource;
use livekit::webrtc::video_stream::native::NativeVideoStream;
use parking_lot::Mutex;
use rune::tok::{TextStyle, type_};
use rune::{App, AppSpec, Color, Cx, El, NativeSurface, SurfaceFit, Tx, Waker, col, el, row, text};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

#[derive(Parser, Debug, Clone)]
#[command(name = "rune-call-spike", about = "Rune + LiveKit go/no-go spike")]
struct Args {
    /// LiveKit server WebSocket URL (local dev server by default).
    #[arg(long, env = "LIVEKIT_URL", default_value = "ws://127.0.0.1:7880")]
    url: String,
    /// Room name to join.
    #[arg(long, default_value = "uplink-rune-spike")]
    room: String,
    /// Participant identity.
    #[arg(long, default_value = "rune-spike")]
    identity: String,
    /// LiveKit dev API key.
    #[arg(long, env = "LIVEKIT_API_KEY", default_value = "devkey")]
    api_key: String,
    /// LiveKit dev API secret.
    #[arg(long, env = "LIVEKIT_API_SECRET", default_value = "secret")]
    api_secret: String,
    /// Use synthetic mic/camera instead of opening OS devices.
    #[arg(long, default_value_t = false)]
    synthetic: bool,
    /// Fall back to synthetic mic/camera if OS permission is denied.
    #[arg(long, default_value_t = true)]
    fallback_synthetic: bool,
    /// Auto-start macOS ScreenCaptureKit screen + system audio share on connect.
    #[arg(long, default_value_t = false)]
    auto_share: bool,
    /// Share a single window instead of the whole display when using ScreenCaptureKit.
    #[arg(long, default_value_t = false)]
    share_window: bool,
    /// Use generic device names in UI (safe for public screenshots).
    #[arg(long, default_value_t = false)]
    sanitize_ui: bool,
    /// Exit automatically after N seconds (useful for automated benchmarks).
    #[arg(long)]
    exit_after_secs: Option<u64>,
}

#[derive(Clone, Default)]
struct Telemetry {
    status: String,
    mic_status: String,
    cam_status: String,
    share_status: String,
    remote_peer: String,
    remote_res: String,
    audio_out_status: String,
    connected_ms: Option<u64>,
    first_remote_video_ms: Option<u64>,
    first_frame_ms: Option<u64>,
    rss_mib: f64,
    footprint_mib: Option<f64>,
    notes: Vec<String>,
}

struct Shared {
    t0: Instant,
    args: Args,
    telemetry: Mutex<Telemetry>,
    mic_muted: Arc<AtomicBool>,
    mic_rms_bits: Arc<AtomicU32>,
    mic_frames: Arc<AtomicU64>,
    cam_frames: Arc<AtomicU64>,
    remote_video_frames: Arc<AtomicU64>,
    remote_audio_frames: Arc<AtomicU64>,
    remote_volume_pct: Arc<AtomicU32>,
    share_active: Arc<AtomicBool>,
    share_stop: Arc<AtomicBool>,
    share_video_frames: Arc<AtomicU64>,
    share_audio_buffers: Arc<AtomicU64>,
    share_audio_rms_bits: Arc<AtomicU32>,
    stop_all: Arc<AtomicBool>,
    remote_surface: NativeSurface,
    cam_surface: NativeSurface,
    share_surface: NativeSurface,
    cmd_tx: Mutex<Option<tokio::sync::mpsc::UnboundedSender<LiveKitCmd>>>,
    waker: Mutex<Option<Waker>>,
    dirty: AtomicBool,
}

enum LiveKitCmd {
    ToggleShare,
    SetVolume(u32),
}

impl Shared {
    fn log_note(&self, msg: impl Into<String>) {
        let m = msg.into();
        println!("[spike] {m}");
        let mut t = self.telemetry.lock();
        t.notes.push(m);
        if t.notes.len() > 6 {
            t.notes.remove(0);
        }
        drop(t);
        self.wake();
    }

    fn wake(&self) {
        self.dirty.store(true, Ordering::Release);
        if let Some(w) = self.waker.lock().as_ref() {
            w();
        }
    }
}

struct SpikeApp {
    shared: Arc<Shared>,
    first_painted: bool,
}

fn setup(app: &mut SpikeApp, wake: Waker) {
    app.shared.remote_surface.set_waker(wake.clone());
    app.shared.cam_surface.set_waker(wake.clone());
    app.shared.share_surface.set_waker(wake.clone());
    *app.shared.waker.lock() = Some(wake.clone());

    // Headless Rune runs (`--snap`, `--tree`, etc.) render deterministic UI without opening live media.
    if std::env::args().any(|a| {
        matches!(
            a.as_str(),
            "--snap" | "--frames" | "--first-pixels" | "--tree" | "--trace" | "--strip"
        )
    }) {
        let mut t = app.shared.telemetry.lock();
        t.status = "Headless snapshot mode".into();
        let bgra = media::render_test_pattern_bgra(640, 360, 12, 0);
        let _ = media::push_bgra_to_surface(&app.shared.remote_surface, 640, 360, bgra, 1);
        return;
    }

    // Periodic memory + UI refresh ticker (4 Hz).
    let shared_mem = app.shared.clone();
    std::thread::spawn(move || {
        while !shared_mem.stop_all.load(Ordering::Relaxed) {
            let (rss, phys) = media::memory_mib();
            {
                let mut t = shared_mem.telemetry.lock();
                t.rss_mib = rss;
                t.footprint_mib = phys;
            }
            shared_mem.wake();
            std::thread::sleep(Duration::from_millis(250));
        }
    });

    // Optional timed exit for automated benchmarks.
    if let Some(secs) = app.shared.args.exit_after_secs {
        let shared_exit = app.shared.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(secs));
            let (rss, phys) = media::memory_mib();
            let t = shared_exit.telemetry.lock().clone();
            println!(
                "BENCH SUMMARY first_frame_ms={:?} connected_ms={:?} first_remote_video_ms={:?} rss_mib={:.1} footprint_mib={:?} mic_frames={} cam_frames={} remote_video={} remote_audio={} share_video={} share_audio={}",
                t.first_frame_ms,
                t.connected_ms,
                t.first_remote_video_ms,
                rss,
                phys.map(|p| (p * 10.0).round() / 10.0),
                shared_exit.mic_frames.load(Ordering::Relaxed),
                shared_exit.cam_frames.load(Ordering::Relaxed),
                shared_exit.remote_video_frames.load(Ordering::Relaxed),
                shared_exit.remote_audio_frames.load(Ordering::Relaxed),
                shared_exit.share_video_frames.load(Ordering::Relaxed),
                shared_exit.share_audio_buffers.load(Ordering::Relaxed),
            );
            shared_exit.stop_all.store(true, Ordering::Relaxed);
            std::process::exit(0);
        });
    }

    // Background Tokio runtime for LiveKit room + audio/video streams.
    let shared_lk = app.shared.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        rt.block_on(run_livekit(shared_lk));
    });
}

async fn run_livekit(shared: Arc<Shared>) {
    let args = shared.args.clone();
    let token = match media::mint_dev_token(
        &args.api_key,
        &args.api_secret,
        &args.room,
        &args.identity,
        "Rune Spike",
    ) {
        Ok(t) => t,
        Err(e) => {
            shared.log_note(format!("Token error: {e}"));
            return;
        }
    };

    {
        let mut t = shared.telemetry.lock();
        t.status = format!("Connecting to {} ...", args.url);
    }
    shared.wake();

    let (room, mut events) = match Room::connect(&args.url, &token, RoomOptions::default()).await {
        Ok(pair) => pair,
        Err(e) => {
            let mut t = shared.telemetry.lock();
            t.status = format!("Connect failed: {e}");
            drop(t);
            shared.log_note(format!("LiveKit connect failed: {e}"));
            return;
        }
    };
    let room = Arc::new(room);
    let connected_ms = shared.t0.elapsed().as_millis() as u64;
    println!("BENCH room_connected_ms={connected_ms}");
    {
        let mut t = shared.telemetry.lock();
        t.status = format!("Connected to #{} ({})", room.name(), args.identity);
        t.connected_ms = Some(connected_ms);
    }
    shared.log_note(format!("Joined LiveKit room '{}' in {connected_ms} ms", room.name()));

    // Start remote audio output player (with 0-200% volume boost).
    let sanitize_ui = args.sanitize_ui;
    let player = match capture::RemoteAudioPlayer::start(shared.remote_volume_pct.clone()) {
        Ok(p) => {
            let dev = if sanitize_ui { "System Default Output" } else { &p.device_name };
            let mut t = shared.telemetry.lock();
            t.audio_out_status = format!("Speaker: {dev} ({} Hz, {}ch)", p.sample_rate, p.channels);
            Some(Arc::new(p))
        }
        Err(e) => {
            let mut t = shared.telemetry.lock();
            t.audio_out_status = format!("Speaker unavailable: {e}");
            None
        }
    };
    shared.wake();

    // 1 & 2. Publish microphone and camera concurrently so slow device opens never delay subscribing to remote tracks.
    {
        let room_pub = room.clone();
        let shared_pub = shared.clone();
        let args_pub = args.clone();
        tokio::spawn(async move {
            let mic_source = NativeAudioSource::new(
                AudioSourceOptions {
                    echo_cancellation: true,
                    noise_suppression: true,
                    auto_gain_control: true,
                },
                48_000,
                1,
                100,
            );
            let mic_track = LocalAudioTrack::create_audio_track(
                "microphone",
                RtcAudioSource::Native(mic_source.clone()),
            );
            if let Ok(_) = room_pub
                .local_participant()
                .publish_track(
                    LocalTrack::Audio(mic_track),
                    TrackPublishOptions {
                        source: TrackSource::Microphone,
                        ..Default::default()
                    },
                )
                .await
            {
                let rt = tokio::runtime::Handle::current();
                let sp = shared_pub.clone();
                let synthetic = args_pub.synthetic;
                let fallback = args_pub.fallback_synthetic;
                let res = tokio::task::spawn_blocking(move || {
                    capture::start_mic_publisher(
                        mic_source,
                        sp.mic_muted.clone(),
                        sp.mic_rms_bits.clone(),
                        sp.mic_frames.clone(),
                        sp.stop_all.clone(),
                        synthetic,
                        fallback,
                        rt,
                    )
                })
                .await;
                match res {
                    Ok(Ok(label)) => {
                        let shown = if args_pub.sanitize_ui && label.starts_with("Real mic") {
                            "Real mic (CoreAudio)".to_string()
                        } else {
                            label.clone()
                        };
                        shared_pub.telemetry.lock().mic_status = shown.clone();
                        shared_pub.log_note(format!("Published mic: {shown}"));
                    }
                    Ok(Err(e)) => {
                        shared_pub.telemetry.lock().mic_status = format!("Mic error: {e}");
                        shared_pub.log_note(format!("Mic capture error: {e}"));
                    }
                    Err(e) => {
                        shared_pub.log_note(format!("Mic task join error: {e}"));
                    }
                }
            }
        });
    }

    {
        let room_pub = room.clone();
        let shared_pub = shared.clone();
        let args_pub = args.clone();
        tokio::spawn(async move {
            let cam_source = NativeVideoSource::new(
                VideoResolution {
                    width: 640,
                    height: 360,
                },
                false,
            );
            let cam_track = LocalVideoTrack::create_video_track(
                "camera",
                RtcVideoSource::Native(cam_source.clone()),
            );
            if let Ok(_) = room_pub
                .local_participant()
                .publish_track(
                    LocalTrack::Video(cam_track),
                    TrackPublishOptions {
                        source: TrackSource::Camera,
                        video_codec: VideoCodec::VP8,
                        ..Default::default()
                    },
                )
                .await
            {
                let sp = shared_pub.clone();
                let synthetic = args_pub.synthetic;
                let fallback = args_pub.fallback_synthetic;
                let res = tokio::task::spawn_blocking(move || {
                    capture::start_camera_publisher(
                        cam_source,
                        sp.cam_surface.clone(),
                        sp.cam_frames.clone(),
                        sp.stop_all.clone(),
                        synthetic,
                        fallback,
                    )
                })
                .await;
                match res {
                    Ok(Ok(label)) => {
                        let shown = if args_pub.sanitize_ui && label.starts_with("Real camera") {
                            "Real camera (AVFoundation)".to_string()
                        } else {
                            label.clone()
                        };
                        shared_pub.telemetry.lock().cam_status = shown.clone();
                        shared_pub.log_note(format!("Published camera: {shown}"));
                    }
                    Ok(Err(e)) => {
                        shared_pub.telemetry.lock().cam_status = format!("Camera error: {e}");
                        shared_pub.log_note(format!("Camera error: {e}"));
                    }
                    Err(e) => {
                        shared_pub.log_note(format!("Camera task join error: {e}"));
                    }
                }
            }
        });
    }

    // Command channel for UI interactions (Start/Stop screen share, Volume).
    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel::<LiveKitCmd>();
    *shared.cmd_tx.lock() = Some(cmd_tx.clone());
    if args.auto_share {
        let _ = cmd_tx.send(LiveKitCmd::ToggleShare);
    }

    let mut share_video_pub: Option<TrackSid> = None;
    let mut share_audio_pub: Option<TrackSid> = None;

    loop {
        tokio::select! {
            Some(cmd) = cmd_rx.recv() => {
                match cmd {
                    LiveKitCmd::SetVolume(pct) => {
                        shared.remote_volume_pct.store(pct.min(200), Ordering::Relaxed);
                        if let Some(p) = &player {
                            p.set_volume_pct(pct);
                        }
                        shared.wake();
                    }
                    LiveKitCmd::ToggleShare => {
                        if shared.share_active.load(Ordering::Relaxed) {
                            shared.share_stop.store(true, Ordering::Relaxed);
                            shared.share_active.store(false, Ordering::Relaxed);
                            if let Some(sid) = share_video_pub.take() {
                                let _ = room.local_participant().unpublish_track(&sid).await;
                            }
                            if let Some(sid) = share_audio_pub.take() {
                                let _ = room.local_participant().unpublish_track(&sid).await;
                            }
                            shared.telemetry.lock().share_status = "Screen share stopped".into();
                            shared.log_note("Stopped screen share");
                        } else {
                            #[cfg(target_os = "macos")]
                            {
                                shared.share_stop.store(false, Ordering::Relaxed);
                                let share_vid_src = NativeVideoSource::new(
                                    VideoResolution { width: 1280, height: 720 },
                                    true,
                                );
                                let share_aud_src = NativeAudioSource::new(
                                    AudioSourceOptions {
                                        echo_cancellation: false,
                                        noise_suppression: false,
                                        auto_gain_control: false,
                                    },
                                    48_000,
                                    2,
                                    100,
                                );
                                match capture::start_macos_screenshare(
                                    share_vid_src.clone(),
                                    share_aud_src.clone(),
                                    shared.share_surface.clone(),
                                    shared.share_video_frames.clone(),
                                    shared.share_audio_buffers.clone(),
                                    shared.share_audio_rms_bits.clone(),
                                    shared.share_stop.clone(),
                                    args.share_window,
                                    tokio::runtime::Handle::current(),
                                ) {
                                    Ok(label) => {
                                        let vid_track = LocalVideoTrack::create_video_track(
                                            "screen_video",
                                            RtcVideoSource::Native(share_vid_src),
                                        );
                                        let aud_track = LocalAudioTrack::create_audio_track(
                                            "screen_audio",
                                            RtcAudioSource::Native(share_aud_src),
                                        );
                                        if let Ok(p) = room.local_participant().publish_track(
                                            LocalTrack::Video(vid_track),
                                            TrackPublishOptions {
                                                source: TrackSource::Screenshare,
                                                video_codec: VideoCodec::VP9,
                                                ..Default::default()
                                            },
                                        ).await {
                                            share_video_pub = Some(p.sid());
                                        }
                                        if let Ok(p) = room.local_participant().publish_track(
                                            LocalTrack::Audio(aud_track),
                                            TrackPublishOptions {
                                                source: TrackSource::ScreenshareAudio,
                                                dtx: false,
                                                red: false,
                                                ..Default::default()
                                            },
                                        ).await {
                                            share_audio_pub = Some(p.sid());
                                        }
                                        shared.share_active.store(true, Ordering::Relaxed);
                                        shared.telemetry.lock().share_status = label.clone();
                                        shared.log_note(format!("Started screen share: {label}"));
                                    }
                                    Err(e) => {
                                        shared.telemetry.lock().share_status = format!("Share failed: {e}");
                                        shared.log_note(format!("ScreenCaptureKit failed: {e}"));
                                    }
                                }
                            }
                            #[cfg(not(target_os = "macos"))]
                            {
                                shared.telemetry.lock().share_status = "ScreenCaptureKit is macOS-only".into();
                            }
                        }
                    }
                }
            }
            Some(event) = events.recv() => {
                match event {
                    RoomEvent::ParticipantConnected(p) => {
                        shared.log_note(format!("Peer joined: {}", p.identity()));
                    }
                    RoomEvent::TrackSubscribed { track, publication, participant } => {
                        match track {
                            RemoteTrack::Video(video_track) => {
                                let peer = participant.identity().to_string();
                                shared.log_note(format!("Subscribed remote video from {peer} ({:?})", publication.source()));
                                shared.telemetry.lock().remote_peer = peer;
                                let shared_v = shared.clone();
                                tokio::spawn(async move {
                                    let mut stream = NativeVideoStream::new(video_track.rtc_track());
                                    let mut id = 1u64;
                                    while let Some(frame) = stream.next().await {
                                        let i420 = frame.buffer.to_i420();
                                        let (w, h, bgra) = media::i420_to_bgra(&i420);
                                        let _ = media::push_bgra_to_surface(&shared_v.remote_surface, w, h, bgra, id);
                                        let prev = shared_v.remote_video_frames.fetch_add(1, Ordering::Relaxed);
                                        if prev == 0 {
                                            let ms = shared_v.t0.elapsed().as_millis() as u64;
                                            println!("BENCH first_remote_video_ms={ms} resolution={w}x{h}");
                                            let mut t = shared_v.telemetry.lock();
                                            t.first_remote_video_ms = Some(ms);
                                            t.remote_res = format!("{w}x{h}");
                                            drop(t);
                                            shared_v.wake();
                                        }
                                        id += 1;
                                    }
                                });
                            }
                            RemoteTrack::Audio(audio_track) => {
                                let peer = participant.identity().to_string();
                                shared.log_note(format!("Subscribed remote audio from {peer} ({:?})", publication.source()));
                                let shared_a = shared.clone();
                                let player_a = player.clone();
                                tokio::spawn(async move {
                                    let mut stream = NativeAudioStream::new(audio_track.rtc_track(), 48_000, 1);
                                    while let Some(frame) = stream.next().await {
                                        if let Some(p) = &player_a {
                                            p.push_mono_i16(frame.sample_rate, &frame.data);
                                        }
                                        shared_a.remote_audio_frames.fetch_add(1, Ordering::Relaxed);
                                    }
                                });
                            }
                        }
                    }
                    RoomEvent::Disconnected { reason } => {
                        shared.log_note(format!("Disconnected: {reason:?}"));
                        break;
                    }
                    _ => {}
                }
            }
            else => break,
        }
    }
}

fn c_hex(hex: u32) -> Color {
    rune::color::hex(&format!("#{hex:06x}")).unwrap_or(Color::WHITE)
}

fn ts(size: f32, weight: f32) -> TextStyle {
    TextStyle {
        size,
        weight,
        ..type_::BODY
    }
}

fn tile(title: &str, subtitle: &str, surface: &NativeSurface, accent: Color, key: &str) -> El {
    let raised = c_hex(0x1F1F1F);
    let line = c_hex(0x2C2C2C);
    let txt = c_hex(0xECECEC);
    let muted = c_hex(0xA1A1A1);

    col()
        .key(key)
        .grow(1.0)
        .gap(8.0)
        .padding(12.0)
        .radius(14.0)
        .fill(raised)
        .border(1.0, line)
        .child(
            row()
                .justify_between()
                .items_center()
                .child(
                    row()
                        .gap(8.0)
                        .items_center()
                        .child(el().size(8.0, 8.0).radius(4.0).fill(accent))
                        .child(text(title).font(ts(13.0, 600.0)).color(txt)),
                )
                .child(text(subtitle).font(ts(12.0, 400.0)).color(muted)),
        )
        .child(
            el().key(format!("{key}-video"))
                .w_full()
                .h(220.0)
                .radius(10.0)
                .fill(c_hex(0x0E0E0E))
                .native_surface(surface, SurfaceFit::Fit),
        )
}

fn pill_btn(label: &str, active: bool, key: &str, on_click: impl Fn(&mut SpikeApp) + 'static) -> El {
    let bg = if active { c_hex(0xECECEC) } else { c_hex(0x262626) };
    let fg = if active { c_hex(0x121212) } else { c_hex(0xECECEC) };
    el().key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .px(14.0)
        .h(32.0)
        .radius(16.0)
        .fill(bg)
        .center()
        .on_press(on_click)
        .child(text(label).font(ts(13.0, 500.0)).color(fg))
}

fn view(app: &SpikeApp, _cx: &mut Cx<SpikeApp>) -> El {
    if !app.first_painted {
        let ms = app.shared.t0.elapsed().as_millis() as u64;
        let mut t = app.shared.telemetry.lock();
        if t.first_frame_ms.is_none() {
            t.first_frame_ms = Some(ms);
            println!("BENCH startup_first_frame_ms={ms}");
        }
    }

    let t = app.shared.telemetry.lock().clone();
    let muted = app.shared.mic_muted.load(Ordering::Relaxed);
    let mic_rms = f32::from_bits(app.shared.mic_rms_bits.load(Ordering::Relaxed));
    let mic_frames = app.shared.mic_frames.load(Ordering::Relaxed);
    let cam_frames = app.shared.cam_frames.load(Ordering::Relaxed);
    let rem_vid = app.shared.remote_video_frames.load(Ordering::Relaxed);
    let rem_aud = app.shared.remote_audio_frames.load(Ordering::Relaxed);
    let vol_pct = app.shared.remote_volume_pct.load(Ordering::Relaxed);
    let share_on = app.shared.share_active.load(Ordering::Relaxed);
    let share_vid = app.shared.share_video_frames.load(Ordering::Relaxed);
    let share_aud = app.shared.share_audio_buffers.load(Ordering::Relaxed);
    let share_rms = f32::from_bits(app.shared.share_audio_rms_bits.load(Ordering::Relaxed));

    let ground = c_hex(0x121212);
    let raised = c_hex(0x1F1F1F);
    let line = c_hex(0x2C2C2C);
    let txt = c_hex(0xECECEC);
    let muted_c = c_hex(0xA1A1A1);
    let green = c_hex(0x3ECF8E);
    let amber = c_hex(0xF0A73A);

    let mem_str = match t.footprint_mib {
        Some(fp) => format!("RSS {:.1} MiB · Foot {:.1} MiB", t.rss_mib, fp),
        None => format!("RSS {:.1} MiB", t.rss_mib),
    };
    let boot_str = format!(
        "Frame {} ms · Join {} ms",
        t.first_frame_ms.map(|v| v.to_string()).unwrap_or_else(|| "…".into()),
        t.connected_ms.map(|v| v.to_string()).unwrap_or_else(|| "…".into()),
    );

    let header = row()
        .key("header")
        .w_full()
        .h(52.0)
        .pl(84.0)
        .pr(18.0)
        .justify_between()
        .items_center()
        .child(
            row()
                .gap(10.0)
                .items_center()
                .child(el().size(10.0, 10.0).radius(5.0).fill(if t.connected_ms.is_some() { green } else { amber }))
                .child(text("Uplink Room · Rune Call Spike").font(ts(14.0, 600.0)).color(txt))
                .child(text(t.status.clone()).font(ts(12.0, 400.0)).color(muted_c)),
        )
        .child(
            row()
                .gap(12.0)
                .items_center()
                .child(text(boot_str).font(ts(12.0, 400.0)).color(muted_c))
                .child(
                    el().px(10.0)
                        .h(24.0)
                        .radius(12.0)
                        .fill(raised)
                        .border(1.0, line)
                        .center()
                        .child(text(mem_str).font(ts(12.0, 400.0)).color(txt)),
                ),
        );

    let remote_sub = if rem_vid > 0 {
        format!("{} · {} · {} frames · {} aud", t.remote_peer, t.remote_res, rem_vid, rem_aud)
    } else {
        format!("Waiting for peer… ({} aud)", rem_aud)
    };
    let cam_sub = format!("{} · {} frames", t.cam_status, cam_frames);
    let share_sub = format!(
        "{} · {}v / {}a (rms {:.2})",
        if t.share_status.is_empty() { "Idle" } else { &t.share_status },
        share_vid,
        share_aud,
        share_rms,
    );

    let tiles = row()
        .key("stage")
        .w_full()
        .px(18.0)
        .gap(12.0)
        .child(tile("Remote Video", &remote_sub, &app.shared.remote_surface, green, "remote"))
        .child(tile("Local Camera", &cam_sub, &app.shared.cam_surface, c_hex(0x6CB2FF), "camera"))
        .child(tile(
            "Screen Share + System Audio",
            &share_sub,
            &app.shared.share_surface,
            if share_on { green } else { amber },
            "screen",
        ));

    // Mic meter bar + controls
    let meter_w = (mic_rms * 140.0).clamp(2.0, 140.0);
    let controls = row()
        .key("controls")
        .w_full()
        .px(18.0)
        .py(12.0)
        .gap(10.0)
        .items_center()
        .justify_between()
        .child(
            row()
                .gap(10.0)
                .items_center()
                .child(pill_btn(
                    if muted { "Unmute Mic" } else { "Mute Mic" },
                    !muted,
                    "btn-mute",
                    |s| {
                        let was = s.shared.mic_muted.load(Ordering::Relaxed);
                        s.shared.mic_muted.store(!was, Ordering::Relaxed);
                    },
                ))
                .child(pill_btn(
                    if share_on { "Stop Screen Share" } else { "Share Screen + Audio" },
                    share_on,
                    "btn-share",
                    |s| {
                        if let Some(tx) = s.shared.cmd_tx.lock().as_ref() {
                            let _ = tx.send(LiveKitCmd::ToggleShare);
                        }
                    },
                ))
                .child(
                    row()
                        .gap(6.0)
                        .items_center()
                        .child(text(format!("Mic: {} ({mic_frames}f)", t.mic_status)).font(ts(12.0, 400.0)).color(muted_c))
                        .child(
                            el().size(140.0, 6.0)
                                .radius(3.0)
                                .fill(c_hex(0x262626))
                                .child(el().size(meter_w, 6.0).radius(3.0).fill(if muted { amber } else { green })),
                        ),
                ),
        )
        .child(
            row()
                .gap(6.0)
                .items_center()
                .child(text(format!("Peer Volume: {vol_pct}%")).font(ts(12.0, 400.0)).color(muted_c))
                .child(pill_btn("0%", vol_pct == 0, "vol-0", |s| {
                    if let Some(tx) = s.shared.cmd_tx.lock().as_ref() {
                        let _ = tx.send(LiveKitCmd::SetVolume(0));
                    }
                }))
                .child(pill_btn("100%", vol_pct == 100, "vol-100", |s| {
                    if let Some(tx) = s.shared.cmd_tx.lock().as_ref() {
                        let _ = tx.send(LiveKitCmd::SetVolume(100));
                    }
                }))
                .child(pill_btn("200%", vol_pct == 200, "vol-200", |s| {
                    if let Some(tx) = s.shared.cmd_tx.lock().as_ref() {
                        let _ = tx.send(LiveKitCmd::SetVolume(200));
                    }
                })),
        );

    let log_box = col()
        .key("logs")
        .w_full()
        .px(18.0)
        .pb(16.0)
        .gap(4.0)
        .child(text(t.audio_out_status.clone()).font(ts(12.0, 400.0)).color(muted_c))
        .children(
            t.notes
                .iter()
                .enumerate()
                .map(|(i, line)| text(line.clone()).key(format!("log-{i}")).font(ts(11.0, 400.0)).color(c_hex(0x8C8C8C))),
        );

    col()
        .key("root")
        .w_full()
        .h_full()
        .fill(ground)
        .gap(8.0)
        .child(header)
        .child(tiles)
        .child(controls)
        .child(log_box)
}

static GLOBAL_SHARED: OnceLock<Arc<Shared>> = OnceLock::new();

fn poll_spike(app: &mut SpikeApp, _dt: f64, _tx: &mut Tx) -> bool {
    app.shared.dirty.swap(false, Ordering::AcqRel)
}

fn init_state() -> SpikeApp {
    SpikeApp {
        shared: GLOBAL_SHARED.get().expect("GLOBAL_SHARED initialized").clone(),
        first_painted: false,
    }
}

fn main() {
    let t0 = Instant::now();
    // Filter out Rune's built-in headless CLI flags if passed so clap doesn't choke on them.
    let raw_args: Vec<String> = std::env::args().collect();
    let is_rune_headless = raw_args.iter().any(|a| {
        matches!(
            a.as_str(),
            "--snap" | "--frames" | "--first-pixels" | "--tree" | "--trace" | "--strip"
        )
    });
    let args = if is_rune_headless {
        Args::parse_from(["rune-call-spike"])
    } else {
        Args::parse()
    };

    let shared = Arc::new(Shared {
        t0,
        args,
        telemetry: Mutex::new(Telemetry {
            status: "Starting…".into(),
            mic_status: "Pending".into(),
            cam_status: "Pending".into(),
            share_status: "Idle".into(),
            audio_out_status: "Initializing speaker…".into(),
            ..Default::default()
        }),
        mic_muted: Arc::new(AtomicBool::new(false)),
        mic_rms_bits: Arc::new(AtomicU32::new(0)),
        mic_frames: Arc::new(AtomicU64::new(0)),
        cam_frames: Arc::new(AtomicU64::new(0)),
        remote_video_frames: Arc::new(AtomicU64::new(0)),
        remote_audio_frames: Arc::new(AtomicU64::new(0)),
        remote_volume_pct: Arc::new(AtomicU32::new(100)),
        share_active: Arc::new(AtomicBool::new(false)),
        share_stop: Arc::new(AtomicBool::new(false)),
        share_video_frames: Arc::new(AtomicU64::new(0)),
        share_audio_buffers: Arc::new(AtomicU64::new(0)),
        share_audio_rms_bits: Arc::new(AtomicU32::new(0)),
        stop_all: Arc::new(AtomicBool::new(false)),
        remote_surface: NativeSurface::new(),
        cam_surface: NativeSurface::new(),
        share_surface: NativeSurface::new(),
        cmd_tx: Mutex::new(None),
        waker: Mutex::new(None),
        dirty: AtomicBool::new(true),
    });

    let _ = GLOBAL_SHARED.set(shared);
    let app = App::new(AppSpec {
        setup: Some(setup),
        poll: Some(poll_spike),
        ..AppSpec::new(
            "Uplink Room — Rune Call Spike",
            (1140.0, 500.0),
            init_state,
            view,
        )
    })
    .on_window(|w| {
        if let Some(num) = w.window_number() {
            println!("WINDOW_ID={num}");
        }
    });
    app.run();
}
