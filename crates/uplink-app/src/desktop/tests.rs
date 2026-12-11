use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};
use rune::{Env, Runtime};
use serde_json::json;
use sha2::{Digest, Sha256};

use super::feed::{self, Feed};
use super::link::{self, Link};
use super::path::{self, Plan, State};
use super::signature::{self, Signed, UPDATE_KEYS};
use super::update::{self, Channel, Off, Os, Phase, Refusal, Take, Updates};
use super::{checked, install, login, open_url, poll};
use crate::chat;
use crate::sample;
use crate::shell::{self, Place, Shell};

fn env<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
    move |name| vars.iter().find(|(k, _)| *k == name).map(|(_, v)| (*v).to_owned())
}

// ---------- Which updates the app takes ----------

#[test]
fn a_versions_prerelease_tag_names_its_channel() {
    assert_eq!(update::channel_of("0.2.0"), Some(Channel::Latest));
    assert_eq!(update::channel_of("0.2.1-test.1"), Some(Channel::Test));
    assert_eq!(update::channel_of("0.2.0-beta.1"), None);
    assert_eq!(update::channel_of("not a version"), None);
}

#[test]
fn only_a_newer_version_on_the_apps_own_channel_is_taken() {
    assert_eq!(update::takes("0.2.0", "0.2.1"), Take::Yes);
    assert_eq!(update::takes("0.2.1-test.1", "0.2.1-test.2"), Take::Yes);
    assert_eq!(update::takes("0.2.1", "0.2.1"), Take::NotNewer);
    assert_eq!(update::takes("0.2.1", "0.2.0"), Take::NotNewer);
    // A test build in the latest feed is refused, and a release in the test feed too.
    assert_eq!(update::takes("0.2.0", "0.2.1-test.1"), Take::OtherChannel);
    assert_eq!(update::takes("0.2.1-test.1", "0.2.2"), Take::OtherChannel);
}

#[test]
fn development_disabled_and_deb_installs_never_check() {
    let none = env(&[]);
    assert_eq!(update::off(false, Os::Mac, "0.2.0", &none), Some(Off::Development));
    assert_eq!(update::off(true, Os::Windows, "0.2.0", env(&[("UPLINK_NO_UPDATES", "1")])), Some(Off::Disabled));
    assert_eq!(update::off(true, Os::Linux, "0.2.0", &none), Some(Off::LinuxPackage));
    assert_eq!(update::off(true, Os::Linux, "0.2.0", env(&[("APPIMAGE", "/home/a/Uplink.AppImage")])), None);
    assert_eq!(update::off(true, Os::Mac, "0.2.0-beta.1", &none), Some(Off::UnknownChannel));
    assert_eq!(update::off(true, Os::Mac, "0.2.0", &none), None);

    let mut off = Updates::new("0.2.0", Some(Off::Disabled));
    assert!(!off.check_due(Instant::now()));
    off.failed(None);
    assert_eq!(off.phase, Phase::Off(Off::Disabled));
}

#[test]
fn the_app_checks_at_launch_then_four_hours_after_each_check_even_a_failed_one() {
    let start = Instant::now();
    let mut updates = Updates::new("0.2.0", None);
    assert!(updates.check_due(start));
    updates.check(start);
    updates.not_available();
    assert!(!updates.check_due(start + Duration::from_secs(60 * 60)));
    assert!(updates.check_due(start + update::CHECK_EVERY));

    let later = start + update::CHECK_EVERY;
    updates.check(later);
    updates.failed(None);
    assert!(!updates.check_due(later + update::TICK));
    assert!(updates.check_due(later + update::CHECK_EVERY));
}

#[test]
fn no_check_starts_while_one_runs_or_an_update_waits_to_install() {
    let start = Instant::now();
    let much_later = start + 3 * update::CHECK_EVERY;
    let mut updates = Updates::new("0.2.0", None);
    updates.check(start);
    assert!(!updates.can_check_now() && !updates.check_due(much_later));
    updates.available("0.2.1");
    assert!(!updates.can_check_now() && !updates.check_due(much_later));
    updates.downloaded();
    assert!(!updates.can_check_now() && !updates.check_due(much_later));
    updates.prepared();
    assert!(updates.is_ready());
    assert!(!updates.can_check_now() && !updates.check_due(much_later));
}

