//! Claude Code in a terminal the bridge starts with `claude` (ADR 0026). The bridge writes a
//! settings file into its own folder and passes it with `--settings`, which adds hooks for that
//! session only and never touches the person's own settings: hooks from `--settings` merge with
//! theirs (code.claude.com/docs/en/hooks, "Hook entries merge across settings levels rather than
//! replacing each other").
//!
//! The hooks run `uplink-bridge hook EVENT`, which tells the bridge the run's state:
//! `UserPromptSubmit`, `PostToolUse` and `PostToolUseFailure` say Working, `Stop` says Done, and
//! `StopFailure`, which Claude Code fires instead of `Stop` when a turn ends in an API error,
//! says Failed. There is no `PermissionRequest` hook: approvals of a session the bridge started
//! stay in its terminal. A `PermissionRequest` from hooks of the person's own still goes to the
//! room, and its driver answers it there.

use std::io::Write;
use std::path::Path;

use serde_json::{Value, json};

use crate::config;
use crate::shell::quote_command;

/// The hooks answer at once; this only bounds a bridge that stopped answering (claudeHooks.ts).
const HOOK_TIMEOUT_S: u64 = 30;

/// Writes the settings file, `claude-hooks.json` in the bridge's folder, afresh for each terminal,
/// so one removed meanwhile is back. Each hook runs this bridge's own program by its path, so it
/// reaches this bridge even when `uplink-bridge` on PATH is another install.
pub fn write_settings(home: &Path, bridge: &Path) -> Result<String, String> {
    let hook = |event: &str| json!({ "type": "command", "command": bridge, "args": ["hook", event], "timeout": HOOK_TIMEOUT_S });
    let on = |event: &str| json!([{ "hooks": [hook(event)] }]);
    let on_tools = |event: &str| json!([{ "matcher": "*", "hooks": [hook(event)] }]);
    let settings = json!({ "hooks": {
        "UserPromptSubmit": on("UserPromptSubmit"),
        "PostToolUse": on_tools("PostToolUse"),
        "PostToolUseFailure": on_tools("PostToolUseFailure"),
        "Stop": on("Stop"),
        "StopFailure": on("StopFailure"),
    } });
    let file = home.join("claude-hooks.json");
    let failed = |e: std::io::Error| format!("Could not write {}: {e}", file.display());
    match std::fs::remove_file(&file) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(failed(e)),
        _ => {}
    }
    let text = serde_json::to_string_pretty(&settings).expect("JSON values serialize");
    config::private_file(&file)
        .and_then(|mut written| written.write_all(format!("{text}\n").as_bytes()))
        .map_err(failed)?;
    Ok(file.to_string_lossy().into_owned())
}

/// A command line that starts Claude Code, with `--settings FILE` after its program word.
pub fn with_settings(command: &str, file: &str) -> String {
    let Some(end) = program_end(command) else {
        return command.into();
    };
    let settings = quote_command(&[file.to_owned()]);
    format!(
        "{} --settings {settings}{}",
        &command[..end],
        &command[end..]
    )
}

/// Where the program word of a command line ends: `claude`, `'/opt/bin/claude'`, or on Windows
/// `& 'C:\x\claude.exe'`.
fn program_end(command: &str) -> Option<usize> {
    let mut at = command.len() - command.trim_start().len();
    if cfg!(windows) && command[at..].starts_with('&') {
        at += 1;
        at += command[at..].len() - command[at..].trim_start().len();
    }
    let rest = &command[at..];
    let length = if let Some(quoted) = rest.strip_prefix('\'') {
        // A POSIX single-quoted word goes on through `'\''`, a quote put back in.
        let mut from = 0;
        loop {
            let close = from + quoted[from..].find('\'')?;
            if quoted[close..].starts_with("'\\''") {
                from = close + 4;
            } else {
                break close + 2;
            }
        }
    } else if let Some(quoted) = rest.strip_prefix('"') {
        quoted.find('"')? + 2
    } else {
        rest.find(|c: char| c.is_whitespace() || c == '\'' || c == '"')
            .unwrap_or(rest.len())
    };
    (length > 0).then_some(at + length)
}

/// The run state a Claude Code hook says, from the event and its input.
pub fn update(event: &str, payload: &Value) -> Option<Value> {
    let text = |field: &str| payload[field].as_str();
    Some(match event {
        "PermissionRequest" => {
            let tool = text("tool_name").unwrap_or("this action");
            let mut prompt = json!({ "kind": "approval",
                "text": text("message").map_or_else(|| format!("Allow {tool}?"), str::to_owned) });
            if let Some(command) = payload["tool_input"]["command"].as_str() {
                prompt["action"] = command.into();
            }
            json!({ "state": "waiting", "prompt": prompt })
        }
        "Stop" => json!({ "state": "done" }),
        "StopFailure" => json!({ "state": "failed" }),
        "UserPromptSubmit" | "PreToolUse" | "PostToolUse" | "PostToolUseFailure" => {
            json!({ "state": "working" })
        }
        "Notification" if text("notification_type") == Some("idle_prompt") => {
            let asked = text("message").unwrap_or("Claude Code needs its driver.");
            json!({ "state": "waiting", "prompt": { "kind": "question", "text": asked } })
        }
        _ => return None,
    })
}

/// A `PermissionRequest` hook's answer, which Codex reads the same way.
pub fn decision(behavior: &str) -> Value {
    json!({ "hookSpecificOutput": { "hookEventName": "PermissionRequest",
        "decision": { "behavior": behavior } } })
}
