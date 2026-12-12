//! Whether the system is asking apps to be quiet: Focus or Do Not Disturb on the Mac, and Do
//! Not Disturb on GNOME. Windows isn't asked (see `ask`). Asked on a
//! background thread at most every [`EVERY`], so playing a sound never waits on it.
//!
//! What can't be read counts as not quiet: the app's own "Pause sounds" covers the rest.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const EVERY: Duration = Duration::from_secs(20);

static QUIET: AtomicBool = AtomicBool::new(false);
/// When the last check started, in seconds since 1970.
static ASKED: AtomicU64 = AtomicU64::new(0);

/// The last answer, starting a fresh check in the background when it's older than [`EVERY`].
pub fn system_quiet() -> bool {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let asked = ASKED.load(Ordering::Relaxed);
    if now.saturating_sub(asked) >= EVERY.as_secs()
        && ASKED
            .compare_exchange(asked, now, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
    {
        std::thread::Builder::new()
            .name("sounds-quiet".into())
            .spawn(|| QUIET.store(ask(), Ordering::Relaxed))
            .ok();
    }
    QUIET.load(Ordering::Relaxed)
}

/// macOS keeps the Focus that's on in the user's Do Not Disturb store; an entry in its
/// assertions file means a Focus is on. A Mac that won't let the app read it counts as not quiet.
#[cfg(target_os = "macos")]
fn ask() -> bool {
    let Some(home) = std::env::var_os("HOME") else {
        return false;
    };
    let path = std::path::Path::new(&home).join("Library/DoNotDisturb/DB/Assertions.json");
    let Ok(bytes) = std::fs::read(path) else {
        return false;
    };
    let Ok(json) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return false;
    };
    focus_on(&json)
}

/// Whether the assertions file lists a Focus that's on.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn focus_on(json: &serde_json::Value) -> bool {
    json.get("data")
        .and_then(|d| d.as_array())
        .is_some_and(|data| {
            data.iter().any(|entry| {
                entry
                    .get("storeAssertionRecords")
                    .and_then(|r| r.as_array())
                    .is_some_and(|records| !records.is_empty())
            })
        })
}

/// Windows has no way to ask without unsafe code, which the app forbids: Settings leaves the
/// choice out there, and "Pause sounds" covers it.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn ask() -> bool {
    false
}

/// GNOME turns banners off for Do Not Disturb. Other desktops have no setting to ask.
#[cfg(target_os = "linux")]
fn ask() -> bool {
    let Ok(out) = std::process::Command::new("gsettings")
        .args(["get", "org.gnome.desktop.notifications", "show-banners"])
        .output()
    else {
        return false;
    };
    out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == "false"
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn a_focus_with_assertions_is_on() {
        assert!(super::focus_on(
            &json!({"data": [{"storeAssertionRecords": [{"assertionUUID": "x"}]}]})
        ));
        assert!(!super::focus_on(
            &json!({"data": [{"storeAssertionRecords": []}]})
        ));
        assert!(!super::focus_on(&json!({"data": []})));
        assert!(!super::focus_on(&json!({})));
    }
}
