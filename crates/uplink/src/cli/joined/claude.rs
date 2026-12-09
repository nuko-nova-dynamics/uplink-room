//! The Claude Code hooks `uplink join` adds to a project's settings (ADR 0027, ADR 0032), so a
//! session that joined hears its messages with no bridge, and which names the session knows this
//! tool's channel server by.
//!
//! - `PostToolUse`, `PostToolUseFailure` and `UserPromptSubmit` hand the session its waiting
//!   messages during its turn.
//! - `Stop`, `StopFailure` and `SessionStart` start a waiter (`asyncRewake`) that exits 2 with the
//!   messages when one comes while the session is idle, so Claude Code wakes it. Claude Code
//!   enforces a hook's timeout on such a hook and starts no other waiter until a turn ends, so the
//!   waiter's timeout is 7 days.
//! - `SessionEnd` ends the joined run.
//!
//! Each hook runs this `uplink` in exec form (`command` and `args`, no shell) and finds the run
//! token by its `session_id`: no credential is written into the settings. The hooks go in
//! `.claude/settings.local.json` at the repository root in a git repository (the main checkout's,
//! for a worktree), else in the session's primary working directory; a session started with
//! `--setting-sources` that leaves out `local` gets `.claude/settings.json` in its primary working
//! directory if it reads `project`, and otherwise no hooks.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::process::Command;

use super::files::replace_file;
use super::processes::ClaudeLaunch;

/// How long an idle session's waiter waits: 7 days (claudeSettings.ts).
const WAITER_TIMEOUT_S: u64 = 7 * 24 * 60 * 60;
/// The other hooks answer at once; this only bounds a room that stopped answering.
const HOOK_TIMEOUT_S: u64 = 30;
/// SessionEnd hooks share a 1.5-second budget unless a hook sets a longer timeout.
const SESSION_END_TIMEOUT_S: u64 = 10;

/// The hooks, each running `program` with `hook claude <event>`, and `--home` when UPLINK_HOME is
/// set, so they find the joined session there whatever environment Claude Code passes them.
pub fn hooks_block(program: &str, home: Option<&str>) -> Value {
    let hook = |event: &str, timeout: u64, wakes: bool| {
        let mut args = vec!["hook", "claude", event];
        if let Some(home) = home {
            args.extend(["--home", home]);
        }
        let mut hook =
            json!({ "type": "command", "command": program, "args": args, "timeout": timeout });
        if wakes {
            hook["asyncRewake"] = json!(true);
        }
        hook
    };
    let waiter = |event: &str| json!([{ "hooks": [hook(event, WAITER_TIMEOUT_S, true)] }]);
    json!({
        "PostToolUse": [{ "matcher": "*", "hooks": [hook("post-tool-use", HOOK_TIMEOUT_S, false)] }],
        "PostToolUseFailure": [{ "matcher": "*", "hooks": [hook("post-tool-use", HOOK_TIMEOUT_S, false)] }],
        "UserPromptSubmit": [{ "hooks": [hook("user-prompt-submit", HOOK_TIMEOUT_S, false)] }],
        "Stop": waiter("stop"),
        // A turn that ends in an API error fires StopFailure instead of Stop.
        "StopFailure": waiter("stop-failure"),
        "SessionStart": waiter("session-start"),
        "SessionEnd": [{ "hooks": [hook("session-end", SESSION_END_TIMEOUT_S, false)] }],
    })
}

/// Only the SessionEnd hook, for a session that hears through a channel: it still ends the run.
pub fn session_end_only(block: &Value) -> Value {
    json!({ "SessionEnd": block["SessionEnd"] })
}

