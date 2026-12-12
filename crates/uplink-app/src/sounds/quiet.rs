//! Whether the system is asking apps to be quiet: Focus or Do Not Disturb on the Mac, and Do
//! Not Disturb on GNOME. Windows isn't asked (see `ask`). Asked on a background thread as the app
//! starts and every [`EVERY`] after, so playing a sound never waits on it and never goes by an
//! answer older than that.
//!
//! Until the first answer comes, the system counts as quiet: a sound waits a moment for it, and
//! stays quiet if it still hasn't come. What can't be read counts as not quiet: the app's own
//! "Pause sounds" covers the rest.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::Duration;

const EVERY: Duration = Duration::from_secs(20);

/// How long a sound waits for the first answer.
const FIRST: Duration = Duration::from_millis(300);

const UNKNOWN: u8 = 0;
const LOUD: u8 = 1;
const QUIET: u8 = 2;

static STATE: AtomicU8 = AtomicU8::new(UNKNOWN);
static STARTED: AtomicBool = AtomicBool::new(false);

/// Starts asking, once: now, and every [`EVERY`] after, for as long as the app runs.
pub fn start() {
    if STARTED.swap(true, Ordering::Relaxed) {
        return;
    }
    if cfg!(not(any(target_os = "macos", target_os = "linux"))) {
        STATE.store(LOUD, Ordering::Relaxed);
        return;
    }
    let asking = std::thread::Builder::new().name("sounds-quiet".into()).spawn(|| {
        loop {
            STATE.store(if ask() { QUIET } else { LOUD }, Ordering::Relaxed);
            std::thread::sleep(EVERY);
        }
    });
    if asking.is_err() {
        // Nothing will ask: go by what can't be read, as not quiet.
        STATE.store(LOUD, Ordering::Relaxed);
    }
}

/// The last answer, waiting up to [`FIRST`] for the first one.
pub fn system_quiet() -> bool {
    start();
    let mut state = STATE.load(Ordering::Relaxed);
    let step = Duration::from_millis(10);
    let mut waited = Duration::ZERO;
    while state == UNKNOWN && waited < FIRST {
        std::thread::sleep(step);
        waited += step;
        state = STATE.load(Ordering::Relaxed);
    }
    counts_as_quiet(state)
}

/// Whether an answer, or the lack of one, keeps the sounds quiet: no answer yet does.
fn counts_as_quiet(state: u8) -> bool {
    state != LOUD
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
    fn no_answer_yet_counts_as_quiet() {
        assert!(super::counts_as_quiet(super::UNKNOWN));
        assert!(super::counts_as_quiet(super::QUIET));
        assert!(!super::counts_as_quiet(super::LOUD));
    }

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
