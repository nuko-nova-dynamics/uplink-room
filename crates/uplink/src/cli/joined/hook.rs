//! `uplink hook claude <event>`: the Claude Code hooks `uplink join` adds (claude.rs) run this.
//! Each finds its joined session by the `session_id` Claude Code passes it. During a turn they
//! hand the session its waiting messages as `additionalContext`; while it is idle, the newest
//! `Stop` or `SessionStart` waiter takes them and exits 2, so Claude Code wakes the session.
//!
//! A hook never blocks or fails the session: a room that can't be reached, or a session that never
//! joined, answers nothing and exits 0.

use std::io::Write;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::time::Instant;
use uplink_core::joined::format_deliveries;

use super::files::random_id;
use super::processes::is_running;
use super::{Session, Taken, Turn};
use crate::cli::Failure;
use crate::cli::command::{Action, Command, Parsed};

const EVENTS: [&str; 6] = [
    "post-tool-use",
    "user-prompt-submit",
    "stop",
    "stop-failure",
    "session-start",
    "session-end",
];

/// How often an idle session's waiter looks for messages and for a newer waiter (joinedRun.ts).
const WAIT_POLL: Duration = Duration::from_millis(500);
/// How often a waiter asks the room itself when the keeper hasn't written a count (joinedRun.ts).
const NO_COUNT_POLL: Duration = Duration::from_secs(5);

const ENDED_NOTE: &str = "Uplink Room: this session's joined run ended (it left, its sign-in was revoked, someone stopped it, or its heartbeat stopped), so messages no longer reach it. `uplink join --team <team>` joins it again.";

pub fn command() -> Command {
    let mut hook = Command::new(
        "hook",
        "Run by the Claude Code hooks uplink join adds",
        Action::Group,
    );
    hook.hidden = true;
    hook.commands.push(
        Command::new(
            "claude",
            "One Claude Code hook of a joined session",
            Action::Hook,
        )
        .arg("event", true, false, "")
        .opt("home", Some("dir"), "UPLINK_HOME"),
    );
    hook
}

/// What a hook prints for Claude Code, its exit code, and the take it delivers once printed.
struct Answer {
    code: i32,
    stdout: String,
    stderr: String,
    deliver: Option<(Session, Value)>,
}

impl Answer {
    fn nothing() -> Self {
        Self {
            code: 0,
            stdout: String::new(),
            stderr: String::new(),
            deliver: None,
        }
    }
}

fn context(event: &str, text: &str) -> String {
    let output =
        json!({ "hookSpecificOutput": { "hookEventName": event, "additionalContext": text } });
    format!("{output}\n")
}

/// Runs one hook and returns its exit code.
pub async fn run(parsed: &Parsed<'_>) -> Result<i32, Failure> {
    let event = parsed.positionals[0].as_str();
    if !EVENTS.contains(&event) {
        return Err(Failure::new(
            "usage",
            format!("Unknown hook event {event}."),
        ));
    }
    let input = tokio::task::spawn_blocking(|| std::io::read_to_string(std::io::stdin()))
        .await
        .ok()
        .and_then(Result::ok)
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    let answer = claude_hook(event, &input).await;
    // The messages are delivered only once Claude Code has the output: a write that fails (it
    // stopped reading) leaves them claimed, and they come again.
    let written = (|| {
        if !answer.stdout.is_empty() {
            let mut stdout = std::io::stdout().lock();
            stdout.write_all(answer.stdout.as_bytes())?;
            stdout.flush()?;
        }
        if !answer.stderr.is_empty() {
            let mut stderr = std::io::stderr().lock();
            stderr.write_all(answer.stderr.as_bytes())?;
            stderr.flush()?;
        }
        Ok::<_, std::io::Error>(())
    })();
    written.map_err(|e| Failure::new("error", e.to_string()))?;
    if let Some((session, taken)) = &answer.deliver {
        super::settle(session, taken, true).await;
    }
    Ok(answer.code)
}