async fn git(cwd: &Path, args: &[&str]) -> Option<String> {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(cwd)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(5), command.output())
        .await
        .ok()?
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// The folder whose `.claude/settings.local.json` Claude Code reads for a session started in
/// `primary`: the repository root in a git repository, the main checkout's for a worktree; but
/// `primary` outside a git repository, on Windows, when the root is the home folder, or when the
/// root, its `.git` or its `.claude` isn't this user's.
pub async fn local_settings_root(primary: &Path) -> PathBuf {
    if cfg!(windows) {
        return primary.to_path_buf();
    }
    let Some(common) = git(
        primary,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .await
    .map(PathBuf::from) else {
        return primary.to_path_buf();
    };
    let Some(root) = common
        .parent()
        .filter(|_| common.file_name().is_some_and(|n| n == ".git"))
    else {
        return primary.to_path_buf();
    };
    if std::env::home_dir().is_some_and(|home| home == root) {
        return primary.to_path_buf();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: getuid has no preconditions and can't fail.
        let uid = unsafe { libc::getuid() };
        for entry in [root.to_path_buf(), common.clone(), root.join(".claude")] {
            if fs::metadata(&entry).is_ok_and(|m| m.uid() != uid) {
                return primary.to_path_buf();
            }
        }
    }
    root.to_path_buf()
}

/// The settings file the hooks go in, and whether it is the shared one, from the session's
/// primary working directory and its `--setting-sources` (None: all of them).
pub async fn settings_file_for(
    primary: &Path,
    sources: Option<&[String]>,
) -> Option<(PathBuf, bool)> {
    match sources {
        Some(s) if !s.iter().any(|s| s == "local") => s
            .iter()
            .any(|s| s == "project")
            .then(|| (primary.join(".claude").join("settings.json"), true)),
        _ => Some((
            local_settings_root(primary)
                .await
                .join(".claude")
                .join("settings.local.json"),
            false,
        )),
    }
}

/// A settings file's contents; None when there is no file.
fn read_settings(file: &Path) -> io::Result<Option<Map<String, Value>>> {
    let text = match fs::read_to_string(file) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if text.trim().is_empty() {
        return Ok(Some(Map::new()));
    }
    match serde_json::from_str(&text) {
        Ok(Value::Object(settings)) => Ok(Some(settings)),
        _ => Err(io::Error::other(format!(
            "{} isn't a JSON object.",
            file.display()
        ))),
    }
}

/// Writes a settings file whole, so Claude Code's file watcher never reads half of it, keeping the
/// mode the file had. Callers hold its lock.
fn write_settings(file: &Path, settings: &Map<String, Value>) -> io::Result<()> {
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(file)
            .ok()
            .map(|m| m.permissions().mode() & 0o777)
    };
    #[cfg(not(unix))]
    let mode = None;
    let text = serde_json::to_string_pretty(settings).map_err(io::Error::other)?;
    replace_file(file, &format!("{text}\n"), mode)
}

/// A local settings file this tool makes is one Claude Code didn't, so nothing keeps it out of
/// git: it goes in the repository's own exclude file, which is never committed.
async fn keep_out_of_git(file: &Path) {
    let Some(dir) = file.parent() else {
        return;
    };
    if git(dir, &["rev-parse", "--is-inside-work-tree"])
        .await
        .as_deref()
        != Some("true")
    {
        return;
    }
    let path = file.to_string_lossy();
    if git(dir, &["check-ignore", "-q", &path]).await.is_some() {
        return;
    }
    let Some(exclude) = git(
        dir,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "info/exclude",
        ],
    )
    .await
    else {
        return;
    };
    let exclude = PathBuf::from(exclude);
    if let Some(parent) = exclude.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let line = "\n# Added by uplink join: Claude Code's personal settings for this project\n**/.claude/settings.local.json\n";
    let _ = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(exclude)
        .and_then(|mut f| io::Write::write_all(&mut f, line.as_bytes()));
}

/// Adds `block`'s hooks to the settings file, beside whatever hooks it has, unless they're there
/// already (another session of this project joined). Returns whether this made the file.
pub async fn add_hooks(file: &Path, block: &Value, local: bool) -> io::Result<bool> {
    let settings = read_settings(file)?;
    let created = settings.is_none();
    let mut next = settings.unwrap_or_default();
    let mut hooks = next
        .get("hooks")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut changed = created;
    for (event, groups) in block.as_object().into_iter().flatten() {
        let mut list = hooks
            .get(event)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for group in groups.as_array().into_iter().flatten() {
            if !list.contains(group) {
                list.push(group.clone());
                changed = true;
            }
        }
        hooks.insert(event.clone(), Value::Array(list));
    }
    if !changed {
        return Ok(false);
    }
    next.insert("hooks".into(), Value::Object(hooks));
    write_settings(file, &next)?;
    if created && local {
        keep_out_of_git(file).await;
    }
    Ok(created)
}

