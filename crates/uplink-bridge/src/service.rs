//! `uplink-bridge service`: keeps the bridge running in the background without the app, starting it
//! at login and again whenever it exits. On Linux it's a systemd user service, for a server with
//! no display that someone reaches over SSH, where `uplink-bridge run` would end with the session.
//! On macOS it's a launchd agent. On Windows the desktop app keeps the bridge running.
//!
//! It runs as the person who installs it, not as root: the bridge's terminals get their home,
//! sign-ins and tools, and installing it needs no administrator.

use std::path::Path;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::path::PathBuf;

#[cfg(target_os = "linux")]
pub use systemd::{active, install, status, uninstall};

#[cfg(target_os = "macos")]
pub use launchd::{active, install, status, uninstall};

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub use elsewhere::{active, install, status, uninstall};

/// What a command it ran said.
#[cfg(any(target_os = "linux", target_os = "macos"))]
struct Ran {
    ok: bool,
    stdout: String,
    /// What it wrote to stderr, or why it didn't start.
    stderr: String,
    code: String,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl Ran {
    fn said(&self) -> &str {
        let stderr = self.stderr.trim();
        if stderr.is_empty() {
            self.stdout.trim()
        } else {
            stderr
        }
    }

    /// What it said, or how it exited when it said nothing.
    fn reason(&self) -> &str {
        match self.said() {
            "" => &self.code,
            said => said,
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn run(program: &str, args: &[&str]) -> Ran {
    match std::process::Command::new(program).args(args).output() {
        Ok(out) => Ran {
            ok: out.status.success(),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            code: out
                .status
                .code()
                .map_or("a signal".into(), |code| format!("exit code {code}")),
        },
        Err(e) => Ran {
            ok: false,
            stdout: String::new(),
            stderr: format!("could not run {program}: {e}"),
            code: "no exit code".into(),
        },
    }
}

/// This program, as the service starts it: the file itself, not a link that may move.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn this_program() -> Result<PathBuf, String> {
    std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .map_err(|e| format!("Could not find this program's file: {e}"))
}

/// The installing shell's PATH, so the bridge's terminals find claude, codex and the rest.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn installer_path() -> String {
    std::env::var("PATH").unwrap_or_else(|_| "/usr/local/bin:/usr/bin:/bin".into())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn write(file: &Path, text: &str) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("Could not write {}: {e}", file.display());
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder).map_err(failed)?;
    }
    std::fs::write(file, text).map_err(failed)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn remove(file: &Path) -> Result<(), String> {
    match std::fs::remove_file(file) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("Could not remove {}: {e}", file.display()))
        }
        _ => Ok(()),
    }
}

#[cfg(target_os = "linux")]
mod systemd {
    use super::{Path, PathBuf, installer_path, remove, run, this_program, write};

    const UNIT: &str = "uplink-bridge.service";

    fn unit_path() -> Result<PathBuf, String> {
        let config = match std::env::var_os("XDG_CONFIG_HOME").filter(|dir| !dir.is_empty()) {
            Some(dir) => PathBuf::from(dir),
            None => std::env::home_dir()
                .ok_or("Could not find this account's home folder.")?
                .join(".config"),
        };
        Ok(config.join("systemd").join("user").join(UNIT))
    }

    /// One word of an ExecStart line or an Environment assignment, as systemd reads it
    /// (systemd.syntax(7)): `%` starts a specifier and `$` a variable, so both are doubled.
    fn word(text: &str) -> String {
        let mut quoted = String::from('"');
        for c in text.chars() {
            match c {
                '\\' | '"' => quoted.extend(['\\', c]),
                '%' => quoted.push_str("%%"),
                '$' => quoted.push_str("$$"),
                c => quoted.push(c),
            }
        }
        quoted.push('"');
        quoted
    }

    fn unit(program: &Path, path: &str, bridge_home: Option<&Path>) -> String {
        let mut environment = vec![format!("PATH={path}")];
        if let Some(home) = bridge_home {
            environment.push(format!("UPLINK_BRIDGE_HOME={}", home.display()));
        }
        let mut lines = vec![
            "# Written by `uplink-bridge service install`; `uplink-bridge service uninstall` removes it.".to_owned(),
            "[Unit]".into(),
            "Description=Uplink Room bridge".into(),
            "Wants=network-online.target".into(),
            "After=network-online.target".into(),
            String::new(),
            "[Service]".into(),
            format!("ExecStart={} run", word(&program.to_string_lossy())),
        ];
        lines.extend(
            environment
                .iter()
                .map(|e| format!("Environment={}", word(e))),
        );
        lines.extend([
            // The bridge exits with code 1 when it loses the room; it comes back on its own.
            "Restart=always".into(),
            "RestartSec=5".into(),
            String::new(),
            "[Install]".into(),
            "WantedBy=default.target".into(),
            String::new(),
        ]);
        lines.join("\n")
    }

