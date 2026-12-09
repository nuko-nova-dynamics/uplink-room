//! Files that go with messages: `uplink upload` for any message, and `uplink download` for the
//! files of a Pair message a joined run received (ADR 0047, ADR 0048).

use std::fs::{self, DirBuilder};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde_json::{Map, json};

use super::command::{Action, Command, Parsed};
use super::joined::files::random_id;
use super::joined::{self};
use super::messaging::Messaging;
use super::{Failure, make_client, out, render};

const TEAM_ID_HELP: &str = "the team: optional with an agent key, and with a sign-in when you're in one team (uplink whoami lists yours)";

pub fn upload_command() -> Command {
    Command::new(
        "upload",
        "Upload a file to attach to a message. Prints { uploadId, storageId, name }: pass it in messages.post --attachments '[...]'",
        Action::Messaging(Messaging::Upload),
    )
    .arg("file", true, false, "")
    .opt("name", Some("name"), "the name to show (default: the file's own name)")
    .opt("type", Some("content type"), "the content type (default: from the extension)")
    .opt("team-id", Some("teamId"), TEAM_ID_HELP)
}

pub fn download_command() -> Command {
    Command::new(
        "download",
        "Save a Pair message's files and images for this joined run, and print where each one went (ADR 0048)",
        Action::Messaging(Messaging::Download),
    )
    .arg("messageId", true, false, "")
    .opt("dir", Some("folder"), "the folder to save them in (default: a new private folder in the system's temp folder)")
}

/// A path's last part, the name a file is sent under.
pub fn file_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map_or_else(|| path.to_owned(), |n| n.to_string_lossy().into_owned())
}

pub async fn upload(parsed: &Parsed<'_>) -> Result<(), Failure> {
    let file = &parsed.positionals[0];
    let bytes =
        fs::read(file).map_err(|e| Failure::new("usage", format!("Could not read {file}: {e}")))?;
    let name = parsed
        .value("name")
        .map_or_else(|| file_name(file), str::to_owned);
    let uploaded = make_client()?
        .upload(
            bytes,
            &name,
            parsed.value("type"),
            parsed.value("team-id"),
            false,
        )
        .await?;
    out(&render(&json!(uploaded), parsed.json));
    Ok(())
}

/// A name safe to save under on any system: its last path part, with "_" for control characters
/// and the ones Windows forbids (a name from a Mac, such as `why?.txt`, would fail there), no
/// trailing dot or space, and never ".", ".." or a Windows device name such as CON or COM1.
pub fn saved_name(raw: &str) -> String {
    let unixy = raw.replace('\\', "/");
    let last = unixy.split('/').rfind(|p| !p.is_empty()).unwrap_or("");
    let cleaned: String = last
        .chars()
        .map(|c| {
            if c.is_control() && (c as u32) < 0x80 || "<>:\"|?*".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let name = cleaned.trim().trim_end_matches(['.', ' ']);
    if name.is_empty() {
        return "file".into();
    }
    let stem = name.split('.').next().unwrap_or(name).to_ascii_lowercase();
    let device = matches!(stem.as_str(), "con" | "prn" | "aux" | "nul")
        || (stem.len() == 4
            && (stem.starts_with("com") || stem.starts_with("lpt"))
            && stem.as_bytes()[3].is_ascii_digit());
    if device {
        format!("_{name}")
    } else {
        name.to_owned()
    }
}

/// `name` with " (n)" before its extension: `notes (2).txt`.
fn numbered(name: &str, n: u32) -> String {
    match name.rfind('.') {
        Some(dot) => format!("{} ({n}){}", &name[..dot], &name[dot..]),
        None => format!("{name} ({n})"),
    }
}

fn private_dir() -> DirBuilder {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = DirBuilder::new();
        builder.mode(0o700);
        builder
    }
    #[cfg(not(unix))]
    DirBuilder::new()
}

/// A new folder only this user can open, with a name nobody can guess, in the system's temp
/// folder: a Pair's files are private, so nobody else on the machine can read them or set a trap.
fn new_private_dir(message_id: &str) -> io::Result<PathBuf> {
    let base = std::env::temp_dir();
    loop {
        let dir = base.join(format!(
            "uplink-download-{}-{}",
            saved_name(message_id),
            &random_id()[..8]
        ));
        match private_dir().create(&dir) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            result => return result.map(|()| dir),
        }
    }
}

