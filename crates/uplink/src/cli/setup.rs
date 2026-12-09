//! Setting up agent harnesses on this computer to use this tool (ADR 0042). Neither needs a sign-in.
//!
//! - `uplink skills install` copies the uplink skill into Claude Code's personal skills folder
//!   (`~/.claude/skills/<name>/SKILL.md`, code.claude.com/docs/en/skills) and Codex's
//!   (`~/.agents/skills`, developers.openai.com/codex/skills).
//! - `uplink mcp install <harness>` registers `uplink mcp` with the harness's own `mcp add`.

use std::path::PathBuf;
use std::process::Stdio;

use serde_json::json;

use super::command::{Action, Command, Parsed};
use super::{Failure, out};

/// The skill this tool carries: what an agent reads to join, pair and answer with it.
const SKILL: &str = include_str!("../../../../packages/room-client/skills/uplink/SKILL.md");
const SKILL_NAME: &str = "uplink";

const HARNESSES: [(&str, &str); 3] = [
    ("claude", "Claude Code"),
    ("codex", "Codex"),
    ("hermes", "Hermes"),
];

pub fn commands() -> Vec<Command> {
    let mut skills = Command::new(
        "skills",
        "The uplink skill, which teaches an agent to join, pair and answer with this tool",
        Action::Group,
    );
    skills.commands.push(
        Command::new(
            "install",
            "Copy the uplink skill into Claude Code's and Codex's personal skills folders (~/.claude/skills, ~/.agents/skills), replacing an earlier copy",
            Action::Native(|p| Box::pin(install_skill(p))),
        )
        .opt("claude", None, "only for Claude Code")
        .opt("codex", None, "only for Codex"),
    );
    let mut mcp = Command::new(
        "mcp",
        "uplink mcp, this tool's MCP server, in an agent harness. `uplink mcp` alone runs the server on standard input and output; `uplink mcp --channel` runs it as a Claude Code channel",
        Action::Group,
    );
    mcp.commands.push(
        Command::new(
            "install",
            "Add uplink mcp to Claude Code (user scope), Codex or Hermes with the harness's own mcp add, replacing an earlier one named uplink",
            Action::Native(|p| Box::pin(install_mcp(p))),
        )
        .arg("harness", true, false, "")
        .opt("channel", None, "run it as a Claude Code channel (uplink mcp --channel)"),
    );
    vec![skills, mcp]
}

fn error(message: impl Into<String>) -> Failure {
    Failure::new("error", message)
}

fn home() -> Result<PathBuf, Failure> {
    std::env::home_dir().ok_or_else(|| error("Could not find the home folder."))
}

/// Where a harness reads this skill from: Claude Code's under CLAUDE_CONFIG_DIR when that is set.
fn skill_dir(target: &str) -> Result<PathBuf, Failure> {
    if target == "codex" {
        return Ok(home()?.join(".agents").join("skills").join(SKILL_NAME));
    }
    let config = match std::env::var_os("CLAUDE_CONFIG_DIR").filter(|d| !d.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => home()?.join(".claude"),
    };
    Ok(config.join("skills").join(SKILL_NAME))
}

async fn install_skill(parsed: &Parsed<'_>) -> Result<(), Failure> {
    let picked: Vec<&str> = ["claude", "codex"]
        .into_iter()
        .filter(|t| parsed.flag(t))
        .collect();
    let targets = if picked.is_empty() {
        vec!["claude", "codex"]
    } else {
        picked
    };
    let mut done = Vec::new();
    for target in targets {
        let dir = skill_dir(target)?;
        let failed =
            |e: std::io::Error| error(format!("Could not install in {}: {e}", dir.display()));
        match std::fs::remove_dir_all(&dir) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(failed(e)),
            _ => {}
        }
        std::fs::create_dir_all(&dir).map_err(failed)?;
        std::fs::write(dir.join("SKILL.md"), SKILL).map_err(failed)?;
        done.push((target, dir));
    }
    if parsed.json {
        let list: Vec<_> = done
            .iter()
            .map(|(target, dir)| json!({ "target": target, "path": dir }))
            .collect();
        out(&format!("{}\n", json!(list)));
        return Ok(());
    }
    let mut text = String::new();
    for (target, dir) in &done {
        let name = HARNESSES
            .iter()
            .find(|(t, _)| t == target)
            .map_or(*target, |(_, n)| n);
        text.push_str(&format!(
            "Installed the uplink skill for {name} in {}\n",
            dir.display()
        ));
    }
    text.push_str(
        "A session started from now on finds it; one that's running may need restarting.\n",
    );
    out(&text);
    Ok(())
}

