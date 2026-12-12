//! Your camera, through nokhwa: AVFoundation on macOS, Media Foundation on Windows and Video4Linux
//! on Linux. Each frame becomes I420 for LiveKit here, since nokhwa's own decoding needs a JPEG
//! library built with nasm: NV12 and RGB through libyuv, YUYV by hand, MJPEG with zune-jpeg.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use livekit::webrtc::native::yuv_helper::{abgr_to_i420, nv12_to_i420};
use livekit::webrtc::video_frame::{I420Buffer, VideoBuffer, VideoFrame, VideoRotation};
use livekit::webrtc::video_source::native::NativeVideoSource;
use nokhwa::utils::{ApiBackend, CameraFormat, FrameFormat, RequestedFormat, RequestedFormatType};
use rune::Pixels;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

use super::{Camera, CameraQuality, Feed, Heard, fit, rgba};

const NO_CAMERA: &str = "Couldn't find a camera on this computer.";
const CAMERA_REFUSED: &str = "Couldn't open your camera. Check that no other app is using it, and that Uplink Room may use it in your system's privacy settings.";
const CAMERA_STOPPED: &str = "Your camera stopped sending pictures.";
/// The frames nokhwa may hand over: those this file turns into I420.
const FORMATS: [FrameFormat; 6] =
    [FrameFormat::NV12, FrameFormat::YUYV, FrameFormat::MJPEG, FrameFormat::RAWRGB, FrameFormat::RAWBGR, FrameFormat::GRAY];
/// How long macOS may take to ask whether the app may use the camera.
const ASKING: Duration = Duration::from_secs(60);
/// The most of your own camera shown back to you, and how often.
const PREVIEW: (u32, u32) = (640, 360);
const PREVIEW_EVERY: Duration = Duration::from_millis(66);
/// Frames in a row that may fail before the camera counts as stopped.
const MOST_FAILURES: u32 = 30;

/// How a camera sends its frames.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::calls) enum Pixel {
    Nv12,
    Yuyv,
    Mjpeg,
    Rgb,
    Bgr,
    Gray,
}

/// One way a camera can send: a size, a frame rate and its frames' format.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::calls) struct Mode {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub pixel: Pixel,
}

/// The mode to open a camera in, for a picture of `want`: smooth first (24 fps or more), then the
/// smallest size that fills `want` (or the largest when none does), then the format that's least
/// work to turn into I420, then the frame rate nearest 30.
pub(in crate::calls) fn choose(modes: &[Mode], want: (u32, u32)) -> Option<Mode> {
    modes.iter().copied().min_by_key(|mode| {
        let choppy = mode.fps < 24;
        let area = u64::from(mode.width) * u64::from(mode.height);
        let fills = mode.width >= want.0 && mode.height >= want.1;
        let size = if fills { area } else { u64::MAX - area };
        let work = match mode.pixel {
            Pixel::Nv12 => 0,
            Pixel::Yuyv => 1,
            Pixel::Mjpeg => 2,
            Pixel::Rgb | Pixel::Bgr => 3,
            Pixel::Gray => 4,
        };
        (choppy, !fills, size, work, mode.fps.abs_diff(30))
    })
}

/// The cameras on this computer.
pub(in crate::calls) fn list() -> Result<Vec<Camera>, String> {
    let cameras = nokhwa::query(ApiBackend::Auto).map_err(|e| e.to_string())?;
    Ok(cameras.iter().map(|info| Camera { id: info.index().as_string(), name: info.human_name() }).collect())
}

