//! The release tool as the Package (Rust) workflow runs it, on a folder of stand-in installers.
//! Nothing here reaches the update store: every case stops before the upload.

use std::path::Path;
use std::process::{Command, Output};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use ed25519_dalek::SigningKey;
use ed25519_dalek::pkcs8::EncodePrivateKey as _;

fn release(dist: &Path, args: &[&str], signing_key: Option<&str>) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_uplink-release"));
    command
        .args(args)
        .arg("--dist")
        .arg(dist)
        .env_remove("UPDATES_SIGNING_KEY")
        .env_remove("BLOB_READ_WRITE_TOKEN")
        .env_remove("UPDATES_BLOB_READ_WRITE_TOKEN");
    if let Some(key) = signing_key {
        command.env("UPDATES_SIGNING_KEY", key);
    }
    command.output().unwrap()
}

fn version() -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_uplink-release"))
        .arg("version")
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

/// A folder with stand-in Linux installers and the feed the tool wrote for them, as the Linux
/// packaging job leaves it.
fn packaged() -> tempfile::TempDir {
    let dist = tempfile::tempdir().unwrap();
    let v = version();
    std::fs::write(
        dist.path().join(format!("Uplink-Room-{v}-linux-x86_64.AppImage")),
        b"appimage",
    )
    .unwrap();
    std::fs::write(
        dist.path().join(format!("Uplink-Room-{v}-linux-amd64.deb")),
        b"deb",
    )
    .unwrap();
    let out = release(dist.path(), &["feed", "--platform", "linux"], None);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    dist
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn a_dry_run_lists_the_installers_signatures_and_feed() {
    let dist = packaged();
    let v = version();
    let out = release(dist.path(), &["publish", "--dry-run", "--tag", &format!("v{v}")], None);
    assert!(out.status.success(), "{}", stderr(&out));
    let listed = String::from_utf8_lossy(&out.stdout);
    assert!(listed.contains(&format!(
        "would upload Uplink-Room-{v}-linux-x86_64.AppImage and Uplink-Room-{v}-linux-x86_64.AppImage.sig"
    )));
    // The feed is named for the channel the version goes to: `latest-linux.yml` or `test-linux.yml`.
    let channel = uplink_core::updates::channel_of(&v).expect("the app's version is on a channel");
    assert!(
        listed.contains(&format!("would upload {}-linux.yml last", channel.as_str())),
        "{listed}"
    );
}

#[test]
fn a_tag_for_another_version_publishes_nothing() {
    let dist = packaged();
    let out = release(dist.path(), &["publish", "--tag", "v99.0.0"], None);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("doesn't match the app's version"), "{}", stderr(&out));
}

#[test]
fn an_installer_changed_after_its_feed_was_written_publishes_nothing() {
    let dist = packaged();
    std::fs::write(
        dist.path().join(format!("Uplink-Room-{}-linux-amd64.deb", version())),
        b"other bytes",
    )
    .unwrap();
    let out = release(dist.path(), &["publish", "--dry-run"], None);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("doesn't match its hash"), "{}", stderr(&out));
}

/// On the release Mac the keychain holds the key, so only elsewhere is a missing key the refusal.
#[cfg(not(target_os = "macos"))]
#[test]
fn a_release_without_a_signing_key_is_refused() {
    let dist = packaged();
    let out = release(dist.path(), &["publish"], None);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("Releases aren't published unsigned"), "{}", stderr(&out));
}

/// A key the app doesn't trust is caught before anything uploads (no store token is even set).
#[test]
fn a_key_the_app_does_not_trust_publishes_nothing() {
    let dist = packaged();
    let key = SigningKey::from_bytes(&[3; 32]);
    let key = STANDARD.encode(key.to_pkcs8_der().unwrap().as_bytes());
    let out = release(dist.path(), &["publish"], Some(&key));
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("wouldn't pass in the app (signed with a key the app doesn't trust)"),
        "{}",
        stderr(&out)
    );
}
