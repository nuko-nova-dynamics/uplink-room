//! The tools a terminal can run that the room knows by name. A terminal whose command starts one
//! of them is shared under that tool's name. Claude Code and Codex report their run through the
//! hooks the bridge gives them (`claude.rs`, `codex.rs`). For Hermes Agent, herdr and tmux the
//! bridge follows the tool's own record of the run (waiting, working, done) instead of guessing
//! from the screen; it follows none of those three on Windows, so a Windows bridge shares their
//! terminals as plain shells, with status Unknown.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc::UnboundedSender;
use tokio::task::JoinHandle;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Claude,
    Codex,
    Hermes,
    Herdr,
    Tmux,
}

/// In the order the TypeScript bridge registered them.
const TOOLS: [Tool; 5] = [Tool::Claude, Tool::Codex, Tool::Hermes, Tool::Herdr, Tool::Tmux];

impl Tool {
    /// Its name in the room: a terminal's `tool`, and in `register_machine`'s `tools`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Hermes => "hermes-agent",
            Self::Herdr => "herdr",
            Self::Tmux => "tmux",
        }
    }

    fn program(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Hermes => "hermes",
            Self::Herdr => "hc",
            Self::Tmux => "tmux",
        }
    }

    fn runs_here(self) -> bool {
        !cfg!(windows) || matches!(self, Self::Claude | Self::Codex)
    }

    /// The tool a terminal's command starts, judged by its first word.
    pub fn of(command: &str) -> Option<Self> {
        let name = program_name(command)?;
        TOOLS
            .into_iter()
            .find(|tool| tool.runs_here() && tool.program() == name)
    }

    /// The tools this machine has, by name.
    pub fn installed() -> Vec<&'static str> {
        TOOLS
            .into_iter()
            .filter(|tool| tool.runs_here() && on_path(tool.program()))
            .map(Tool::name)
            .collect()
    }

    /// Starts following the run in a terminal that runs `command` in `cwd` on the pseudo-terminal
    /// `tty`. Each state goes to `report`, tagged with `key`. None when the command doesn't say
    /// which of the tool's terminals or sessions it is: its run stays Unknown.
    pub fn follow(
        self,
        command: &str,
        cwd: &Path,
        tty: Option<PathBuf>,
        key: u64,
        report: UnboundedSender<(u64, Value)>,
    ) -> Option<Follower> {
        let words = shell_words(command);
        let (args, hello, read): (Vec<String>, _, Reader) = match self {
            #[cfg(unix)]
            Self::Hermes => {
                let profile = flag(&words, "-p").or_else(|| flag(&words, "--profile"));
                let home = crate::hermes::home(profile);
                let task = crate::hermes::follow(home, tty?, key, report);
                return Some(Follower(tokio::spawn(task)));
            }
            // The bridge doesn't follow Hermes's gateway on Windows (ADR 0040).
            #[cfg(windows)]
            Self::Hermes => return tty.and(None),
            Self::Herdr => {
                let target = match words.get(1).map(String::as_str) {
                    Some("attach") => words.get(2).cloned(),
                    _ => std::env::var("HC_TERMINAL").ok(),
                }?;
                let args = vec![
                    "events".into(),
                    "--json".into(),
                    "--terminal".into(),
                    target.clone(),
                ];
                (args, None, herdr_reader(target))
            }
            Self::Claude | Self::Codex => return None,
            Self::Tmux => {
                let target = flag(&words, "-t")?;
                let mut args = Vec::new();
                if let Some(socket) = flag(&words, "-S") {
                    args.extend(["-S".into(), socket]);
                }
                args.extend(["-C".into(), "attach".into(), "-t".into(), target]);
                // tmux keeps no run state of its own, so a tool sets these user options, and a
                // control-mode client hears each change.
                let subscribe = "refresh-client -B 'uplink::#{@uplink_state}|#{@uplink_prompt}|#{@uplink_prompt_kind}'\n";
                (args, Some(subscribe), Box::new(tmux_line))
            }
        };
        Some(Follower::start(self, args, hello, cwd, key, report, read))
    }
}

/// Turns one line a tool wrote into a run state, if it says one.
type Reader = Box<dyn FnMut(&str) -> Option<Value> + Send>;

/// A tool's own stream of a terminal's run states, read for as long as this lives.
pub struct Follower(pub JoinHandle<()>);

impl Drop for Follower {
    fn drop(&mut self) {
        // The task owns the tool's process, which ends with it.
        self.0.abort();
    }
}

impl Follower {
    fn start(
        tool: Tool,
        args: Vec<String>,
        hello: Option<&str>,
        cwd: &Path,
        key: u64,
        report: UnboundedSender<(u64, Value)>,
        mut read: Reader,
    ) -> Self {
        let mut command = Command::new(tool.program());
        command
            .args(args)
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let hello = hello.map(str::to_owned);
        Self(tokio::spawn(async move {
            if let Ok(mut child) = command.spawn() {
                // Kept open: a tmux control client detaches when its input ends.
                let mut input = child.stdin.take();
                if let (Some(input), Some(hello)) = (input.as_mut(), hello) {
                    let _ = input.write_all(hello.as_bytes()).await;
                }
                if let Some(output) = child.stdout.take() {
                    let mut lines = BufReader::new(output).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        if let Some(update) = read(&line) {
                            let _ = report.send((key, update));
                        }
                    }
                }
                drop(input);
            }
            // The tool stopped telling: the run's state isn't known any more.
            let _ = report.send((key, json!({ "state": "unknown" })));
        }))
    }
}

