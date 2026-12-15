//! The programs the app ships with, `uplink` and `uplink-bridge`, run for the setup: the app
//! asks them rather than doing what they do a second time.

use std::ffi::OsString;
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

async fn command(name: &str) -> Command {
    let mut command = Command::new(program(name));
    command.stdin(Stdio::null());
    if let Some(path) = search_path().await {
        command.env("PATH", path);
    }
    command
}

/// The PATH the programs the app runs get, so they find `claude`, `codex` and the like where a
/// terminal would. An app opened from the Finder or the Dock starts with macOS's short PATH
/// (`/usr/bin:/bin:/usr/sbin:/sbin`), not the one the person's shell builds, so `uplink mcp
/// install claude` couldn't find a Claude Code installed in ~/.local/bin or by Homebrew. Worked
/// out once, off the UI thread: the login shell can take up to 5 seconds to answer.
async fn search_path() -> Option<&'static OsString> {
    static PATH: tokio::sync::OnceCell<Option<OsString>> = tokio::sync::OnceCell::const_new();
    PATH.get_or_init(|| async {
        if cfg!(windows) {
            return None;
        }
        tokio::task::spawn_blocking(|| {
            let shell = crate::desktop::path::login_shell_path().unwrap_or_default();
            let own = std::env::var("PATH").unwrap_or_default();
            let usual = crate::desktop::path::default_path(crate::desktop::update::Os::CURRENT);
            let home = std::env::var("HOME").ok().filter(|home| !home.is_empty());
            Some(merged_path(&shell, &own, &usual, home.as_deref()).into())
        })
        .await
        .ok()
        .flatten()
    })
    .await
    .as_ref()
}

/// The folders a program is looked for in, in order and each once: the login shell's PATH (what a
/// terminal has), the app's own, the system's usual folders, then where the common installers put
/// command-line tools, for a shell that didn't answer in time.
pub(super) fn merged_path(shell: &[String], own: &str, usual: &[String], home: Option<&str>) -> String {
    let mut common: Vec<String> = ["/opt/homebrew/bin", "/opt/homebrew/sbin", "/usr/local/bin"].map(String::from).to_vec();
    if let Some(home) = home {
        for dir in [".local/bin", ".claude/local", ".npm-global/bin", ".bun/bin", ".volta/bin", ".cargo/bin", "bin"] {
            common.push(format!("{}/{dir}", home.trim_end_matches('/')));
        }
    }
    let mut dirs: Vec<String> = Vec::new();
    let all = shell.iter().cloned().chain(own.split(':').map(String::from)).chain(usual.iter().cloned()).chain(common);
    for dir in all {
        if !dir.is_empty() && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs.join(":")
}

/// Runs `name` with `args` to its end: what it printed, or why it failed.
pub async fn run(name: &str, args: Vec<String>) -> Result<String, String> {
    let output = command(name).await.args(args).output().await.map_err(|e| started(name, e))?;
    answer(output)
}

/// `uplink-bridge run`, until it exits or the app stops it. What it writes goes where the app's
/// own output goes.
pub async fn serve() {
    // One that can't start, or that finds another bridge holding the socket, leaves this
    // computer as it was: shared by the other bridge, or not at all.
    command("uplink-bridge").await.arg("run").stdout(Stdio::null()).kill_on_drop(true).status().await.ok();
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