#[test]
fn a_download_is_offered_only_once_its_signature_is_checked() {
    let mut updates = Updates::new("0.2.0", None);
    updates.check(Instant::now());
    updates.available("0.2.1");
    updates.progress(42.4);
    assert_eq!(updates.status(), "Downloading 0.2.1 (42%).");
    updates.downloaded();
    assert!(!updates.is_ready());
    assert_eq!(updates.status(), "Verifying 0.2.1.");
    updates.prepared();
    assert!(updates.is_ready());
    assert_eq!(updates.status(), "0.2.1 is ready.");
}

#[test]
fn a_refused_update_is_said_until_the_next_check() {
    let mut updates = Updates::new("0.2.0", None);
    updates.check(Instant::now());
    updates.available("0.2.1");
    updates.downloaded();
    updates.failed(Some(Refusal::Signature));
    assert!(!updates.is_ready() && updates.next.is_none());
    assert_eq!(updates.status(), "Update blocked: not signed by Nuko Nova.");
    // Preparing work that was still running for it can't make it ready.
    updates.prepared();
    assert!(!updates.is_ready());
    updates.check(Instant::now());
    assert_eq!(updates.phase, Phase::Checking);
}

fn staged(version: &str) -> install::Staged {
    install::Staged { version: version.into(), file: PathBuf::from("Uplink-Room-0.2.1-linux-x86_64.AppImage"), app: None }
}

#[test]
fn work_left_from_a_failed_attempt_cant_make_a_later_download_installable() {
    let mut s = Shell::default();
    s.desktop.updates = Updates::new("0.2.0", None);
    let first = s.desktop.updates.check(Instant::now());
    s.desktop.updates.available("0.2.1");
    s.desktop.updates.failed(None);
    let second = s.desktop.updates.check(Instant::now());
    s.desktop.updates.available("0.2.2");
    s.desktop.updates.downloaded();
    // The first attempt's verified file arrives late, while the second's is still being checked.
    checked(&mut s, first, Ok(Some(staged("0.2.1"))));
    assert!(!s.desktop.updates.is_ready());
    checked(&mut s, second, Ok(Some(staged("0.2.2"))));
    assert!(s.desktop.updates.is_ready());
    assert_eq!(s.desktop.staged.as_ref().map(|st| st.version.as_str()), Some("0.2.2"));
}

#[test]
fn a_ready_update_shows_restart_to_update_at_the_bottom_of_the_sidebar() {
    let mut s = Shell::default();
    s.teams = sample::teams(&["Nuko Nova"]);
    let mut rt = Runtime::new(Shell::default(), shell::view, (1320.0, 840.0), Env::new(true, 1.0));
    rt.frame(1.0 / 60.0);
    assert!(rt.presented("update-ready/restart").is_none());
    super::show_sample_ready(&mut s, "0.3.1");
    let mut rt = Runtime::new(s, shell::view, (1320.0, 840.0), Env::new(true, 1.0));
    rt.frame(1.0 / 60.0);
    assert!(rt.presented("update-ready/restart").is_some());
    let shown = rt.elements().into_iter().find(|e| e.key.as_deref() == Some("update-ready/text")).and_then(|e| e.text);
    assert_eq!(shown.as_deref(), Some("Version 0.3.1 is ready"));
}

// ---------- The feed ----------

/// A feed file as electron-builder writes it and scripts/release.ts publishes it.
const LATEST_YML: &str = "version: 0.2.1
files:
  - url: Uplink-Room-Setup-0.2.1-x64.exe
    sha512: c2hhNTEyLXg2NA==
    size: 98765432
  - url: Uplink-Room-Setup-0.2.1-arm64.exe
    sha512: c2hhNTEyLWFybTY0
    size: 97654321
  - url: ../Uplink-Room-Setup-0.2.1-x64.exe
    sha512: ZXZpbA==
path: Uplink-Room-Setup-0.2.1-x64.exe
sha512: c2hhNTEyLXg2NA==
releaseDate: '2026-11-20T18:02:11.000Z'
";

