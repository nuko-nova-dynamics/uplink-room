//! What `uplink join` keeps on this computer for each session that joined (ADR 0032), in
//! `$UPLINK_HOME/joined/` (default `~/.uplink-room/joined/`), each file mode 0600:
//!
//!   <key>.json     the join: the deployment, the run token, the run, and how the session hears
//!   <key>.turn     Claude Code's turn, from its hooks: working or idle, and the newest waiter's id
//!   <key>.waiting  how many messages wait, from the keeper's live watch of `joined.waiting`
//!   <key>.keeper   the keeper's process id
//!
//! The key is the harness and its session id. The run token is the only credential here: the
//! person's sign-in stays in cli.json, and the session's commands and hooks use only the run token.

pub mod claude;
#[cfg(unix)]
mod codex;
pub mod files;
pub mod hook;
pub mod keeper;
pub mod processes;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use uplink_core::joined::{ancestors, session_filename, started_from_harness};
use uplink_core::room::{RoomApiError, RoomClient};
use uplink_core::sign_in::config_path;

use super::Failure;
use claude::{add_hooks, remove_hooks, without};
use files::{FileLock, replace_file};

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub url: String,
    pub token: String,
    /// With a team: its run there. A session that joined in no team has none, and can only pair.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team: Option<String>,
    pub harness: String,
    pub session_ref: String,
    /// How the room delivers to it: mid_task, between_turns or none.
    pub hearing: String,
    /// How it hears: hooks, channel, codex or inbox.
    pub via: String,
    pub heartbeat_ms: u64,
    /// The harness process: the run ends when it exits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness_pid: Option<u32>,
    /// The Claude Code settings file that holds the hooks this join added.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hooks: Option<Hooks>,
    /// For Codex: its home, where its app server's control socket is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_home: Option<String>,
    pub joined_at: u64,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Hooks {
    pub file: String,
    /// Whether a join made the file, so the last one out deletes it.
    pub created: bool,
    pub block: Value,
}

/// The hooks a join wants in a settings file, and whether that file is the person's own.
pub struct WantHooks {
    pub file: PathBuf,
    pub block: Value,
    pub local: bool,
}

fn io_failure(error: std::io::Error) -> Failure {
    Failure::new("error", error.to_string())
}

fn home() -> Result<PathBuf, Failure> {
    let config = config_path()?;
    Ok(config.parent().map(Path::to_path_buf).unwrap_or_default())
}

fn path(key: &str, kind: &str) -> Result<PathBuf, Failure> {
    Ok(home()?.join("joined").join(format!("{key}.{kind}")))
}

/// A session's key: its harness and its session id, safe as a file name.
pub fn key(harness: &str, session_ref: &str) -> String {
    format!("{harness}-{}", session_filename(session_ref))
}

/// UPLINK_HOME when set, for the hooks and the keeper, which may run in another environment.
pub fn uplink_home() -> Option<String> {
    std::env::var("UPLINK_HOME").ok().filter(|h| !h.is_empty())
}

pub fn read(key: &str) -> Option<Session> {
    let text = fs::read_to_string(path(key, "json").ok()?).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn save(session: &Session) -> Result<(), Failure> {
    let dir = home()?.join("joined");
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(&dir).map_err(io_failure)?;
    let text =
        serde_json::to_string_pretty(session).map_err(|e| Failure::new("error", e.to_string()))?;
    let file = path(&key(&session.harness, &session.session_ref), "json")?;
    replace_file(&file, &format!("{text}\n"), Some(0o600)).map_err(io_failure)
}

/// Every session that joined from this computer and hasn't left, with its key.
fn list() -> Vec<(String, Session)> {
    let Ok(entries) = home()
        .map(|h| h.join("joined"))
        .and_then(|dir| fs::read_dir(dir).map_err(io_failure))
    else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let key = name.strip_suffix(".json")?.to_owned();
            let session = read(&key)?;
            Some((key, session))
        })
        .collect()
}