/// Takes `block`'s hooks out of the settings file, leaving every other setting and hook as it
/// was. A file this tool made that holds nothing else is deleted.
pub fn remove_hooks(file: &Path, block: &Value, created: bool) -> io::Result<()> {
    let Ok(Some(settings)) = read_settings(file) else {
        return Ok(());
    };
    let mut hooks = settings
        .get("hooks")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for (event, groups) in block.as_object().into_iter().flatten() {
        let Some(list) = hooks.get(event).and_then(Value::as_array) else {
            continue;
        };
        let groups = groups.as_array().map_or(&[][..], Vec::as_slice);
        let left: Vec<Value> = list
            .iter()
            .filter(|g| !groups.contains(g))
            .cloned()
            .collect();
        if left.is_empty() {
            hooks.remove(event);
        } else {
            hooks.insert(event.clone(), Value::Array(left));
        }
    }
    let mut next = settings.clone();
    if hooks.is_empty() {
        next.remove("hooks");
    } else {
        next.insert("hooks".into(), Value::Object(hooks));
    }
    if created && next.is_empty() {
        return match fs::remove_file(file) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    if next != settings {
        write_settings(file, &next)?;
    }
    Ok(())
}

/// `block`'s groups that aren't in `keep`.
pub fn without(block: &Value, keep: &Value) -> Value {
    let mut left = Map::new();
    for (event, groups) in block.as_object().into_iter().flatten() {
        let kept = keep[event].as_array().map_or(&[][..], Vec::as_slice);
        let rest: Vec<Value> = groups
            .as_array()
            .into_iter()
            .flatten()
            .filter(|g| !kept.contains(g))
            .cloned()
            .collect();
        if !rest.is_empty() {
            left.insert(event.clone(), Value::Array(rest));
        }
    }
    Value::Object(left)
}

/// Whether an MCP server entry runs this tool's channel: `uplink mcp` (or the older `uplink-mcp`)
/// with `--channel`, or with `UPLINK_MCP_CHANNEL=1` in its environment.
fn is_uplink_channel(entry: &Value) -> bool {
    let words: Vec<&str> = std::iter::once(&entry["command"])
        .chain(entry["args"].as_array().into_iter().flatten())
        .filter_map(Value::as_str)
        .collect();
    let program = |word: &&str| {
        let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
        let name = name
            .strip_suffix(".exe")
            .or_else(|| name.strip_suffix(".cmd"))
            .unwrap_or(name);
        name == "uplink-mcp" || (name == "uplink" && words.contains(&"mcp"))
    };
    words.iter().any(program)
        && (words.contains(&"--channel") || entry["env"]["UPLINK_MCP_CHANNEL"] == "1")
}

fn add_names(servers: &Value, names: &mut HashSet<String>) {
    for (name, entry) in servers.as_object().into_iter().flatten() {
        if is_uplink_channel(entry) {
            names.insert(name.clone());
        }
    }
}

fn read_json(file: &Path) -> Value {
    fs::read_to_string(file)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(Value::Null)
}

/// The names of the MCP servers that run this tool's channel in a session started in `folders`
/// (its primary working directory first, then the repository root), with its `--mcp-config`
/// values: those alone with `--strict-mcp-config`, else also `~/.claude.json` (in
/// `$CLAUDE_CONFIG_DIR` when set) and each folder's `.mcp.json`.
pub fn uplink_channel_names(folders: &[PathBuf], launch: &ClaudeLaunch) -> HashSet<String> {
    let mut names = HashSet::new();
    for config in &launch.mcp_configs {
        let json = if config.trim_start().starts_with('{') {
            serde_json::from_str(config).unwrap_or(Value::Null)
        } else {
            let path = Path::new(config);
            match folders.first() {
                Some(folder) if !path.is_absolute() => read_json(&folder.join(path)),
                _ => read_json(path),
            }
        };
        add_names(&json["mcpServers"], &mut names);
    }
    if launch.strict_mcp {
        return names;
    }
    let mut dirs: Vec<PathBuf> = folders.to_vec();
    for folder in folders {
        if let Ok(real) = fs::canonicalize(folder)
            && !dirs.contains(&real)
        {
            dirs.push(real);
        }
    }
    let config_dir = std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(std::env::home_dir);
    let claude_json = config_dir.map_or(Value::Null, |d| read_json(&d.join(".claude.json")));
    add_names(&claude_json["mcpServers"], &mut names);
    for dir in &dirs {
        add_names(
            &claude_json["projects"][dir.to_string_lossy().as_ref()]["mcpServers"],
            &mut names,
        );
        add_names(&read_json(&dir.join(".mcp.json"))["mcpServers"], &mut names);
    }
    names
}

/// Whether a development channels flag's entries name one of these servers (`server:<name>`).
pub fn names_channel(dev_channels: &[String], names: &HashSet<String>) -> bool {
    dev_channels.iter().any(|entry| {
        entry
            .strip_prefix("server:")
            .is_some_and(|name| names.contains(name))
    })
}
