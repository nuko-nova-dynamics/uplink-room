//! `uplink-bridge limits` with no bridge running: the machine's limits are shown, and set in
//! `bridge.json`, where the bridge reads them when it starts.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use serde_json::{Value, json};

const BRIDGE: &str = env!("CARGO_BIN_EXE_uplink-bridge");

fn limits(home: &Path, args: &[&str]) -> Output {
    Command::new(BRIDGE)
        .arg("limits")
        .args(args)
        .env("UPLINK_BRIDGE_HOME", home)
        .env_remove("UPLINK_BRIDGE_SOCKET")
        .output()
        .unwrap()
}

fn shown(out: &Output) -> Value {
    assert!(out.status.success(), "{out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

fn saved(home: &Path) -> Value {
    serde_json::from_slice(&fs::read(home.join("bridge.json")).unwrap()).unwrap()
}

#[test]
fn limits_are_saved_for_the_bridge_to_start_with_and_bad_ones_are_refused() {
    let home = tempfile::tempdir().unwrap();
    fs::write(
        home.path().join("bridge.json"),
        json!({ "url": "https://room.example", "token": "ubt_test" }).to_string(),
    )
    .unwrap();

    let defaults = shown(&limits(home.path(), &[]));
    assert_eq!(
        defaults,
        json!({ "mostOpenAccess": "suggest", "slots": 2, "longestProfileMs": 604_800_000 })
    );

    let changed = shown(&limits(
        home.path(),
        &["--slots", "4", "--most-open-access", "drive"],
    ));
    let expected =
        json!({ "mostOpenAccess": "drive", "slots": 4, "longestProfileMs": 604_800_000 });
    assert_eq!(changed, expected);
    assert_eq!(saved(home.path())["limits"], expected);
    assert_eq!(saved(home.path())["token"], "ubt_test");

    for bad in [
        ["--most-open-access", "everything"],
        ["--slots", "1.5"],
        ["--longest-profile-ms", "0"],
    ] {
        let refused = limits(home.path(), &bad);
        assert_eq!(refused.status.code(), Some(1), "{bad:?}");
        assert!(String::from_utf8_lossy(&refused.stderr).contains("Invalid local limits"));
    }
    assert_eq!(saved(home.path())["limits"], expected);
}
