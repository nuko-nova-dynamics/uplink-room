//! When the app checks for updates and when it offers to restart, as the Electron app decided it
//! (apps/desktop/src/main/updateSpec.ts; docs/releases.md has the release side).
//!
//! - Installed builds check at launch, then whenever four hours have passed since the last check.
//!   Debug builds, `UPLINK_NO_UPDATES=1`, and Linux installs other than the AppImage never check.
//! - Only an update on the app's own channel is taken: a test build in the latest feed is refused
//!   before it downloads.
//! - An update downloads in the background, and its signature is checked (and on macOS the new
//!   app unpacked and its code signature checked) before the app offers "Restart to update".
//! - If anything fails, the offer ends and a check can start again. Each check starts an attempt
//!   and each failure ends it, so work still running for an attempt that ended changes nothing.

use std::time::{Duration, Instant};

use semver::Version;

/// updateSpec.ts, `CHECK_EVERY_MS`.
pub const CHECK_EVERY: Duration = Duration::from_secs(4 * 60 * 60);
/// How often the app asks whether a check is due (updateSpec.ts, `TICK_MS`). Short, so a computer
/// waking from sleep checks soon after.
pub const TICK: Duration = Duration::from_secs(10 * 60);

/// The feed's address, as electron-builder baked it into the Electron app (`publish.url`).
pub const FEED_BASE: &str = "https://uplinkroom.com/updates";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Mac,
    Windows,
    Linux,
}

impl Os {
    pub const CURRENT: Os = if cfg!(target_os = "macos") {
        Os::Mac
    } else if cfg!(target_os = "windows") {
        Os::Windows
    } else {
        Os::Linux
    };
}

/// A release channel, each a folder of the feed (`https://uplinkroom.com/updates/<channel>/`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    Latest,
    Test,
}

impl Channel {
    pub fn name(self) -> &'static str {
        match self {
            Channel::Latest => "latest",
            Channel::Test => "test",
        }
    }

    pub fn feed(self) -> String {
        format!("{FEED_BASE}/{}", self.name())
    }
}

/// The channel a version belongs to: its prerelease tag names it (0.2.1-test.1 is on test), no
/// tag is latest, and any other tag (0.2.0-beta.1) belongs to none.
pub fn channel_of(version: &str) -> Option<Channel> {
    let version = Version::parse(version).ok()?;
    match version.pre.as_str().split('.').next() {
        Some("") => Some(Channel::Latest),
        Some("test") => Some(Channel::Test),
        _ => None,
    }
}

/// Whether `next` is an update for an app at `current`: newer, and on the same channel.
pub fn takes(current: &str, next: &str) -> Take {
    let (Ok(now), Ok(then)) = (Version::parse(current), Version::parse(next)) else { return Take::NotNewer };
    if then <= now {
        return Take::NotNewer;
    }
    if channel_of(next).is_none() || channel_of(next) != channel_of(current) {
        return Take::OtherChannel;
    }
    Take::Yes
}

#[derive(Debug, PartialEq, Eq)]
pub enum Take {
    Yes,
    NotNewer,
    OtherChannel,
}

/// Why this install doesn't update itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Off {
    /// A debug build, or on macOS one not running from its app bundle.
    Development,
    /// `UPLINK_NO_UPDATES=1`.
    Disabled,
    /// A .deb (anything but the AppImage) on Linux: new versions come from the download page.
    LinuxPackage,
    /// A prerelease version that belongs to no channel.
    UnknownChannel,
}

pub fn off(installed: bool, os: Os, version: &str, env: impl Fn(&str) -> Option<String>) -> Option<Off> {
    if !installed {
        return Some(Off::Development);
    }
    if env("UPLINK_NO_UPDATES").as_deref() == Some("1") {
        return Some(Off::Disabled);
    }
    if os == Os::Linux && env("APPIMAGE").is_none_or(|path| path.is_empty()) {
        return Some(Off::LinuxPackage);
    }
    if channel_of(version).is_none() {
        return Some(Off::UnknownChannel);
    }
    None
}

/// Why the last update was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Its signature didn't check out.
    Signature,
    /// It was for another channel.
    Channel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Off(Off),
    /// Up to date, or not checked yet.
    Idle,
    Checking,
    Downloading,
    /// Downloaded; its signature is being checked, and on macOS the new app unpacked.
    Preparing,
    /// Checked, and installs on restart or quit.
    Ready,
    /// The last check, download, signature check or install failed, or the update was refused.
    Failed(Option<Refusal>),
}

