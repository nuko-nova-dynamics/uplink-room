//! Fetching an update and putting it in place (update.rs decides when). A check reads the
//! channel's feed file, takes only an update on this app's channel and only this computer's
//! installer, downloads it beside nothing else, checks its sha512 against the feed and its
//! signature against the trusted keys, and on macOS unpacks the new app and checks its code
//! signature. Only then is it ready to install, on restart or on quit:
//!
//! - Windows runs the installer silently (`/S`), which replaces the app once it has quit.
//! - macOS replaces the .app with the one from the zip, beside it in the same folder.
//! - Linux replaces the AppImage file.

use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use sha2::{Digest, Sha512};

use super::feed::{self, FeedFile};
use super::signature::{self, Signed, UPDATE_KEYS};
use super::update::{Channel, Os, Refusal, Take, takes};

/// An update that passed every check and waits to be installed.
#[derive(Clone, Debug)]
pub struct Staged {
    pub version: String,
    /// The downloaded installer: the zip on macOS, Setup exe on Windows, AppImage on Linux.
    pub file: PathBuf,
    /// macOS: the new app, unpacked from the zip.
    pub app: Option<PathBuf>,
}

#[derive(Debug)]
pub enum Problem {
    Refused(Refusal),
    Failed(String),
}

impl Problem {
    pub fn refusal(&self) -> Option<Refusal> {
        match self {
            Problem::Refused(refusal) => Some(*refusal),
            Problem::Failed(_) => None,
        }
    }
}

fn failed(what: &str) -> impl Fn(reqwest::Error) -> Problem + '_ {
    move |e| Problem::Failed(format!("{what}: {e}"))
}

