//! Waiting on terminals and runs: `run-in-terminal`, `wait-for-terminal`, `wait-for-runs` and
//! `wait-for-named-runs`. The waiting itself is uplink-core's, which `uplink mcp` shares.

use serde_json::{Map, Value, json};
use uplink_core::wait;

use super::command::{Action, Command, Parsed};
use super::values::number;
use super::{Failure, make_client, out};

pub const TEAM_ID_HELP: &str = "the team: optional with an agent key, and with a sign-in when you're in one team (uplink whoami lists yours)";
const TERMINAL_TEAM_ID_HELP: &str = "the team: optional with an agent key, and with a sign-in when you're in one team (uplink whoami lists yours); in several teams it's found from the terminal";

pub fn commands() -> Vec<Command> {
    vec![
        Command::new(
            "run-in-terminal",
            "Run one command in a terminal you drive (from `uplink runs start --harness shell`) and print what it printed, as plain text. Waits until the terminal ends, the shell's prompt is back, the output is quiet for --idle-ms, or --wait-ms passes. The command's own flags pass through (uplink run-in-terminal ID node --version); put -- before a command that itself uses --json, --wait-ms, --idle-ms or --team-id. Several arguments are quoted for a POSIX shell (macOS, Linux), so each reaches the command as one: uplink run-in-terminal ID node -e \"console.log('hello world')\". To use the machine's shell features (globs, pipes, $VAR), or on a Windows machine, pass the whole command as one quoted argument: uplink run-in-terminal ID 'ls *.js | wc -l'. `exit 0` ends the shell and prints the run's state.",
            Action::Native(|p| Box::pin(run_in_terminal(p))),
        )
        .arg("terminalId", true, false, "")
        .arg("command", true, true, "")
        .opt("wait-ms", Some("ms"), "the longest to wait (default 30000, at most 600000)")
        .opt("idle-ms", Some("ms"), "stop once the output has been quiet this long (default 2000)")
        .opt("team-id", Some("teamId"), TERMINAL_TEAM_ID_HELP)
        .pass_unknown(),
        Command::new(
            "wait-for-terminal",
            "Wait for a terminal to end, such as one `uplink runs start ... command=...` opened, and print everything it printed, as plain text, then its exit code.",
            Action::Native(|p| Box::pin(wait_for_terminal(p))),
        )
        .arg("terminalId", true, false, "")
        .opt("wait-ms", Some("ms"), "the longest to wait (default 60000, at most 600000)")
        .opt("after-seq", Some("seq"), "print only what came after this cursor")
        .opt("after-offset", Some("offset"), "with --after-seq, the cursorOffset an earlier result returned")
        .opt("team-id", Some("teamId"), TERMINAL_TEAM_ID_HELP),
        Command::new(
            "wait-for-runs",
            "Wait until a run you follow changes state: the runs you drive or started, or the runIds you name. Prints changed run snapshots and the timestamp cursor to resume with --after. Changes at that timestamp may be missed; use runs get to confirm the current state.",
            Action::Native(|p| Box::pin(wait_for_runs(p))),
        )
        .arg("runIds", false, true, "")
        .opt("after", Some("cursor"), "the cursor an earlier wait printed (default: wait from now)")
        .opt("wait-ms", Some("ms"), "the longest to wait (default 50000, at most 600000)")
        .opt("team-id", Some("teamId"), "the team, when you're in several"),
        Command::new(
            "wait-for-named-runs",
            "Wait for changes to the latest visible snapshots of up to 50 named runs, including changes recorded in the same millisecond. Not a history of intermediate states.",
            Action::Native(|p| Box::pin(wait_for_named_runs(p))),
        )
        .arg("runIds", true, true, "")
        .opt("after", Some("checkpoint"), "the opaque cursor from a previous named wait for this team and run set (default: from now)")
        .opt("wait-ms", Some("ms"), "the longest to wait (default 50000, at most 600000)")
        .opt("team-id", Some("teamId"), "the team, when you're in several"),
    ]
}

/// The words of a command, quoted for a POSIX shell so each reaches it as one; a single word is
/// the whole command line, so the machine's shell features still work.
pub fn command_line(words: &[String]) -> String {
    match words {
        [one] => one.clone(),
        _ => words
            .iter()
            .map(|w| format!("'{}'", w.replace('\'', "'\\''")))
            .collect::<Vec<_>>()
            .join(" "),
    }
}

fn team(parsed: &Parsed<'_>, args: &mut Map<String, Value>) {
    if let Some(team) = parsed.value("team-id").filter(|t| !t.is_empty()) {
        args.insert("teamId".into(), json!(team));
    }
}

