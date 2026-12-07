use std::fs;
use std::path::Path;
use std::process::Command;

use serde_json::json;
use uplink_core::sign_in::{SavedConfig, config_path, room_credentials};

// Each case gets its own process environment and synthetic home. The tests never mutate
// the runner's environment or read the person's actual sign-in.
fn isolated(name: &str, url: &str, key: &str, use_default: bool, check: impl FnOnce(&Path)) {
    if let Some(dir) = std::env::var_os("UPLINK_CONFIG_TEST_DIRECTORY") {
        let expected = Path::new(&dir)
            .join(if use_default {
                ".uplink-room"
            } else {
                "custom"
            })
            .join("cli.json");
        assert_eq!(config_path().unwrap(), expected);
        fs::create_dir_all(expected.parent().unwrap()).unwrap();
        check(&expected);
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args(["--exact", name, "--nocapture"])
        .env("UPLINK_CONFIG_TEST_DIRECTORY", home.path())
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .env("UPLINK_URL", url)
        .env("UPLINK_AGENT_KEY", key);
    if use_default {
        cmd.env("UPLINK_HOME", "");
    } else {
        cmd.env(
            "UPLINK_HOME",
            home.path().join("missing").join("..").join("custom"),
        );
    }
    assert!(cmd.status().unwrap().success());
}

#[test]
fn saved_login_and_room_fallback() {
    isolated("saved_login_and_room_fallback", "", "", true, |path| {
        let bundled = Some("https://bundled.example");
        let initial = room_credentials(None).unwrap();
        assert!(initial.key.is_none() && initial.url.is_none());
        assert_eq!(room_credentials(bundled).unwrap().url.as_deref(), bundled);

        fs::write(
            path,
            r#"{"url":"https://room.example","key":"agent","signIn":"person"}"#,
        )
        .unwrap();
        let saved = room_credentials(bundled).unwrap();
        assert_eq!(saved.url.as_deref(), Some("https://room.example"));
        assert_eq!(saved.key.as_deref(), Some("person"));

        fs::write(path, r#"{"key":"agent","signIn":"","unrevoked":[{"url":"https://old.example","signIn":"pending"}]}"#).unwrap();
        assert_eq!(
            room_credentials(None).unwrap().key.as_deref(),
            Some("agent")
        );
        assert_eq!(
            room_credentials(bundled).err().unwrap().code,
            "wrong_deployment"
        );
        fs::write(
            path,
            r#"{"unrevoked":[{"url":"https://old.example","signIn":"pending"}]}"#,
        )
        .unwrap();
        assert!(room_credentials(bundled).unwrap().key.is_none());
    });
}

#[test]
fn saved_credentials_stay_with_their_origin() {
    let destination = "https://room.example/other";
    isolated(
        "saved_credentials_stay_with_their_origin",
        destination,
        "",
        false,
        |path| {
            for field in ["signIn", "key"] {
                for (source, allowed) in [
                    ("https://ROOM.EXAMPLE:443/login", true),
                    ("https://room.example:444", false),
                    ("http://room.example", false),
                    ("https://other.example", false),
                    ("not a URL", false),
                    ("", false),
                ] {
                    fs::write(path, json!({"url":source, field:"saved"}).to_string()).unwrap();
                    let result = room_credentials(None);
                    if allowed {
                        let actual = result.unwrap();
                        assert_eq!(actual.url.as_deref(), Some(destination));
                        assert_eq!(actual.key.as_deref(), Some("saved"));
                    } else {
                        assert_eq!(result.err().unwrap().code, "wrong_deployment");
                    }
                }
            }
        },
    );
}

#[test]
fn explicit_credentials_override_a_readable_login_only() {
    let destination = "https://new.example";
    isolated(
        "explicit_credentials_override_a_readable_login_only",
        destination,
        "override",
        false,
        |path| {
            fs::write(path, r#"{"url":"https://old.example","signIn":"old"}"#).unwrap();
            let actual = room_credentials(None).unwrap();
            assert_eq!(actual.url.as_deref(), Some(destination));
            assert_eq!(actual.key.as_deref(), Some("override"));

            fs::write(path, "{").unwrap();
            assert_eq!(room_credentials(None).err().unwrap().code, "config");
            fs::remove_file(path).unwrap();
            fs::create_dir(path).unwrap();
            assert_eq!(room_credentials(None).err().unwrap().code, "config");
        },
    );
}

#[test]
fn replacing_a_login_preserves_pending_revocations_in_a_private_file() {
    let home = tempfile::tempdir().unwrap();
    let existing = home.path().join("cli.json");
    let json = r#"{"url":"https://room.example","key":42,"signIn":"previous","unrevoked":[null,{"signIn":""},{"url":"https://old.example","signIn":"pending"}]}"#;
    fs::write(&existing, json).unwrap();
    let mut config = SavedConfig::read(&existing).unwrap();
    config.sign_in = None;
    config.key = Some("replacement".into());

    let dir = home.path().join("new");
    let path = dir.join("cli.json");
    config.save(&path).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        config.save(&path).unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let bytes = fs::read(&path).unwrap();
    assert_eq!(bytes.last(), Some(&b'\n'));
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
        json!({
            "url": "https://room.example", "key": "replacement",
            "unrevoked": [{"url": "https://old.example", "signIn": "pending"}]
        })
    );

    config.unrevoked.clear();
    config.save(&path).unwrap();
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert!(!saved.as_object().unwrap().contains_key("unrevoked"));
}
