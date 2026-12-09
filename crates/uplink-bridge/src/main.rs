//! `uplink-bridge`, which links this machine to an Uplink Room team. It pairs the machine, runs
//! the bridge that shares its terminals and starts the room's runs, shares a terminal from here,
//! stops sharing and unlinks; the rest is still in the TypeScript bridge.

mod bridge;
mod config;
mod local;
mod lock;
mod pty;
mod shell;

use std::path::PathBuf;
use std::process::ExitCode;

use serde_json::json;

use crate::local::LocalError;

const USAGE: &str = "Usage: uplink-bridge pair <code> --url <url> | service install [--no-linger] | service uninstall | service status | t3-pair [--url <t3 url>] [--token <pairing token>] [--base-dir <t3 data dir>] | run | share [-- cmd] | codex [ARGS] | codex -- PROGRAM [ARGS] | hook <event> | codex-hook <event> | inbox --wait | say [--key K --socket S] --in <place> <text> | reply [--key K --socket S] <messageId> <text> | limits [--most-open-access watch|suggest|drive|open --slots N --longest-profile-ms N] | t3-threads | t3-share <thread id>... | t3-unshare <thread id>... | stop-sharing | unlink | rex-open [--session S] [--cwd DIR] [--title T] [-- cmd] | rex-tabs | share-rex <tab> [--access level] | unshare-rex <tab> | rex-host [--command C | -- cmd]";

const PAIR_USAGE: &str = "Usage: uplink-bridge pair <code> --url <convex url>";

/// Commands of the TypeScript bridge that this one doesn't have yet.
const NOT_YET: &[&str] = &[
    "service",
    "limits",
    "t3-pair",
    "t3-threads",
    "t3-share",
    "t3-unshare",
    "codex",
    "codex-hook",
    "hook",
    "inbox",
    "say",
    "reply",
    "rex-open",
    "rex-host",
    "rex-tabs",
    "share-rex",
    "unshare-rex",
];

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(reason) => {
            eprintln!("Bridge command failed: {reason}");
            ExitCode::FAILURE
        }
    }
}

async fn run(args: &[String]) -> Result<(), String> {
    let (command, rest) = args
        .split_first()
        .map_or(("", &[][..]), |(command, rest)| (command.as_str(), rest));
    match command {
        "pair" => pair(rest).await,
        "run" => {
            let (home, socket) = place()?;
            bridge::run(&home, &socket).await
        }
        "share" => share(rest).await,
        "unlink" => unlink().await,
        "stop-sharing" => stop_sharing().await,
        name if NOT_YET.contains(&name) => Err(format!(
            "`uplink-bridge {name}` isn't in the Rust uplink-bridge yet. The TypeScript uplink-bridge still has it."
        )),
        _ => {
            println!("{USAGE}");
            Ok(())
        }
    }
}

/// The bridge's folder, and where a bridge running with it answers.
fn place() -> Result<(PathBuf, String), String> {
    let home = config::home()?;
    let socket = config::socket_path(&home);
    Ok((home, socket))
}

async fn pair(args: &[String]) -> Result<(), String> {
    let mut words = args.iter();
    let (mut code, mut url) = (None, None);
    while let Some(word) = words.next() {
        match word.as_str() {
            "--url" => url = words.next(),
            _ if code.is_none() => code = Some(word),
            _ => {}
        }
    }
    let (Some(code), Some(url)) = (code, url) else {
        return Err(PAIR_USAGE.into());
    };
    let (home, socket) = place()?;
    // A config this command can't read must stop it before the code is used up.
    config::load(&home)?;
    // A running bridge keeps its pairing, profiles and threads in memory, so pairing under it
    // would mix two pairings. Checked before the code is used, so a refused pair can be retried.
    if local::bridge_running(&socket).await {
        return Err("A bridge is running with this config. Stop it first (end uplink-bridge run, quit the Uplink Room app, or systemctl --user stop uplink-bridge), then pair again.".into());
    }
    let hostname = gethostname::gethostname().to_string_lossy().into_owned();
    let pairing = uplink_core::bridge::pair(url, code, &hostname, platform())
        .await
        .map_err(|e| e.message)?;
    config::forget_pairing_files(&home)?;
    config::update(&home, |saved| config::save_pairing(saved, pairing, url))?;
    println!("Machine paired. Run uplink-bridge run to share terminals.");
    Ok(())
}

async fn share(args: &[String]) -> Result<(), String> {
    let (_, socket) = place()?;
    let words = match args.iter().position(|word| word == "--") {
        Some(dashes) => &args[dashes + 1..],
        None => args,
    };
    let cwd = std::env::current_dir().map_err(|e| format!("Could not find this folder: {e}"))?;
    let mut request = json!({ "type": "share", "cwd": cwd.to_string_lossy() });
    if !words.is_empty() {
        request["command"] = shell::quote_command(words).into();
    }
    match local::request(&socket, request).await {
        Ok(shared) => {
            println!(
                "Sharing terminal {}",
                shared["localRef"].as_str().unwrap_or_default()
            );
            Ok(())
        }
        Err(LocalError::NoBridge) => {
            Err("No bridge is running with this config. Start one with uplink-bridge run.".into())
        }
        Err(LocalError::Failed(reason)) => Err(reason),
    }
}

async fn unlink() -> Result<(), String> {
    let (home, socket) = place()?;
    match local::request(&socket, json!({ "type": "unlink" })).await {
        // A running bridge stops sharing and deletes its profiles and threads itself.
        Ok(_) => {}
        Err(LocalError::NoBridge) => config::forget_pairing_files(&home)?,
        Err(LocalError::Failed(reason)) => return Err(reason),
    }
    config::update(&home, config::forget_pairing)?;
    println!("Machine unlinked.");
    Ok(())
}

async fn stop_sharing() -> Result<(), String> {
    let (_, socket) = place()?;
    match local::request(&socket, json!({ "type": "stop-sharing" })).await {
        Ok(_) => {
            println!("Sharing stopped.");
            Ok(())
        }
        Err(LocalError::NoBridge) => {
            Err("No bridge is running with this config, so nothing is shared.".into())
        }
        Err(LocalError::Failed(reason)) => Err(reason),
    }
}

/// The machine's system in Node's names, which the room has always been sent.
pub(crate) fn platform() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        os => os,
    }
}
