//! Plays the app's sounds on the system's default output, mixed, so a ring and a message chime
//! can overlap. The output opens with the first sound and closes once a few seconds pass with
//! nothing playing, so an idle app holds no audio device open.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use rune::{AudioOutput, AudioOutputSpec, SampleFormat};

use super::Sound;
use super::synth::{RATE, render};

/// How long the output stays open after the last sound ends.
const LINGER: Duration = Duration::from_secs(4);

struct Voice {
    sound: Sound,
    pcm: Arc<[f32]>,
    at: usize,
    gain: f32,
    looped: bool,
}

#[derive(Default)]
struct Mix {
    voices: Vec<Voice>,
}

impl Mix {
    /// Adds the next `frames` frames of every voice into `out`, interleaved over `channels`, and
    /// drops the voices that ended.
    fn render(&mut self, out: &mut [f32], channels: usize) {
        let frames = out.len() / channels.max(1);
        for voice in &mut self.voices {
            for frame in 0..frames {
                if voice.at >= voice.pcm.len() {
                    if !voice.looped {
                        break;
                    }
                    voice.at = 0;
                }
                let sample = voice.pcm[voice.at] * voice.gain;
                voice.at += 1;
                for channel in 0..channels {
                    out[frame * channels + channel] += sample;
                }
            }
        }
        self.voices
            .retain(|voice| voice.looped || voice.at < voice.pcm.len());
        for sample in out.iter_mut() {
            *sample = sample.clamp(-1.0, 1.0);
        }
    }
}

pub struct Player {
    mix: Arc<Mutex<Mix>>,
    output: Option<AudioOutput>,
    /// Opens the output: the system's default, or one that can't open in tests.
    opener: fn(Arc<Mutex<Mix>>) -> Option<AudioOutput>,
    /// When the last voice was seen to end, while the output is still open.
    quiet_since: Option<Instant>,
    /// Each sound's PCM, made the first time it plays.
    rendered: Vec<(Sound, Arc<[f32]>)>,
    /// The sounds played, newest last, for tests and the Settings preview to read.
    pub played: Vec<Sound>,
    /// Whether to open an output at all: off in tests, which read `played` and `playing`.
    pub audible: bool,
}

impl Default for Player {
    fn default() -> Self {
        Player {
            mix: Arc::default(),
            output: None,
            opener: open,
            quiet_since: None,
            rendered: Vec::new(),
            played: Vec::new(),
            audible: !cfg!(test),
        }
    }
}

impl Player {
    /// Starts `sound` at `gain` (0 to 1). A looped sound plays until [`stop`](Self::stop).
    pub fn play(&mut self, sound: Sound, gain: f32, looped: bool) {
        self.played.push(sound);
        if self.played.len() > 32 {
            self.played.remove(0);
        }
        if gain <= 0.0 {
            return;
        }
        let pcm = self.pcm(sound);
        if self.output.is_none() && self.audible {
            self.output = (self.opener)(self.mix.clone());
            if self.output.is_none() {
                // Nothing would play it, or take it off the mix: it would wait there and play
                // with the rest once an output opens.
                self.mix.lock().unwrap_or_else(PoisonError::into_inner).voices.clear();
                return;
            }
        }
        let mut mix = self.mix.lock().unwrap_or_else(PoisonError::into_inner);
        mix.voices.push(Voice {
            sound,
            pcm,
            at: 0,
            gain,
            looped,
        });
        drop(mix);
        self.quiet_since = None;
        if let Some(output) = &self.output {
            output.play();
        }
    }

    /// Stops every voice of `sound`, at once.
    pub fn stop(&mut self, sound: Sound) {
        let mut mix = self.mix.lock().unwrap_or_else(PoisonError::into_inner);
        mix.voices.retain(|voice| voice.sound != sound);
    }

    /// Whether `sound` is playing, looped or not.
    #[cfg(test)]
    pub fn playing(&self, sound: Sound) -> bool {
        let mix = self.mix.lock().unwrap_or_else(PoisonError::into_inner);
        mix.voices.iter().any(|voice| voice.sound == sound)
    }