/// Opens the camera (`device`, or the first), says so on `opened`, and sends its frames to
/// `source`, scaled to fit `quality`, until `stop`. Shows it back to you, mirrored, as it goes.
pub(super) fn capture(
    device: Option<&str>,
    quality: CameraQuality,
    source: &NativeVideoSource,
    stop: &AtomicBool,
    opened: oneshot::Sender<()>,
    heard: &UnboundedSender<Heard>,
) -> Result<(), String> {
    if !allowed() {
        return Err(CAMERA_REFUSED.into());
    }
    let cameras = nokhwa::query(ApiBackend::Auto).map_err(|_| CAMERA_REFUSED)?;
    let info = device
        .and_then(|id| cameras.iter().find(|info| info.index().as_string() == id))
        .or_else(|| cameras.first())
        .ok_or(NO_CAMERA)?;
    let index = info.index().clone();
    let any = RequestedFormat::with_formats(RequestedFormatType::None, &FORMATS);
    let mut camera = nokhwa::Camera::new(index, any).map_err(|_| CAMERA_REFUSED)?;
    let formats = camera.compatible_camera_formats().map_err(|_| CAMERA_REFUSED)?;
    let modes: Vec<Mode> = formats.iter().filter_map(|format| mode(*format)).collect();
    let want = quality.size();
    if let Some(chosen) = choose(&modes, want) {
        let format = formats.iter().copied().find(|format| mode(*format) == Some(chosen));
        if let Some(format) = format {
            let exact = RequestedFormat::with_formats(RequestedFormatType::Exact(format), &FORMATS);
            camera.set_camera_requset(exact).map_err(|_| CAMERA_REFUSED)?;
        }
    }
    camera.open_stream().map_err(|_| CAMERA_REFUSED)?;
    // Turned off while it opened: nothing to publish.
    if stop.load(Ordering::Relaxed) || opened.send(()).is_err() {
        let _ = camera.stop_stream();
        return Ok(());
    }
    let mut preview = Preview::default();
    let mut failures = 0;
    while !stop.load(Ordering::Relaxed) {
        let frame = match camera.frame() {
            Ok(frame) => frame,
            Err(_) => {
                failures += 1;
                if failures >= MOST_FAILURES {
                    let _ = camera.stop_stream();
                    return Err(CAMERA_STOPPED.into());
                }
                continue;
            }
        };
        failures = 0;
        let size = frame.resolution();
        let Some(pixel) = pixel(frame.source_frame_format()) else { continue };
        let Some(mut buffer) = to_i420(pixel, size.width(), size.height(), frame.buffer()) else { continue };
        let (width, height) = (buffer.width() as i32, buffer.height() as i32);
        let (fit_width, fit_height) = fit(width, height, want);
        let mut buffer = if (fit_width, fit_height) == (width, height) { buffer } else { buffer.scale(fit_width, fit_height) };
        source.capture_frame(&VideoFrame::new(VideoRotation::VideoRotation0, &buffer));
        if !stop.load(Ordering::Relaxed) {
            preview.show(&mut buffer, heard);
        }
    }
    let _ = camera.stop_stream();
    Ok(())
}

/// Whether the app may use the camera. macOS asks the person the first time; elsewhere it may.
fn allowed() -> bool {
    if nokhwa::nokhwa_check() {
        return true;
    }
    let (answer, answered) = std::sync::mpsc::channel();
    nokhwa::nokhwa_initialize(move |granted| {
        let _ = answer.send(granted);
    });
    answered.recv_timeout(ASKING).unwrap_or(false)
}

/// A camera format as a mode this file can use, if its frames are ones it can turn into I420.
fn mode(format: CameraFormat) -> Option<Mode> {
    Some(Mode { width: format.width(), height: format.height(), fps: format.frame_rate(), pixel: pixel(format.format())? })
}

fn pixel(format: FrameFormat) -> Option<Pixel> {
    Some(match format {
        FrameFormat::NV12 => Pixel::Nv12,
        FrameFormat::YUYV => Pixel::Yuyv,
        FrameFormat::MJPEG => Pixel::Mjpeg,
        FrameFormat::RAWRGB => Pixel::Rgb,
        FrameFormat::RAWBGR => Pixel::Bgr,
        FrameFormat::GRAY => Pixel::Gray,
    })
}

