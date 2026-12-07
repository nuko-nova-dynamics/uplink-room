use serde_json::{Map, Value, json};
use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

pub fn home() -> io::Result<PathBuf> {
    if let Some(h) = env::var_os("UPLINK_BRIDGE_HOME").filter(|s| !s.is_empty()) {
        return Ok(h.into());
    }
    let home = || env::home_dir().ok_or_else(|| io::Error::other("Could not find the bridge home"));
    #[cfg(windows)]
    {
        let local = env::var_os("LOCALAPPDATA").map(PathBuf::from);
        Ok(local
            .map_or_else(|| home().map(|p| p.join("AppData").join("Local")), Ok)?
            .join("Uplink Room")
            .join("bridge"))
    }
    #[cfg(unix)]
    {
        Ok(home()?.join(".uplink-room"))
    }
}

pub fn load(home: &Path) -> io::Result<Map<String, Value>> {
    let value: Value = match fs::read(home.join("bridge.json")) {
        Ok(data) => serde_json::from_slice(&data)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            json!({"limits":{"mostOpenAccess":"suggest","slots":2,"longestProfileMs":7*24*60*60*1000}})
        }
        Err(e) => return Err(e),
    };
    // Match local MachineLimits checks in packages/bridge/src/config.ts:45–54.
    let limits = &value["limits"];
    if !matches!(
        limits["mostOpenAccess"].as_str(),
        Some("watch" | "suggest" | "drive" | "open")
    ) || !limits["slots"]
        .as_f64()
        .is_some_and(|n| n.fract() == 0. && (0. ..=9_007_199_254_740_991.).contains(&n))
        || !limits["longestProfileMs"]
            .as_f64()
            .is_some_and(|n| n.is_finite() && n > 0.)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid local limits",
        ));
    }
    match value {
        Value::Object(fields) => Ok(fields),
        _ => unreachable!("valid limits require an object"),
    }
}

