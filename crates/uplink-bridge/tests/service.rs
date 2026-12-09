//! `uplink-bridge service`, which keeps the bridge running in the background at login. Nothing is
//! installed on this machine: the commands run with a home folder of their own and stand-ins for
//! systemctl, loginctl and launchctl that record how they were called.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output};

use serde_json::json;

const BRIDGE: &str = env!("CARGO_BIN_EXE_uplink-bridge");

/// A home folder, a bridge folder paired with a room, and a PATH holding only the stand-ins.
struct Machine {
    home: tempfile::TempDir,
    tools: PathBuf,
}

impl Machine {
    /// `tools` maps each stand-in's name to the shell lines it runs after recording its call.
    fn new(paired: bool, tools: &[(&str, &str)]) -> Self {
        let home = tempfile::tempdir().unwrap();
        let bridge = home.path().join("bridge");
        fs::create_dir(&bridge).unwrap();
        let config = if paired {
            json!({ "url": "https://room.example", "token": "ubt_test" })
        } else {
            json!({})
        };
        fs::write(bridge.join("bridge.json"), config.to_string()).unwrap();
        let bin = home.path().join("bin");
        fs::create_dir(&bin).unwrap();
        let calls = home.path().join("calls");
        for (name, then) in tools {
            let file = bin.join(name);
            let script = format!(
                "#!/bin/sh\necho \"{name} $*\" >> '{}'\n{then}\n",
                calls.display()
            );
            fs::write(&file, script).unwrap();
            fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
        }
        Self { home, tools: bin }
    }

    fn service(&self, args: &[&str]) -> Output {
        Command::new(BRIDGE)
            .arg("service")
            .args(args)
            .env_clear()
            .env("HOME", self.home.path())
            .env("PATH", &self.tools)
            .env("UPLINK_BRIDGE_HOME", self.bridge_home())
            .output()
            .unwrap()
    }

    fn bridge_home(&self) -> PathBuf {
        self.home.path().join("bridge")
    }

    fn calls(&self) -> Vec<String> {
        fs::read_to_string(self.home.path().join("calls"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).unwrap()
}

fn this_bridge() -> PathBuf {
    fs::canonicalize(BRIDGE).unwrap()
}

#[test]
fn installing_the_service_before_pairing_is_refused() {
    let machine = Machine::new(false, &[]);

    let out = machine.service(&["install"]);

    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        text(&out.stderr),
        "Bridge command failed: Pair this machine first: uplink-bridge pair <code> --url <convex url>.\n"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn the_service_is_a_systemd_user_unit_that_runs_this_bridge_and_lingers() {
    let machine = Machine::new(
        true,
        &[
            // Not running: a bridge that answers here would be one started by hand.
            ("systemctl", "[ \"$2\" = is-active ] && exit 3; exit 0"),
            (
                "loginctl",
                "[ \"$1\" = show-user ] && echo no; [ \"$1\" = enable-linger ] && { echo 'Access denied' >&2; exit 1; }; exit 0",
            ),
        ],
    );

    let out = machine.service(&["install"]);

    assert!(out.status.success(), "{out:?}");
    let unit_file = machine
        .home
        .path()
        .join(".config/systemd/user/uplink-bridge.service");
    let unit = fs::read_to_string(&unit_file).unwrap();
    assert!(unit.contains(&format!("ExecStart=\"{}\" run\n", this_bridge().display())));
    assert!(unit.contains(&format!(
        "Environment=\"PATH={}\"\n",
        machine.tools.display()
    )));
    assert!(unit.contains(&format!(
        "Environment=\"UPLINK_BRIDGE_HOME={}\"\n",
        machine.bridge_home().display()
    )));
    assert!(unit.contains("Restart=always\n"));
    assert!(unit.contains("WantedBy=default.target\n"));
    let systemctl: Vec<String> = machine
        .calls()
        .into_iter()
        .filter(|call| call.starts_with("systemctl") && !call.contains("is-active"))
        .collect();
    assert_eq!(
        systemctl,
        [
            "systemctl --user daemon-reload",
            "systemctl --user enable uplink-bridge.service",
            "systemctl --user restart uplink-bridge.service",
        ]
    );
    assert!(
        machine
            .calls()
            .iter()
            .any(|call| call.starts_with("loginctl enable-linger "))
    );
    let said = text(&out.stdout);
    assert!(said.contains("Access denied"), "{said}");
    assert!(said.contains("Run: sudo loginctl enable-linger "), "{said}");

    let out = machine.service(&["uninstall"]);

    assert!(out.status.success(), "{out:?}");
    assert!(!unit_file.exists());
    assert!(machine.calls().ends_with(&[
        "systemctl --user disable --now uplink-bridge.service".into(),
        "systemctl --user daemon-reload".into(),
    ]));
}

#[cfg(target_os = "macos")]
#[test]
fn the_service_is_a_launchd_agent_that_runs_this_bridge_at_login() {
    let machine = Machine::new(
        true,
        &[("launchctl", "[ \"$1\" = print ] && exit 113; exit 0")],
    );

    let out = machine.service(&["install"]);

    assert!(out.status.success(), "{out:?}");
    let agent_file = machine
        .home
        .path()
        .join("Library/LaunchAgents/com.nukonovadynamics.uplinkroom.bridge.plist");
    let agent = fs::read_to_string(&agent_file).unwrap();
    assert!(agent.contains(&format!(
        "<key>ProgramArguments</key><array><string>{}</string><string>run</string></array>",
        this_bridge().display()
    )));
    assert!(agent.contains(&format!(
        "<key>PATH</key><string>{}</string>",
        machine.tools.display()
    )));
    assert!(agent.contains(&format!(
        "<key>UPLINK_BRIDGE_HOME</key><string>{}</string>",
        machine.bridge_home().display()
    )));
    assert!(agent.contains("<key>RunAtLoad</key><true/>"));
    assert!(agent.contains("<key>KeepAlive</key><true/>"));
    let uid = text(&Command::new("id").arg("-u").output().unwrap().stdout)
        .trim()
        .to_owned();
    assert!(machine.calls().contains(&format!(
        "launchctl bootstrap gui/{uid} {}",
        agent_file.display()
    )));

    let out = machine.service(&["uninstall"]);

    assert!(out.status.success(), "{out:?}");
    assert!(!agent_file.exists());
    assert_eq!(
        machine.calls().last().unwrap(),
        &format!("launchctl bootout gui/{uid}/com.nukonovadynamics.uplinkroom.bridge")
    );
}
