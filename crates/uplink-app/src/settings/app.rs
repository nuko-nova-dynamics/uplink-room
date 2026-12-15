//! Settings for the app on this computer: General (its version and updates, Open at Login and the
//! command line on PATH, the same actions the app menu has on macOS and Windows, which Linux has no
//! menus for) and Keyboard shortcuts (the shortcuts the app has, push to talk and the mute
//! shortcut among them once they're on).

use rune::{El, col, row, text};

use super::{block, hint, label, on_off, page, panel};
use crate::av;
use crate::desktop::{self, CAN_ADD_TO_PATH};
use crate::look::{BODY, MUTED, STRONG, TEXT, color};
use crate::people::button;
use crate::shell::Shell;

pub(super) fn general(s: &Shell) -> El {
    let about = desktop::about(s);
    let mut check = button("settings/general/check", "Check for updates", false);
    if about.can_check {
        check = check.on_press(desktop::check_for_updates);
    } else {
        check = check.disabled(true);
    }
    let mut panels = vec![panel("settings/general/version", vec![block()
        .child(label("Version"))
        .child(text(format!("Uplink Room {}", about.version)).key("settings/general/version/number").font(BODY).color(color(TEXT)))
        .child(hint(&about.status).key("settings/general/updates"))
        .child(row().child(check))])];
    let mut start = Vec::new();
    if let Some(on) = about.login {
        let set: Option<fn(&mut Shell, bool)> = (!about.busy).then_some(desktop::set_open_at_login);
        start.push(
            block()
                .child(label("Open at Login"))
                .child(on_off("settings/general/login", "Open at Login", on, set))
                .child(hint("Opens Uplink Room when you log in to this computer.")),
        );
    }
    let mut path = block().child(label("Command line tools"));
    match about.on_path {
        Some(on) => {
            let set: Option<fn(&mut Shell, bool)> = (!about.busy).then_some(desktop::set_on_path);
            path = path
                .child(on_off("settings/general/path", "Add to PATH", on, set))
                .child(hint("Puts uplink and uplink-bridge on PATH, so a new terminal runs the copies this app carries."));
        }
        None if !CAN_ADD_TO_PATH => {
            path = path.child(
                hint("The .deb package puts uplink and uplink-bridge on PATH when it installs. The AppImage can't, since its path changes each time it runs.")
                    .key("settings/general/path/linux"),
            );
        }
        None => path = path.child(hint("This build doesn't carry uplink and uplink-bridge beside it.").key("settings/general/path/none")),
    }
    start.push(path);
    panels.push(panel("settings/general/system", start));
    page("General", None, panels)
}

/// A shortcut's keys, as this computer writes them.
fn keys(mac: &str, other: &str) -> String {
    if cfg!(target_os = "macos") { mac.to_owned() } else { other.to_owned() }
}

/// The app's keyboard shortcuts, each where it works.
fn shortcut_list(s: &Shell) -> Vec<(String, &'static str)> {
    let prefs = s.av.prefs();
    let mut list = vec![
        (keys("⌘K", "Ctrl+K"), "Open the quick switcher, from anywhere in the app"),
        ("↑ ↓".to_owned(), "Move through the quick switcher's list"),
        ("Return".to_owned(), "Open what the quick switcher has picked, or send a message"),
        ("Shift+Return".to_owned(), "Start a new line in a message"),
        (keys("⌘Return", "Ctrl+Return"), "Save a document you're editing in Files"),
        ("Escape".to_owned(), "Close the quick switcher, a menu, or the side panel"),
    ];
    if prefs.push_to_talk {
        list.push((av::keys_said(&prefs.talk_key), "Hold to talk in a call"));
    }
    if prefs.mute_shortcut {
        list.push((av::keys_said(&prefs.mute_key), "Mute or unmute in a call, whichever app is in front"));
    }
    list
}

