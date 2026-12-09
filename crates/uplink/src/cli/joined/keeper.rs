//! `uplink joined-keeper <key>`, which `uplink join` starts on its own: it keeps a joined run live.
//! It sends the run's heartbeat, watches `joined.waiting` live and writes the count where the
//! hooks read it, ends the run when the harness process exits (or 12 hours after the join when no
//! harness process was found), and for Codex puts each message into the session.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Map;
use tokio::sync::watch;

use super::Session;
use super::processes::is_running;
use crate::cli::Failure;
use crate::cli::command::{Action, Command, Parsed};

/// How often the keeper checks that the harness process still runs (joinedRun.ts).
const PROCESS_POLL: Duration = Duration::from_secs(2);
/// How long a run with no harness process to watch stays live (joinedRun.ts UNWATCHED_MS).
const UNWATCHED_MS: u64 = 12 * 60 * 60 * 1000;
/// The pause after a failure, doubled each time up to the most (protocol drain.ts).
pub(super) const RETRY_MIN: Duration = Duration::from_secs(1);
pub(super) const RETRY_MAX: Duration = Duration::from_secs(30);

pub fn command() -> Command {
    let mut keeper = Command::new(
        "joined-keeper",
        "Keeps a joined session's run live; uplink join starts it",
        Action::Native(|p| Box::pin(keep(p))),
    )
    .arg("key", true, false, "")
    .opt("home", Some("dir"), "UPLINK_HOME");
    keeper.hidden = true;
    keeper
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// Doubles a retry pause, up to the most.
pub(super) fn longer(pause: Duration) -> Duration {
    (pause * 2).min(RETRY_MAX)
}

/// Why the keeper stopped.
enum Stop {
    Left,
    Ended,
    SessionEnded,
    Unwatched,
}

async fn keep(parsed: &Parsed<'_>) -> Result<(), Failure> {
    let key = parsed.positionals[0].clone();
    let Some(session) = super::read(&key) else {
        return Ok(());
    };
    super::write_keeper_pid(&key, std::process::id())?;
    let client = super::client(&session)?;
    let ended = Arc::new(AtomicBool::new(false));
    let (count, waiting) = watch::channel(0u64);
    let watching = tokio::spawn(watch_waiting(
        session.clone(),
        key.clone(),
        count,
        ended.clone(),
    ));
    #[cfg(unix)]
    let delivering = (session.via == "codex").then(|| {
        tokio::spawn(super::codex::deliver(
            session.clone(),
            waiting.clone(),
            ended.clone(),
        ))
    });
    drop(waiting);

    let beat = Duration::from_millis(session.heartbeat_ms);
    let mut last_beat = tokio::time::Instant::now();
    let stop = loop {
        if ended.load(Ordering::Relaxed) {
            break Stop::Ended;
        }
        if super::read(&key).is_none_or(|current| current.token != session.token) {
            break Stop::Left;
        }
        match session.harness_pid {
            Some(pid) if !is_running(pid) => break Stop::SessionEnded,
            None if now_ms().saturating_sub(session.joined_at) >= UNWATCHED_MS => {
                break Stop::Unwatched;
            }
            _ => {}
        }
        if last_beat.elapsed() >= beat {
            last_beat = tokio::time::Instant::now();
            if let Err(error) = client.call("joined.heartbeat", Map::new()).await
                && super::ended(&error)
            {
                ended.store(true, Ordering::Relaxed);
            }
        }
        tokio::time::sleep(PROCESS_POLL.min(beat)).await;
    };
    watching.abort();
    #[cfg(unix)]
    if let Some(delivering) = delivering {
        delivering.abort();
    }
    match stop {
        Stop::SessionEnded => {
            let _ = super::leave(&key, &session, "session_ended").await;
        }
        // A session it couldn't watch leaves as `uplink leave` would.
        Stop::Unwatched => {
            let _ = super::leave(&key, &session, "left").await;
        }
        Stop::Ended => super::forget(&key, &session).await,
        Stop::Left => {}
    }
    Ok(())
}

/// Keeps a live watch of `joined.waiting` open, writing each count where the hooks read it and
/// passing it on for Codex delivery. A watch that can't open, or drops, opens again.
async fn watch_waiting(
    session: Session,
    key: String,
    count: watch::Sender<u64>,
    ended: Arc<AtomicBool>,
) {
    let Ok(client) = super::client(&session) else {
        return;
    };
    let mut pause = RETRY_MIN;
    loop {
        if let Ok(mut live) = client.watch("joined.waiting", Map::new()).await {
            while let Some(update) = live.next().await {
                match update {
                    Ok(result) => {
                        pause = RETRY_MIN;
                        let waiting = result["waiting"].as_u64().unwrap_or_default();
                        let _ = super::write_waiting(&key, waiting);
                        count.send_replace(waiting);
                    }
                    Err(error) if super::ended(&error) => {
                        ended.store(true, Ordering::Relaxed);
                        return;
                    }
                    Err(_) => {}
                }
            }
        }
        tokio::time::sleep(pause).await;
        pause = longer(pause);
    }
}
