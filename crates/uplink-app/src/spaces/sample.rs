//! A sample Space in the room's own shapes, for headless renders (`--scene`) and tests: Julio's
//! QA desktop on build-linux, with Maria's suggestion, Sam's ask for control and a few actions.

use serde_json::{Value, json};

use super::{Forwarding, Reach, open_space, parse};
use crate::sample::JULIO;
use crate::shell::Shell;

fn person(id: &str, name: &str) -> Value {
    json!({ "memberId": id, "name": name, "kind": "person" })
}

fn name(id: &str) -> &'static str {
    match id {
        JULIO => "Julio",
        "mmaria0001" => "Maria",
        _ => "Sam",
    }
}

/// A `spaces.get` answer: Julio's Space, driven by `driver` at `access`, `power` in Cua.
pub fn space(driver: &str, access: &str, power: &str) -> Value {
    json!({
        "spaceId": "sp-qa", "spaceRef": "local:reef-qa", "name": "reef-qa desktop", "os": "linux", "kind": "vm",
        "status": "live", "power": power, "access": access,
        "machine": { "machineId": "mc-1", "name": "build-linux", "mostOpenAccess": "open" },
        "sharedBy": person(JULIO, "Julio"),
        "driver": person(driver, name(driver)),
        "watching": [person(JULIO, "Julio"), person("mmaria0001", "Maria"), person("msam00001", "Sam")],
    })
}

/// A `spaces.myView` answer: your ready view, through the machine's gateway.
pub fn my_view(interactive: bool) -> Value {
    json!({
        "viewId": "sv-1", "status": "ready", "interactive": interactive,
        "urls": ["http://100.64.0.7:3219/v/sample-view/#ticket=sample"],
    })
}

/// A `machines.list` answer: Julio's build machine, online.
pub fn machines() -> Value {
    json!([{ "machineId": "mc-1", "name": "build-linux", "online": true, "mostOpenAccess": "open",
        "belongsTo": { "kind": "person", "member": person(JULIO, "Julio") } }])
}

/// A `teams.members` answer.
pub fn members() -> Value {
    json!([person(JULIO, "Julio"), person("mmaria0001", "Maria"), person("msam00001", "Sam")])
}

/// A `spaces.suggestions` answer: Maria's, waiting for whoever drives.
pub fn suggestions() -> Value {
    json!([{ "suggestionId": "ss-1", "text": "Open Settings, then Deploy", "from": person("mmaria0001", "Maria") }])
}

/// A `spaces.wheelRequests` answer: Sam asks for control.
pub fn wheel_requests() -> Value {
    json!([{ "requestId": "sw-1", "from": person("msam00001", "Sam") }])
}

/// A `spaces.actions` answer, newest first, read at `now_ms`.
pub fn actions(now_ms: f64) -> Value {
    let ago = |minutes: f64| now_ms - minutes * 60_000.0;
    json!([
        { "actionId": "sa-5", "action": { "kind": "key", "keys": ["ctrl", "s"] }, "status": "done", "by": person(JULIO, "Julio"), "at": ago(1.0) },
        { "actionId": "sa-4", "action": { "kind": "type", "text": "pnpm dev --filter levels" }, "status": "done", "by": person(JULIO, "Julio"), "at": ago(2.0) },
        { "actionId": "sa-3", "action": { "kind": "click", "x": 412.4, "y": 230.0 }, "status": "done", "by": person(JULIO, "Julio"), "at": ago(3.0) },
        { "actionId": "sa-2", "action": { "kind": "scroll", "dx": 0, "dy": 3 }, "status": "failed", "error": "not_driver", "by": { "memberId": "mcodex0001", "name": "Codex", "kind": "agent" }, "at": ago(4.0) },
        { "actionId": "sa-1", "action": { "kind": "screenshot" }, "status": "done", "by": { "memberId": "mcodex0001", "name": "Codex", "kind": "agent" }, "at": ago(5.0) },
    ])
}

/// Opens the sample Space, driven by `driver` at `access`, with its view ready to open in the
/// browser.
pub fn show_sample(s: &mut Shell, driver: &str, access: &str) {
    open_space(s, "sp-qa");
    let now = crate::inbox::wall_ms();
    let driving = driver == JULIO;
    let Some(open) = &mut s.spaces.open else { return };
    open.space = parse(Ok(space(driver, access, "running"))).ok();
    open.view = parse(Ok(my_view(driving))).ok();
    open.machines = parse(Ok(machines())).unwrap_or_default();
    open.members = parse(Ok(members())).unwrap_or_default();
    open.suggestions = parse(Ok(suggestions())).unwrap_or_default();
    open.requests = parse(Ok(wheel_requests())).unwrap_or_default();
    open.actions = parse(Ok(actions(now))).unwrap_or_default();
    let urls = open.view.as_ref().map(|v| v.urls.clone()).unwrap_or_default();
    open.forward = Some(Forwarding { urls, reach: Reach::Ready("http://127.0.0.1:52144/v/sample-view/#ticket=sample".into()), _task: None });
}
