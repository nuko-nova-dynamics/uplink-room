//! `uplink-bridge`, which links this machine to an Uplink Room team. It pairs the machine, runs
//! the bridge that shares its terminals and starts the room's runs, keeps it running as a service,
//! sets the machine's limits, shares a terminal from here, runs Codex and the Claude Code and
//! Codex hooks of a shared terminal, stops sharing and unlinks; the rest is still in the
//! TypeScript bridge.

mod adapters;
mod bridge;
mod claude;
mod codex;
mod config;
#[cfg(unix)]
mod hermes;
mod limits;
mod local;
mod lock;
mod pty;
mod rex;
#[cfg(unix)]
mod rex_host;
mod service;
mod shell;

use std::path::PathBuf;
use std::process::ExitCode;

use serde_json::{Map, Value, json};

use crate::local::LocalError;

const USAGE: &str = "Usage: uplink-bridge pair <code> --url <url> | service install [--no-linger] | service uninstall | service status | t3-pair [--url <t3 url>] [--token <pairing token>] [--base-dir <t3 data dir>] | run | share [-- cmd] | codex [ARGS] | codex -- PROGRAM [ARGS] | hook <event> | codex-hook <event> | inbox --wait | say [--key K --socket S] --in <place> <text> | reply [--key K --socket S] <messageId> <text> | limits [--most-open-access watch|suggest|drive|open --slots N --longest-profile-ms N] | t3-threads | t3-share <thread id>... | t3-unshare <thread id>... | stop-sharing | unlink | rex-open [--session S] [--cwd DIR] [--title T] [-- cmd] | rex-tabs | share-rex <tab> [--access level] | unshare-rex <tab> | rex-host [--command C | -- cmd]";

const PAIR_USAGE: &str = "Usage: uplink-bridge pair <code> --url <convex url>";

pub(crate) const LIMITS_USAGE: &str = "Usage: uplink-bridge limits [--most-open-access watch|suggest|drive|open] [--slots N] [--longest-profile-ms N]";

const SERVICE_USAGE: &str =
    "Usage: uplink-bridge service install [--no-linger] | uninstall | status";