/// Claude Code's turn, as its hooks last saw it, and the newest idle waiter.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Turn {
    pub turn: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiter_id: Option<String>,
}

/// A missing or unreadable turn file is a session that joined mid-turn.
pub fn read_turn(key: &str) -> Turn {
    path(key, "turn")
        .ok()
        .and_then(|file| fs::read_to_string(file).ok())
        .and_then(|text| serde_json::from_str::<Turn>(&text).ok())
        .filter(|t| t.turn == "working" || t.turn == "idle")
        .unwrap_or(Turn {
            turn: "working".into(),
            waiter_id: None,
        })
}

pub fn write_turn(key: &str, turn: &Turn) -> Result<(), Failure> {
    let text = serde_json::to_string(turn).map_err(|e| Failure::new("error", e.to_string()))?;
    replace_file(&path(key, "turn")?, &text, Some(0o600)).map_err(io_failure)
}

/// Marks the session's turn: `uplink join` runs during one.
pub fn write_working(key: &str) -> Result<(), Failure> {
    write_turn(
        key,
        &Turn {
            turn: "working".into(),
            waiter_id: None,
        },
    )
}

/// How many messages wait, as the keeper last wrote it; None when it hasn't.
pub fn read_waiting(key: &str) -> Option<u64> {
    fs::read_to_string(path(key, "waiting").ok()?)
        .ok()?
        .trim()
        .parse()
        .ok()
}

pub fn write_waiting(key: &str, waiting: u64) -> Result<(), Failure> {
    replace_file(&path(key, "waiting")?, &waiting.to_string(), Some(0o600)).map_err(io_failure)
}

pub fn write_keeper_pid(key: &str, pid: u32) -> Result<(), Failure> {
    replace_file(&path(key, "keeper")?, &pid.to_string(), Some(0o600)).map_err(io_failure)
}

pub fn keeper_pid(key: &str) -> Option<u32> {
    fs::read_to_string(path(key, "keeper").ok()?)
        .ok()?
        .trim()
        .parse()
        .ok()
        .filter(|&pid| pid > 0)
}

fn remove_files(key: &str) {
    for kind in ["json", "turn", "waiting", "keeper"] {
        if let Ok(file) = path(key, kind) {
            let _ = fs::remove_file(file);
        }
    }
}

/// The session a command runs in, from the harness's own variable: Claude Code's or Codex's.
pub fn session_from_env() -> Option<(&'static str, String)> {
    let var = |name| std::env::var(name).ok().filter(|v| !v.is_empty());
    var("CLAUDE_CODE_SESSION_ID")
        .map(|s| ("claude-code", s))
        .or_else(|| var("CODEX_THREAD_ID").map(|s| ("codex", s)))
}

pub async fn from_harness(session: &Session) -> bool {
    match session.harness_pid {
        None => true,
        Some(pid) => started_from_harness(&json!({ "harnessPid": pid })).await,
    }
}

/// The joined session a command runs in: by the harness's variable, else the one whose harness
/// process is a parent of this command. A session named by the variable answers only a process
/// its harness started: the variable only names a session, and any program can set it.
pub async fn current() -> Result<Option<(String, Session)>, Failure> {
    if let Some((harness, session_ref)) = session_from_env() {
        let key = key(harness, &session_ref);
        let Some(session) = read(&key) else {
            return Ok(None);
        };
        if !from_harness(&session).await {
            return Err(Failure::new(
                "not_joined",
                format!(
                    "{} joined from process {}, and this command wasn't started from it, so it can't act as that run. Run it in that session.",
                    session.label,
                    session.harness_pid.unwrap_or_default()
                ),
            ));
        }
        return Ok(Some((key, session)));
    }
    let with_pid: Vec<_> = list()
        .into_iter()
        .filter(|(_, s)| s.harness_pid.is_some())
        .collect();
    if with_pid.is_empty() {
        return Ok(None);
    }
    let above = ancestors().await;
    let mut matches: Vec<_> = with_pid
        .into_iter()
        .filter(|(_, s)| s.harness_pid.is_some_and(|pid| above.contains(&pid)))
        .collect();
    Ok((matches.len() == 1).then(|| matches.remove(0)))
}