/// The text a terminal printed, then a line on how the wait ended.
fn render_terminal(result: &Value, terminal: &str) -> String {
    let text = result["text"].as_str().unwrap_or_default();
    let how = match result["stopped"].as_str() {
        Some("ended") => {
            let code = match &result["exitCode"] {
                Value::Null => String::new(),
                code => format!(" with exit code {code}"),
            };
            let state = result["runState"]
                .as_str()
                .or(result["status"].as_str())
                .unwrap_or_default();
            format!("The terminal ended{code} (run {state}).")
        }
        Some("prompt") => "The command finished: the shell's prompt is back.".into(),
        _ => {
            let hint = result["hint"]
                .as_str()
                .unwrap_or("The command may still be running.");
            let offset = match result["cursorOffset"].as_u64() {
                Some(0) | None => String::new(),
                Some(o) => format!(" afterOffset={o}"),
            };
            format!(
                "{hint} On the command line: uplink terminals read terminalId={terminal} afterSeq={}{offset}",
                result["cursor"]
            )
        }
    };
    let newline = if text.is_empty() || text.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    format!("{text}{newline}--\n{how}\n")
}

async fn run_in_terminal(parsed: &Parsed<'_>) -> Result<(), Failure> {
    let (terminal, words) = parsed.positionals.split_first().expect("both are required");
    let mut args = Map::new();
    args.insert("terminalId".into(), json!(terminal));
    args.insert("command".into(), json!(command_line(words)));
    team(parsed, &mut args);
    for (flag, key) in [("wait-ms", "waitMs"), ("idle-ms", "idleMs")] {
        if let Some(raw) = parsed.value(flag) {
            let n = number(raw).ok_or_else(|| {
                Failure::new(
                    "usage",
                    format!("--{flag} must be a number of milliseconds."),
                )
            })?;
            args.insert(key.into(), Value::Number(n));
        }
    }
    let result = wait::run_in_terminal(&make_client()?, &args).await?;
    out(&if parsed.json {
        format!("{result}\n")
    } else {
        render_terminal(&result, terminal)
    });
    Ok(())
}

async fn wait_for_terminal(parsed: &Parsed<'_>) -> Result<(), Failure> {
    let terminal = &parsed.positionals[0];
    let mut args = Map::new();
    args.insert("terminalId".into(), json!(terminal));
    team(parsed, &mut args);
    for (flag, key) in [
        ("wait-ms", "waitMs"),
        ("after-seq", "afterSeq"),
        ("after-offset", "afterOffset"),
    ] {
        if let Some(raw) = parsed.value(flag) {
            let n = number(raw).ok_or_else(|| {
                Failure::new(
                    "usage",
                    "--wait-ms, --after-seq and --after-offset take numbers.",
                )
            })?;
            args.insert(key.into(), Value::Number(n));
        }
    }
    let result = wait::wait_for_terminal(&make_client()?, &args).await?;
    out(&if parsed.json {
        format!("{result}\n")
    } else {
        render_terminal(&result, terminal)
    });
    Ok(())
}

fn run_ids(parsed: &Parsed<'_>, args: &mut Map<String, Value>) {
    if !parsed.positionals.is_empty() {
        args.insert("runIds".into(), json!(parsed.positionals));
    }
}

fn print_runs(result: &Value, json: bool) {
    out(&if json {
        format!("{result}\n")
    } else {
        format!(
            "{}\n",
            serde_json::to_string_pretty(result).unwrap_or_default()
        )
    });
}

async fn wait_for_runs(parsed: &Parsed<'_>) -> Result<(), Failure> {
    let mut args = Map::new();
    run_ids(parsed, &mut args);
    team(parsed, &mut args);
    for (flag, key) in [("after", "after"), ("wait-ms", "waitMs")] {
        if let Some(raw) = parsed.value(flag) {
            let n = number(raw)
                .ok_or_else(|| Failure::new("usage", "--after and --wait-ms take numbers."))?;
            args.insert(key.into(), Value::Number(n));
        }
    }
    let result = wait::wait_for_runs(&make_client()?, &args).await?;
    print_runs(&result, parsed.json);
    Ok(())
}

async fn wait_for_named_runs(parsed: &Parsed<'_>) -> Result<(), Failure> {
    let mut args = Map::new();
    run_ids(parsed, &mut args);
    team(parsed, &mut args);
    if let Some(after) = parsed.value("after") {
        args.insert("after".into(), json!(after));
    }
    if let Some(raw) = parsed.value("wait-ms") {
        let n = number(raw).ok_or_else(|| Failure::new("usage", "--wait-ms takes a number."))?;
        args.insert("waitMs".into(), Value::Number(n));
    }
    let result = wait::wait_for_named_runs(&make_client()?, &args).await?;
    print_runs(&result, parsed.json);
    Ok(())
}
