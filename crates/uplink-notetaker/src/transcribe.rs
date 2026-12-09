//! Speech to text with whisper.cpp, on the Notetaker's own machine (ADR 0008), with a
//! multilingual model that detects the language of each utterance.

use std::future::Future;
use std::path::Path;
use std::sync::{Arc, LazyLock};

use regex::Regex;
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

use crate::utterances::Utterance;

/// What the Notetaker knows about the call when it asks for an utterance's text.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Hints {
    /// Names people in the call may say, the participants first. Speech-to-text spells a name
    /// right far more often when it's told it.
    pub names: Vec<String>,
    /// The language most of the call has been in so far, for an utterance too short to tell.
    pub language: Option<String>,
}

/// An utterance's text, and its language when the transcriber is sure of it.
#[derive(Debug, Clone, Default)]
pub struct Transcription {
    pub text: String,
    pub language: Option<String>,
}

pub trait Transcriber: Send + Sync + 'static {
    fn transcribe(
        &self,
        utterance: Utterance,
        hints: Hints,
    ) -> impl Future<Output = Result<Transcription, String>> + Send;
}

/// At most this many names go in whisper's prompt, which holds about 220 tokens.
const MAX_PROMPT_NAMES: usize = 40;

/// Below this detection probability, the utterance is heard in the call's language instead. A
/// one-word "Vale." can be heard as English or Russian at p = 0.2 to 0.3; real detections score
/// above 0.6.
const MIN_LANGUAGE_PROBABILITY: f32 = 0.5;

/// whisper.cpp's initial prompt for a call: the names people may say. Whisper reads the prompt as
/// text that came before the utterance, so names in it are spelled as written ("Priya", not
/// "Kriya").
pub fn names_prompt(names: &[String]) -> Option<String> {
    let mut unique: Vec<&str> = Vec::new();
    for name in names.iter().map(|n| n.trim()).filter(|n| !n.is_empty()) {
        if !unique.contains(&name) {
            unique.push(name);
        }
    }
    unique.truncate(MAX_PROMPT_NAMES);
    (!unique.is_empty()).then(|| format!("{}.", unique.join(", ")))
}

/// whisper.cpp marks silence and noise with bracketed tags such as `[BLANK_AUDIO]`, `(music)` or
/// `[Música]`. Those aren't speech.
pub fn clean_transcript(text: &str) -> String {
    static TAGS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\[[^\]]*\]|\([^)]*\)|\*[^*]*\*").expect("valid pattern"));
    text.lines()
        .map(|line| TAGS.replace_all(line, ""))
        .flat_map(|line| line.split_whitespace().map(str::to_owned).collect::<Vec<_>>())
        .collect::<Vec<_>>()
        .join(" ")
}

/// whisper.cpp with one model loaded for the life of the process.
pub struct Whisper {
    context: Arc<WhisperContext>,
    /// A language code, or `None` to detect it per utterance.
    language: Option<String>,
}

impl Whisper {
    /// Loads a ggml model, such as ggml-large-v3-turbo-q5_0.bin or ggml-base.bin (multilingual).
    pub fn load(model: &Path, language: Option<String>) -> Result<Self, String> {
        // whisper.cpp logs every step of every utterance on stderr; the Notetaker logs its own.
        whisper_rs::install_logging_hooks();
        let context = WhisperContext::new_with_params(model, WhisperContextParameters::default())
            .map_err(|e| format!("Couldn't load the whisper model {}: {e}", model.display()))?;
        Ok(Self {
            context: Arc::new(context),
            language,
        })
    }
}

impl Transcriber for Whisper {
    async fn transcribe(&self, utterance: Utterance, hints: Hints) -> Result<Transcription, String> {
        let context = Arc::clone(&self.context);
        let fixed = self.language.clone();
        tokio::task::spawn_blocking(move || transcribe(&context, fixed, &utterance, &hints))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())
    }
}

fn transcribe(
    context: &WhisperContext,
    fixed: Option<String>,
    utterance: &Utterance,
    hints: &Hints,
) -> Result<Transcription, whisper_rs::WhisperError> {
    let mut state = context.create_state()?;
    let pcm: Vec<f32> = utterance
        .samples
        .iter()
        .map(|&s| f32::from(s) / 32768.0)
        .collect();
    let mut params = FullParams::new(SamplingStrategy::BeamSearch {
        beam_size: 5,
        patience: -1.0,
    });
    // whisper-cli's default: up to four threads.
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(4));
    params.set_n_threads(threads as i32);
    let (language, sure) = match fixed {
        Some(language) => (language, true),
        None => {
            state.pcm_to_mel(&pcm, threads)?;
            let (id, probabilities) = state.lang_detect(0, threads)?;
            let detected = whisper_rs::get_lang_str(id)
                .expect("whisper.cpp names a language it detected")
                .to_owned();
            let probability = probabilities[id as usize];
            match &hints.language {
                // Too short or unclear to tell: hear it in the call's language instead of a guess.
                Some(call) if probability < MIN_LANGUAGE_PROBABILITY => (call.clone(), false),
                _ => (detected, probability >= MIN_LANGUAGE_PROBABILITY),
            }
        }
    };
    params.set_language(Some(&language));
    let prompt = names_prompt(&hints.names);
    if let Some(prompt) = &prompt {
        params.set_initial_prompt(prompt);
    }
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_special(false);
    params.set_print_timestamps(false);
    state.full(params, &pcm)?;
    let mut text = String::new();
    for segment in state.as_iter() {
        text.push_str(&segment.to_str_lossy()?);
        text.push('\n');
    }
    Ok(Transcription {
        text: clean_transcript(&text),
        language: sure.then_some(language),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whisper_noise_tags_are_not_speech() {
        assert_eq!(
            clean_transcript(" [BLANK_AUDIO]\n Vale, (risas) lo hago. *tos*\n[Música]\n"),
            "Vale, lo hago."
        );
        assert_eq!(clean_transcript("[BLANK_AUDIO]"), "");
    }

    #[test]
    fn the_prompt_names_each_person_once() {
        let names = ["Priya", " Bea ", "Priya", ""].map(String::from);
        assert_eq!(names_prompt(&names).as_deref(), Some("Priya, Bea."));
        assert_eq!(names_prompt(&[]), None);
    }
}