/// Commands of the TypeScript bridge that this one doesn't have yet.
const NOT_YET: &[&str] = &[
    "t3-pair",
    "t3-threads",
    "t3-share",
    "t3-unshare",
    "inbox",
    "say",
    "reply",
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
        "rex-open" | "rex-tabs" | "share-rex" | "unshare-rex" => {
            let (_, socket) = place()?;
            rex::command(command, rest, &socket).await
        }
        // Runs inside a Rex tab, with or without a bridge, so it needs no pairing.
        #[cfg(unix)]
        "rex-host" => std::process::exit(rex_host::run(rest).await?),
        #[cfg(windows)]
        "rex-host" => Err("Rex tabs are shared on macOS and Linux only.".into()),
        "limits" => limits(rest).await,
        "service" => service(rest).await,
        "unlink" => unlink().await,
        "stop-sharing" => stop_sharing().await,
        "hook" | "codex-hook" => hook(command, rest).await,
        "codex" => {
            // `codex [ARGS]` runs `codex ARGS`, and `codex -- PROGRAM ARGS` runs that program as
            // Codex.
            let words = match rest.iter().position(|word| word == "--") {
                Some(dashes) => rest[dashes + 1..].to_vec(),
                None => std::iter::once("codex".to_owned())
                    .chain(rest.iter().cloned())
                    .collect(),
            };
            let (_, socket) = place()?;
            std::process::exit(codex::run_session(words, socket).await)
        }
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

/// Shows the machine's limits, or sets them first: on the running bridge, which lowers its
/// terminals to them at once and saves them, or in `bridge.json` when none runs.
async fn limits(args: &[String]) -> Result<(), String> {
    let (home, socket) = place()?;
    if !args.is_empty() {
        let saved = config::load(&home)?;
        let limits = limits::with_flags(&saved["limits"], args)?;
        match local::request(
            &socket,
            json!({ "type": "limits", "limits": limits.json() }),
        )
        .await
        {
            Ok(_) => {}
            // Only the flags' fields change: another command may have saved the rest meanwhile.
            Err(LocalError::NoBridge) => config::update(&home, |saved| {
                if let Ok(limits) = limits::with_flags(&saved["limits"], args) {
                    saved.insert("limits".into(), limits.json());
                }
            })?,
            Err(LocalError::Failed(reason)) => return Err(reason),
        }
    }
    let shown = limits::Limits::read(&config::load(&home)?["limits"])?.json();
    println!(
        "{}",
        serde_json::to_string_pretty(&shown).expect("JSON values serialize")
    );
    Ok(())
}

async fn service(args: &[String]) -> Result<(), String> {
    match args.first().map(String::as_str) {
        Some("install") => {
            let (home, socket) = place()?;
            let saved = config::load(&home)?;
            let text = |field: &str| saved.get(field).and_then(|value| value.as_str());
            if text("url").is_none() || text("token").is_none() {
                return Err(
                    "Pair this machine first: uplink-bridge pair <code> --url <convex url>.".into(),
                );
            }
            // A bridge started by hand holds the socket, and a second one beside it would share
            // nothing.
            if local::bridge_running(&socket).await && !service::active() {
                return Err("A bridge is already running here (uplink-bridge run, or the Uplink Room app). Stop it, then install the service.".into());
            }
            let chosen_home = std::env::var_os("UPLINK_BRIDGE_HOME").is_some_and(|h| !h.is_empty());
            service::install(
                !args.iter().any(|arg| arg == "--no-linger"),
                chosen_home.then_some(home.as_path()),
            )
        }
        Some("uninstall") => service::uninstall(),
        Some("status") => service::status(),
        _ => Err(SERVICE_USAGE.into()),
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

/// A Claude Code hook (`hook EVENT`) or a Codex one (`codex-hook EVENT`) in a shared terminal:
/// the tool writes the event's JSON on stdin and reads the bridge's answer, JSON, from stdout.
async fn hook(kind: &str, args: &[String]) -> Result<(), String> {
    use std::io::Read;
    let terminal = std::env::var("UPLINK_TERMINAL_REF").unwrap_or_default();
    let Some(event) = args.first().filter(|_| !terminal.is_empty()) else {
        return Err("A hook must run inside a shared terminal".into());
    };
    let mut input = String::new();
    std::io::stdin()
        .read_to_string(&mut input)
        .map_err(|e| format!("Could not read the hook's input: {e}"))?;
    let (_, socket) = place()?;
    let request = json!({ "type": kind, "terminalId": terminal, "event": event,
        "secret": std::env::var("UPLINK_TERMINAL_SECRET").unwrap_or_default(),
        "payload": hook_payload(&input) });
    let answer = match local::request(&socket, request).await {
        Ok(answer) => answer,
        // A lost bridge must never turn a Claude Code approval into an allow. Codex with no
        // decision asks in the terminal itself.
        Err(_) if kind == "hook" && event == "PermissionRequest" => json!({ "hookSpecificOutput": {
            "hookEventName": event,
            "decision": { "behavior": "deny", "message": "The bridge is unavailable." } } }),
        // Any other hook answers nothing: these run after every tool call, and a bridge that's
        // gone must not put an error in front of the session each time.
        Err(_) => json!({}),
    };
    println!("{answer}");
    Ok(())
}

/// What the bridge reads of a hook's input. A tool's output and input can be large, and the
/// local socket takes at most a megabyte.
fn hook_payload(input: &str) -> Value {
    let given: Value = serde_json::from_str(input).unwrap_or_default();
    let texts = |from: &Value, fields: &[&str]| -> Map<String, Value> {
        fields
            .iter()
            .filter_map(|&field| Some((field.to_owned(), from[field].as_str()?.into())))
            .collect()
    };
    let mut payload = texts(
        &given,
        &["session_id", "tool_name", "message", "notification_type"],
    );
    let tool_input = texts(&given["tool_input"], &["command", "description"]);
    if !tool_input.is_empty() {
        payload.insert("tool_input".into(), tool_input.into());
    }
    payload.into()
}

/// The machine's system in Node's names, which the room has always been sent.
pub(crate) fn platform() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        os => os,
    }
}