#[test]
fn a_feed_file_names_its_version_and_plain_files_in_its_folder() {
    let feed = feed::parse(LATEST_YML).expect("a feed");
    assert_eq!(feed.version, "0.2.1");
    let urls: Vec<_> = feed.files.iter().map(|f| f.url.as_str()).collect();
    assert_eq!(urls, ["Uplink-Room-Setup-0.2.1-x64.exe", "Uplink-Room-Setup-0.2.1-arm64.exe"]);
    assert_eq!(feed.files[0].sha512.as_deref(), Some("c2hhNTEyLXg2NA=="));
    assert_eq!(feed.files[0].size, Some(98_765_432));
    assert!(feed::parse("files:\n  - url: a.exe\n").is_none());
}

#[test]
fn each_platform_reads_its_own_feed_file() {
    assert_eq!(feed::feed_file(Channel::Latest, Os::Mac), "latest-mac.yml");
    assert_eq!(feed::feed_file(Channel::Latest, Os::Windows), "latest.yml");
    assert_eq!(feed::feed_file(Channel::Test, Os::Linux), "test-linux.yml");
}

#[test]
fn only_this_computers_kind_of_installer_is_taken() {
    let file = |url: &str| feed::FeedFile { url: url.into(), sha512: Some("x".into()), size: None };
    let feed = Feed {
        version: "0.2.1".into(),
        files: vec![
            file("Uplink-Room-0.2.1-mac-arm64.zip"),
            file("Uplink-Room-0.2.1-mac-arm64.dmg"),
            file("Uplink-Room-Setup-0.2.1-x64.exe"),
            file("Uplink-Room-Setup-0.2.1-x64.exe.blockmap"),
            file("Uplink-Room-Setup-0.2.1-arm64.exe"),
            file("Uplink-Room-0.2.1-linux-x86_64.AppImage"),
        ],
    };
    let pick = |os, arch| feed::installer(&feed, os, arch).map(|f| f.url.as_str());
    assert_eq!(pick(Os::Mac, "aarch64"), Some("Uplink-Room-0.2.1-mac-arm64.zip"));
    assert_eq!(pick(Os::Mac, "x86_64"), None);
    assert_eq!(pick(Os::Windows, "x86_64"), Some("Uplink-Room-Setup-0.2.1-x64.exe"));
    assert_eq!(pick(Os::Windows, "aarch64"), Some("Uplink-Room-Setup-0.2.1-arm64.exe"));
    assert_eq!(pick(Os::Linux, "x86_64"), Some("Uplink-Room-0.2.1-linux-x86_64.AppImage"));
    // A Mac feed served to Linux offers nothing it could run.
    let mac_only = Feed { version: "0.2.1".into(), files: vec![file("Uplink-Room-0.2.1-mac-arm64.zip")] };
    assert!(feed::installer(&mac_only, Os::Linux, "x86_64").is_none());
}

// ---------- Signatures ----------

#[test]
fn each_trusted_key_is_listed_under_its_own_id() {
    for (id, key) in UPDATE_KEYS {
        let raw = URL_SAFE_NO_PAD.decode(key).expect("a base64url key");
        assert_eq!(raw.len(), 32);
        let digest = Sha256::digest(&raw);
        let hex: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(&hex, id);
    }
}

struct Signer {
    pair: Ed25519KeyPair,
}

impl Signer {
    fn new() -> Signer {
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).expect("a key");
        Signer { pair: Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).expect("a key") }
    }

    fn public(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.pair.public_key().as_ref())
    }

    fn line(&self, key: &str, update: &Signed) -> String {
        let signature = STANDARD.encode(self.pair.sign(signature::signed_message(update).as_bytes()).as_ref());
        json!({
            "format": "uplink-room-update-signature",
            "v": 2,
            "key": key,
            "channel": update.channel,
            "version": update.version,
            "file": update.file,
            "sha512": update.sha512,
            "signature": signature,
        })
        .to_string()
    }
}

const RELEASE: Signed = Signed {
    channel: "latest",
    version: "0.2.1",
    file: "Uplink-Room-Setup-0.2.1-x64.exe",
    sha512: "c2hhNTEyLXg2NA==",
};