    fn systemctl(args: &[&str]) -> Result<(), String> {
        let ran = run("systemctl", &[&["--user"], args].concat());
        if ran.ok {
            return Ok(());
        }
        let said = ran.said();
        let said = if said.is_empty() {
            String::new()
        } else {
            format!(": {said}")
        };
        Err(format!(
            "systemctl --user {} failed{said}. Run this in your own login session (ssh in as yourself, not sudo su), where systemd runs your user services.",
            args.join(" ")
        ))
    }

    /// Writes the unit, then enables and starts the service, and makes the user linger unless
    /// `linger` is false: systemd ends a user's services at logout otherwise.
    pub fn install(linger: bool, bridge_home: Option<&Path>) -> Result<(), String> {
        let file = unit_path()?;
        write(
            &file,
            &unit(&this_program()?, &installer_path(), bridge_home),
        )?;
        println!("Wrote {}.", file.display());
        systemctl(&["daemon-reload"])?;
        systemctl(&["enable", UNIT])?;
        // restart, not start, so installing again over a running service picks up the new unit.
        systemctl(&["restart", UNIT])?;
        println!(
            "The bridge runs as a service now, and starts again whenever it stops or the machine boots."
        );
        if linger {
            let user = user_name();
            let shown = run(
                "loginctl",
                &["show-user", &user, "--property=Linger", "--value"],
            );
            if shown.stdout.trim() != "yes" {
                let enabled = run("loginctl", &["enable-linger", &user]);
                if enabled.ok {
                    println!(
                        "Enabled lingering for {user}, so the bridge keeps running after you log out."
                    );
                } else {
                    let said = enabled.reason();
                    println!(
                        "It still stops when you log out: systemd ends a user's services at logout unless the user lingers, and loginctl enable-linger was refused ({said}). Run: sudo loginctl enable-linger {user}"
                    );
                }
            }
        }
        println!(
            "Logs: journalctl --user -u uplink-bridge -f. Status: uplink-bridge service status."
        );
        Ok(())
    }

    pub fn uninstall() -> Result<(), String> {
        // Already stopped or never installed: nothing to disable.
        run("systemctl", &["--user", "disable", "--now", UNIT]);
        remove(&unit_path()?)?;
        systemctl(&["daemon-reload"])?;
        println!(
            "Removed the bridge's service. The machine stays paired; uplink-bridge run starts the bridge by hand."
        );
        Ok(())
    }

    pub fn status() -> Result<(), String> {
        // `status` exits 3 for a stopped service, which isn't a failure to report.
        let ran = run(
            "systemctl",
            &["--user", "status", UNIT, "--no-pager", "--lines=20"],
        );
        let shown = if ran.stdout.trim().is_empty() {
            &ran.stderr
        } else {
            &ran.stdout
        };
        match shown.trim_end() {
            "" => println!("No {UNIT}. Install it with uplink-bridge service install."),
            shown => println!("{shown}"),
        }
        Ok(())
    }

    /// Whether systemd runs the bridge's service now.
    pub fn active() -> bool {
        run("systemctl", &["--user", "is-active", "--quiet", UNIT]).ok
    }

    fn user_name() -> String {
        // SAFETY: getpwuid returns null or a record that stays valid until the next such call,
        // and its name is copied out at once.
        let name = unsafe {
            let record = libc::getpwuid(libc::geteuid());
            (!record.is_null()).then(|| {
                std::ffi::CStr::from_ptr((*record).pw_name)
                    .to_string_lossy()
                    .into_owned()
            })
        };
        name.or_else(|| std::env::var("USER").ok())
            .unwrap_or_default()
    }
}

#[cfg(target_os = "macos")]
mod launchd {
    use super::{Path, PathBuf, installer_path, remove, run, this_program, write};

    /// The desktop app's bundle id (apps/desktop/electron-builder.yml), with `.bridge`.
    const LABEL: &str = "com.nukonovadynamics.uplinkroom.bridge";

    fn home() -> Result<PathBuf, String> {
        std::env::home_dir().ok_or_else(|| "Could not find this account's home folder.".into())
    }

    fn agent_path() -> Result<PathBuf, String> {
        Ok(home()?
            .join("Library/LaunchAgents")
            .join(format!("{LABEL}.plist")))
    }

