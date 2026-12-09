//! The harness process a command runs under, for `uplink join` (ADR 0032): the joined run's keeper
//! ends the run when that process exits, only processes it started act as the session, and its
//! command line says how Claude Code was started. Read with `ps` on macOS and Linux, and on Windows
//! from one snapshot of the process list.

use std::path::PathBuf;
use std::time::Duration;

use tokio::process::Command;
use tokio::time::timeout;

/// A harness process: its command line, and the folder it runs in. For Claude Code that folder is
/// the session's primary working directory (it stays where Claude Code started while its Bash tool
/// changes directory).
pub struct HarnessProcess {
    pub pid: u32,
    pub args: String,
    pub cwd: Option<PathBuf>,
}

/// The program each harness runs as (packages/backend/convex/lib/harnesses.ts lists their commands).
fn programs(harness: &str) -> Option<&'static [&'static str]> {
    Some(match harness {
        "claude-code" => &["claude"],
        "codex" => &["codex"],
        "grok-build" => &["grok"],
        "opencode" => &["opencode"],
        "cursor" => &["cursor-agent"],
        "hermes-agent" => &["hermes"],
        _ => return None,
    })
}

const SHELLS: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "fish",
    "dash",
    "ksh",
    "tcsh",
    "csh",
    "cmd",
    "powershell",
    "pwsh",
];

/// At most this many parents are read, from this command up (processes.ts).
const DEPTH: usize = 16;

struct ProcessInfo {
    ppid: u32,
    name: String,
    args: String,
}

/// A path's last part, on either kind of separator, without a Windows program extension.
fn program_name(path: &str) -> String {
    let last = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let lower = last.to_ascii_lowercase();
    match [".exe", ".cmd", ".bat"]
        .iter()
        .find(|ext| lower.ends_with(*ext))
    {
        Some(ext) => last[..last.len() - ext.len()].to_owned(),
        None => last.to_owned(),
    }
}

/// The words of a command line, with quoted ones (Windows paths with spaces) kept whole.
fn words(args: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut chars = args.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
            continue;
        }
        let mut word = String::new();
        if c == '"' {
            chars.next();
            word.extend(chars.by_ref().take_while(|&c| c != '"'));
        } else {
            while let Some(&c) = chars.peek() {
                if c.is_whitespace() {
                    break;
                }
                word.push(c);
                chars.next();
            }
        }
        words.push(word);
    }
    words
}

/// The process list. On Windows each PowerShell start takes about a second, so it is read once.
struct Processes {
    #[cfg(windows)]
    rows: std::collections::HashMap<u32, ProcessInfo>,
}

impl Processes {
    #[cfg(not(windows))]
    async fn read() -> Self {
        Self {}
    }

    #[cfg(not(windows))]
    async fn get(&self, pid: u32) -> Option<ProcessInfo> {
        async fn ps(pid: u32, field: &str) -> Option<String> {
            let mut command = Command::new("ps");
            command
                .args(["-o", &format!("{field}="), "-p", &pid.to_string()])
                .stdin(std::process::Stdio::null())
                .kill_on_drop(true);
            let output = timeout(Duration::from_secs(2), command.output())
                .await
                .ok()?
                .ok()?;
            let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            (output.status.success() && !text.is_empty()).then_some(text)
        }
        let ppid = ps(pid, "ppid").await?.parse().ok()?;
        let args = ps(pid, "args").await?;
        let comm = ps(pid, "comm").await?;
        Some(ProcessInfo {
            ppid,
            name: program_name(&comm),
            args,
        })
    }

    #[cfg(windows)]
    async fn read() -> Self {
        let script = "Get-CimInstance Win32_Process | Select-Object ProcessId,ParentProcessId,Name,CommandLine | ConvertTo-Json -Compress";
        let mut command = Command::new("powershell.exe");
        command
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true);
        let output = timeout(Duration::from_secs(15), command.output())
            .await
            .ok()
            .and_then(Result::ok);
        let rows = output
            .and_then(|o| serde_json::from_slice::<serde_json::Value>(&o.stdout).ok())
            .map(|v| match v {
                serde_json::Value::Array(rows) => rows,
                row => vec![row],
            })
            .unwrap_or_default();
        let rows = rows
            .iter()
            .filter_map(|row| {
                let pid = u32::try_from(row["ProcessId"].as_u64()?).ok()?;
                let name = row["Name"].as_str().unwrap_or_default();
                let info = ProcessInfo {
                    ppid: row["ParentProcessId"]
                        .as_u64()
                        .and_then(|p| u32::try_from(p).ok())
                        .unwrap_or(0),
                    name: program_name(name),
                    args: row["CommandLine"].as_str().unwrap_or(name).to_owned(),
                };
                Some((pid, info))
            })
            .collect();
        Self { rows }
    }

    #[cfg(windows)]
    async fn get(&self, pid: u32) -> Option<ProcessInfo> {
        self.rows.get(&pid).map(|info| ProcessInfo {
            ppid: info.ppid,
            name: info.name.clone(),
            args: info.args.clone(),
        })
    }
}

