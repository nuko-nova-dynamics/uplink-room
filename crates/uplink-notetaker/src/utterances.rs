//! Cutting one participant's audio into utterances on silence, so each can be transcribed on its
//! own (ADR 0008). Each participant's microphone is its own LiveKit track, so speech is
//! attributed per participant.

use std::collections::VecDeque;

use crate::media::SAMPLE_RATE;

/// Root-mean-square level (of 32767) that counts as speech, unless `--vad-threshold` says otherwise.
pub const DEFAULT_THRESHOLD: f64 = 400.0;
/// Quiet this long ends an utterance.
const SILENCE_MS: f64 = 700.0;
/// Shorter speech (a cough, a click) isn't an utterance.
const MIN_SPEECH_MS: f64 = 300.0;
/// Longer speech is cut here, so lines keep coming during a monologue.
const MAX_MS: f64 = 20_000.0;
/// Audio kept from before speech starts, so the first syllable isn't clipped.
const PRE_ROLL_MS: f64 = 200.0;

#[derive(Debug, Clone)]
pub struct Utterance {
    /// The LiveKit identity of the join it was heard on.
    pub speaker: String,
    /// Wall-clock milliseconds when it started.
    pub started_at: u64,
    /// Mono 16-bit samples at [`SAMPLE_RATE`].
    pub samples: Vec<i16>,
}

fn rms(frame: &[i16]) -> f64 {
    if frame.is_empty() {
        return 0.0;
    }
    let sum: f64 = frame.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
    (sum / frame.len() as f64).sqrt()
}

fn duration_ms(frame: &[i16]) -> f64 {
    frame.len() as f64 * 1000.0 / f64::from(SAMPLE_RATE)
}

/// One participant's audio, frame by frame.
pub struct Segmenter {
    speaker: String,
    threshold: f64,
    /// Frames heard before speech, with when each started.
    pre_roll: VecDeque<(Vec<i16>, u64)>,
    speech: Option<Speech>,
}

struct Speech {
    started_at: u64,
    samples: Vec<i16>,
    duration_ms: f64,
    voiced_ms: f64,
    quiet_ms: f64,
}

impl Segmenter {
    pub fn new(speaker: String, threshold: f64) -> Self {
        Self {
            speaker,
            threshold,
            pre_roll: VecDeque::new(),
            speech: None,
        }
    }

    /// Adds one frame that started at `at` (wall-clock ms), and gives the utterance it ends, if any.
    pub fn push(&mut self, frame: Vec<i16>, at: u64) -> Option<Utterance> {
        let frame_ms = duration_ms(&frame);
        let loud = rms(&frame) >= self.threshold;
        let Some(speech) = &mut self.speech else {
            self.pre_roll.push_back((frame, at));
            let mut kept: f64 = self.pre_roll.iter().map(|(f, _)| duration_ms(f)).sum();
            while kept > PRE_ROLL_MS + frame_ms && self.pre_roll.len() > 1 {
                let (dropped, _) = self.pre_roll.pop_front().expect("more than one frame");
                kept -= duration_ms(&dropped);
            }
            if loud {
                let started_at = self.pre_roll.front().map_or(at, |&(_, at)| at);
                self.speech = Some(Speech {
                    started_at,
                    samples: self.pre_roll.drain(..).flat_map(|(f, _)| f).collect(),
                    duration_ms: kept,
                    voiced_ms: frame_ms,
                    quiet_ms: 0.0,
                });
            }
            return None;
        };
        speech.samples.extend_from_slice(&frame);
        speech.duration_ms += frame_ms;
        if loud {
            speech.voiced_ms += frame_ms;
            speech.quiet_ms = 0.0;
        } else {
            speech.quiet_ms += frame_ms;
        }
        if speech.quiet_ms >= SILENCE_MS || speech.duration_ms >= MAX_MS {
            return self.end();
        }
        None
    }

    /// Ends any utterance in progress, such as when the participant leaves.
    pub fn flush(&mut self) -> Option<Utterance> {
        self.pre_roll.clear();
        self.end()
    }

    fn end(&mut self) -> Option<Utterance> {
        let speech = self.speech.take()?;
        (speech.voiced_ms >= MIN_SPEECH_MS).then(|| Utterance {
            speaker: self.speaker.clone(),
            started_at: speech.started_at,
            samples: speech.samples,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 10 ms frames at 16 kHz.
    const FRAME: usize = 160;
    const LOUD: i16 = 8000;

    /// Feeds `ms` of audio at `level`, starting at `at`, and collects what it ends.
    fn feed(segmenter: &mut Segmenter, at: &mut u64, ms: u64, level: i16) -> Vec<Utterance> {
        let mut out = Vec::new();
        for _ in 0..ms / 10 {
            out.extend(segmenter.push(vec![level; FRAME], *at));
            *at += 10;
        }
        out
    }

    #[test]
    fn speech_between_silences_is_one_utterance_starting_just_before_the_first_loud_frame() {
        let mut segmenter = Segmenter::new("m_ana.p1".into(), DEFAULT_THRESHOLD);
        let mut at = 1000;
        assert!(feed(&mut segmenter, &mut at, 500, 0).is_empty());
        assert!(feed(&mut segmenter, &mut at, 1000, LOUD).is_empty());
        let heard = feed(&mut segmenter, &mut at, 1000, 0);
        assert_eq!(heard.len(), 1);
        let utterance = &heard[0];
        assert_eq!(utterance.speaker, "m_ana.p1");
        // Speech came in at 1500: the 200 ms before it are kept, so the first syllable isn't clipped.
        assert_eq!(utterance.started_at, 1300);
        // That, the speech, and the 700 ms of quiet that ended it.
        assert_eq!(utterance.samples.len(), (200 + 1000 + 700) * 16);
    }

    #[test]
    fn a_click_is_not_an_utterance_and_a_short_pause_does_not_split_one() {
        let mut segmenter = Segmenter::new("s".into(), DEFAULT_THRESHOLD);
        let mut at = 0;
        feed(&mut segmenter, &mut at, 100, LOUD);
        assert!(feed(&mut segmenter, &mut at, 1000, 0).is_empty());

        feed(&mut segmenter, &mut at, 500, LOUD);
        feed(&mut segmenter, &mut at, 400, 0);
        feed(&mut segmenter, &mut at, 500, LOUD);
        assert_eq!(feed(&mut segmenter, &mut at, 1000, 0).len(), 1);
    }

    #[test]
    fn a_long_monologue_is_cut_every_twenty_seconds_so_lines_keep_coming() {
        let mut segmenter = Segmenter::new("s".into(), DEFAULT_THRESHOLD);
        let mut at = 0;
        assert_eq!(feed(&mut segmenter, &mut at, 45_000, LOUD).len(), 2);
        assert!(segmenter.flush().is_some());
    }
}
