//! The release tool the Package (Rust) workflow runs (docs/releases.md). It writes a platform's
//! update feed beside the installers the packaging scripts made, and publishes a build to the update
//! channel its version names: it signs every installer the feeds list with every update signing key
//! it's given, checks each signature against the keys the app trusts, and uploads the installers,
//! their signatures and then the feeds to the Vercel Blob store behind
//! https://uplinkroom.com/updates/<channel>/.
//!
//! The app's version is `crates/uplink-app`'s (the workspace version), and it picks the channel:
//! `0.3.0` publishes to latest, `0.3.0-test.1` to test, and any other prerelease tag is refused.

mod blob;
mod feed;
mod publish;
mod sign;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use feed::Platform;

const USAGE: &str = "usage:
  uplink-release version                              prints the app's version
  uplink-release feed --dist <dir> --platform <p>     writes the feed for mac, windows or linux
  uplink-release publish --dist <dir> [--tag <tag>] [--dry-run] [--rollback]
      signs the installers the feeds in <dir> list and uploads them, their signatures and the
      feeds. --tag refuses a tag other than v<version>; --dry-run checks and lists, uploading
      nothing; --rollback lets a feed go back to an older version.";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("release: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> Result<(), String> {
    let Some((command, rest)) = args.split_first() else {
        return Err(USAGE.into());
    };
    let mut dist = None;
    let mut platform = None;
    let mut tag = None;
    let mut dry_run = false;
    let mut rollback = false;
    let mut rest = rest.iter();
    while let Some(arg) = rest.next() {
        let mut value = || rest.next().cloned().ok_or_else(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--dist" => dist = Some(PathBuf::from(value()?)),
            "--platform" => platform = Some(value()?),
            "--tag" => tag = Some(value()?),
            "--dry-run" => dry_run = true,
            "--rollback" => rollback = true,
            _ => return Err(format!("unknown argument {arg}\n{USAGE}")),
        }
    }
    let dist = || dist.clone().ok_or_else(|| format!("--dist is required\n{USAGE}"));
    match command.as_str() {
        "version" => {
            println!("{}", app_version()?);
            Ok(())
        }
        "feed" => {
            let platform = platform.as_deref().and_then(Platform::parse).ok_or_else(|| {
                format!("--platform must be mac, windows or linux\n{USAGE}")
            })?;
            feed::write(&dist()?, platform, &app_version()?)
        }
        "publish" => publish::run(
            &dist()?,
            &app_version()?,
            &publish::Options {
                tag,
                dry_run,
                rollback,
            },
        ),
        _ => Err(USAGE.into()),
    }
}

/// The app's version: `crates/uplink-app`'s, which is the workspace's unless the crate sets its own.
fn app_version() -> Result<String, String> {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let read = |path: &Path| -> Result<toml::Table, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("couldn't read {}: {e}", path.display()))?;
        text.parse()
            .map_err(|e| format!("couldn't read {}: {e}", path.display()))
    };
    let version = |table: &toml::Table, section: &[&str]| {
        let mut value = table.get(section[0]);
        for key in &section[1..] {
            value = value.and_then(|v| v.get(key));
        }
        value.and_then(|v| v.get("version")).cloned()
    };
    let app = read(&crates.join("uplink-app/Cargo.toml"))?;
    if let Some(toml::Value::String(own)) = version(&app, &["package"]) {
        return Ok(own);
    }
    let workspace = read(&crates.join("../Cargo.toml"))?;
    match version(&workspace, &["workspace", "package"]) {
        Some(toml::Value::String(shared)) => Ok(shared),
        _ => Err("neither crates/uplink-app nor the workspace sets a version".into()),
    }
}
