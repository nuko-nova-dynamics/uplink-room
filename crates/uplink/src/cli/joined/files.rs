//! Files `uplink join` shares between processes (ADR 0032): the joined sessions' own files, and
//! the Claude Code settings files their hooks go in. Each is replaced whole, so a reader never sees
//! half of one, and changes to one file are made one process at a time under its lock.

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use sha2::{Digest, Sha256};

use super::processes::is_running;

/// A lock older than this is taken over: what runs under one takes well under a second (files.ts).
const STALE_LOCK: Duration = Duration::from_secs(30);
/// How long a process waits for a lock, under the 10-second SessionEnd hook timeout (files.ts).
const LOCK_WAIT: Duration = Duration::from_secs(8);
/// How long Windows' refusals to rename over an open file are retried (files.ts).
const RENAME_TRIES: Duration = Duration::from_secs(3);

pub fn random_id() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("the system's random source");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// `file` with `suffix` added to its name.
fn beside(file: &Path, suffix: &str) -> PathBuf {
    let mut name = OsString::from(file.as_os_str());
    name.push(suffix);
    PathBuf::from(name)
}

/// Windows refuses to rename over, or remove, a file another process has open, for as long as it
/// stays open: a hook reading the file this replaces. Those refusals are retried for a while.
fn retry_busy(mut action: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    let until = Instant::now() + RENAME_TRIES;
    let mut wait = Duration::from_millis(5);
    loop {
        match action() {
            Err(e)
                if cfg!(windows)
                    && e.kind() == io::ErrorKind::PermissionDenied
                    && Instant::now() < until =>
            {
                std::thread::sleep(wait);
                wait = (wait * 2).min(Duration::from_millis(100));
            }
            result => return result,
        }
    }
}

fn create_new(path: &Path, mode: u32) -> io::Result<fs::File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(mode);
    }
    #[cfg(not(unix))]
    let _ = mode;
    options.open(path)
}

/// Writes `file` whole: a temporary file beside it, then a rename over it. `mode` (such as 0o600)
/// is set on the new file before it takes the name.
pub fn replace_file(file: &Path, text: &str, mode: Option<u32>) -> io::Result<()> {
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir)?;
    }
    let temp = beside(file, &format!(".{}.tmp", random_id()));
    let result = (|| {
        create_new(&temp, mode.unwrap_or(0o666))?.write_all(text.as_bytes())?;
        #[cfg(unix)]
        if let Some(mode) = mode {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&temp, fs::Permissions::from_mode(mode))?;
        }
        retry_busy(|| fs::rename(&temp, file))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// A lock as one process saw it: how old it is, who wrote it, and which lock it is.
struct SeenLock {
    age: Duration,
    holder: String,
    id: String,
}

fn see_lock(lock: &Path) -> Option<SeenLock> {
    let modified = fs::metadata(lock).ok()?.modified().ok()?;
    // An empty lock is one its maker is still writing.
    let holder = fs::read_to_string(lock).unwrap_or_default();
    Some(SeenLock {
        age: SystemTime::now()
            .duration_since(modified)
            .unwrap_or_default(),
        id: format!("{modified:?} {holder}"),
        holder,
    })
}

/// Whether the process that wrote a lock (`<pid> <id>`) still runs.
fn holder_runs(holder: &str) -> bool {
    holder
        .split(' ')
        .next()
        .and_then(|pid| pid.parse::<u32>().ok())
        .filter(|&pid| pid > 0)
        .is_none_or(is_running)
}

/// Removes an abandoned lock, if it is still the one `seen` describes. Every process that finds
/// the same abandoned lock tries, so one at a time: each first makes that lock's takeover file, and
/// only the one that made it looks again and removes it; otherwise one that read the old lock could
/// remove the new lock another had just taken in its place. False when another is taking it over.
fn take_over(lock: &Path, seen: &SeenLock) -> io::Result<bool> {
    let hash = Sha256::digest(seen.id.as_bytes());
    let tag: String = hash[..8].iter().map(|b| format!("{b:02x}")).collect();
    let marker = beside(lock, &format!(".{tag}.takeover"));
    match create_new(&marker, 0o600) {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            // One whose taker exited halfway is cleared, for the next try.
            if see_lock(&marker).is_some_and(|m| m.age > STALE_LOCK) {
                let _ = fs::remove_file(&marker);
            }
            return Ok(false);
        }
        Err(e) if cfg!(windows) && e.kind() == io::ErrorKind::PermissionDenied => return Ok(false),
        Err(e) => return Err(e),
    }
    if see_lock(lock).is_some_and(|now| now.id == seen.id) {
        let _ = retry_busy(|| fs::remove_file(lock));
    }
    let _ = retry_busy(|| fs::remove_file(&marker));
    Ok(true)
}

/// A settings file's lock (`<file>.uplink-lock`, made with O_EXCL), held until dropped, so two
/// processes never read and write the file at once: two joins, or a join and a leave.
pub struct FileLock {
    lock: PathBuf,
    mine: String,
}

impl FileLock {
    /// Takes `file`'s lock. One whose process no longer runs, or that is too old, is taken over.
    pub async fn take(file: &Path) -> io::Result<Self> {
        let lock = beside(file, ".uplink-lock");
        if let Some(dir) = lock.parent() {
            fs::create_dir_all(dir)?;
        }
        let mine = format!("{} {}", std::process::id(), random_id());
        let until = Instant::now() + LOCK_WAIT;
        let mut wait = Duration::from_millis(5);
        loop {
            match create_new(&lock, 0o600) {
                Ok(mut handle) => {
                    handle.write_all(mine.as_bytes())?;
                    return Ok(Self { lock, mine });
                }
                Err(e) if cfg!(windows) && e.kind() == io::ErrorKind::PermissionDenied => {
                    if Instant::now() > until {
                        return Err(e);
                    }
                }
                Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
                Err(_) => {
                    let Some(seen) = see_lock(&lock) else {
                        continue;
                    };
                    let abandoned = seen.age > STALE_LOCK
                        || (!seen.holder.is_empty() && !holder_runs(&seen.holder));
                    if abandoned && take_over(&lock, &seen)? {
                        continue;
                    }
                    if Instant::now() > until {
                        return Err(io::Error::other(format!(
                            "{} stayed locked by another uplink process ({}).",
                            file.display(),
                            lock.display()
                        )));
                    }
                }
            }
            tokio::time::sleep(wait).await;
            wait = (wait * 2).min(Duration::from_millis(200));
        }
    }

    /// The locks of several files, taken in one order so two processes can't wait on each other.
    pub async fn take_all(files: &[&Path]) -> io::Result<Vec<Self>> {
        let mut files = files.to_vec();
        files.sort();
        files.dedup();
        let mut locks = Vec::new();
        for file in files {
            locks.push(Self::take(file).await?);
        }
        Ok(locks)
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        // Only this process's own lock: one taken over as stale isn't this one's to remove.
        if fs::read_to_string(&self.lock).is_ok_and(|held| held == self.mine) {
            let _ = retry_busy(|| fs::remove_file(&self.lock));
        }
    }
}
