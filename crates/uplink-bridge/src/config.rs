//! The bridge's private folder and its `bridge.json`, shared with the TypeScript bridge: a machine
//! paired by either one stays paired under the other.

use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use uplink_core::bridge::Pairing;

use crate::lock::with_lock;

/// The fields one pairing writes. A new pairing replaces all of them, so a machine never keeps a
/// previous one's identity.
const PAIRING_FIELDS: [&str; 6] = [
    "token",
    "machineId",
    "teamId",
    "belongsTo",
    "linkedBy",
    "afterSeq",
];

/// `UPLINK_BRIDGE_HOME` if set, else `~/.uplink-room`, or on Windows `%LOCALAPPDATA%\Uplink
/// Room\bridge`, inside the person's profile, whose permissions already admit only them, SYSTEM
/// and administrators.
pub fn home() -> Result<PathBuf, String> {
    if let Some(home) = env::var_os("UPLINK_BRIDGE_HOME").filter(|home| !home.is_empty()) {
        return Ok(home.into());
    }
    let user = env::home_dir().ok_or("Could not find this account's home folder.")?;
    if cfg!(windows) {
        let local = env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| user.join("AppData").join("Local"));
        return Ok(local.join("Uplink Room").join("bridge"));
    }
    Ok(user.join(".uplink-room"))
}

/// Where a running bridge with this folder answers: `UPLINK_BRIDGE_SOCKET` if set, else a named
/// pipe on Windows, else `bridge.sock` in the folder, or in the temporary folder when that path
/// is too long for a Unix socket.
pub fn socket_path(home: &Path) -> String {
    if let Some(path) = env::var_os("UPLINK_BRIDGE_SOCKET") {
        return path.to_string_lossy().into_owned();
    }
    let digest = Sha256::digest(home.to_string_lossy().as_bytes());
    let digest: String = digest[..6].iter().map(|b| format!("{b:02x}")).collect();
    if cfg!(windows) {
        return format!(r"\\.\pipe\uplink-bridge-{digest}");
    }
    let preferred = home.join("bridge.sock").to_string_lossy().into_owned();
    // Unix socket paths are limited to about 104 bytes (macOS), less the terminating NUL.
    if preferred.len() <= 100 {
        return preferred;
    }
    env::temp_dir()
        .join(format!("uplink-bridge-{digest}.sock"))
        .to_string_lossy()
        .into_owned()
}

/// Changes `bridge.json` under the lock every writer takes, re-reading it first, so fields another
/// command or a running bridge saved meanwhile are kept.
pub fn update(home: &Path, change: impl FnOnce(&mut Map<String, Value>)) -> Result<(), String> {
    with_lock(home, || {
        let mut config = load(home)?;
        change(&mut config);
        save(home, &config)
    })
}

/// As `update`, but only while `bridge.json` still holds `token`: a running bridge's saves must not
/// undo a `pair` that replaced its pairing meanwhile.
pub fn update_pairing(
    home: &Path,
    token: &str,
    change: impl FnOnce(&mut Map<String, Value>),
) -> Result<(), String> {
    with_lock(home, || {
        let mut config = load(home)?;
        if config.get("token").and_then(Value::as_str) != Some(token) {
            return Ok(());
        }
        change(&mut config);
        save(home, &config)
    })
}

/// Removes what one pairing wrote, keeping the machine's own settings (its limits, its T3 Code
/// session, its URL).
pub fn forget_pairing(config: &mut Map<String, Value>) {
    for field in PAIRING_FIELDS {
        config.shift_remove(field);
    }
}

pub fn save_pairing(config: &mut Map<String, Value>, pairing: Pairing, url: &str) {
    forget_pairing(config);
    if let Value::Object(fields) = json!(pairing) {
        config.extend(fields);
    }
    config.insert("url".into(), url.into());
    config.insert("afterSeq".into(), 0.into());
}

/// Deletes what the bridge kept for a pairing: the threads the room launched and who drives them,
/// the T3 Code threads picked to share, and every profile. A new pairing is a new machine in the
/// room, possibly in another team, so none of it may carry over. The T3 Code session belongs to
/// the machine and stays.
pub fn forget_pairing_files(home: &Path) -> Result<(), String> {
    let gone = |result: io::Result<()>, name: &str| match result {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(format!(
            "Could not delete {}: {e}",
            home.join(name).display()
        )),
        _ => Ok(()),
    };
    gone(fs::remove_file(home.join("threads.json")), "threads.json")?;
    gone(
        fs::remove_file(home.join("t3-threads.json")),
        "t3-threads.json",
    )?;
    gone(fs::remove_dir_all(home.join("profiles")), "profiles")
}

pub fn load(home: &Path) -> Result<Map<String, Value>, String> {
    let path = home.join("bridge.json");
    let mut config = match fs::read_to_string(&path) {
        Ok(text) => match serde_json::from_str(&text) {
            Ok(Value::Object(config)) => config,
            _ => return Err(format!("{} isn't a bridge config.", path.display())),
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => Map::new(),
        Err(e) => return Err(format!("Could not read {}: {e}", path.display())),
    };
    // A machine's limits are always written, so the TypeScript bridge can load the file
    // (DEFAULT_LIMITS in packages/bridge/src/config.ts).
    config.entry("limits").or_insert_with(|| {
        json!({ "mostOpenAccess": "suggest", "slots": 2, "longestProfileMs": 7 * 24 * 60 * 60 * 1000 })
    });
    Ok(config)
}

/// Writes the whole file through a new temporary one and a rename, so a reader never sees half of
/// it. Only this account may read it: it holds the machine's token.
fn save(home: &Path, config: &Map<String, Value>) -> Result<(), String> {
    let failed =
        |e: io::Error| format!("Could not save {}: {e}", home.join("bridge.json").display());
    private_folder(home).map_err(failed)?;
    let path = home.join("bridge.json");
    let temp = home.join(format!("bridge.json.{}.tmp", crate::lock::nonce()));
    let text = serde_json::to_string_pretty(config).expect("JSON values serialize") + "\n";
    let written = private_file(&temp).and_then(|mut file| file.write_all(text.as_bytes()));
    if let Err(e) = written.and_then(|()| fs::rename(&temp, &path)) {
        let _ = fs::remove_file(&temp);
        return Err(failed(e));
    }
    Ok(())
}

pub fn private_folder(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// A new file only this account can read. It fails if the file exists.
pub fn private_file(path: &Path) -> io::Result<fs::File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}