pub(super) fn shortcuts(s: &Shell) -> El {
    let list = shortcut_list(s);
    let prefs_said = match (list.iter().any(|(_, w)| w.starts_with("Hold")), list.iter().any(|(_, w)| w.starts_with("Mute"))) {
        (true, true) => None,
        (true, false) => Some("The mute shortcut is listed here once it's on in Audio & video."),
        (false, true) => Some("Push to talk is listed here once it's on in Audio & video."),
        (false, false) => Some("Push to talk and the mute shortcut are listed here once they're on in Audio & video."),
    };
    let mut rows = col().key("settings/shortcuts/list").w_full().gap(10.0);
    for (i, (keys, what)) in list.iter().enumerate() {
        rows = rows.child(
            row()
                .key(format!("settings/shortcuts/{i}"))
                .w_full()
                .gap(16.0)
                .center_y()
                .child(text(keys.as_str()).key(format!("settings/shortcuts/{i}/keys")).font(STRONG).color(color(TEXT)).w(140.0))
                .child(text(*what).font(BODY).color(color(MUTED)).wrap().grow(1.0).min_w(0.0)),
        );
    }
    let mut blocks = vec![block().child(rows)];
    if let Some(said) = prefs_said {
        let open = button("settings/shortcuts/av", "Audio & video", false).on_press(|s: &mut Shell| super::go(s, super::Section::AudioVideo));
        blocks.push(block().child(hint(said)).child(row().child(open)));
    }
    page("Keyboard shortcuts", None, vec![panel("settings/shortcuts", blocks)])
}

#[cfg(test)]
mod tests {
    use super::super::Section;
    use super::super::tests::{app, settle, shown_text};

    #[test]
    fn general_shows_the_version_updates_and_open_at_login() {
        let rt = app(Section::General);
        assert_eq!(shown_text(&rt, "settings/general/version/number"), format!("Uplink Room {}", env!("CARGO_PKG_VERSION")));
        assert_eq!(shown_text(&rt, "settings/general/updates"), "Up to date.");
        assert!(rt.presented("settings/general/check").is_some());
        assert!(rt.presented("settings/general/login").is_some());
        let path = if super::CAN_ADD_TO_PATH { "settings/general/path" } else { "settings/general/path/linux" };
        assert!(rt.presented(path).is_some(), "{path} shows");
    }

    #[test]
    fn a_development_build_says_it_doesnt_update_and_hides_what_it_cant_change() {
        let mut rt = app(Section::General);
        rt.update(|s, _| s.desktop = crate::desktop::Desktop::default());
        settle(&mut rt);
        assert_eq!(shown_text(&rt, "settings/general/updates"), "Development builds don't auto-update.");
        assert!(rt.presented("settings/general/login").is_none(), "Open at Login shows only where it can be changed");
    }

    #[test]
    fn shortcuts_list_push_to_talk_and_mute_only_once_they_are_on() {
        let mut rt = app(Section::Shortcuts);
        let quick = if cfg!(target_os = "macos") { "⌘K" } else { "Ctrl+K" };
        assert_eq!(shown_text(&rt, "settings/shortcuts/0/keys"), quick);
        assert!(rt.presented("settings/shortcuts/6").is_none(), "six shortcuts until push to talk or mute is on");
        assert!(rt.presented("settings/shortcuts/av").is_some());
        rt.update(|s, _| {
            crate::av::change(s, |p| {
                p.push_to_talk = true;
                p.mute_shortcut = true;
            });
            super::super::go(s, Section::Shortcuts);
        });
        settle(&mut rt);
        let prefs = crate::av::prefs(&mut rt.state);
        assert_eq!(shown_text(&rt, "settings/shortcuts/6/keys"), crate::av::keys_said(&prefs.talk_key));
        assert_eq!(shown_text(&rt, "settings/shortcuts/7/keys"), crate::av::keys_said(&prefs.mute_key));
        assert!(rt.presented("settings/shortcuts/av").is_none());
    }
}