pub fn client(session: &Session) -> Result<RoomClient, Failure> {
    Ok(RoomClient::new(&session.url, &session.token)?)
}

/// Whether an error says the run token stopped working: the run ended, or its sign-in did.
pub fn ended(error: &RoomApiError) -> bool {
    error.code == "unauthenticated"
}

/// What a take claimed: messages (with the claim to answer once the session has them), none,
/// a room that couldn't be reached, or a run token that stopped working.
pub enum Taken {
    Messages(Value),
    Nothing,
    Failed,
    Ended,
}

pub async fn take(session: &Session, how: &str) -> Taken {
    let Ok(client) = client(session) else {
        return Taken::Failed;
    };
    match uplink_core::joined::take(&client, how).await {
        Ok(taken) if taken["messages"].as_array().is_some_and(|m| !m.is_empty()) => {
            Taken::Messages(taken)
        }
        Ok(_) => Taken::Nothing,
        Err(error) if ended(&error) => Taken::Ended,
        Err(_) => Taken::Failed,
    }
}

/// Answers a take: ack once the session has the messages, release when it can't have them. If
/// the room can't be reached, the claim lapses and the messages come once more.
pub async fn settle(session: &Session, taken: &Value, ack: bool) {
    if let Ok(client) = client(session) {
        let claim = taken["claimId"].as_str().unwrap_or_default();
        uplink_core::joined::settle(&client, claim, ack).await;
    }
}

/// Takes `hooks`' groups out of their file, except those another joined session (not `key`)
/// records there. "Made by a join" passes to the sessions still using the file.
fn release(key: &str, hooks: &Hooks) -> Result<(), Failure> {
    let others: Vec<_> = list()
        .into_iter()
        .filter(|(k, s)| k != key && s.hooks.as_ref().is_some_and(|h| h.file == hooks.file))
        .collect();
    let mut in_use = Map::new();
    for (_, session) in &others {
        let block = &session.hooks.as_ref().expect("filtered on hooks").block;
        for (event, groups) in block.as_object().into_iter().flatten() {
            let list = in_use.entry(event.clone()).or_insert_with(|| json!([]));
            if let (Some(list), Some(groups)) = (list.as_array_mut(), groups.as_array()) {
                list.extend(groups.iter().cloned());
            }
        }
    }
    let unused = without(&hooks.block, &Value::Object(in_use));
    if unused.as_object().is_some_and(|u| !u.is_empty()) {
        remove_hooks(
            Path::new(&hooks.file),
            &unused,
            hooks.created && others.is_empty(),
        )
        .map_err(io_failure)?;
    }
    if hooks.created {
        for (_, mut session) in others {
            if let Some(h) = session.hooks.as_mut().filter(|h| !h.created) {
                h.created = true;
                save(&session)?;
            }
        }
    }
    Ok(())
}

/// Records a join (`session`, under `key`), with its hooks added to `want.file` when it has any.
/// The same session's previous join, if its record is still there: its hooks that the new join
/// doesn't keep in the same file come out, unless another joined session uses them. All of it under
/// the lock of each settings file involved, so no other join or leave edits them meanwhile.
pub async fn register(
    mut session: Session,
    want: Option<WantHooks>,
    key: &str,
) -> Result<Session, Failure> {
    let seen = read(key)
        .and_then(|s| s.hooks)
        .map(|h| PathBuf::from(h.file));
    let files: Vec<&Path> = seen
        .as_deref()
        .into_iter()
        .chain(want.as_ref().map(|w| w.file.as_path()))
        .collect();
    let _locks = FileLock::take_all(&files).await.map_err(io_failure)?;
    // Read again under the lock: a leave may have passed on "made by a join" meanwhile.
    let before = read(key)
        .and_then(|s| s.hooks)
        .filter(|h| files.contains(&Path::new(&h.file)));
    let same_file = matches!((&before, &want), (Some(b), Some(w)) if Path::new(&b.file) == w.file);
    if let Some(before) = &before {
        let keep = if same_file {
            want.as_ref().map_or(Value::Null, |w| w.block.clone())
        } else {
            Value::Null
        };
        let left = Hooks {
            block: without(&before.block, &keep),
            ..before.clone()
        };
        release(key, &left)?;
    }
    session.hooks = None;
    if let Some(want) = want {
        let created = add_hooks(&want.file, &want.block, want.local)
            .await
            .map_err(io_failure)?;
        session.hooks = Some(Hooks {
            file: want.file.to_string_lossy().into_owned(),
            block: want.block,
            created: created || (same_file && before.is_some_and(|b| b.created)),
        });
    }
    save(&session)?;
    Ok(session)
}

