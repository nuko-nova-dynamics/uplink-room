//! `uplink-notetaker`: runs the Notetaker on this machine (ADR 0008).
//!
//! ```text
//! UPLINK_URL=https://<deployment>.convex.site \
//! UPLINK_AGENT_KEY=urk_... \
//! uplink-notetaker --model ~/.local/share/uplink-room/whisper/ggml-base.bin
//! ```
//!
//! The agent key needs the room.read, messages.post, calls.join and calls.notes scopes. It is read
//! from the environment only, so it never shows in `ps`.

use std::path::PathBuf;
use std::process::ExitCode;

use uplink_notetaker::summary::DEFAULT_SUMMARIZER;
use uplink_notetaker::utterances::DEFAULT_THRESHOLD;

struct Options {
    url: Option<String>,
    model: Option<PathBuf>,
    language: Option<String>,
    summarize_with: String,
    threshold: f64,
}

fn usage() -> String {
    format!(
        "uplink-notetaker [--url URL] [--model PATH] [--language auto]
                 [--summarize-with '{DEFAULT_SUMMARIZER}'] [--vad-threshold {DEFAULT_THRESHOLD}]

Joins the Uplink Room calls it's asked to join, transcribes each participant with
whisper.cpp on this machine, and posts call notes and proposed tasks when the call ends.

Environment: UPLINK_URL (the deployment's site URL), UPLINK_AGENT_KEY (required),
WHISPER_MODEL (a ggml model file)."
    )
}

/// `None` for `--help`.
fn options(args: &[String]) -> Result<Option<Options>, String> {
    let mut options = Options {
        url: std::env::var("UPLINK_URL").ok(),
        model: std::env::var_os("WHISPER_MODEL").map(PathBuf::from),
        language: None,
        summarize_with: DEFAULT_SUMMARIZER.into(),
        threshold: DEFAULT_THRESHOLD,
    };
    let mut words = args.iter();
    while let Some(word) = words.next() {
        if word == "--help" {
            return Ok(None);
        }
        let mut value = || {
            words
                .next()
                .cloned()
                .ok_or_else(|| format!("{word} needs a value. See --help."))
        };
        match word.as_str() {
            "--url" => options.url = Some(value()?),
            "--model" => options.model = Some(value()?.into()),
            "--language" => {
                let language = value()?;
                options.language = (language != "auto").then_some(language);
            }
            "--summarize-with" => options.summarize_with = value()?,
            "--vad-threshold" => {
                let threshold = value()?;
                options.threshold = threshold
                    .parse()
                    .map_err(|_| format!("--vad-threshold must be a number, not {threshold}."))?;
            }
            _ => return Err(format!("Unknown option {word}. See --help.")),
        }
    }
    Ok(Some(options))
}

#[tokio::main]
async fn main() -> ExitCode {
    uplink_core::tls::install();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let options = match options(&args) {
        Ok(Some(options)) => options,
        Ok(None) => {
            println!("{}", usage());
            return ExitCode::SUCCESS;
        }
        Err(reason) => {
            eprintln!("{reason}");
            return ExitCode::from(2);
        }
    };
    let key = std::env::var("UPLINK_AGENT_KEY").ok();
    let (Some(url), Some(key), Some(model)) = (options.url.clone(), key, options.model.clone())
    else {
        eprintln!(
            "Set UPLINK_URL, UPLINK_AGENT_KEY and WHISPER_MODEL (or --url and --model). See --help."
        );
        return ExitCode::from(2);
    };
    run(&url, &key, &model, options).await
}

#[cfg(feature = "livekit")]
async fn run(url: &str, key: &str, model: &std::path::Path, options: Options) -> ExitCode {
    use uplink_notetaker::media::livekit::LiveKit;
    use uplink_notetaker::notetaker::{Notetaker, log};
    use uplink_notetaker::summary::Summarizer;
    use uplink_notetaker::transcribe::Whisper;

    let room = match uplink_core::room::RoomClient::new(url, key) {
        Ok(room) => room,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    let whisper = match Whisper::load(model, options.language) {
        Ok(whisper) => whisper,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    let notetaker = Notetaker::new(
        room,
        LiveKit,
        whisper,
        Summarizer::new(options.summarize_with),
        options.threshold,
    );
    log("Watching for calls to join.");
    notetaker
        .run(async {
            shutdown().await;
            log("Leaving calls.");
        })
        .await;
    ExitCode::SUCCESS
}

#[cfg(not(feature = "livekit"))]
async fn run(_url: &str, _key: &str, _model: &std::path::Path, _options: Options) -> ExitCode {
    eprintln!("This uplink-notetaker was built without the livekit feature, so it can't join calls.");
    ExitCode::from(2)
}

#[cfg(all(feature = "livekit", unix))]
async fn shutdown() {
    use tokio::signal::unix::{SignalKind, signal};
    let mut terminate = signal(SignalKind::terminate()).expect("SIGTERM can be watched");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = terminate.recv() => {}
    }
}

#[cfg(all(feature = "livekit", windows))]
async fn shutdown() {
    let _ = tokio::signal::ctrl_c().await;
}