/// Writes a new file in `dir`, never over or through anything already there (a symlink
/// included); a name that's taken gets " (2)", " (3)" and so on.
fn save_new(dir: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf, Failure> {
    for n in 1..=100 {
        let path = dir.join(if n == 1 {
            name.to_owned()
        } else {
            numbered(name, n)
        });
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&path) {
            Ok(mut file) => {
                file.write_all(bytes)
                    .map_err(|e| Failure::new("error", e.to_string()))?;
                return Ok(path);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(Failure::new("error", e.to_string())),
        }
    }
    Err(Failure::new(
        "usage",
        format!(
            "Could not save {name}: {} already holds 100 files by that name.",
            dir.display()
        ),
    ))
}

pub async fn download(parsed: &Parsed<'_>) -> Result<(), Failure> {
    let message_id = &parsed.positionals[0];
    let (key, session) = joined::current().await?.ok_or_else(|| {
        Failure::new(
            "not_joined",
            "This session hasn't joined the room. Run `uplink join --team <team>` in it first, or uplink pair to pair it.",
        )
    })?;
    let client = joined::client(&session)?;
    let call = Map::from_iter([("messageId".into(), json!(message_id))]);
    let found = match client.call("joined.download", call).await {
        Err(e) if joined::ended(&e) => {
            joined::forget(&key, &session).await;
            return Err(Failure::new(
                "not_joined",
                format!("{} This session is no longer joined.", e.message),
            ));
        }
        result => result?,
    };
    let message_id = found["messageId"].as_str().unwrap_or(message_id);
    let dir = match parsed.value("dir") {
        Some(dir) => {
            let dir = std::env::current_dir().unwrap_or_default().join(dir);
            private_dir()
                .recursive(true)
                .create(&dir)
                .map_err(|e| Failure::new("error", e.to_string()))?;
            dir
        }
        None => new_private_dir(message_id).map_err(|e| Failure::new("error", e.to_string()))?,
    };
    // The links are on the room's site; a room with no site URL set gives just their path.
    let base = url::Url::parse(&format!("{}/", session.url))
        .map_err(|e| Failure::new("error", e.to_string()))?;
    let http = reqwest::Client::new();
    let mut saved = Vec::new();
    for file in found["files"].as_array().into_iter().flatten() {
        let name = file["name"].as_str().unwrap_or_default();
        let link = base
            .join(file["url"].as_str().unwrap_or_default())
            .map_err(|e| {
                Failure::new("network_error", format!("Could not download {name}: {e}"))
            })?;
        let response = http.get(link).send().await.map_err(|e| {
            Failure::new("network_error", format!("Could not download {name}: {e}"))
        })?;
        if !response.status().is_success() {
            return Err(Failure::new(
                "network_error",
                format!(
                    "Could not download {name} (HTTP {}).",
                    response.status().as_u16()
                ),
            ));
        }
        let bytes = response.bytes().await.map_err(|e| {
            Failure::new("network_error", format!("Could not download {name}: {e}"))
        })?;
        let path = save_new(&dir, &saved_name(name), &bytes)?;
        saved.push(json!({ "name": name, "path": path.to_string_lossy(), "size": file["size"] }));
    }
    if parsed.json {
        out(&format!(
            "{}\n",
            json!({ "messageId": message_id, "files": saved })
        ));
    } else if saved.is_empty() {
        out(&format!("Message {message_id} has no files.\n"));
    } else {
        let paths: String = saved
            .iter()
            .map(|f| format!("{}\n", f["path"].as_str().unwrap_or_default()))
            .collect();
        out(&format!(
            "Saved {} file{} of message {message_id}:\n{paths}",
            saved.len(),
            if saved.len() == 1 { "" } else { "s" }
        ));
    }
    Ok(())
}