/// Forgets a leaving session: its hooks come out of its settings file unless another joined
/// session uses them, and its files go, in one step under the settings file's lock. Nothing, if
/// the session has joined again since (another token).
async fn release_join(key: &str, session: &Session) -> Result<(), Failure> {
    let _lock = match &session.hooks {
        Some(hooks) => Some(
            FileLock::take(Path::new(&hooks.file))
                .await
                .map_err(io_failure)?,
        ),
        None => None,
    };
    let fresh = read(key);
    if fresh.as_ref().is_some_and(|f| f.token != session.token) {
        return Ok(());
    }
    if let Some(hooks) = fresh
        .and_then(|f| f.hooks)
        .or_else(|| session.hooks.clone())
    {
        release(key, &hooks)?;
    }
    remove_files(key);
    Ok(())
}

/// Forgets a joined session on this computer: its hooks, its keeper and its files. The room side
/// is `joined.leave`, or already over.
pub async fn forget(key: &str, session: &Session) {
    // The session joined again since: that join is another keeper's and hooks', not this one's.
    if read(key).is_some_and(|current| current.token != session.token) {
        return;
    }
    let keeper = keeper_pid(key);
    if release_join(key, session).await.is_err() {
        remove_files(key);
    }
    stop_keeper(keeper);
}

/// Stops a joined session's keeper, unless that is this process.
pub fn stop_keeper(pid: Option<u32>) {
    if let Some(pid) = pid.filter(|&p| p != std::process::id()) {
        processes::stop(pid);
    }
}

/// Ends the run in the room and forgets it here. A run that already ended is only forgotten.
pub async fn leave(key: &str, session: &Session, reason: &str) -> Result<(), Failure> {
    let result = match client(session) {
        Ok(client) => client
            .call(
                "joined.leave",
                Map::from_iter([("reason".into(), json!(reason))]),
            )
            .await
            .map(drop)
            .or_else(|e| if ended(&e) { Ok(()) } else { Err(e.into()) }),
        Err(failure) => Err(failure),
    };
    forget(key, session).await;
    result
}

/// Starts `uplink joined-keeper <key>` on its own, outliving the command that started it.
pub fn start_keeper(key: &str) {
    let Ok(program) = std::env::current_exe() else {
        return;
    };
    let mut command = std::process::Command::new(program);
    command.args(["joined-keeper", key]);
    if let Some(home) = uplink_home() {
        command.args(["--home", &home]);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Windows hands a new process every handle that may be inherited, whatever its own
        // stdio is. This process's stdio came in that way, so without this the keeper would
        // hold the caller's pipes open and whoever reads `uplink join`'s output would wait on
        // the keeper too.
        keep_stdio_to_ourselves();
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    let _ = command.spawn();
}

/// Stops this process's own stdin, stdout and stderr from passing to the processes it starts.
#[cfg(windows)]
fn keep_stdio_to_ourselves() {
    use windows_sys::Win32::Foundation::{
        HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation,
    };
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };
    for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: GetStdHandle only reads the process's standard handle, and SetHandleInformation
        // only clears the inherit flag on a handle that's valid for as long as the process runs.
        unsafe {
            let handle = GetStdHandle(which);
            if !handle.is_null() && handle != INVALID_HANDLE_VALUE {
                SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0);
            }
        }
    }
}
