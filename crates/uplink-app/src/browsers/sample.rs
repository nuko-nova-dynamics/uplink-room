//! A sample shared browser in #reef, in the room's own shapes, for headless renders (`--scene`)
//! and tests: the channel's saved logins, and a live browser driven by Julio or Maria.

use serde_json::{Value, json};

use super::{parse, settle, toggle_panel};
use crate::sample::JULIO;
use crate::shell::Shell;

const MARIA: &str = "mmaria0001";
const SAM: &str = "msam00001";

fn person(id: &str, name: &str) -> Value {
    json!({ "memberId": id, "name": name, "kind": "person" })
}

fn name(id: &str) -> &'static str {
    match id {
        JULIO => "Julio",
        MARIA => "Maria",
        _ => "Sam",
    }
}

/// A `browsers.settings` answer, with the room's defaults (packages/backend/convex/browsers.ts,
/// `BROWSER_DEFAULTS`).
pub fn settings(configured: bool) -> Value {
    json!({
        "configured": configured, "envVar": "HYPERBEAM_API_KEY", "mostOpenAccess": "open", "maxLive": 2,
        "idleMinutes": 10, "longestMinutes": 120, "live": 0, "minutesThisMonth": 0,
    })
}

/// A `browsers.get` answer: the browser in #reef Maria started, driven by `driver` at `access`.
pub fn browser(driver: &str, access: &str, status: &str) -> Value {
    json!({
        "browserId": "br-1", "channel": { "channelId": "ch-reef", "name": "reef-runner" }, "status": status,
        "access": access, "startUrl": "https://staging.example.com",
        "savedLogin": { "savedLoginId": "sl-staging", "name": "staging admin", "keep": "7d",
            "expiresAt": 1_800_000_000_000.0, "status": "kept", "savedBy": person(MARIA, "Maria") },
        "startedBy": person(MARIA, "Maria"),
        "driver": person(driver, name(driver)),
        "watching": [person(JULIO, "Julio"), person(MARIA, "Maria"), person(SAM, "Sam")],
        "idleMinutes": 10, "longestMinutes": 120, "startedAt": 1_700_000_000_000.0,
    })
}

/// A `savedLogins.list` answer for #reef, read at `now_ms`: Maria's, in use by the live browser,
/// Julio's, and one forgotten.
pub fn saved_logins(now_ms: f64, in_use: bool) -> Value {
    let ago = |hours: f64| now_ms - hours * 3_600_000.0;
    json!([
        { "savedLoginId": "sl-staging", "channel": { "channelId": "ch-reef", "name": "reef-runner" }, "name": "staging admin",
          "keep": "7d", "expiresAt": now_ms + 5.0 * 86_400_000.0, "status": "kept", "savedBy": person(MARIA, "Maria"),
          "createdAt": ago(48.0), "lastUsedAt": ago(2.0), "inUse": in_use },
        { "savedLoginId": "sl-store", "channel": { "channelId": "ch-reef", "name": "reef-runner" }, "name": "store dashboard",
          "keep": "forever", "status": "kept", "savedBy": person(JULIO, "Julio"), "createdAt": ago(30.0), "inUse": false },
        { "savedLoginId": "sl-old", "channel": { "channelId": "ch-reef", "name": "reef-runner" }, "name": "old CMS",
          "keep": "1d", "status": "forgotten", "savedBy": person(SAM, "Sam"), "createdAt": ago(200.0),
          "forgottenAt": ago(30.0), "forgetReason": "forgotten", "forgottenBy": person(SAM, "Sam"), "inUse": false },
    ])
}

/// A `teams.members` answer, with Julio an admin or not.
pub fn members(admin: bool) -> Value {
    let role = |id: &str| if id == JULIO && admin { "admin" } else { "member" };
    json!([JULIO, MARIA, SAM].map(|id| json!({ "memberId": id, "name": name(id), "kind": "person", "role": role(id) })))
}

/// Opens #reef with its browser panel: `driver` drives the live browser at `access`, or none is
/// live when `driver` is empty. Sam asks for control and suggests a URL.
pub fn show_sample(s: &mut Shell, driver: &str, access: &str) {
    crate::chat::show_sample(s, "ch-reef");
    let now = crate::inbox::wall_ms();
    let live = if driver.is_empty() { json!([]) } else { json!([browser(driver, access, "live")]) };
    if let Some(here) = &mut s.browsers.here {
        here.live = parse(Ok(live)).ok();
    }
    toggle_panel(s);
    let Some(panel) = &mut s.browsers.panel else { return };
    panel.settings = parse(Ok(settings(true))).ok();
    panel.logins = parse(Ok(saved_logins(now, !driver.is_empty()))).unwrap_or_default();
    panel.members = parse(Ok(members(false))).unwrap_or_default();
    settle(s);
    let Some(panel) = &mut s.browsers.panel else { return };
    if !driver.is_empty() {
        panel.requests = parse(Ok(json!([{ "requestId": "bw-1", "from": person(SAM, "Sam") }]))).unwrap_or_default();
        panel.suggestions =
            parse(Ok(json!([{ "suggestionId": "bs-1", "url": "https://staging.example.com/orders", "from": person(SAM, "Sam") }])))
                .unwrap_or_default();
    }
}