#[derive(Clone, Debug)]
pub struct Updates {
    pub phase: Phase,
    /// The running version.
    pub version: String,
    pub channel: Option<Channel>,
    /// The version being downloaded or ready to install.
    pub next: Option<String>,
    /// Download progress, 0 to 100.
    pub percent: Option<u8>,
    pub checked_at: Option<Instant>,
    /// The current attempt: a check starts one and a failure ends it.
    pub attempt: u64,
}

impl Updates {
    pub fn new(version: &str, off: Option<Off>) -> Updates {
        Updates {
            phase: off.map_or(Phase::Idle, Phase::Off),
            version: version.to_owned(),
            channel: channel_of(version),
            next: None,
            percent: None,
            checked_at: None,
            attempt: 0,
        }
    }

    /// Starts a check, and the attempt it belongs to.
    pub fn check(&mut self, at: Instant) -> u64 {
        self.attempt += 1;
        self.phase = Phase::Checking;
        self.checked_at = Some(at);
        self.attempt
    }

    pub fn available(&mut self, version: &str) {
        self.phase = Phase::Downloading;
        self.next = Some(version.to_owned());
        self.percent = Some(0);
    }

    pub fn progress(&mut self, percent: f64) {
        if self.phase == Phase::Downloading {
            self.percent = Some(percent.round().clamp(0.0, 100.0) as u8);
        }
    }

    pub fn not_available(&mut self) {
        self.phase = Phase::Idle;
        self.next = None;
        self.percent = None;
    }

    /// The file is downloaded and its bytes match the feed: never ready at once, since its
    /// signature is checked next.
    pub fn downloaded(&mut self) {
        if self.phase == Phase::Downloading {
            self.phase = Phase::Preparing;
            self.percent = None;
        }
    }

    pub fn prepared(&mut self) {
        if self.phase == Phase::Preparing {
            self.phase = Phase::Ready;
        }
    }

    /// Whatever failed, the offer ends and the attempt with it, so nothing it started can make
    /// a later download ready.
    pub fn failed(&mut self, refusal: Option<Refusal>) {
        if let Phase::Off(_) = self.phase {
            return;
        }
        self.attempt += 1;
        self.phase = Phase::Failed(refusal);
        self.next = None;
        self.percent = None;
    }

    /// Whether a scheduled check should start now: at launch, then four hours after the last one,
    /// failed or not. Never while one runs, and not once an update is ready, so the file waiting
    /// to install isn't replaced under it.
    pub fn check_due(&self, now: Instant) -> bool {
        match self.phase {
            Phase::Idle | Phase::Failed(_) => self.checked_at.is_none_or(|at| now.duration_since(at) >= CHECK_EVERY),
            _ => false,
        }
    }

    /// Whether "Check for Updates" may start a check now.
    pub fn can_check_now(&self) -> bool {
        matches!(self.phase, Phase::Idle | Phase::Failed(_))
    }

    /// Whether to offer "Restart to update".
    pub fn is_ready(&self) -> bool {
        self.phase == Phase::Ready
    }

    /// What Settings and the menu say about where updates stand (views/settings/Updates.tsx).
    pub fn status(&self) -> String {
        let next = self.next.as_deref().unwrap_or("");
        match self.phase {
            Phase::Off(Off::Development) => "Development builds don't auto-update.".into(),
            Phase::Off(Off::LinuxPackage) => {
                "This install doesn't update itself. Get new versions at uplinkroom.com/download.".into()
            }
            Phase::Off(Off::Disabled) => "Updates are disabled (UPLINK_NO_UPDATES).".into(),
            Phase::Off(Off::UnknownChannel) => "Updates aren't available for this build.".into(),
            Phase::Idle if self.checked_at.is_some() => "Up to date.".into(),
            Phase::Idle => "Not checked yet.".into(),
            Phase::Checking => "Checking for updates.".into(),
            Phase::Downloading => match self.percent {
                Some(percent) if percent > 0 => format!("Downloading {next} ({percent}%)."),
                _ => format!("Downloading {next}."),
            },
            Phase::Preparing => format!("Verifying {next}."),
            Phase::Ready => format!("{next} is ready."),
            Phase::Failed(Some(Refusal::Signature)) => "Update blocked: not signed by Nuko Nova.".into(),
            Phase::Failed(Some(Refusal::Channel)) => "Update skipped: wrong release channel.".into(),
            Phase::Failed(None) => "Update failed. Try again.".into(),
        }
    }
}