    /// Closes the output once it has had nothing to play for a while. True while sounds are
    /// still to end, so the caller keeps polling.
    pub fn tidy(&mut self, now: Instant) -> bool {
        if self.output.is_none() {
            return false;
        }
        let busy = !self
            .mix
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .voices
            .is_empty();
        if busy {
            self.quiet_since = None;
            return true;
        }
        let since = *self.quiet_since.get_or_insert(now);
        if now.duration_since(since) >= LINGER {
            self.output = None;
            self.quiet_since = None;
            return false;
        }
        true
    }

    fn pcm(&mut self, sound: Sound) -> Arc<[f32]> {
        if let Some((_, pcm)) = self.rendered.iter().find(|(s, _)| *s == sound) {
            return pcm.clone();
        }
        let pcm: Arc<[f32]> = render(sound).into();
        self.rendered.push((sound, pcm.clone()));
        pcm
    }
}

/// The system's default output, pulling from `mix`. None where there is no output to open; the
/// app goes on without sound.
fn open(mix: Arc<Mutex<Mix>>) -> Option<AudioOutput> {
    let spec = AudioOutputSpec::new(SampleFormat::F32, RATE, 2)
        .app_name("Uplink Room")
        .stream_name("Sounds")
        .target_latency(Duration::from_millis(20))
        .on_render(move |out, info| {
            let frames = out.len() / usize::from(info.channels()).max(1);
            // The app's thread holds this lock only to add or take a voice; rather than wait for
            // it on the audio thread, this quantum is silent.
            if let Ok(mut mix) = mix.try_lock() {
                mix.render(out, usize::from(info.channels()));
            }
            frames
        });
    match AudioOutput::open(spec) {
        Ok(output) => Some(output),
        Err(error) => {
            eprintln!("sounds: no audio output: {error}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mix_adds_overlapping_voices_and_drops_those_that_ended() {
        let mut mix = Mix::default();
        mix.voices.push(Voice {
            sound: Sound::Message,
            pcm: vec![0.25; 4].into(),
            at: 0,
            gain: 1.0,
            looped: false,
        });
        mix.voices.push(Voice {
            sound: Sound::Sent,
            pcm: vec![0.5; 2].into(),
            at: 0,
            gain: 0.5,
            looped: false,
        });
        let mut out = vec![0.0; 6];
        mix.render(&mut out, 2);
        assert_eq!(out, vec![0.5, 0.5, 0.5, 0.5, 0.25, 0.25]);
        assert_eq!(mix.voices.len(), 1);
    }

    #[test]
    fn a_looped_voice_starts_over_and_stays() {
        let mut mix = Mix::default();
        mix.voices.push(Voice {
            sound: Sound::Ring,
            pcm: vec![0.1, 0.2].into(),
            at: 0,
            gain: 1.0,
            looped: true,
        });
        let mut out = vec![0.0; 5];
        mix.render(&mut out, 1);
        assert_eq!(out, vec![0.1, 0.2, 0.1, 0.2, 0.1]);
        assert_eq!(mix.voices.len(), 1);
    }

    #[test]
    fn with_no_output_to_open_nothing_waits_to_play_later() {
        let mut player = Player { audible: true, opener: |_| None, ..Player::default() };
        player.play(Sound::Message, 1.0, false);
        player.play(Sound::Ring, 1.0, true);
        assert!(!player.playing(Sound::Message) && !player.playing(Sound::Ring));
        assert_eq!(player.played, vec![Sound::Message, Sound::Ring]);
    }

    #[test]
    fn loud_overlaps_are_held_to_full_scale() {
        let mut mix = Mix::default();
        for _ in 0..4 {
            mix.voices.push(Voice {
                sound: Sound::Ring,
                pcm: vec![0.4].into(),
                at: 0,
                gain: 1.0,
                looped: false,
            });
        }
        let mut out = vec![0.0; 1];
        mix.render(&mut out, 1);
        assert_eq!(out, vec![1.0]);
    }
}