/// Where downloads wait to install, one at a time (electron-updater's `<name>-updater` cache).
pub fn cache_dir(os: Os, env: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let var = |name: &str| env(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let base = match os {
        Os::Mac => var("HOME")?.join("Library").join("Caches"),
        Os::Windows => var("LOCALAPPDATA")?,
        Os::Linux => var("XDG_CACHE_HOME").or_else(|| Some(var("HOME")?.join(".cache")))?,
    };
    Some(base.join("uplink-room-updater"))
}

/// What the feed offers this app: None when it's up to date.
pub async fn look(client: &reqwest::Client, version: &str, channel: Channel) -> Result<Option<(String, FeedFile)>, Problem> {
    let url = format!("{}/{}", channel.feed(), feed::feed_file(channel, Os::CURRENT));
    let text = client.get(&url).send().await.and_then(|r| r.error_for_status()).map_err(failed("Couldn't read the update feed"))?;
    let text = text.text().await.map_err(failed("Couldn't read the update feed"))?;
    let feed = feed::parse(&text).ok_or_else(|| Problem::Failed("The update feed names no version.".into()))?;
    match takes(version, &feed.version) {
        Take::NotNewer => return Ok(None),
        // A test build in the latest feed, or the reverse, is refused before it downloads.
        Take::OtherChannel => return Err(Problem::Refused(Refusal::Channel)),
        Take::Yes => {}
    }
    let file = feed::installer(&feed, Os::CURRENT, std::env::consts::ARCH)
        .ok_or_else(|| Problem::Failed(format!("Version {} has no installer for this computer.", feed.version)))?
        .clone();
    Ok(Some((feed.version, file)))
}

/// Downloads `file` into `dir` (emptied first, so nothing older can be taken for it), reporting
/// whole percents, and checks its bytes against the feed's sha512.
pub async fn download(
    client: &reqwest::Client,
    channel: Channel,
    file: &FeedFile,
    dir: &Path,
    mut progress: impl FnMut(f64),
) -> Result<PathBuf, Problem> {
    let expected = file.sha512.as_deref().ok_or_else(|| Problem::Failed("The update feed gives no sha512.".into()))?;
    let io = |e: std::io::Error| Problem::Failed(format!("Couldn't save the update: {e}"));
    if dir.exists() {
        std::fs::remove_dir_all(dir).map_err(io)?;
    }
    std::fs::create_dir_all(dir).map_err(io)?;
    let url = format!("{}/{}", channel.feed(), file.url);
    let mut response =
        client.get(&url).send().await.and_then(|r| r.error_for_status()).map_err(failed("Couldn't download the update"))?;
    let total = file.size.or(response.content_length()).filter(|t| *t > 0);
    let partial = dir.join(format!("{}.part", file.url));
    let mut out = std::fs::File::create(&partial).map_err(io)?;
    let mut hash = Sha512::new();
    let (mut got, mut shown) = (0u64, None);
    while let Some(chunk) = response.chunk().await.map_err(failed("Couldn't download the update"))? {
        std::io::Write::write_all(&mut out, &chunk).map_err(io)?;
        hash.update(&chunk);
        got += chunk.len() as u64;
        if let Some(total) = total {
            let percent = (got as f64 * 100.0 / total as f64).floor();
            if shown != Some(percent) {
                shown = Some(percent);
                progress(percent);
            }
        }
    }
    out.sync_all().map_err(io)?;
    drop(out);
    if STANDARD.encode(hash.finalize()) != expected {
        let _ = std::fs::remove_dir_all(dir);
        return Err(Problem::Failed("The download doesn't match the update feed.".into()));
    }
    let done = dir.join(&file.url);
    std::fs::rename(&partial, &done).map_err(io)?;
    Ok(done)
}

/// Checks the downloaded file's `.sig` against the keys the app trusts, and on macOS unpacks the
/// new app and checks it's signed by the same developer. A file that fails is deleted.
pub async fn verify(client: &reqwest::Client, channel: Channel, version: &str, file: &FeedFile, path: &Path) -> Result<Staged, Problem> {
    let url = format!("{}/{}.sig", channel.feed(), file.url);
    let response = client.get(&url).send().await.map_err(failed("Couldn't read the update's signature"))?;
    let text = match response.status() {
        reqwest::StatusCode::NOT_FOUND => None,
        _ => Some(
            response.error_for_status().map_err(failed("Couldn't read the update's signature"))?.text().await.map_err(
                failed("Couldn't read the update's signature"),
            )?,
        ),
    };
    let sha512 = file.sha512.as_deref().unwrap_or("");
    let expected = Signed { channel: channel.name(), version, file: &file.url, sha512 };
    let dir = path.parent().unwrap_or(path).to_owned();
    if let Some(reason) = signature::check(text.as_deref(), &expected, UPDATE_KEYS) {
        eprintln!("uplink-app: update {version} refused: {reason}");
        let _ = std::fs::remove_dir_all(&dir);
        return Err(Problem::Refused(Refusal::Signature));
    }
    let app = if Os::CURRENT == Os::Mac {
        let path = path.to_owned();
        let unpacked = tokio::task::spawn_blocking(move || unpack_mac(&path))
            .await
            .map_err(|e| Problem::Failed(e.to_string()))?;
        match unpacked {
            Ok(app) => Some(app),
            Err(problem) => {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(problem);
            }
        }
    } else {
        None
    };
    Ok(Staged { version: version.to_owned(), file: path.to_owned(), app })
}

/// The Developer ID every release is signed with (docs/releases.md, "Signing"): an update from
/// anyone else is refused, as Squirrel.Mac refused one.
const MAC_REQUIREMENT: &str = r#"anchor apple generic and certificate leaf[subject.OU] = "8NTMP8848J""#;

fn unpack_mac(zip: &Path) -> Result<PathBuf, Problem> {
    let into = zip.with_extension("unpacked");
    let run = |command: &mut std::process::Command, what: &str| match command.output() {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => Err(Problem::Failed(format!("{what}: {}", String::from_utf8_lossy(&out.stderr).trim()))),
        Err(e) => Err(Problem::Failed(format!("{what}: {e}"))),
    };
    run(std::process::Command::new("/usr/bin/ditto").arg("-x").arg("-k").arg(zip).arg(&into), "Couldn't unpack the update")?;
    let app = std::fs::read_dir(&into)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "app"))
        .ok_or_else(|| Problem::Failed("The update holds no app.".into()))?;
    run(
        std::process::Command::new("/usr/bin/codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(format!("-R={MAC_REQUIREMENT}"))
            .arg(&app),
        "The update isn't signed by Nuko Nova",
    )
    .map_err(|_| Problem::Refused(Refusal::Signature))?;
    Ok(app)
}