#[test]
fn a_signature_vouches_only_for_its_own_channel_version_file_and_bytes() {
    let signer = Signer::new();
    let public = signer.public();
    let keys: &[(&str, &str)] = &[("test-key", &public)];
    let sig = signer.line("test-key", &RELEASE);
    assert_eq!(signature::check(Some(&sig), &RELEASE, keys), None);

    // A test build's signature replayed in the latest feed.
    let test = Signed { channel: "test", version: "0.2.1-test.1", ..RELEASE };
    assert!(signature::check(Some(&signer.line("test-key", &test)), &RELEASE, keys).is_some());
    for other in [
        Signed { version: "0.2.2", ..RELEASE },
        Signed { file: "Uplink-Room-Setup-0.2.1-arm64.exe", ..RELEASE },
        Signed { sha512: "b3RoZXI=", ..RELEASE },
    ] {
        assert!(signature::check(Some(&sig), &other, keys).is_some());
    }
    // A key the app doesn't trust, and the trusted key's id on someone else's signature.
    assert!(signature::check(Some(&sig), &RELEASE, &[("other-key", &public)]).is_some());
    assert!(signature::check(Some(&Signer::new().line("test-key", &RELEASE)), &RELEASE, keys).is_some());
}

#[test]
fn during_a_key_rotation_any_valid_line_vouches() {
    let (old, new) = (Signer::new(), Signer::new());
    let public = new.public();
    let keys: &[(&str, &str)] = &[("new-key", &public)];
    let both = format!("{}\n{}\n", old.line("old-key", &RELEASE), new.line("new-key", &RELEASE));
    assert_eq!(signature::check(Some(&both), &RELEASE, keys), None);
}

#[test]
fn an_update_with_no_signature_or_a_huge_one_is_refused() {
    let signer = Signer::new();
    let public = signer.public();
    let keys: &[(&str, &str)] = &[("test-key", &public)];
    assert!(signature::check(None, &RELEASE, keys).is_some());
    assert!(signature::check(Some(""), &RELEASE, keys).is_some());
    let huge = format!("{}\n{}", "x".repeat(64 * 1024), signer.line("test-key", &RELEASE));
    assert!(signature::check(Some(&huge), &RELEASE, keys).is_some());
}

// ---------- Links into the app ----------

#[test]
fn links_open_a_team_a_channel_or_a_message_and_nothing_else() {
    let open = |team: &str, path: &[&str]| Some(Link::Open { team: team.into(), path: path.iter().map(|s| (*s).into()).collect() });
    assert_eq!(link::parse("uplink-room://open/team/t1"), open("t1", &[]));
    assert_eq!(link::parse("uplink-room://open/team/t1/channel/c1/message/m1"), open("t1", &["channel", "c1", "message", "m1"]));
    assert_eq!(link::parse("uplink-room://invite/abcDEF_123-x"), Some(Link::Invite("abcDEF_123-x".into())));
    for refused in [
        // Clerk's own sign-in callback.
        "uplink-room://app/oauth-callback?code=1",
        "https://open/team/t1",
        "uplink-room://invite/short",
        "uplink-room://invite/has%20space",
        "uplink-room://open/team/t1/a/b/c/d/e",
        "uplink-room://open/team/t%2F1",
        "uplink-room://open/channel/c1",
    ] {
        assert_eq!(link::parse(refused), None, "{refused}");
    }
}

#[test]
fn a_pasted_invite_is_its_join_link_the_apps_link_or_the_token_alone() {
    let token = "uri_0123456789abcdef";
    for pasted in [
        "uri_0123456789abcdef",
        "  uri_0123456789abcdef\n",
        "https://uplink.example.com/invite#uri_0123456789abcdef",
        "https://uplink.example.com/invite/#uri_0123456789abcdef",
        "uplink-room://invite/uri_0123456789abcdef",
    ] {
        assert_eq!(link::invite_token(pasted).as_deref(), Some(token), "{pasted}");
    }
    for refused in [
        "",
        "short",
        "uri 0123456789abcdef",
        "https://uplink.example.com/open#team/t1",
        "https://uplink.example.com/invite",
        "ftp://uplink.example.com/invite#uri_0123456789abcdef",
        "uplink-room://open/team/t1",
    ] {
        assert_eq!(link::invite_token(refused), None, "{refused}");
    }
}

#[test]
fn an_open_links_path_names_a_place_in_its_team() {
    let path = |p: &[&str]| p.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    assert_eq!(link::place(&path(&[])), Some(link::Place::Inbox));
    assert_eq!(link::place(&path(&["channel", "c1"])), Some(link::Place::Channel { id: "c1".into(), message: None }));
    assert_eq!(
        link::place(&path(&["channel", "c1", "message", "m1"])),
        Some(link::Place::Channel { id: "c1".into(), message: Some("m1".into()) })
    );
    assert_eq!(link::place(&path(&["settings", "updates"])), Some(link::Place::Settings));
    assert_eq!(link::place(&path(&["settings", "billing"])), None);
    assert_eq!(link::place(&path(&["channel", "c1", "thread"])), None);
}