    fn log_path() -> Result<PathBuf, String> {
        Ok(home()?.join("Library/Logs/uplink-bridge.log"))
    }

    /// The person's own launchd domain, which runs their agents while they're logged in.
    fn domain() -> String {
        format!("gui/{}", unsafe { libc::getuid() })
    }

    fn service() -> String {
        format!("{}/{LABEL}", domain())
    }

    fn xml(text: &str) -> String {
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    }

    fn agent(program: &Path, path: &str, bridge_home: Option<&Path>, log: &Path) -> String {
        let string = |text: &str| format!("<string>{}</string>", xml(text));
        let mut environment = format!("<key>PATH</key>{}", string(path));
        if let Some(home) = bridge_home {
            environment += &format!(
                "<key>UPLINK_BRIDGE_HOME</key>{}",
                string(&home.to_string_lossy())
            );
        }
        let log = string(&log.to_string_lossy());
        [
            r#"<?xml version="1.0" encoding="UTF-8"?>"#.to_owned(),
            r#"<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">"#.into(),
            "<!-- Written by `uplink-bridge service install`; `uplink-bridge service uninstall` removes it. -->".into(),
            r#"<plist version="1.0">"#.into(),
            "<dict>".into(),
            format!("<key>Label</key>{}", string(LABEL)),
            format!(
                "<key>ProgramArguments</key><array>{}{}</array>",
                string(&program.to_string_lossy()),
                string("run")
            ),
            format!("<key>EnvironmentVariables</key><dict>{environment}</dict>"),
            "<key>RunAtLoad</key><true/>".into(),
            // The bridge exits with code 1 when it loses the room; it comes back on its own, as
            // the systemd unit's Restart=always and RestartSec=5 do.
            "<key>KeepAlive</key><true/>".into(),
            "<key>ThrottleInterval</key><integer>5</integer>".into(),
            format!("<key>StandardOutPath</key>{log}"),
            format!("<key>StandardErrorPath</key>{log}"),
            "</dict>".into(),
            "</plist>".into(),
            String::new(),
        ]
        .join("\n")
    }

    /// Writes the agent and starts it. launchd runs it at every login; `linger` is for systemd,
    /// which a Mac doesn't have.
    pub fn install(_linger: bool, bridge_home: Option<&Path>) -> Result<(), String> {
        let file = agent_path()?;
        let log = log_path()?;
        write(
            &file,
            &agent(&this_program()?, &installer_path(), bridge_home, &log),
        )?;
        println!("Wrote {}.", file.display());
        // Unloaded first, so installing again over a running agent picks up the new file.
        run("launchctl", &["bootout", &service()]);
        // An agent disabled earlier would not load.
        run("launchctl", &["enable", &service()]);
        let loaded = run(
            "launchctl",
            &["bootstrap", &domain(), &file.to_string_lossy()],
        );
        if !loaded.ok {
            return Err(format!(
                "launchctl bootstrap {} failed: {}. Run this as yourself in your own login, not with sudo.",
                domain(),
                loaded.reason()
            ));
        }
        println!(
            "The bridge runs in the background now, and starts again whenever it stops or you log in."
        );
        println!(
            "Logs: {}. Status: uplink-bridge service status.",
            log.display()
        );
        Ok(())
    }

    pub fn uninstall() -> Result<(), String> {
        // Already stopped or never installed: nothing to unload.
        run("launchctl", &["bootout", &service()]);
        remove(&agent_path()?)?;
        println!(
            "Removed the bridge's service. The machine stays paired; uplink-bridge run starts the bridge by hand."
        );
        Ok(())
    }

    pub fn status() -> Result<(), String> {
        let ran = run("launchctl", &["print", &service()]);
        if ran.ok {
            println!("{}", ran.stdout.trim_end());
        } else {
            println!("No {LABEL} agent. Install it with uplink-bridge service install.");
        }
        Ok(())
    }

    /// Whether launchd runs the bridge's agent now.
    pub fn active() -> bool {
        let ran = run("launchctl", &["print", &service()]);
        ran.ok && ran.stdout.contains("state = running")
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod elsewhere {
    use super::Path;

    const UNSUPPORTED: &str = "uplink-bridge service runs the bridge with systemd on Linux and launchd on macOS. On Windows the desktop app keeps the bridge running; elsewhere keep uplink-bridge run going yourself.";

    pub fn install(_linger: bool, _bridge_home: Option<&Path>) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }

    pub fn uninstall() -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }

    pub fn status() -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }

    pub fn active() -> bool {
        false
    }
}