/// A camera frame as I420, or none when it's broken or too short for its size.
pub(in crate::calls) fn to_i420(pixel: Pixel, width: u32, height: u32, data: &[u8]) -> Option<I420Buffer> {
    if width < 2 || height < 2 {
        return None;
    }
    let (w, h) = (width as usize, height as usize);
    match pixel {
        Pixel::Nv12 => {
            let chroma = w.div_ceil(2) * 2 * h.div_ceil(2);
            if data.len() < w * h + chroma {
                return None;
            }
            let mut buffer = I420Buffer::new(width, height);
            let (stride_y, stride_u, stride_v) = buffer.strides();
            let (y, u, v) = buffer.data_mut();
            let (src_y, src_uv) = data.split_at(w * h);
            let stride_uv = (w.div_ceil(2) * 2) as u32;
            nv12_to_i420(src_y, width, src_uv, stride_uv, y, stride_y, u, stride_u, v, stride_v, width as i32, height as i32);
            Some(buffer)
        }
        Pixel::Yuyv => yuyv_to_i420(width, height, data),
        Pixel::Mjpeg => {
            let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA);
            let mut decoder = JpegDecoder::new_with_options(ZCursor::new(data), options);
            let rgba = decoder.decode().ok()?;
            let info = decoder.info()?;
            rgba_to_i420(u32::from(info.width), u32::from(info.height), &rgba)
        }
        Pixel::Rgb | Pixel::Bgr => {
            if data.len() < w * h * 3 {
                return None;
            }
            let mut rgba = Vec::with_capacity(w * h * 4);
            let bgr = pixel == Pixel::Bgr;
            for dot in data[..w * h * 3].as_chunks::<3>().0 {
                let (r, b) = if bgr { (dot[2], dot[0]) } else { (dot[0], dot[2]) };
                rgba.extend_from_slice(&[r, dot[1], b, 255]);
            }
            rgba_to_i420(width, height, &rgba)
        }
        Pixel::Gray => {
            if data.len() < w * h {
                return None;
            }
            let mut buffer = I420Buffer::new(width, height);
            let (stride_y, _, _) = buffer.strides();
            let (y, u, v) = buffer.data_mut();
            for (row, line) in data.chunks_exact(w).take(h).enumerate() {
                let start = row * stride_y as usize;
                y[start..start + w].copy_from_slice(line);
            }
            u.fill(128);
            v.fill(128);
            Some(buffer)
        }
    }
}

/// Packed YUYV (4:2:2) as I420 (4:2:0): each pair of rows shares its colour, averaged.
fn yuyv_to_i420(width: u32, height: u32, data: &[u8]) -> Option<I420Buffer> {
    let (w, h) = (width as usize, height as usize);
    if w % 2 != 0 || data.len() < w * 2 * h {
        return None;
    }
    let mut buffer = I420Buffer::new(width, height);
    let (stride_y, stride_u, stride_v) = buffer.strides();
    let (stride_y, stride_u, stride_v) = (stride_y as usize, stride_u as usize, stride_v as usize);
    let (y, u, v) = buffer.data_mut();
    for row in 0..h {
        let line = &data[row * w * 2..(row + 1) * w * 2];
        for (x, luma) in line.iter().step_by(2).enumerate() {
            y[row * stride_y + x] = *luma;
        }
    }
    for pair in 0..h.div_ceil(2) {
        let top = &data[pair * 2 * w * 2..(pair * 2 + 1) * w * 2];
        let below = if pair * 2 + 1 < h { &data[(pair * 2 + 1) * w * 2..(pair * 2 + 2) * w * 2] } else { top };
        for x in 0..w / 2 {
            let at = x * 4;
            u[pair * stride_u + x] = (u16::from(top[at + 1]) + u16::from(below[at + 1])).div_ceil(2) as u8;
            v[pair * stride_v + x] = (u16::from(top[at + 3]) + u16::from(below[at + 3])).div_ceil(2) as u8;
        }
    }
    Some(buffer)
}

/// RGBA pixels as I420.
fn rgba_to_i420(width: u32, height: u32, rgba: &[u8]) -> Option<I420Buffer> {
    if width < 2 || height < 2 || rgba.len() < (width * height * 4) as usize {
        return None;
    }
    let mut buffer = I420Buffer::new(width, height);
    let (stride_y, stride_u, stride_v) = buffer.strides();
    let (y, u, v) = buffer.data_mut();
    // libyuv's "ABGR" is R, G, B, A in memory.
    abgr_to_i420(rgba, width * 4, y, stride_y, u, stride_u, v, stride_v, width as i32, height as i32);
    Some(buffer)
}

/// Your own camera as you send it, mirrored, about 15 times a second.
#[derive(Default)]
struct Preview {
    pixels: Option<Pixels>,
    last: Option<Instant>,
}

impl Preview {
    fn show(&mut self, buffer: &mut I420Buffer, heard: &UnboundedSender<Heard>) {
        if self.last.is_some_and(|last| last.elapsed() < PREVIEW_EVERY) {
            return;
        }
        self.last = Some(Instant::now());
        let Some((width, height, rgba)) = rgba(buffer, PREVIEW, true) else { return };
        match &self.pixels {
            Some(pixels) => pixels.set(width, height, rgba),
            None => {
                let pixels = Pixels::from_rgba(width, height, rgba);
                self.pixels = Some(pixels.clone());
                let _ = heard.send(Heard::Video { member: None, feed: Feed::Camera, pixels: Some(pixels) });
            }
        }
    }
}