fn signed_in(teams: &[&str]) -> Runtime<Shell> {
    let mut state = Shell::default();
    state.teams = sample::teams(teams);
    Runtime::new(state, shell::view, (1320.0, 840.0), Env::new(true, 1.0))
}

#[test]
fn a_link_to_a_channel_opens_it_once_the_teams_channels_show_it() {
    let mut rt = signed_in(&["Nuko Nova", "Miami Web"]);
    rt.update(|s, tx| open_url(s, "uplink-room://open/team/team-1/channel/ch-reef", tx));
    assert_eq!(rt.state.team, 1);
    assert!(rt.state.place != Place::Conversation);
    rt.update(|s, _| {
        chat::show_sample_channels(s);
        poll(s);
    });
    assert!(rt.state.place == Place::Conversation);
    assert!(rt.state.desktop.notice.is_none());
}

#[test]
fn a_link_to_somewhere_you_cant_see_says_so_and_stays_put() {
    let mut rt = signed_in(&["Nuko Nova"]);
    rt.update(|s, tx| open_url(s, "uplink-room://open/team/team-9", tx));
    assert_eq!(rt.state.desktop.notice.as_deref(), Some(link::NOTHING_TO_OPEN));
    assert_eq!(rt.state.team, 0);

    let mut rt = signed_in(&["Nuko Nova"]);
    rt.update(|s, _| chat::show_sample_channels(s));
    rt.update(|s, tx| open_url(s, "uplink-room://open/team/team-0/channel/ch-hidden", tx));
    assert_eq!(rt.state.desktop.notice.as_deref(), Some(link::NOTHING_TO_OPEN));
    assert!(rt.state.place == Place::Inbox);
}

#[test]
fn a_link_that_comes_before_the_teams_waits_for_them() {
    let mut rt = signed_in(&[]);
    rt.update(|s, tx| open_url(s, "uplink-room://open/team/team-1", tx));
    rt.update(|s, _| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        poll(s);
    });
    assert_eq!(rt.state.team, 1);
    assert!(rt.state.place == Place::Inbox);
}

// ---------- Open at login ----------

#[test]
fn only_an_installed_release_turns_open_at_login_on_by_itself_and_only_once() {
    assert!(login::defaults_on(true, Some(Channel::Latest), false));
    assert!(!login::defaults_on(true, Some(Channel::Latest), true));
    assert!(!login::defaults_on(true, Some(Channel::Test), false));
    assert!(!login::defaults_on(false, Some(Channel::Latest), false));
}

#[test]
fn test_builds_keep_their_own_data_folder() {
    let home = env(&[("HOME", "/Users/a")]);
    assert_eq!(login::data_dir(Os::Mac, Some(Channel::Latest), &home), Some(PathBuf::from("/Users/a/Library/Application Support/Uplink Room")));
    assert_eq!(
        login::data_dir(Os::Linux, Some(Channel::Test), env(&[("HOME", "/home/a")])),
        Some(PathBuf::from("/home/a/.config/Uplink Room (test)"))
    );
}

// ---------- Add to PATH ----------

#[test]
fn only_copies_of_uplink_room_count_as_the_apps_own_commands() {
    for ours in [
        "/Applications/Uplink Room.app/Contents/MacOS/uplink",
        "/Volumes/Uplink Room/Uplink Room.app/Contents/Resources/bin/uplink-bridge",
        "/tmp/.mount_UplinkAbc123/resources/bin/uplink",
        r"C:\Users\a\AppData\Local\Programs\Uplink Room\uplink.exe",
        r"C:\Users\a\AppData\Local\Programs\Uplink Room\resources\bin\uplink-bridge.cmd",
    ] {
        let name = if ours.contains("bridge") { "uplink-bridge" } else { "uplink" };
        assert!(path::is_app_launcher(ours, name), "{ours}");
    }
    for theirs in ["/opt/homebrew/bin/uplink", "/Applications/Uplink Room.app/Contents/MacOS/uplink-app", "/usr/local/bin/uplink-bridge"] {
        assert!(!path::is_app_launcher(theirs, "uplink"), "{theirs}");
    }
}