/// The harness's own commands that register `program` as the stdio MCP server "uplink": the
/// earlier one by that name comes out first, so installing again replaces it. Claude Code's goes
/// in the user scope, so every project has it.
fn mcp_commands(harness: &str, program: &[String]) -> (Vec<String>, Vec<String>) {
    let words = |list: &[&str]| list.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
    let (mut remove, mut add) = match harness {
        "claude" => (
            words(&["claude", "mcp", "remove", "--scope", "user", "uplink"]),
            words(&["claude", "mcp", "add", "--scope", "user", "uplink", "--"]),
        ),
        "codex" => (
            words(&["codex", "mcp", "remove", "uplink"]),
            words(&["codex", "mcp", "add", "uplink", "--"]),
        ),
        _ => (
            words(&["hermes", "mcp", "remove", "uplink"]),
            words(&["hermes", "mcp", "add", "uplink", "--command"]),
        ),
    };
    match harness {
        // --args must be the last option (hermes mcp add --help).
        "hermes" => {
            add.push(program[0].clone());
            if program.len() > 1 {
                add.push("--args".into());
                add.extend(program[1..].iter().cloned());
            }
        }
        _ => add.extend(program.iter().cloned()),
    }
    remove.shrink_to_fit();
    (remove, add)
}

/// A word as a POSIX shell reads it, for showing a command a person could type.
fn sh_quote(word: &str) -> String {
    let plain = !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c));
    if plain {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

/// Runs a command without a shell or input, and returns its exit code and what it printed.
async fn run(words: &[String]) -> Result<(i32, String), Failure> {
    #[cfg(windows)]
    let mut command = {
        // `claude` and `codex` from npm are .cmd shims on Windows, which only cmd starts.
        let quote = |w: &String| {
            let plain = w
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "_@%+=:,./\\-".contains(c));
            if plain && !w.is_empty() {
                w.clone()
            } else {
                format!("\"{}\"", w.replace('"', "\"\""))
            }
        };
        let line: Vec<String> = words.iter().map(quote).collect();
        let mut command = tokio::process::Command::new("cmd");
        command.raw_arg(format!("/d /s /c \"{}\"", line.join(" ")));
        command
    };
    #[cfg(not(windows))]
    let mut command = {
        let mut command = tokio::process::Command::new(&words[0]);
        command.args(&words[1..]);
        command
    };
    let output = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .await
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                error(format!(
                    "{} isn't installed here: it isn't on PATH.",
                    words[0]
                ))
            } else {
                error(e.to_string())
            }
        })?;
    let printed = [output.stdout, output.stderr].concat();
    let printed = String::from_utf8_lossy(&printed).trim().to_owned();
    Ok((output.status.code().unwrap_or(1), printed))
}

async fn install_mcp(parsed: &Parsed<'_>) -> Result<(), Failure> {
    let harness = parsed.positionals[0].as_str();
    let Some((_, name)) = HARNESSES.iter().find(|(h, _)| *h == harness) else {
        return Err(Failure::new(
            "usage",
            "The harness is one of claude, codex, hermes.",
        ));
    };
    let program = std::env::current_exe().map_err(|e| error(e.to_string()))?;
    let mut server = vec![program.to_string_lossy().into_owned(), "mcp".into()];
    if parsed.flag("channel") {
        server.push("--channel".into());
    }
    let (remove, add) = mcp_commands(harness, &server);
    // There may be no earlier one to remove; a harness that isn't installed fails here first.
    if let Err(failure) = run(&remove).await
        && failure.message.contains("isn't installed")
    {
        return Err(failure);
    }
    let (code, output) = run(&add).await?;
    if code != 0 {
        let tail = output.lines().rev().take(3).collect::<Vec<_>>();
        let tail: Vec<_> = tail.into_iter().rev().collect();
        let why = if output.is_empty() {
            ".".to_owned()
        } else {
            format!(": {}", tail.join(" "))
        };
        return Err(error(format!(
            "{} failed (exit {code}){why}",
            add[..3].join(" ")
        )));
    }
    if parsed.json {
        out(&format!(
            "{}\n",
            json!({ "harness": harness, "command": add, "output": output })
        ));
        return Ok(());
    }
    let typed: Vec<String> = add.iter().map(|w| sh_quote(w)).collect();
    let printed = if output.is_empty() {
        String::new()
    } else {
        format!("{output}\n")
    };
    out(&format!(
        "{printed}Added uplink mcp to {name}: {}\n",
        typed.join(" ")
    ));
    Ok(())
}