async fn claude_hook(event: &str, input: &Value) -> Answer {
    let Some(session_id) = input["session_id"].as_str().filter(|s| !s.is_empty()) else {
        return Answer::nothing();
    };
    // A subagent's hook carries the main session's id: what it took would reach only the
    // subagent, and its tool calls say nothing about the main session's turn.
    if input["agent_id"].as_str().is_some_and(|a| !a.is_empty()) {
        return Answer::nothing();
    }
    let key = super::key("claude-code", session_id);
    let Some(session) = super::read(&key) else {
        return Answer::nothing();
    };
    // Only the session's own Claude Code runs its hooks: anything else can name its session_id.
    if !super::from_harness(&session).await {
        return Answer::nothing();
    }
    if event == "session-end" {
        let _ = super::leave(&key, &session, "session_ended").await;
        return Answer::nothing();
    }
    // The project's hooks stay while any session there uses them, so a session that joined with
    // --channel or --no-hooks runs them too: it takes nothing through them.
    if session.via != "hooks" {
        return Answer::nothing();
    }
    let name = input["hook_event_name"].as_str().unwrap_or("PostToolUse");
    if event == "post-tool-use" || event == "user-prompt-submit" {
        let turn = super::read_turn(&key);
        let _ = super::write_turn(
            &key,
            &Turn {
                turn: "working".into(),
                ..turn
            },
        );
        // The keeper's count saves a call to the room after every tool call; with none yet, ask.
        if super::read_waiting(&key) == Some(0) {
            return Answer::nothing();
        }
        let how = if event == "post-tool-use" {
            "mid_task"
        } else {
            "next_turn"
        };
        return match super::take(&session, how).await {
            Taken::Ended => {
                super::forget(&key, &session).await;
                Answer {
                    stdout: context(name, ENDED_NOTE),
                    ..Answer::nothing()
                }
            }
            Taken::Messages(taken) => Answer {
                stdout: context(name, &deliveries(&taken)),
                deliver: Some((session, taken)),
                ..Answer::nothing()
            },
            Taken::Nothing | Taken::Failed => Answer::nothing(),
        };
    }
    let compacting = event == "session-start" && input["source"] == "compact";
    wait(&key, session, compacting).await
}

fn deliveries(taken: &Value) -> String {
    format_deliveries(taken["messages"].as_array().map_or(&[], Vec::as_slice))
}

/// Whether the session this waiter waits for is still the joined one, and its harness still runs.
fn still_joined(key: &str, session: &Session) -> bool {
    super::read(key).is_some_and(|current| current.token == session.token)
        && session.harness_pid.is_none_or(is_running)
}

/// An idle session's waiter (`Stop`, `StopFailure`, `SessionStart`, run with `asyncRewake`). It
/// waits until a message comes while the session is idle, takes it, and exits 2 with the text on
/// stderr, which Claude Code shows the session as it wakes it. A newer waiter replaces it, and it
/// exits 0 when the session leaves or its harness exits. `compacting`: a SessionStart from
/// compaction, which Claude Code also fires mid-turn, so it doesn't mark the session idle.
async fn wait(key: &str, session: Session, compacting: bool) -> Answer {
    let waiter = random_id();
    let turn = super::read_turn(key);
    let _ = super::write_turn(
        key,
        &Turn {
            turn: if compacting { turn.turn } else { "idle".into() },
            waiter_id: Some(waiter.clone()),
        },
    );
    let mine = |turn: &Turn| turn.waiter_id.as_deref() == Some(waiter.as_str());
    let mut asked: Option<Instant> = None;
    loop {
        let now = super::read_turn(key);
        if !mine(&now) || !still_joined(key, &session) {
            return Answer::nothing();
        }
        // Without the keeper's count, the room itself is asked, at most every few seconds.
        let ask = match super::read_waiting(key) {
            Some(waiting) => waiting > 0,
            None => asked.is_none_or(|at| at.elapsed() >= NO_COUNT_POLL),
        };
        if now.turn == "idle" && ask {
            asked = Some(Instant::now());
            match super::take(&session, "next_turn").await {
                Taken::Ended => {
                    super::forget(key, &session).await;
                    return Answer::nothing();
                }
                Taken::Messages(taken) => {
                    // The take can outlast this waiter or the idle turn it waited on: the claim
                    // goes back rather than waking Claude during a newer turn.
                    let latest = super::read_turn(key);
                    if !mine(&latest) || latest.turn != "idle" || !still_joined(key, &session) {
                        super::settle(&session, &taken, false).await;
                        return Answer::nothing();
                    }
                    return Answer {
                        code: 2,
                        stderr: format!("{}\n", deliveries(&taken)),
                        deliver: Some((session, taken)),
                        ..Answer::nothing()
                    };
                }
                Taken::Nothing | Taken::Failed => {}
            }
        }
        tokio::time::sleep(WAIT_POLL).await;
    }
}
