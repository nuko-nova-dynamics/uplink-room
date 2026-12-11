//! The macOS permissions calls use (research/onboarding-permissions.md): each one's state as
//! macOS reports it, macOS's own prompt where it has one, and the System Settings pane where it's
//! switched on. The app can't grant any of them. Other systems ask nothing, so the setup shows
//! no Permissions step there.
//!
//! The microphone is for voice in calls and Screen Recording for sharing a screen. Accessibility
//! isn't asked: nothing in the app types or clicks on this computer (DESIGN.md, Onboarding).

use rune::{MicPermission, Recorder};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Permission {
    Microphone,
    ScreenRecording,
}

/// What macOS says of a permission.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Status {
    Allowed,
    /// Turned down, or not yet switched on in System Settings.
    Off,
    /// macOS hasn't asked yet; its prompt asks once.
    NotAsked,
    /// Device management or parental controls decide it.
    Managed,
}

impl Permission {
    pub fn label(self) -> &'static str {
        match self {
            Permission::Microphone => "Microphone",
            Permission::ScreenRecording => "Screen Recording",
        }
    }

    /// What the app uses it for.
    pub fn why(self) -> &'static str {
        match self {
            Permission::Microphone => "For voice in calls.",
            Permission::ScreenRecording => "For screen sharing in calls.",
        }
    }

    /// Its pane in System Settings, Privacy & Security (permissionsSpec.ts, `SETTINGS_PANE`).
    #[cfg(target_os = "macos")]
    fn pane(self) -> &'static str {
        match self {
            Permission::Microphone => {
                "x-apple.systempreferences:com.apple.settings.PrivacySecurity.extension?Privacy_Microphone"
            }
            Permission::ScreenRecording => {
                "x-apple.systempreferences:com.apple.settings.PrivacySecurity.extension?Privacy_ScreenCapture"
            }
        }
    }
}

/// Each permission this computer asks for, with its state now: none except on macOS.
pub fn read() -> Vec<(Permission, Status)> {
    if !cfg!(target_os = "macos") {
        return Vec::new();
    }
    vec![
        (Permission::Microphone, microphone()),
        (Permission::ScreenRecording, screen_recording()),
    ]
}

fn microphone() -> Status {
    match Recorder::permission() {
        MicPermission::Granted => Status::Allowed,
        MicPermission::Denied => Status::Off,
        MicPermission::Undetermined => Status::NotAsked,
        MicPermission::Restricted => Status::Managed,
    }
}

/// macOS's prompt for the microphone, shown once; `then` runs, on any thread, once it's answered.
pub fn prompt_microphone(then: impl FnOnce() + Send + 'static) {
    Recorder::request_permission(move |_| then());
}

#[cfg(target_os = "macos")]
fn screen_recording() -> Status {
    if objc2_core_graphics::CGPreflightScreenCaptureAccess() { Status::Allowed } else { Status::Off }
}

#[cfg(not(target_os = "macos"))]
fn screen_recording() -> Status {
    Status::Allowed
}

/// Opens the permission's pane. For Screen Recording, asking for access first is what lists the
/// app there, so it only needs switching on (permissionsSpec.ts, `openPane`).
#[cfg(target_os = "macos")]
pub fn open(permission: Permission) -> Result<(), String> {
    if permission == Permission::ScreenRecording {
        objc2_core_graphics::CGRequestScreenCaptureAccess();
    }
    // `open` hands the link to System Settings and exits.
    match std::process::Command::new("open").arg(permission.pane()).status() {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(format!("Could not open System Settings ({status}).")),
        Err(e) => Err(format!("Could not open System Settings: {e}")),
    }
}

#[cfg(not(target_os = "macos"))]
pub fn open(permission: Permission) -> Result<(), String> {
    Err(format!("{} is set in System Settings, on a Mac.", permission.label()))
}
