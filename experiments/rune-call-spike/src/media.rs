use anyhow::Result;
use livekit::webrtc::native::yuv_helper;
use livekit::webrtc::prelude::{I420Buffer, VideoBuffer};
use livekit_api::access_token;
use rune::native_surface::{ByteFrame, ColorInfo, Format};
use rune::NativeSurface;

/// Mint a local LiveKit dev token (devkey/secret by default — no real secrets).
pub fn mint_dev_token(
    api_key: &str,
    api_secret: &str,
    room: &str,
    identity: &str,
    name: &str,
) -> Result<String> {
    let token = access_token::AccessToken::with_api_key(api_key, api_secret)
        .with_identity(identity)
        .with_name(name)
        .with_grants(access_token::VideoGrants {
            room_join: true,
            room: room.to_string(),
            can_publish: Some(true),
            can_subscribe: Some(true),
            ..Default::default()
        })
        .to_jwt()?;
    Ok(token)
}

/// Push a tightly packed BGRA frame into a Rune `NativeSurface`.
pub fn push_bgra_to_surface(
    surface: &NativeSurface,
    width: u32,
    height: u32,
    bgra: Vec<u8>,
    frame_id: u64,
) -> Result<(), String> {
    let frame = ByteFrame {
        width,
        height,
        format: Format::Bgra,
        color: ColorInfo::default(),
        planes: [bgra, Vec::new()],
    };
    #[cfg(target_os = "macos")]
    {
        let pb = rune::native_surface::macos::PixelBuffer::from_bytes(&frame)?;
        surface.push(pb, frame_id)
    }
    #[cfg(not(target_os = "macos"))]
    {
        surface.push_bytes(frame, frame_id)
    }
}

/// Convert a LiveKit `I420Buffer` to tightly packed BGRA bytes suitable for Rune's `NativeSurface`.
/// Note: in libyuv's little-endian naming, `ARGB` in memory order is `[B, G, R, A]`, i.e. BGRA.
pub fn i420_to_bgra(i420: &I420Buffer) -> (u32, u32, Vec<u8>) {
    let w = i420.width();
    let h = i420.height();
    let (sy, su, sv) = i420.strides();
    let (dy, du, dv) = i420.data();
    let mut bgra = vec![0u8; (w * h * 4) as usize];
    yuv_helper::i420_to_argb(
        dy,
        sy,
        du,
        su,
        dv,
        sv,
        &mut bgra,
        w * 4,
        w as i32,
        h as i32,
    );
    (w, h, bgra)
}

/// Convert BGRA bytes (with arbitrary row stride) to a LiveKit `I420Buffer`.
pub fn bgra_to_i420(bgra: &[u8], stride: u32, width: u32, height: u32) -> I420Buffer {
    // Ensure even dimensions for I420 chroma subsampling.
    let w = width & !1;
    let h = height & !1;
    let mut i420 = I420Buffer::new(w, h);
    let (sy, su, sv) = i420.strides();
    let (dy, du, dv) = i420.data_mut();
    yuv_helper::argb_to_i420(
        bgra,
        stride,
        dy,
        sy,
        du,
        su,
        dv,
        sv,
        w as i32,
        h as i32,
    );
    i420
}

/// Generate a crisp animated BGRA test pattern (distinct palette per `variant`).
pub fn render_test_pattern_bgra(width: u32, height: u32, tick: u64, variant: u8) -> Vec<u8> {
    let mut buf = vec![0u8; (width * height * 4) as usize];
    let bars: &[[u8; 3]] = match variant {
        0 => &[
            [236, 236, 236], // white
            [240, 167, 58],  // amber
            [62, 207, 142],  // green
            [108, 178, 255], // blue
            [180, 130, 230], // lilac
            [229, 72, 77],   // coral red
            [60, 66, 78],    // slate
            [24, 24, 26],    // charcoal
        ],
        _ => &[
            [28, 36, 48],
            [42, 68, 92],
            [62, 130, 142],
            [62, 207, 142],
            [240, 167, 58],
            [229, 72, 77],
            [92, 60, 118],
            [24, 26, 30],
        ],
    };

    let bar_w = (width / bars.len() as u32).max(1);
    let w64 = width.max(1) as u64;
    let ball_x = ((tick * 7) % w64) as i32;
    let ball_y = (height as i32 / 2)
        + (((tick as f32 * 0.08).sin()) * (height as f32 * 0.25)) as i32;
    let r2 = 22 * 22;

    for y in 0..height {
        let row_off = (y * width * 4) as usize;
        let is_footer = y > height.saturating_sub(40);
        for x in 0..width {
            let idx = row_off + (x * 4) as usize;
            let mut rgb = if is_footer {
                [18, 18, 20]
            } else {
                let bi = ((x / bar_w) as usize).min(bars.len() - 1);
                bars[bi]
            };

            // Moving circle so motion & frame rate are visually unmistakable.
            let dx = x as i32 - ball_x;
            let dy = y as i32 - ball_y;
            if dx * dx + dy * dy <= r2 {
                rgb = [255, 255, 255];
            }

            // Progress strip in footer.
            if is_footer && y >= height.saturating_sub(24) && y <= height.saturating_sub(14) {
                let fill_w = ((tick * 9) % w64) as u32;
                if x < fill_w {
                    rgb = [62, 207, 142];
                } else {
                    rgb = [44, 44, 48];
                }
            }

            buf[idx] = rgb[2];     // B
            buf[idx + 1] = rgb[1]; // G
            buf[idx + 2] = rgb[0]; // R
            buf[idx + 3] = 255;    // A
        }
    }
    buf
}

/// Compute RMS level (0.0..=1.0) of signed 16-bit PCM audio.
pub fn rms_i16(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f64 = samples
        .iter()
        .map(|&s| {
            let f = s as f64 / 32768.0;
            f * f
        })
        .sum();
    (sum_sq / samples.len() as f64).sqrt().clamp(0.0, 1.0) as f32
}

/// Process RSS & macOS physical footprint in MiB via Rune's `procwatch`.
pub fn memory_mib() -> (f64, Option<f64>) {
    if let Some(m) = procwatch::snapshot() {
        let rss = m.resident as f64 / (1024.0 * 1024.0);
        let phys = if m.footprint > 0 {
            Some(m.footprint as f64 / (1024.0 * 1024.0))
        } else {
            None
        };
        (rss, phys)
    } else {
        (0.0, None)
    }
}
