//! The app's sounds, made from sine tones as it starts rather than loaded from files: no sample
//! has a license to keep, and every sound shares one soft, bell-like voice (docs/sounds.md).
//!
//! Each sound is mono `f32` PCM at [`RATE`], peaking well under full scale so several can play at
//! once without clipping.

use super::Sound;

/// Samples per second of every sound.
pub const RATE: u32 = 48_000;

/// One struck note: a sine at `freq` with a quieter partial an octave and a fifth up, that rises
/// over `attack` seconds and dies away over `decay`. `glide` bends the pitch by that ratio over
/// the note, for the clicks of muting.
#[derive(Clone, Copy)]
struct Note {
    at: f32,
    freq: f32,
    decay: f32,
    gain: f32,
    glide: f32,
}

const fn note(at: f32, freq: f32, decay: f32, gain: f32) -> Note {
    Note {
        at,
        freq,
        decay,
        gain,
        glide: 1.0,
    }
}

const ATTACK: f32 = 0.004;

// Equal-tempered pitches, in Hz.
const C5: f32 = 523.25;
const E5: f32 = 659.26;
const G5: f32 = 783.99;
const GS5: f32 = 830.61;
const A5: f32 = 880.0;
const B5: f32 = 987.77;
const C6: f32 = 1046.5;
const E6: f32 = 1318.51;
const G6: f32 = 1567.98;

/// The notes of `sound`, and how long it lasts in seconds (a ring's length is one turn of its
/// loop, silence included).
fn score(sound: Sound) -> (Vec<Note>, f32) {
    match sound {
        Sound::Message => (vec![note(0.0, E6, 0.16, 0.30)], 0.30),
        Sound::Mention => (
            vec![note(0.0, G5, 0.20, 0.32), note(0.09, C6, 0.32, 0.34)],
            0.55,
        ),
        Sound::Direct => (
            vec![note(0.0, A5, 0.20, 0.32), note(0.09, E6, 0.32, 0.30)],
            0.55,
        ),
        Sound::Sent => (
            vec![Note {
                glide: 0.82,
                ..note(0.0, G6, 0.05, 0.14)
            }],
            0.12,
        ),
        Sound::Ring => (
            vec![
                note(0.0, E5, 0.45, 0.30),
                note(0.12, GS5, 0.45, 0.28),
                note(0.24, B5, 0.60, 0.28),
                note(0.62, E5, 0.45, 0.24),
                note(0.74, GS5, 0.45, 0.22),
                note(0.86, B5, 0.70, 0.22),
            ],
            2.6,
        ),
        Sound::Joined => (
            vec![note(0.0, C5, 0.22, 0.30), note(0.10, G5, 0.36, 0.30)],
            0.6,
        ),
        Sound::Left => (
            vec![note(0.0, G5, 0.22, 0.28), note(0.10, C5, 0.40, 0.28)],
            0.65,
        ),
        Sound::OtherJoined => (
            vec![note(0.0, G5, 0.16, 0.20), note(0.08, C6, 0.26, 0.20)],
            0.45,
        ),
        Sound::OtherLeft => (
            vec![note(0.0, C6, 0.16, 0.18), note(0.08, G5, 0.30, 0.18)],
            0.5,
        ),
        Sound::Muted => (
            vec![Note {
                glide: 0.75,
                ..note(0.0, A5, 0.06, 0.24)
            }],
            0.14,
        ),
        Sound::Unmuted => (
            vec![Note {
                glide: 1.33,
                ..note(0.0, E5, 0.06, 0.24)
            }],
            0.14,
        ),
        Sound::Finished => (
            vec![
                note(0.0, C5, 0.30, 0.22),
                note(0.07, E5, 0.30, 0.22),
                note(0.14, G5, 0.34, 0.22),
                note(0.21, C6, 0.55, 0.24),
            ],
            0.95,
        ),
        Sound::NeedsYou => (
            vec![note(0.0, B5, 0.26, 0.30), note(0.16, E6, 0.48, 0.30)],
            0.8,
        ),
    }
}

/// `sound` as mono PCM at [`RATE`].
pub fn render(sound: Sound) -> Vec<f32> {
    let (notes, length) = score(sound);
    let rate = RATE as f32;
    let mut pcm = vec![0.0f32; (length * rate).ceil() as usize];
    for n in notes {
        let start = (n.at * rate) as usize;
        // Each note rings until it has fallen below hearing, or the sound ends.
        let span = ((ATTACK + n.decay * 7.0) * rate) as usize;
        let mut phase = 0.0f32;
        let mut upper = 0.0f32;
        for i in 0..span.min(pcm.len().saturating_sub(start)) {
            let t = i as f32 / rate;
            let freq = n.freq * n.glide.powf((t / (n.decay * 3.0)).min(1.0));
            phase += std::f32::consts::TAU * freq / rate;
            upper += std::f32::consts::TAU * freq * 3.0 / rate;
            let rise = (t / ATTACK).min(1.0);
            let body = (-t / n.decay).exp();
            // The upper partial dies three times as fast, the strike of a soft mallet.
            let strike = (-t * 3.0 / n.decay).exp();
            pcm[start + i] += n.gain * rise * (body * phase.sin() + 0.18 * strike * upper.sin());
        }
    }
    // A few milliseconds of fade at the end, so a sound cut at its length ends without a click.
    let tail = (0.004 * rate) as usize;
    let len = pcm.len();
    for (i, sample) in pcm.iter_mut().skip(len.saturating_sub(tail)).enumerate() {
        *sample *= 1.0 - (i + 1) as f32 / tail as f32;
    }
    pcm
}
