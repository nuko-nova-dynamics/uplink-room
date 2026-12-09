//! `bridge.json.lock`, the one lock every writer of `bridge.json` takes, the TypeScript bridge
//! included, so no write lands between another writer's read and write. The lock is a file made
//! only if it doesn't exist, naming its holder. A lock whose process has exited, or that is older
//! than any holder keeps it, is stale and is removed.

use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::config::{private_file, private_folder};

/// How long a writer waits for the lock (LOCK_WAIT_MS in packages/bridge/src/config.ts).
const WAIT: Duration = Duration::from_secs(10);
/// A holder keeps the lock for one read and write of the file, so a lock this old is stale even
/// when its process id now belongs to an unrelated process (LOCK_STALE_MS, same file).
const STALE_MS: f64 = 30_000.0;

#[derive(PartialEq)]
struct Holder {
    pid: Option<u32>,
    nonce: Option<String>,
    /// When it was taken, in milliseconds since the epoch.
    at: f64,
}

impl Holder {
    fn stale(&self) -> bool {
        now_ms() - self.at > STALE_MS || self.pid.is_some_and(|pid| !alive(pid))
    }
}

/// A string no other writer's lock or temporary file has.
pub fn nonce() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    format!("{}-{}", std::process::id(), now.as_nanos())
}

pub fn with_lock<T>(home: &Path, action: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let failed =
        |e: io::Error| format!("Could not lock {}: {e}", home.join("bridge.json").display());
    private_folder(home).map_err(failed)?;
    let lock = home.join("bridge.json.lock");
    let deadline = Instant::now() + WAIT;
    loop {
        if take(&lock).map_err(failed)? {
            break;
        }
        // None: released meanwhile, or (on Windows) still being deleted.
        let holder = holder(&lock).map_err(failed)?;
        if let Some(holder) = holder.as_ref().filter(|h| h.stale()) {
            break_stale(&lock, holder).map_err(failed)?;
            continue;
        }
        if Instant::now() > deadline {
            let pid = holder
                .and_then(|h| h.pid)
                .map_or("unknown".into(), |pid| pid.to_string());
            return Err(format!(
                "bridge.json is locked by process {pid}. If no uplink-bridge command is running, delete {}.",
                lock.display()
            ));
        }
        // Waiters spread out, so they don't keep colliding on the same instant.
        let spread = u64::from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .subsec_nanos()
                % 20,
        );
        sleep(Duration::from_millis(if holder.is_none() {
            2
        } else {
            10 + spread
        }));
    }
    let result = action();
    let _ = fs::remove_file(&lock);
    result
}

fn take(path: &Path) -> io::Result<bool> {
    match private_file(path) {
        Ok(mut file) => {
            let holder =
                json!({ "pid": std::process::id(), "nonce": nonce(), "at": now_ms() as u64 });
            file.write_all(holder.to_string().as_bytes())?;
            Ok(true)
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists || delete_pending(&e) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Windows refuses to open a file that another process has deleted but not yet closed. For the
/// lock that means its holder is releasing it: busy, not forbidden.
fn delete_pending(error: &io::Error) -> bool {
    cfg!(windows) && error.kind() == io::ErrorKind::PermissionDenied
}

fn holder(path: &Path) -> io::Result<Option<Holder>> {
    let mut text = String::new();
    let read = fs::File::open(path).and_then(|mut file| {
        file.read_to_string(&mut text)?;
        file.metadata()?.modified()
    });
    let modified = match read {
        Ok(modified) => modified,
        Err(e) if e.kind() == io::ErrorKind::NotFound || delete_pending(&e) => return Ok(None),
        Err(e) => return Err(e),
    };
    if let Ok(saved) = serde_json::from_str::<Value>(&text)
        && let (Some(pid), Some(at)) = (saved["pid"].as_u64(), saved["at"].as_f64())
    {
        return Ok(Some(Holder {
            pid: u32::try_from(pid).ok(),
            nonce: saved["nonce"].as_str().map(Into::into),
            at,
        }));
    }
    // Empty or partly written: its writer is between making and filling it, or died there. Its
    // age decides.
    let at = modified.duration_since(UNIX_EPOCH).unwrap_or_default();
    Ok(Some(Holder {
        pid: None,
        nonce: None,
        at: at.as_millis() as f64,
    }))
}

/// Only one waiter removes a stale lock: it first takes `bridge.json.lock.break` the same way, then
/// checks that the lock is still the stale one it read.
fn break_stale(lock: &Path, stale: &Holder) -> io::Result<()> {
    let gate = lock.with_extension("lock.break");
    if !take(&gate)? {
        // Another waiter is breaking it. A gate left by a process that died is removed the same way.
        if holder(&gate)?.is_some_and(|h| h.stale()) {
            let _ = fs::remove_file(&gate);
        }
        sleep(Duration::from_millis(10));
        return Ok(());
    }
    if holder(lock)?.as_ref() == Some(stale) {
        let _ = fs::remove_file(lock);
    }
    let _ = fs::remove_file(&gate);
    Ok(())
}

fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as f64
}

#[cfg(unix)]
fn alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    // Signal 0 only asks whether the process exists. EPERM: it does, as another user's.
    let exists = unsafe { libc::kill(pid, 0) } == 0;
    exists || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(windows)]
fn alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, GetLastError, STILL_ACTIVE,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            // Another account's process can't be opened, but it exists.
            return GetLastError() == ERROR_ACCESS_DENIED;
        }
        let mut code = 0;
        let read = GetExitCodeProcess(process, &mut code) != 0;
        CloseHandle(process);
        !read || code == STILL_ACTIVE as u32
    }
}