/// The .app this process runs from, on macOS.
pub fn mac_bundle(exe: &Path) -> Option<PathBuf> {
    exe.ancestors().find(|dir| dir.extension().is_some_and(|e| e == "app")).map(Path::to_owned)
}

/// Puts the update in place. `restart`: start the new version once this one quits, which the
/// caller does on macOS (`Tx::relaunch` opens the bundle again); elsewhere it's started here.
pub fn install(staged: &Staged, restart: bool) -> Result<(), String> {
    match Os::CURRENT {
        Os::Windows => {
            // electron-builder's NSIS flags, which the Setup exe keeps: `/S` installs silently,
            // `--updated` says it's an update, `--force-run` starts the app again afterwards.
            let mut command = std::process::Command::new(&staged.file);
            command.args(["--updated", "/S"]);
            if restart {
                command.arg("--force-run");
            }
            command.spawn().map(drop).map_err(|e| format!("Couldn't start the installer: {e}"))
        }
        Os::Mac => {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let bundle = mac_bundle(&exe).ok_or("This app isn't running from its bundle.")?;
            let new = staged.app.as_deref().ok_or("The update wasn't unpacked.")?;
            replace_mac(&bundle, new)
        }
        Os::Linux => {
            let appimage = std::env::var("APPIMAGE").map_err(|_| "This app isn't an AppImage.")?;
            replace_file(Path::new(&appimage), &staged.file)?;
            if restart {
                start_after_exit(Path::new(&appimage))?;
            }
            Ok(())
        }
    }
}

/// Copies the new app beside the old one, then swaps them, so a failure leaves the old one.
fn replace_mac(bundle: &Path, new: &Path) -> Result<(), String> {
    let parent = bundle.parent().ok_or("The app has no folder.")?;
    let name = bundle.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let incoming = parent.join(format!(".{name}.update"));
    let outgoing = parent.join(format!(".{name}.old"));
    for leftover in [&incoming, &outgoing] {
        if leftover.exists() {
            std::fs::remove_dir_all(leftover).map_err(|e| e.to_string())?;
        }
    }
    let copied = std::process::Command::new("/usr/bin/ditto").arg(new).arg(&incoming).status();
    if !copied.is_ok_and(|status| status.success()) {
        let _ = std::fs::remove_dir_all(&incoming);
        return Err(format!("Couldn't write to {}.", parent.display()));
    }
    std::fs::rename(bundle, &outgoing).map_err(|e| format!("Couldn't replace the app: {e}"))?;
    if let Err(e) = std::fs::rename(&incoming, bundle) {
        let _ = std::fs::rename(&outgoing, bundle);
        return Err(format!("Couldn't replace the app: {e}"));
    }
    let _ = std::fs::remove_dir_all(&outgoing);
    Ok(())
}

fn replace_file(target: &Path, new: &Path) -> Result<(), String> {
    let parent = target.parent().ok_or("The AppImage has no folder.")?;
    let name = target.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let incoming = parent.join(format!(".{name}.update"));
    let result = std::fs::copy(new, &incoming).and_then(|_| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&incoming, std::fs::Permissions::from_mode(0o755))?;
        }
        std::fs::rename(&incoming, target)
    });
    result.map_err(|e| {
        let _ = std::fs::remove_file(&incoming);
        format!("Couldn't replace the AppImage: {e}")
    })
}

/// Starts the new AppImage once this process has exited. `Tx::relaunch` would start this
/// process's own executable, which is inside the old AppImage's mount and gone with it.
fn start_after_exit(appimage: &Path) -> Result<(), String> {
    std::process::Command::new("/bin/sh")
        .args(["-c", r#"while kill -0 "$0" 2>/dev/null; do sleep 0.2; done; exec "$1""#])
        .arg(std::process::id().to_string())
        .arg(appimage)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(drop)
        .map_err(|e| format!("Couldn't start the new version: {e}"))
}
