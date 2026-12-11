//! "Open at login" (apps/desktop/src/main/loginItemSpec.ts), through Rune's login items: the
//! system's login item on macOS, the user's Run key on Windows, and an XDG autostart entry on
//! Linux (`uplink-room.desktop`, the name the Electron app wrote, which points at the AppImage
//! itself rather than its temporary mount).
//!
//! Installed builds on the latest channel turn it on by themselves once, at their first launch, so
//! a computer is in the room after a restart. Whatever the person chooses after that stays: the
//! one-time default is remembered in `startup.json` in the app's data folder, the file the Electron
//! app kept it in, so a choice made there carries over. Test-channel and debug builds never turn
//! it on by themselves.

use std::path::PathBuf;

use rune::{LoginItemOptions, LoginItemStatus};
use serde_json::{Value, json};

use super::update::{Channel, Os};

/// Whether this launch turns "Open at login" on by itself.
pub fn defaults_on(installed: bool, channel: Option<Channel>, defaulted: bool) -> bool {
    installed && channel == Some(Channel::Latest) && !defaulted
}

fn options() -> LoginItemOptions {
    LoginItemOptions::new().app_id("uplink-room").display_name("Uplink Room")
}

/// Where the app keeps its own files: the Electron app's `userData` folder, which test-channel
/// builds keep apart from the released app's.
pub fn data_dir(os: Os, channel: Option<Channel>, env: impl Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let var = |name: &str| env(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let base = match os {
        Os::Mac => var("HOME")?.join("Library").join("Application Support"),
        Os::Windows => var("APPDATA")?,
        Os::Linux => var("XDG_CONFIG_HOME").or_else(|| Some(var("HOME")?.join(".config")))?,
    };
    let name = if channel == Some(Channel::Test) { "Uplink Room (test)" } else { "Uplink Room" };
    Some(base.join(name))
}

fn startup_file(channel: Option<Channel>) -> Option<PathBuf> {
    Some(data_dir(Os::CURRENT, channel, |name| std::env::var(name).ok())?.join("startup.json"))
}

fn defaulted(channel: Option<Channel>) -> bool {
    let Some(text) = startup_file(channel).and_then(|file| std::fs::read_to_string(file).ok()) else { return false };
    serde_json::from_str::<Value>(&text).is_ok_and(|v| v["openAtLoginDefaulted"] == json!(true))
}

fn mark_defaulted(channel: Option<Channel>) -> std::io::Result<()> {
    let Some(file) = startup_file(channel) else { return Ok(()) };
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(file, format!("{}\n", json!({ "openAtLoginDefaulted": true })))
}

/// At launch, off the UI thread: the one-time default, then where it stands.
pub fn apply_at_launch(installed: bool, channel: Option<Channel>) -> LoginItemStatus {
    if !installed {
        return LoginItemStatus::Unsupported;
    }
    if defaults_on(installed, channel, defaulted(channel))
        && let Err(e) = rune::login_item::enable_with(&options())
    {
        eprintln!("uplink-app: open at login not set: {e}");
    }
    if let Err(e) = mark_defaulted(channel) {
        eprintln!("uplink-app: couldn't remember the open at login default: {e}");
    }
    rune::login_item::status_with(&options())
}

/// The person's choice. It also counts as the one-time default, so it's never undone.
pub fn set(on: bool, channel: Option<Channel>) -> Result<LoginItemStatus, String> {
    let status = rune::login_item::set_enabled_with(on, &options()).map_err(|e| e.to_string())?;
    if let Err(e) = mark_defaulted(channel) {
        eprintln!("uplink-app: couldn't remember the open at login choice: {e}");
    }
    Ok(status)
}