/// Whether a process runs one of a harness's programs: as itself (`claude`, Codex's native
/// `codex-<target>`), or as a script an npm install runs (`claude.js`).
fn runs(info: &ProcessInfo, programs: &[&str]) -> bool {
    if programs
        .iter()
        .any(|p| info.name == *p || info.name.starts_with(&format!("{p}-")))
    {
        return true;
    }
    words(&info.args).iter().take(3).any(|word| {
        let word = program_name(word);
        programs
            .iter()
            .any(|p| word == *p || word == format!("{p}.js"))
    })
}

/// The folder a process runs in: `/proc` on Linux, `lsof` on macOS, unknown elsewhere.
async fn process_cwd(pid: u32) -> Option<PathBuf> {
    if cfg!(target_os = "linux") {
        return std::fs::read_link(format!("/proc/{pid}/cwd")).ok();
    }
    if !cfg!(target_os = "macos") {
        return None;
    }
    let mut command = Command::new("lsof");
    command
        .args(["-a", "-p", &pid.to_string(), "-d", "cwd", "-Fn"])
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    let output = timeout(Duration::from_secs(2), command.output())
        .await
        .ok()?
        .ok()?;
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .find_map(|line| line.strip_prefix('n').map(PathBuf::from))
}

/// The nearest process above this one that runs `harness`, else (for a harness this doesn't know)
/// the process that started this command's shell. None when the process list can't say.
pub async fn find_harness_process(harness: &str) -> Option<HarnessProcess> {
    let known = programs(harness);
    let own = [harness];
    let programs = known.unwrap_or(&own);
    let table = Processes::read().await;
    let mut pid = table.get(std::process::id()).await?.ppid;
    let mut first: Option<(u32, ProcessInfo)> = None;
    for _ in 0..DEPTH {
        if pid <= 1 {
            break;
        }
        let Some(info) = table.get(pid).await else {
            break;
        };
        if runs(&info, programs) {
            return Some(HarnessProcess {
                pid,
                args: info.args,
                cwd: process_cwd(pid).await,
            });
        }
        let next = info.ppid;
        if first.is_none() {
            first = Some((pid, info));
        }
        pid = next;
    }
    let (pid, info) = first.filter(|_| known.is_none())?;
    // An agent this doesn't know: the process that ran the shell this command runs in.
    if !SHELLS.contains(&info.name.trim_start_matches('-')) {
        return Some(HarnessProcess {
            pid,
            args: info.args,
            cwd: None,
        });
    }
    let parent = table.get(info.ppid).await?;
    Some(HarnessProcess {
        pid: info.ppid,
        args: parent.args,
        cwd: None,
    })
}

/// Whether a process is running. A process of another user is.
pub fn is_running(pid: u32) -> bool {
    #[cfg(unix)]
    {
        let Ok(pid) = libc::pid_t::try_from(pid) else {
            return false;
        };
        // SAFETY: signal 0 only checks that the process exists and may be signalled.
        let result = unsafe { libc::kill(pid, 0) };
        result == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(windows)]
    {
        std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
            .output()
            .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains(&format!("\"{pid}\"")))
    }
}

/// Stops a process, as `process.kill(pid)` does: SIGTERM, or ending it on Windows.
pub fn stop(pid: u32) {
    #[cfg(unix)]
    if let Ok(pid) = libc::pid_t::try_from(pid) {
        // SAFETY: sends a signal; a process that is already gone only makes it fail.
        unsafe { libc::kill(pid, libc::SIGTERM) };
    }
    #[cfg(windows)]
    let _ = std::process::Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/F"])
        .output();
}

/// What a Claude Code command line says about where it reads settings and channels:
/// `--setting-sources` (None: every source, the default), the development channels it loads, and
/// its MCP config (`--mcp-config`, `--strict-mcp-config`), which names the servers those refer to.
pub struct ClaudeLaunch {
    pub setting_sources: Option<Vec<String>>,
    pub dev_channels: Vec<String>,
    pub mcp_configs: Vec<String>,
    pub strict_mcp: bool,
}

/// The values a command line gives a flag, wherever it appears: `--flag a,b`, `--flag=a,b`, or
/// `--flag a b` (the words up to the next option), split on commas. None when it isn't there.
fn flag_values(args: &str, flag: &str) -> Option<Vec<String>> {
    let words: Vec<&str> = args.split_whitespace().collect();
    let mut found: Option<Vec<&str>> = None;
    let mut i = 0;
    while i < words.len() {
        let word = words[i];
        if let Some(value) = word.strip_prefix(flag).and_then(|w| w.strip_prefix('=')) {
            found.get_or_insert_default().push(value);
        } else if word == flag {
            let values = found.get_or_insert_default();
            while i + 1 < words.len() && !words[i + 1].starts_with('-') {
                i += 1;
                values.push(words[i]);
            }
        }
        i += 1;
    }
    found.map(|values| {
        values
            .iter()
            .flat_map(|v| v.split(','))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect()
    })
}

pub fn claude_launch(args: &str) -> ClaudeLaunch {
    ClaudeLaunch {
        setting_sources: flag_values(args, "--setting-sources"),
        dev_channels: flag_values(args, "--dangerously-load-development-channels")
            .unwrap_or_default(),
        mcp_configs: flag_values(args, "--mcp-config").unwrap_or_default(),
        strict_mcp: args.split_whitespace().any(|w| w == "--strict-mcp-config"),
    }
}
