//! Setting up agent harnesses on this computer: `uplink skills install` and `uplink mcp install`.

use std::path::Path;
use std::process::{Command, Output};

use serde_json::{Value, json};

/// `uplink` with a private home folder and nothing of this computer's agents around it.
fn uplink(home: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_uplink"));
    for name in ["CLAUDE_CONFIG_DIR", "UPLINK_AGENT_KEY", "UPLINK_URL"] {
        command.env_remove(name);
    }
    command
        .env("HOME", home)
        // Where Windows finds the home folder.
        .env("USERPROFILE", home)
        .env("UPLINK_HOME", home.join("uplink"))
        .args(args);
    command
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn succeeded(output: &Output) {
    assert!(output.status.success(), "{}", text(&output.stderr));
}

#[test]
fn skills_install_puts_the_skill_where_claude_code_and_codex_find_it() {
    let home = tempfile::tempdir().unwrap();
    let claude = home.path().join(".claude").join("skills").join("uplink");
    std::fs::create_dir_all(&claude).unwrap();
    std::fs::write(claude.join("old.md"), "an earlier copy").unwrap();

    let output = uplink(home.path(), &["skills", "install", "--json"])
        .output()
        .unwrap();
    succeeded(&output);
    let installed: Value = serde_json::from_slice(&output.stdout).unwrap();
    let codex = home.path().join(".agents").join("skills").join("uplink");
    assert_eq!(
        installed,
        json!([{ "target": "claude", "path": claude }, { "target": "codex", "path": codex }])
    );
    for dir in [&claude, &codex] {
        let skill = std::fs::read_to_string(dir.join("SKILL.md")).unwrap();
        assert!(skill.starts_with("---\nname: uplink\n"), "{skill}");
    }
    assert!(
        !claude.join("old.md").exists(),
        "the earlier copy is replaced"
    );

    let config = home.path().join("claude-config");
    let output = uplink(home.path(), &["skills", "install", "--claude"])
        .env("CLAUDE_CONFIG_DIR", &config)
        .output()
        .unwrap();
    succeeded(&output);
    assert!(config.join("skills").join("uplink").join("SKILL.md").exists());
    assert!(
        text(&output.stdout).starts_with(&format!(
            "Installed the uplink skill for Claude Code in {}\n",
            config.join("skills").join("uplink").display()
        )),
        "{}",
        text(&output.stdout)
    );
}

/// Each harness's own `mcp add` registers `uplink mcp`, after its `mcp remove` takes out an earlier
/// one. The harness here is a script named `claude` that records what it was asked.
#[cfg(unix)]
#[test]
fn mcp_install_adds_uplink_mcp_with_the_harness_s_own_command() {
    use std::os::unix::fs::PermissionsExt;

    let home = tempfile::tempdir().unwrap();
    let bin = home.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let asked = home.path().join("asked.txt");
    let claude = bin.join("claude");
    std::fs::write(
        &claude,
        format!(
            "#!/bin/sh\necho \"$*\" >> '{}'\n[ \"$3\" = remove ] && exit 1\necho Added\n",
            asked.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();

    let output = uplink(
        home.path(),
        &["mcp", "install", "claude", "--channel", "--json"],
    )
    .env("PATH", &bin)
    .output()
    .unwrap();
    succeeded(&output);
    let asked = std::fs::read_to_string(&asked).unwrap();
    let (removed, added) = asked.split_once('\n').unwrap();
    assert_eq!(removed, "mcp remove --scope user uplink");
    let program = added
        .strip_prefix("mcp add --scope user uplink -- ")
        .and_then(|rest| rest.strip_suffix(" mcp --channel\n"))
        .unwrap_or_else(|| panic!("{added}"));
    assert_eq!(
        Path::new(program).canonicalize().unwrap(),
        Path::new(env!("CARGO_BIN_EXE_uplink"))
            .canonicalize()
            .unwrap()
    );
    let installed: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(installed["harness"], "claude");
    assert_eq!(installed["output"], "Added");

    let output = uplink(home.path(), &["mcp", "install", "codex"])
        .env("PATH", &bin)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        text(&output.stderr),
        "error: codex isn't installed here: it isn't on PATH.\n"
    );
}
