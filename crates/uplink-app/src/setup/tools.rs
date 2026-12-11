//! The programs the app ships with, `uplink` and `uplink-bridge`, run for the setup: the app
//! asks them rather than doing what they do a second time.

use std::path::PathBuf;
use std::process::{Output, Stdio};

use serde_json::Value;
use tokio::process::Command;

/// The program beside the app's own, where the installers put all of them, else the one on PATH.
fn program(name: &str) -> PathBuf {
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    std::env::current_exe()
        .ok()
        .and_then(|app| Some(app.parent()?.join(&file)))
        .filter(|beside| beside.is_file())
        .unwrap_or_else(|| file.into())
}

fn command(name: &str) -> Command {
    let mut command = Command::new(program(name));
    command.stdin(Stdio::null());
    command
}

/// Runs `name` with `args` to its end: what it printed, or why it failed.
pub async fn run(name: &str, args: Vec<String>) -> Result<String, String> {
    let output = command(name).args(args).output().await.map_err(|e| started(name, e))?;
    answer(output)
}

/// `uplink-bridge run`, until it exits or the app stops it. What it writes goes where the app's
/// own output goes.
pub async fn serve() {
    // One that can't start, or that finds another bridge holding the socket, leaves this
    // computer as it was: shared by the other bridge, or not at all.
    command("uplink-bridge").arg("run").stdout(Stdio::null()).kill_on_drop(true).status().await.ok();
}

fn started(name: &str, e: std::io::Error) -> String {
    if e.kind() == std::io::ErrorKind::NotFound {
        format!("{name} isn't installed here: it isn't beside the app or on PATH.")
    } else {
        format!("Could not start {name}: {e}")
    }
}

fn answer(output: Output) -> Result<String, String> {
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned());
    }
    Err(why(&String::from_utf8_lossy(&output.stderr)))
}

/// Why a program failed, from the last line it wrote on standard error: `uplink --json`'s
/// `{"ok":false,"error":{...}}` or `uplink-bridge`'s "Bridge command failed: ...".
pub(super) fn why(said: &str) -> String {
    let Some(last) = said.lines().map(str::trim).rfind(|line| !line.is_empty()) else {
        return "It stopped without saying why.".into();
    };
    if let Ok(answer) = serde_json::from_str::<Value>(last)
        && let Some(message) = answer["error"]["message"].as_str()
    {
        return message.to_owned();
    }
    last.strip_prefix("Bridge command failed: ").unwrap_or(last).to_owned()
}