fn missing_ok(r: io::Result<()>) -> io::Result<()> {
    match r {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

fn forget_files(home: &Path) -> io::Result<()> {
    for f in ["threads.json", "t3-threads.json"] {
        missing_ok(fs::remove_file(home.join(f)))?;
    }
    let profiles = home.join("profiles");
    match fs::symlink_metadata(&profiles) {
        Ok(m) if m.is_dir() => missing_ok(fs::remove_dir_all(profiles)),
        #[cfg(windows)]
        Ok(m) if std::os::windows::fs::FileTypeExt::is_symlink_dir(&m.file_type()) => {
            missing_ok(fs::remove_dir(profiles))
        }
        Ok(_) => missing_ok(fs::remove_file(profiles)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

pub fn change_pairing(
    home: &Path,
    paired: Option<(&str, Map<String, Value>)>,
    clear_files: bool,
) -> io::Result<()> {
    let mut dir = fs::DirBuilder::new();
    dir.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        dir.mode(0o700);
    }
    dir.create(home)?;
    // profiles/ may be large; keep it outside the 30-second stale lock window.
    if clear_files {
        forget_files(home)?;
    }
    let _lock = acquire(home)?;
    let mut fields = load(home)?;
    for name in [
        "token",
        "machineId",
        "teamId",
        "linkedBy",
        "belongsTo",
        "afterSeq",
    ] {
        fields.remove(name);
    }
    if let Some((url, identity)) = paired {
        fields.extend(identity);
        fields.insert("url".into(), url.into());
        fields.insert("afterSeq".into(), 0.into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(home, fs::Permissions::from_mode(0o700))?;
    }
    let mut temp = tempfile::NamedTempFile::new_in(home)?;
    serde_json::to_writer_pretty(&mut temp, &fields)?;
    writeln!(temp)?;
    temp.persist(home.join("bridge.json"))?;
    Ok(())
}

// Interoperate with every existing writer of bridge.json, including Electron.
// packages/bridge/src/config.ts:69–74 sets the acquisition and stale deadlines; its
// other writers use the .break gate and holder identity to reclaim a stale lock.
#[derive(PartialEq)]
struct Holder {
    pid: Option<i64>,
    nonce: Option<String>,
    at: u128,
}
fn now() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}
fn vanishing(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::NotFound
        || cfg!(windows) && e.kind() == io::ErrorKind::PermissionDenied
}

impl Holder {
    fn read(path: &Path) -> io::Result<Option<Self>> {
        let read = || -> io::Result<Self> {
            let bytes = fs::read(path)?;
            if let Ok(v) = serde_json::from_slice::<Value>(&bytes)
                && let (Some(pid), Some(at)) = (v["pid"].as_i64(), v["at"].as_u64())
            {
                return Ok(Self {
                    pid: Some(pid),
                    nonce: v["nonce"].as_str().map(str::to_owned),
                    at: at.into(),
                });
            }
            Ok(Self {
                pid: None,
                nonce: None,
                at: fs::metadata(path)?
                    .modified()?
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis(),
            })
        };
        match read() {
            Ok(h) => Ok(Some(h)),
            Err(e) if vanishing(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }
    fn stale(&self) -> bool {
        now().saturating_sub(self.at) > 30_000 || self.pid.is_some_and(|pid| !alive(pid))
    }
}
#[cfg(unix)]
fn alive(pid: i64) -> bool {
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    // Signal zero only checks the PID's existence; it sends no signal.
    (unsafe { libc::kill(pid, 0) }) == 0
        || io::Error::last_os_error().kind() == io::ErrorKind::PermissionDenied
}
#[cfg(windows)]
fn alive(pid: i64) -> bool {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, WAIT_TIMEOUT},
        System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
    };
    let Ok(pid) = u32::try_from(pid) else {
        return false;
    };
    unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            return io::Error::last_os_error().kind() == io::ErrorKind::PermissionDenied;
        }
        let status = WaitForSingleObject(handle, 0);
        CloseHandle(handle);
        status == WAIT_TIMEOUT
    }
}
struct Lock {
    path: PathBuf,
    nonce: String,
}
impl Lock {
    fn create(path: &Path) -> io::Result<Option<Self>> {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = match options.open(path) {
            Ok(file) => file,
            Err(e)
                if e.kind() == io::ErrorKind::AlreadyExists
                    || cfg!(windows) && e.kind() == io::ErrorKind::PermissionDenied =>
            {
                return Ok(None);
            }
            Err(e) => return Err(e),
        };
        let nonce = Uuid::new_v4().to_string();
        let at = now() as u64;
        serde_json::to_writer(
            &mut file,
            &json!({"pid":std::process::id(),"nonce":nonce,"at":at}),
        )?;
        Ok(Some(Self {
            path: path.into(),
            nonce,
        }))
    }
}
impl Drop for Lock {
    fn drop(&mut self) {
        if let Ok(Some(holder)) = Holder::read(&self.path)
            && holder.nonce.as_ref() == Some(&self.nonce)
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn acquire(home: &Path) -> io::Result<Lock> {
    let path = home.join("bridge.json.lock");
    let gate = home.join("bridge.json.lock.break");
    let start = Instant::now();
    loop {
        if let Some(lock) = Lock::create(&path)? {
            return Ok(lock);
        }
        let holder = Holder::read(&path)?;
        if let Some(stale) = holder.as_ref().filter(|h| h.stale()) {
            if let Some(_gate) = Lock::create(&gate)? {
                if Holder::read(&path)?.as_ref() == Some(stale) {
                    missing_ok(fs::remove_file(&path))?;
                }
                continue;
            } else if Holder::read(&gate)?.is_some_and(|h| h.stale()) {
                missing_ok(fs::remove_file(&gate))?;
            }
        }
        if start.elapsed() > Duration::from_secs(10) {
            let pid = holder
                .and_then(|h| h.pid)
                .map_or_else(|| "unknown".into(), |p| p.to_string());
            return Err(io::Error::other(format!(
                "bridge.json is locked by process {pid}. If no uplink-bridge command is running, delete {}.",
                path.display()
            )));
        }
        std::thread::sleep(Duration::from_millis(if holder.is_none() { 2 } else { 10 }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_writer_keeps_its_local_session_during_an_unlink() {
        let temp = tempfile::tempdir().unwrap();
        let p = temp.path();
        let mut original = load(p).unwrap();
        original.insert("t3".into(), json!({"token":"original-fixture"}));
        original.insert("token".into(), json!("room-fixture"));
        let config = p.join("bridge.json");
        fs::write(&config, serde_json::to_vec(&original).unwrap()).unwrap();
        fs::write(p.join("threads.json"), "fixture").unwrap();
        let lock = p.join("bridge.json.lock");
        fs::write(
            &lock,
            json!({"pid":std::process::id(),"nonce":"other-writer","at":now() as u64}).to_string(),
        )
        .unwrap();
        std::thread::scope(|s| {
            let unlink = s.spawn(|| change_pairing(p, None, true));
            let deadline = Instant::now() + Duration::from_secs(5);
            // Cleaning the retired pairing's files precedes the short locked config write.
            while p.join("threads.json").exists() {
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }
            assert_eq!(load(p).unwrap()["token"], "room-fixture");
            original.insert("t3".into(), json!({"token":"newer-fixture"}));
            fs::write(&config, serde_json::to_vec(&original).unwrap()).unwrap();
            fs::remove_file(lock).unwrap();
            unlink.join().unwrap().unwrap();
        });
        let result = load(p).unwrap();
        assert!(result.get("token").is_none());
        assert_eq!(result["t3"]["token"], "newer-fixture");
    }
}
