use crate::media::{bgra_to_i420, push_bgra_to_surface, render_test_pattern_bgra, rms_i16};
use anyhow::{anyhow, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use livekit::webrtc::audio_frame::AudioFrame;
use livekit::webrtc::audio_source::native::NativeAudioSource;
use livekit::webrtc::native::apm::AudioProcessingModule;
use livekit::webrtc::prelude::{VideoFrame, VideoRotation};
use livekit::webrtc::video_source::native::NativeVideoSource;
use parking_lot::Mutex;
use rune::NativeSurface;
use std::borrow::Cow;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Shared ring buffer for remote audio playback with controllable gain (0..=200%).
pub struct RemoteAudioPlayer {
    queue: Arc<Mutex<VecDeque<f32>>>,
    volume_pct: Arc<AtomicU32>,
    _stream: Option<cpal::Stream>,
    pub device_name: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub played_frames: Arc<AtomicU64>,
}

impl RemoteAudioPlayer {
    pub fn start(volume_pct: Arc<AtomicU32>) -> Result<Self> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| anyhow!("no default audio output device"))?;
        let device_name = device
            .description()
            .map(|d| d.name().to_string())
            .unwrap_or_else(|_| "Default Speaker".into());
        let supported = device.default_output_config()?;
        let sample_rate = supported.sample_rate();
        let channels = supported.channels();
        let config: cpal::StreamConfig = supported.clone().into();
        let queue: Arc<Mutex<VecDeque<f32>>> = Arc::new(Mutex::new(VecDeque::with_capacity(48_000)));
        let q_cb = queue.clone();
        let vol_cb = volume_pct.clone();
        let played = Arc::new(AtomicU64::new(0));
        let played_cb = played.clone();

        let stream = match supported.sample_format() {
            cpal::SampleFormat::F32 => device.build_output_stream(
                config,
                move |data: &mut [f32], _| {
                    let gain = vol_cb.load(Ordering::Relaxed) as f32 / 100.0;
                    let mut q = q_cb.lock();
                    for sample in data.iter_mut() {
                        let raw = q.pop_front().unwrap_or(0.0);
                        // Soft-clip boost above 100% (up to 200% per-person volume)
                        let boosted = (raw * gain).clamp(-1.0, 1.0);
                        *sample = boosted;
                    }
                    played_cb.fetch_add((data.len() / channels.max(1) as usize) as u64, Ordering::Relaxed);
                },
                |err| eprintln!("[audio-out] stream error: {err}"),
                None,
            )?,
            cpal::SampleFormat::I16 => device.build_output_stream(
                config,
                move |data: &mut [i16], _| {
                    let gain = vol_cb.load(Ordering::Relaxed) as f32 / 100.0;
                    let mut q = q_cb.lock();
                    for sample in data.iter_mut() {
                        let raw = q.pop_front().unwrap_or(0.0);
                        let boosted = (raw * gain).clamp(-1.0, 1.0);
                        *sample = (boosted * i16::MAX as f32) as i16;
                    }
                    played_cb.fetch_add((data.len() / channels.max(1) as usize) as u64, Ordering::Relaxed);
                },
                |err| eprintln!("[audio-out] stream error: {err}"),
                None,
            )?,
            other => return Err(anyhow!("unsupported output sample format: {other:?}")),
        };
        stream.play()?;

        Ok(Self {
            queue,
            volume_pct,
            _stream: Some(stream),
            device_name,
            sample_rate,
            channels,
            played_frames: played,
        })
    }

    /// Push mono 48kHz i16 samples from LiveKit into the output ring buffer (resampling / duplicating channels).
    pub fn push_mono_i16(&self, src_rate: u32, samples: &[i16]) {
        let mut q = self.queue.lock();
        // Bound latency to ~250ms.
        let max_samples = (self.sample_rate as usize * self.channels as usize) / 4;
        if q.len() > max_samples {
            let drop_n = q.len() - max_samples / 2;
            q.drain(..drop_n);
        }
        let ratio = src_rate as f64 / self.sample_rate.max(1) as f64;
        let out_frames = ((samples.len() as f64) / ratio).round() as usize;
        for i in 0..out_frames {
            let src_idx = ((i as f64) * ratio) as usize;
            let s = samples.get(src_idx).copied().unwrap_or(0) as f32 / 32768.0;
            for _ in 0..self.channels {
                q.push_back(s);
            }
        }
    }

    pub fn set_volume_pct(&self, pct: u32) {
        self.volume_pct.store(pct.min(200), Ordering::Relaxed);
    }
}