#[cfg(unix)]
mod links {
    use super::*;
    use crate::desktop::path::{Cant, Change};
    use std::os::unix::fs::{PermissionsExt, symlink};

    /// A computer with this app's two commands and a folder for links on PATH.
    struct Computer {
        _root: tempfile::TempDir,
        root: PathBuf,
        app: PathBuf,
        bin: PathBuf,
    }

    impl Computer {
        fn new() -> Computer {
            let root_dir = tempfile::tempdir().expect("a folder");
            let root = root_dir.path().to_owned();
            let app = root.join("Applications/Uplink Room.app/Contents/MacOS");
            std::fs::create_dir_all(&app).unwrap();
            for name in path::COMMANDS {
                runnable(&app.join(name));
            }
            let bin = root.join("usr/local/bin");
            std::fs::create_dir_all(&bin).unwrap();
            Computer { _root: root_dir, root, app, bin }
        }

        fn read(&self, dirs: &[&Path]) -> Vec<path::Command> {
            let dirs: Vec<String> = dirs.iter().map(|d| d.to_string_lossy().into_owned()).collect();
            path::COMMANDS
                .into_iter()
                .map(|name| path::read_unix(Os::Mac, name, &self.app.join(name), &dirs, &self.bin, false))
                .collect()
        }
    }