/// A state from tmux control mode: the `uplink` subscription's `state|prompt|kind`.
fn tmux_line(line: &str) -> Option<Value> {
    let rest = line.strip_prefix("%subscription-changed uplink ")?;
    let (_, value) = rest.split_once(" : ")?;
    let (state, rest) = value.split_once('|').unwrap_or((value, ""));
    let (text, kind) = rest.rsplit_once('|').unwrap_or((rest, ""));
    Some(if state == "waiting" && !text.is_empty() {
        let kind = if kind == "approval" {
            "approval"
        } else {
            "question"
        };
        json!({ "state": "waiting", "prompt": { "kind": kind, "text": text } })
    } else {
        let state = match state {
            "working" | "done" | "failed" => state,
            _ => "unknown",
        };
        json!({ "state": state })
    })
}

/// States from `hc events --json` for one herdr terminal: its status changes, and a finished
/// program's exit code, whether as an event or in a snapshot of terminals.
fn herdr_reader(target: String) -> Reader {
    Box::new(move |line| {
        let event: Value = serde_json::from_str(line).ok()?;
        let finished = |code: &Value| json!({ "state": if code == 0 { "done" } else { "failed" } });
        let change = &event["params"];
        if event["method"] == "event" && change["terminal"] == target.as_str() {
            match change["type"].as_str() {
                Some("status") => return Some(program_status(&change["data"]["status"])),
                Some("finished") => return Some(finished(&change["data"]["exit_code"])),
                _ => {}
            }
        }
        let listed = match &event["terminals"] {
            Value::Array(terminals) => terminals.iter().collect(),
            _ => vec![&event["terminal"]],
        };
        let terminal = listed
            .into_iter()
            .rfind(|t| t["address"] == target.as_str())?;
        Some(if terminal["state"] == "finished" {
            finished(&terminal["exit_code"])
        } else {
            program_status(&terminal["status"])
        })
    })
}

/// A program-status record (OSC 7501, as herdr keeps it) as a run state. A blocked program asking
/// for permission waits on an approval; any other blocked one, on a question.
pub fn program_status(record: &Value) -> Value {
    if record["state"] == "blocked" {
        let kind = if record["kind"] == "permission" {
            "approval"
        } else {
            "question"
        };
        let text = record["msg"]
            .as_str()
            .filter(|text| !text.is_empty())
            .unwrap_or("This run needs its driver.");
        return json!({ "state": "waiting", "prompt": { "kind": kind, "text": text } });
    }
    let state = match record["state"].as_str() {
        Some("working") => "working",
        Some("done") => "done",
        Some("error") => "failed",
        _ => "unknown",
    };
    json!({ "state": state })
}

/// The value after `name` in a command's words (`-t x`), or in the word itself (`-t=x`).
fn flag(words: &[String], name: &str) -> Option<String> {
    match words.iter().position(|word| word == name) {
        Some(at) => words.get(at + 1).cloned(),
        None => words
            .iter()
            .find_map(|word| word.strip_prefix(name)?.strip_prefix('='))
            .map(Into::into),
    }
}

/// The name of the program a command line starts, without its folder, and on Windows without
/// its case or a `.exe`, `.cmd` or `.bat` ending.
fn program_name(command: &str) -> Option<String> {
    // PowerShell starts a quoted program with the call operator: `& 'C:\Program Files\x.exe'`.
    let command = match command.trim_start().strip_prefix('&') {
        Some(rest) if cfg!(windows) => rest,
        _ => command,
    };
    let first = shell_words(command).into_iter().next()?;
    if !cfg!(windows) {
        return first.rsplit('/').next().map(str::to_owned);
    }
    let name = first.rsplit(['\\', '/']).next()?.to_lowercase();
    let bare = [".exe", ".cmd", ".bat"]
        .iter()
        .find_map(|ending| name.strip_suffix(ending));
    Some(bare.unwrap_or(&name).to_owned())
}

/// The words of a command's first simple command, unquoted as a POSIX shell would (where a
/// backslash escapes; on Windows it separates folders): only that part says which program runs.
fn shell_words(command: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut started = false;
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                started = true;
                word.extend(chars.by_ref().take_while(|&c| c != '\''));
            }
            '"' => {
                started = true;
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' if !cfg!(windows) => word.extend(chars.next()),
                        c => word.push(c),
                    }
                }
            }
            '\\' if !cfg!(windows) => {
                started = true;
                word.extend(chars.next());
            }
            ';' | '&' | '|' | '(' | ')' | '<' | '>' => break,
            c if c.is_whitespace() => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            c => {
                started = true;
                word.push(c);
            }
        }
    }
    if started {
        words.push(word);
    }
    words
}

/// Whether a program by this name runs from PATH.
#[cfg(unix)]
fn on_path(name: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| {
        dir.join(name)
            .metadata()
            .is_ok_and(|found| found.is_file() && found.permissions().mode() & 0o111 != 0)
    })
}

#[cfg(windows)]
fn on_path(name: &str) -> bool {
    crate::shell::on_path(name).is_some()
}