/// Start microphone capture via `cpal` (CoreAudio on macOS), feeding 10ms 48kHz mono frames through
/// WebRTC's `AudioProcessingModule` (NS/AGC/HPF) into LiveKit's `NativeAudioSource`.
/// If `synthetic_only` is true or hardware capture fails and `allow_fallback` is true, publishes a
/// gentle 330Hz tone instead so end-to-end LiveKit audio publishing is still verified.
pub fn start_mic_publisher(
    source: NativeAudioSource,
    muted: Arc<AtomicBool>,
    rms_bits: Arc<AtomicU32>,
    frames_sent: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    synthetic_only: bool,
    allow_fallback: bool,
    rt: tokio::runtime::Handle,
) -> Result<String> {
    if !synthetic_only {
        match try_start_real_mic(
            source.clone(),
            muted.clone(),
            rms_bits.clone(),
            frames_sent.clone(),
            stop.clone(),
            rt.clone(),
        ) {
            Ok(name) => return Ok(format!("Real mic ({name})")),
            Err(err) if !allow_fallback => return Err(err),
            Err(err) => {
                eprintln!("[mic] real mic unavailable ({err}), falling back to synthetic mic");
            }
        }
    }

    // Synthetic mic publisher (10ms frames at 48kHz mono).
    std::thread::spawn(move || {
        let mut phase = 0.0f32;
        let mut buf = vec![0i16; 480];
        let mut apm = AudioProcessingModule::new(false, true, true, true);
        while !stop.load(Ordering::Relaxed) {
            let is_muted = muted.load(Ordering::Relaxed);
            for s in &mut buf {
                if is_muted {
                    *s = 0;
                } else {
                    *s = ((phase.sin() * 0.12) * i16::MAX as f32) as i16;
                    phase += std::f32::consts::TAU * 330.0 / 48_000.0;
                    if phase > std::f32::consts::TAU {
                        phase -= std::f32::consts::TAU;
                    }
                }
            }
            let _ = apm.process_stream(&mut buf, 48_000, 1);
            rms_bits.store(rms_i16(&buf).to_bits(), Ordering::Relaxed);
            let frame = AudioFrame {
                data: Cow::Borrowed(&buf),
                sample_rate: 48_000,
                num_channels: 1,
                samples_per_channel: 480,
            };
            let _ = rt.block_on(source.capture_frame(&frame));
            frames_sent.fetch_add(1, Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(10));
        }
    });
    Ok("Synthetic mic (330Hz + WebRTC APM)".to_string())
}