    fn runnable(file: &Path) {
        std::fs::write(file, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn add_links_both_commands_and_remove_takes_only_the_apps_links_away() {
        let c = Computer::new();
        let commands = c.read(&[&c.bin]);
        assert!(commands.iter().all(|cmd| cmd.state == State::Missing));
        path::apply(&path::adds(&commands), &c.bin).unwrap();
        let commands = c.read(&[&c.bin]);
        assert!(commands.iter().all(|cmd| cmd.state == State::Ours));

        // Someone's own uplink-bridge replaces the app's link meanwhile: Remove leaves it.
        std::fs::remove_file(c.bin.join("uplink-bridge")).unwrap();
        runnable(&c.bin.join("uplink-bridge"));
        let commands = c.read(&[&c.bin]);
        path::apply(&path::removes(&commands, &c.bin), &c.bin).unwrap();
        assert!(!c.bin.join("uplink").exists());
        assert!(c.bin.join("uplink-bridge").is_file());
    }

    #[test]
    fn someones_own_install_is_never_replaced() {
        let c = Computer::new();
        runnable(&c.bin.join("uplink"));
        let first = c.root.join("opt/homebrew/bin");
        std::fs::create_dir_all(&first).unwrap();
        runnable(&first.join("uplink-bridge"));
        let commands = c.read(&[&first, &c.bin]);
        assert_eq!((&commands[0].state, &commands[0].plan), (&State::Other, &Some(Plan::Cant(Cant::Shadowed))));
        assert_eq!((&commands[1].state, &commands[1].plan), (&State::Other, &Some(Plan::Cant(Cant::Occupied))));
        assert!(path::adds(&commands).is_empty());
    }

    #[test]
    fn a_link_to_another_copy_of_the_app_is_pointed_at_this_one() {
        let c = Computer::new();
        let gone = c.root.join("Volumes/Uplink Room/Uplink Room.app/Contents/Resources/bin/uplink");
        symlink(&gone, c.bin.join("uplink")).unwrap();
        let commands = c.read(&[&c.bin]);
        assert_eq!(commands[1].state, State::Stale);
        assert_eq!(commands[1].plan, Some(Plan::Link { at: c.bin.join("uplink"), replaces: Some(gone) }));
        path::apply(&path::adds(&commands), &c.bin).unwrap();
        assert!(c.read(&[&c.bin]).iter().all(|cmd| cmd.state == State::Ours));
    }

    #[test]
    fn a_link_that_changed_since_the_app_read_it_is_left_alone() {
        let c = Computer::new();
        let old = c.root.join("old/Uplink Room.app/Contents/MacOS/uplink");
        symlink(&old, c.bin.join("uplink")).unwrap();
        let changes = path::adds(&c.read(&[&c.bin]));
        std::fs::remove_file(c.bin.join("uplink")).unwrap();
        symlink(c.root.join("somewhere/else"), c.bin.join("uplink")).unwrap();
        assert!(path::apply(&changes, &c.bin).is_err());
        assert_eq!(std::fs::read_link(c.bin.join("uplink")).unwrap(), c.root.join("somewhere/else"));
        let remove = Change::Remove { at: c.bin.join("uplink"), reads: old };
        assert!(path::apply(&[remove], &c.bin).is_err());
        assert!(c.bin.join("uplink").symlink_metadata().is_ok());
    }

    #[test]
    fn the_link_folder_must_be_on_a_new_terminals_path() {
        let c = Computer::new();
        let other = c.root.join("usr/bin");
        let commands = c.read(&[&other]);
        assert!(commands.iter().all(|cmd| cmd.plan == Some(Plan::Cant(Cant::FolderNotOnPath))));
    }

    #[test]
    fn linux_says_what_to_run_since_the_package_links_at_install() {
        let c = Computer::new();
        let dirs = vec![c.bin.to_string_lossy().into_owned()];
        let deb = path::read_unix(Os::Linux, "uplink", &c.app.join("uplink"), &dirs, &c.bin, false);
        let Some(Plan::Cant(Cant::Package { manual })) = deb.plan else { panic!("{:?}", deb.plan) };
        assert_eq!(manual, format!("sudo ln -s '{}' /usr/local/bin/uplink", c.app.join("uplink").display()));
        let appimage = path::read_unix(Os::Linux, "uplink", &c.app.join("uplink"), &dirs, &c.bin, true);
        assert_eq!(appimage.plan, Some(Plan::Cant(Cant::AppImage)));
    }
}

#[test]
fn windows_puts_the_apps_folder_first_and_keeps_every_other_entry_as_written() {
    let ours = r"C:\Users\a\AppData\Local\Programs\Uplink Room";
    let old = r"C:\Program Files\Uplink Room\resources\bin";
    let raw = format!(r"%USERPROFILE%\bin;C:\tools;{ours}\;{old};C:\Other\Uplink Room\resources\bin");
    let gone = |entry: &str| entry == old;
    assert_eq!(
        path::with_dir_first(Some(&raw), ours, gone),
        format!(r"{ours};%USERPROFILE%\bin;C:\tools;C:\Other\Uplink Room\resources\bin")
    );
    assert_eq!(path::with_dir_first(None, ours, gone), ours);
}

#[test]
fn windows_remove_takes_only_the_apps_folder_out_of_the_user_path() {
    let ours = r"C:\Users\a\AppData\Local\Programs\Uplink Room";
    let raw = r#"C:\tools;"c:\users\a\appdata\local\programs\uplink room\\";%LOCALAPPDATA%\Programs\Uplink Room;D:\bin"#;
    assert!(path::user_path_has(Some(raw), ours));
    assert_eq!(path::without_dir(Some(raw), ours), r"C:\tools;%LOCALAPPDATA%\Programs\Uplink Room;D:\bin");
    assert!(!path::user_path_has(Some(r"C:\tools"), ours));
}

#[test]
fn windows_reads_path_as_a_terminal_searches_it() {
    let vars = env(&[("LOCALAPPDATA", r"C:\Users\a\AppData\Local")]);
    let expandable = path::windows_folders(Some(r"%LOCALAPPDATA%\Programs\Uplink Room;;.\tools"), Some("ExpandString"), &vars);
    assert_eq!(expandable, [r"C:\Users\a\AppData\Local\Programs\Uplink Room", r".\tools"]);
    let literal = path::windows_folders(Some(r"%LOCALAPPDATA%\x"), Some("String"), &vars);
    assert_eq!(literal, [r"%LOCALAPPDATA%\x"]);

    let launcher = Path::new(r"C:\Users\a\AppData\Local\Programs\Uplink Room\uplink.exe");
    let paths = |user: &str| path::WindowsPaths {
        user: Some(user.into()),
        user_kind: Some("ExpandString".into()),
        machine: Some(r"C:\Windows\system32".into()),
        machine_kind: Some("ExpandString".into()),
    };
    let on = path::read_windows("uplink", launcher, &paths(r"tools;%LOCALAPPDATA%\Programs\Uplink Room\"), &vars);
    assert_eq!(on.state, State::Ours);
    let off = path::read_windows("uplink", launcher, &paths(r"C:\tools"), &vars);
    assert_eq!((off.state, off.plan), (State::Missing, Some(Plan::UserPath)));
}