fn try_start_real_mic(
    source: NativeAudioSource,
    muted: Arc<AtomicBool>,
    rms_bits: Arc<AtomicU32>,
    frames_sent: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    rt: tokio::runtime::Handle,
) -> Result<String> {
    let host = cpal::default_host();
    let device = host
        .default_input_device()
        .ok_or_else(|| anyhow!("no default microphone device"))?;
    let name = device
        .description()
        .map(|d| d.name().to_string())
        .unwrap_or_else(|_| "Default Mic".into());
    let supported = device.default_input_config()?;
    let in_rate = supported.sample_rate();
    let in_ch = supported.channels() as usize;
    let config: cpal::StreamConfig = supported.clone().into();
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Vec<i16>>(64);

    // Consumer task: accumulates into exact 10ms (480-sample) 48kHz mono chunks, runs WebRTC APM, publishes to LiveKit.
    let source_task = source.clone();
    let muted_task = muted.clone();
    let rms_task = rms_bits.clone();
    let frames_task = frames_sent.clone();
    let stop_task = stop.clone();
    rt.spawn(async move {
        let mut accum: Vec<i16> = Vec::with_capacity(1920);
        let mut apm = AudioProcessingModule::new(false, true, true, true);
        while let Some(chunk) = rx.recv().await {
            if stop_task.load(Ordering::Relaxed) {
                break;
            }
            // Resample mono chunk to 48kHz if device rate differs.
            if in_rate == 48_000 {
                accum.extend_from_slice(&chunk);
            } else {
                let ratio = in_rate as f64 / 48_000.0;
                let out_len = ((chunk.len() as f64) / ratio).round() as usize;
                for i in 0..out_len {
                    let idx = ((i as f64) * ratio) as usize;
                    accum.push(chunk.get(idx).copied().unwrap_or(0));
                }
            }
            while accum.len() >= 480 {
                let mut frame_buf: Vec<i16> = accum.drain(..480).collect();
                if muted_task.load(Ordering::Relaxed) {
                    frame_buf.fill(0);
                } else {
                    let _ = apm.process_stream(&mut frame_buf, 48_000, 1);
                }
                rms_task.store(rms_i16(&frame_buf).to_bits(), Ordering::Relaxed);
                let frame = AudioFrame {
                    data: Cow::Borrowed(&frame_buf),
                    sample_rate: 48_000,
                    num_channels: 1,
                    samples_per_channel: 480,
                };
                if source_task.capture_frame(&frame).await.is_ok() {
                    frames_task.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    });

    // Keep the cpal::Stream alive on a dedicated thread until `stop` is signaled.
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<()>>();
    std::thread::spawn(move || {
        let build: Result<cpal::Stream, String> = match supported.sample_format() {
            cpal::SampleFormat::F32 => device
                .build_input_stream(
                    config,
                    move |data: &[f32], _| {
                        let mono: Vec<i16> = data
                            .chunks(in_ch.max(1))
                            .map(|c| (c[0].clamp(-1.0, 1.0) * i16::MAX as f32) as i16)
                            .collect();
                        let _ = tx.try_send(mono);
                    },
                    |err| eprintln!("[mic] input stream error: {err}"),
                    None,
                )
                .map_err(|e| e.to_string()),
            cpal::SampleFormat::I16 => device
                .build_input_stream(
                    config,
                    move |data: &[i16], _| {
                        let mono: Vec<i16> = data.chunks(in_ch.max(1)).map(|c| c[0]).collect();
                        let _ = tx.try_send(mono);
                    },
                    |err| eprintln!("[mic] input stream error: {err}"),
                    None,
                )
                .map_err(|e| e.to_string()),
            other => Err(format!("unsupported mic sample format: {other:?}")),
        };
        match build {
            Ok(stream) => {
                if let Err(e) = stream.play() {
                    let _ = ready_tx.send(Err(anyhow!("mic play failed: {e}")));
                    return;
                }
                let _ = ready_tx.send(Ok(()));
                while !stop.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(50));
                }
                drop(stream);
            }
            Err(e) => {
                let _ = ready_tx.send(Err(anyhow!("mic build failed: {e}")));
            }
        }
    });

    ready_rx
        .recv_timeout(Duration::from_secs(3))
        .map_err(|_| anyhow!("mic startup timed out"))??;
    Ok(name)
}

/// Start camera capture using `nokhwa` (AVFoundation on macOS) -> LiveKit `NativeVideoSource` + Rune preview `NativeSurface`.
pub fn start_camera_publisher(
    source: NativeVideoSource,
    preview: NativeSurface,
    frames_sent: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    synthetic_only: bool,
    allow_fallback: bool,
) -> Result<String> {
    if !synthetic_only {
        match try_start_real_camera(
            source.clone(),
            preview.clone(),
            frames_sent.clone(),
            stop.clone(),
        ) {
            Ok(label) => return Ok(label),
            Err(err) if !allow_fallback => return Err(err),
            Err(err) => {
                eprintln!("[camera] real camera unavailable ({err}), falling back to synthetic camera");
            }
        }
    }

    std::thread::spawn(move || {
        let mut tick = 0u64;
        while !stop.load(Ordering::Relaxed) {
            let bgra = render_test_pattern_bgra(640, 360, tick, 1);
            let i420 = bgra_to_i420(&bgra, 640 * 4, 640, 360);
            let _ = push_bgra_to_surface(&preview, 640, 360, bgra, tick);
            let frame = VideoFrame {
                rotation: VideoRotation::VideoRotation0,
                timestamp_us: (tick * 33_333) as i64,
                frame_metadata: None,
                buffer: i420,
            };
            source.capture_frame(&frame);
            frames_sent.fetch_add(1, Ordering::Relaxed);
            tick += 1;
            std::thread::sleep(Duration::from_millis(33));
        }
    });
    Ok("Synthetic camera (640x360@30fps)".to_string())
}

fn try_start_real_camera(
    source: NativeVideoSource,
    preview: NativeSurface,
    frames_sent: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
) -> Result<String> {
    use nokhwa::pixel_format::RgbAFormat;
    use nokhwa::utils::{CameraIndex, RequestedFormat, RequestedFormatType};
    use nokhwa::Camera;

    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<String>>();
    std::thread::spawn(move || {
        let requested = RequestedFormat::new::<RgbAFormat>(RequestedFormatType::AbsoluteHighestFrameRate);
        let mut camera = match Camera::new(CameraIndex::Index(0), requested) {
            Ok(c) => c,
            Err(e) => {
                let _ = ready_tx.send(Err(anyhow!("nokhwa Camera::new failed: {e}")));
                return;
            }
        };
        let info = camera.info().human_name();
        if let Err(e) = camera.open_stream() {
            let _ = ready_tx.send(Err(anyhow!("nokhwa open_stream failed: {e}")));
            return;
        }
        // Verify we can actually pull a first frame before declaring real camera healthy
        // (macOS returns an error or stalls if camera permission is denied).
        let first = camera.frame();
        if let Err(e) = first {
            let _ = ready_tx.send(Err(anyhow!("nokhwa first frame failed: {e}")));
            return;
        }
        let _ = ready_tx.send(Ok(format!("Real camera ({info})")));

        let start = Instant::now();
        let mut frame_id = 0u64;
        while !stop.load(Ordering::Relaxed) {
            match camera.frame() {
                Ok(buf) => {
                    if let Ok(rgba) = buf.decode_image::<RgbAFormat>() {
                        let w = rgba.width();
                        let h = rgba.height();
                        let raw = rgba.into_raw();
                        // RGBA -> BGRA
                        let mut bgra = vec![0u8; raw.len()];
                        for (src, dst) in raw.chunks_exact(4).zip(bgra.chunks_exact_mut(4)) {
                            dst[0] = src[2];
                            dst[1] = src[1];
                            dst[2] = src[0];
                            dst[3] = 255;
                        }
                        let i420 = bgra_to_i420(&bgra, w * 4, w, h);
                        let _ = push_bgra_to_surface(&preview, w, h, bgra, frame_id);
                        source.capture_frame(&VideoFrame {
                            rotation: VideoRotation::VideoRotation0,
                            timestamp_us: start.elapsed().as_micros() as i64,
                            frame_metadata: None,
                            buffer: i420,
                        });
                        frames_sent.fetch_add(1, Ordering::Relaxed);
                        frame_id += 1;
                    }
                }
                Err(_) => {
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        }
        let _ = camera.stop_stream();
    });

    ready_rx
        .recv_timeout(Duration::from_secs(4))
        .map_err(|_| anyhow!("real camera open timed out (likely macOS permission prompt or no camera)"))?
}

/// Start macOS ScreenCaptureKit display/window capture + system audio capture,
/// publishing video (`NativeVideoSource`) AND system audio (`NativeAudioSource`) to LiveKit,
/// and pushing zero-copy preview frames into Rune's `NativeSurface`.
#[cfg(target_os = "macos")]
pub fn start_macos_screenshare(
    video_source: NativeVideoSource,
    audio_source: NativeAudioSource,
    preview: NativeSurface,
    video_frames: Arc<AtomicU64>,
    audio_buffers: Arc<AtomicU64>,
    audio_rms_bits: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
    prefer_window: bool,
    rt: tokio::runtime::Handle,
) -> Result<String> {
    use screencapturekit::cm::CMSampleBufferExt;
    use screencapturekit::cv::CVPixelBufferLockFlags;
    use screencapturekit::prelude::*;

    let content = SCShareableContent::get()
        .map_err(|e| anyhow!("SCShareableContent::get failed (check macOS Screen Recording permission): {e}"))?;

    let (filter, label, target_w, target_h) = if prefer_window {
        if let Some(win) = content
            .windows()
            .into_iter()
            .find(|w| w.is_on_screen() && w.frame().size.width >= 320.0 && w.frame().size.height >= 200.0)
        {
            let title = win.title().unwrap_or_else(|| "Window".to_string());
            let w = (win.frame().size.width as u32).clamp(640, 1280) & !1;
            let h = (win.frame().size.height as u32).clamp(360, 720) & !1;
            let f = SCContentFilter::create()
                .with_window(&win)
                .build()
                .map_err(|e| anyhow!("SCContentFilter window build failed: {e}"))?;
            (f, format!("SCK Window ({title}, {w}x{h} + sys audio)"), w, h)
        } else {
            let display = content
                .displays()
                .into_iter()
                .next()
                .ok_or_else(|| anyhow!("no shareable displays returned by SCShareableContent"))?;
            let f = SCContentFilter::create()
                .with_display(&display)
                .with_excluding_windows(&[])
                .build()
                .map_err(|e| anyhow!("SCContentFilter display build failed: {e}"))?;
            (f, "SCK Display (1280x720 + sys audio)".to_string(), 1280, 720)
        }
    } else {
        let display = content
            .displays()
            .into_iter()
            .next()
            .ok_or_else(|| anyhow!("no shareable displays returned by SCShareableContent"))?;
        let f = SCContentFilter::create()
            .with_display(&display)
            .with_excluding_windows(&[])
            .build()
            .map_err(|e| anyhow!("SCContentFilter display build failed: {e}"))?;
        (f, "SCK Display (1280x720 + sys audio)".to_string(), 1280, 720)
    };

    let config = SCStreamConfiguration::new()
        .with_width(target_w)
        .with_height(target_h)
        .with_pixel_format(PixelFormat::BGRA)
        .with_shows_cursor(true)
        .with_captures_audio(true)
        .with_sample_rate(48_000)
        .with_channel_count(2);

    let (audio_tx, mut audio_rx) = tokio::sync::mpsc::channel::<Vec<i16>>(128);
    let stop_audio = stop.clone();
    let audio_buf_cnt = audio_buffers.clone();
    let rms_audio = audio_rms_bits.clone();
    rt.spawn(async move {
        let mut accum: Vec<i16> = Vec::with_capacity(480 * 2 * 4);
        while let Some(interleaved) = audio_rx.recv().await {
            if stop_audio.load(Ordering::Relaxed) {
                break;
            }
            accum.extend_from_slice(&interleaved);
            // 10ms stereo @ 48kHz = 480 frames * 2 channels = 960 i16 samples.
            while accum.len() >= 960 {
                let chunk: Vec<i16> = accum.drain(..960).collect();
                rms_audio.store(rms_i16(&chunk).to_bits(), Ordering::Relaxed);
                let frame = AudioFrame {
                    data: Cow::Borrowed(&chunk),
                    sample_rate: 48_000,
                    num_channels: 2,
                    samples_per_channel: 480,
                };
                if audio_source.capture_frame(&frame).await.is_ok() {
                    audio_buf_cnt.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    });

    struct SckHandler {
        video_source: NativeVideoSource,
        preview: NativeSurface,
        video_frames: Arc<AtomicU64>,
        audio_tx: tokio::sync::mpsc::Sender<Vec<i16>>,
        start: Instant,
    }

    impl SCStreamOutputTrait for SckHandler {
        fn did_output_sample_buffer(&self, sample: CMSampleBuffer, of_type: SCStreamOutputType) {
            match of_type {
                SCStreamOutputType::Screen => {
                    // 1. Zero-copy preview directly from CoreVideo CVPixelBufferRef into Rune NativeSurface!
                    let raw_cv = sample.image_buffer_ptr_borrowed();
                    if !raw_cv.is_null() {
                        let id = self.video_frames.load(Ordering::Relaxed);
                        // SAFETY: CVPixelBufferRef is alive for the duration of this callback;
                        // `PixelBuffer::from_raw` retains it before returning.
                        if let Ok(pb) = unsafe { rune::native_surface::macos::PixelBuffer::from_raw(raw_cv) } {
                            let _ = self.preview.push(pb, id);
                        }
                    }

                    // 2. Convert BGRA pixel buffer to I420 and push to LiveKit.
                    if let Some(pb) = sample.pixel_buffer() {
                        if let Ok(guard) = pb.lock(CVPixelBufferLockFlags::READ_ONLY) {
                            let w = guard.width() as u32;
                            let h = guard.height() as u32;
                            let stride = guard.bytes_per_row() as u32;
                            if w >= 2 && h >= 2 {
                                if let Some(slice) = unsafe { guard.as_slice() } {
                                    let i420 = bgra_to_i420(slice, stride, w, h);
                                    self.video_source.capture_frame(&VideoFrame {
                                        rotation: VideoRotation::VideoRotation0,
                                        timestamp_us: self.start.elapsed().as_micros() as i64,
                                        frame_metadata: None,
                                        buffer: i420,
                                    });
                                    self.video_frames.fetch_add(1, Ordering::Relaxed);
                                }
                            }
                        }
                    }
                }
                SCStreamOutputType::Audio => {
                    if let Ok(abl) = sample.audio_buffer_list() {
                        // ScreenCaptureKit delivers 32-bit float PCM (either 2 planar buffers L/R or 1 interleaved buffer).
                        let b0_ref = abl.buffer(0);
                        let b1_ref = abl.buffer(1);
                        let b0 = b0_ref.as_ref().map(|b| b.data());
                        let b1 = b1_ref.as_ref().map(|b| b.data());
                        match (b0, b1) {
                            (Some(left_bytes), Some(right_bytes)) => {
                                let n = left_bytes.len().min(right_bytes.len()) / 4;
                                let mut out = Vec::with_capacity(n * 2);
                                for i in 0..n {
                                    let l = f32::from_ne_bytes(left_bytes[i * 4..i * 4 + 4].try_into().unwrap_or([0; 4]));
                                    let r = f32::from_ne_bytes(right_bytes[i * 4..i * 4 + 4].try_into().unwrap_or([0; 4]));
                                    out.push((l.clamp(-1.0, 1.0) * i16::MAX as f32) as i16);
                                    out.push((r.clamp(-1.0, 1.0) * i16::MAX as f32) as i16);
                                }
                                if !out.is_empty() {
                                    let _ = self.audio_tx.try_send(out);
                                }
                            }
                            (Some(bytes), None) => {
                                let n = bytes.len() / 4;
                                let mut out = Vec::with_capacity(n);
                                for i in 0..n {
                                    let v = f32::from_ne_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap_or([0; 4]));
                                    out.push((v.clamp(-1.0, 1.0) * i16::MAX as f32) as i16);
                                }
                                if !out.is_empty() {
                                    let _ = self.audio_tx.try_send(out);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
    }

    let mut stream = SCStream::new(&filter, &config)
        .map_err(|e| anyhow!("SCStream::new failed: {e}"))?;
    let start = Instant::now();
    stream
        .add_output_handler(
            SckHandler {
                video_source: video_source.clone(),
                preview: preview.clone(),
                video_frames: video_frames.clone(),
                audio_tx: audio_tx.clone(),
                start,
            },
            SCStreamOutputType::Screen,
        )
        .map_err(|e| anyhow!("add_output_handler(Screen) failed: {e}"))?;
    stream
        .add_output_handler(
            SckHandler {
                video_source,
                preview,
                video_frames,
                audio_tx,
                start,
            },
            SCStreamOutputType::Audio,
        )
        .map_err(|e| anyhow!("add_output_handler(Audio) failed: {e}"))?;
    stream
        .start_capture()
        .map_err(|e| anyhow!("SCStream::start_capture failed: {e}"))?;

    // Keep SCStream alive until `stop` is toggled.
    std::thread::spawn(move || {
        while !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = stream.stop_capture();
    });

    Ok(label)
}
