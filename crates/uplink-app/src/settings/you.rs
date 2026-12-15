//! Settings for you rather than the team: the banners and emails you get
//! (views/settings/Notifications.tsx), usage data (Privacy.tsx), the computers signed in to your
//! account with `uplink login` (CommandLine.tsx), and what to copy when reporting a problem
//! (Diagnostics.tsx).

use rune::{El, col, row, text};
use serde::Deserialize;

use super::{Section, Settings, actions, ago, arg, block, call_account, call_answer, day, hint, label, on_off, page, panel, steady_button, warn};
use crate::look::{BODY, MUTED, STRONG, TEXT, color};
use crate::people::button;
use crate::shell::Shell;

#[derive(Default)]
pub(crate) struct Page {
    pub email: Option<EmailNotifications>,
    pub sign_ins: Option<Vec<SignIn>>,
    /// The sign-in a Revoke waits on once more.
    pub revoking: Option<String>,
}

/// `members.emailNotifications`: where your emails go, and whether one comes when someone you
/// invited joins.
#[derive(Deserialize)]
pub(crate) struct EmailNotifications {
    email: Option<String>,
    joined: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SignIn {
    sign_in_id: String,
    name: String,
    prefix: String,
    created_at: f64,
    last_used_at: Option<f64>,
    expires_at: f64,
}

pub(super) fn notifications(s: &Shell) -> El {
    let email = s.settings.you.email.as_ref();
    let address = email.and_then(|e| e.email.as_deref());
    let on = address.is_some() && email.is_none_or(|e| e.joined == "on");
    let set: Option<fn(&mut Shell, bool)> = address.is_some().then_some(set_joined);
    let sent = address.map_or_else(|| "No email address on your account.".to_owned(), |a| format!("Sent to {a}."));
    page("Notifications", None, vec![
        banners(s),
        panel("settings/notifications/app", vec![block()
            .child(label("Sounds"))
            .child(hint(&sounds_said(s)).key("settings/notifications/sounds"))
            .child(row().child(button("settings/notifications/sounds/open", "Sound settings", false).on_press(|s: &mut Shell| super::go(s, Section::Sounds))))]),
        panel("settings/notifications/email", vec![block()
            .child(label("Email notifications"))
            .child(hint(&sent).key("settings/notifications/email/to"))
            .child(text("Someone you invited joins").font(BODY).color(color(TEXT)))
            .child(on_off("settings/notifications/joined", "Someone you invited joins", on, set))
            .child(hint("Email you when someone accepts an invite you or your agents sent."))]),
    ])
}

/// System banners for what's addressed to you, and whether they show the message (notify).
fn banners(s: &Shell) -> El {
    let prefs = s.notify.shown_prefs();
    let mut blocks = vec![block()
        .child(label("Desktop banners"))
        .child(on_off("settings/notifications/banners", "Desktop banners", prefs.banners, Some(|s: &mut Shell, on: bool| crate::notify::change(s, |p| p.banners = on))))
        .child(hint("A system banner for direct messages, mentions and replies while Uplink Room is in the background. Each channel's header sets what it sends."))
        .children(banners_state(s).map(|said| hint(&said).key("settings/notifications/banners/state")))];
    if prefs.banners {
        blocks.push(block()
            .child(label("Show message text in banners"))
            .child(on_off("settings/notifications/text", "Show message text in banners", prefs.show_text, Some(|s: &mut Shell, on: bool| crate::notify::change(s, |p| p.show_text = on))))
            .child(hint("Off shows only who wrote and where, for a screen other people can see.")));
    }
    if let Some(said) = BADGE {
        blocks.push(block().child(label("Unread count")).child(hint(said).key("settings/notifications/badge")));
    }
    panel("settings/notifications/banners", blocks)
}

/// Where the app's icon shows how many unread messages wait. Rune has no count for Linux's
/// launchers yet, so there it says nothing.
const BADGE: Option<&str> = if cfg!(target_os = "macos") {
    Some("The Dock icon counts unread direct messages and Pairs, and in channels what their notification level lets through. Muted conversations don't count.")
} else if cfg!(target_os = "windows") {
    Some("The taskbar button counts unread direct messages and Pairs, and in channels what their notification level lets through. Muted conversations don't count.")
} else {
    None
};

/// Why banners on here still won't show, when something stops them.
fn banners_state(s: &Shell) -> Option<String> {
    if !s.notify.shown_prefs().banners {
        return None;
    }
    let system = if cfg!(target_os = "macos") {
        "System Settings, Notifications"
    } else if cfg!(target_os = "windows") {
        "Settings, System, Notifications"
    } else {
        "your desktop's notification settings"
    };
    match s.notify.permission {
        Some(rune_notify::Permission::Denied) => return Some(format!("Banners from Uplink Room are turned off in {system}.")),
        Some(rune_notify::Permission::Unavailable) => return Some("This copy of the app can't show system banners here.".to_owned()),
        _ => {}
    }
    s.sounds.prefs().paused.then(|| "Banners are quiet while sounds are paused.".to_owned())
}

/// What the Sounds page is set to, in a line.
fn sounds_said(s: &Shell) -> String {
    let prefs = s.sounds.prefs();
    if !prefs.on {
        "Sounds are off.".to_owned()
    } else if prefs.paused {
        "Sounds are paused.".to_owned()
    } else {
        "Chimes for messages, mentions, calls and agents are on.".to_owned()
    }
}

/// Moves the switch at once, so it slides with the press, and puts it back if the room refuses.
fn set_joined(s: &mut Shell, on: bool) {
    let Some(email) = &mut s.settings.you.email else { return };
    let said = if on { "on" } else { "off" };
    let was = std::mem::replace(&mut email.joined, said.to_owned());
    s.settings.problem = None;
    call_answer(s, "members.setEmailNotifications", arg("joined", said), move |s, answer| {
        if let Err(problem) = answer {
            if let Some(email) = &mut s.settings.you.email {
                email.joined = was;
            }
            s.settings.refused(problem);
        }
    });
}

pub(super) fn privacy() -> El {
    page("Privacy", None, vec![panel("settings/privacy", vec![block()
        .child(label("Share usage data"))
        .child(on_off("settings/privacy/usage", "Share usage data", false, None))
        .child(hint(
            "Sends usage events (actions, harness types, and member and team IDs) to Nuko Nova. Never includes your name, email, messages, terminal output, transcripts, files or web addresses.",
        ))
        .child(hint("Usage reporting is disabled in this build."))])])
}

pub(super) fn command_line(s: &Shell) -> El {
    let settings = &s.settings;
    let mut blocks = vec![block()
        .child(label("Signed-in computers"))
        .child(hint("Computers signed in with uplink login can act as you across your teams."))];
    match &settings.you.sign_ins {
        None => {}
        Some(sign_ins) if sign_ins.is_empty() => {
            blocks.push(block().child(hint("No signed-in computers. Run uplink login in a terminal.")));
        }
        Some(sign_ins) => blocks.extend(sign_ins.iter().map(|sign_in| sign_in_row(settings, sign_in))),
    }
    page("Command line", None, vec![panel("settings/sign-ins", blocks)])
}

/// When a sign-in was made, last used and works until, in one sentence each.
fn facts(sign_in: &SignIn, now: f64) -> String {
    let used = sign_in.last_used_at.map_or_else(|| "Not used yet.".to_owned(), |at| format!("Last used {}.", ago(at, now)));
    format!("Signed in {}. {used} Expires {}.", ago(sign_in.created_at, now), day(sign_in.expires_at, now))
}

fn sign_in_row(settings: &Settings, sign_in: &SignIn) -> El {
    let key = format!("settings/sign-in/{}", sign_in.sign_in_id);
    let asking = settings.you.revoking.as_deref() == Some(sign_in.sign_in_id.as_str());
    let mut top = row().w_full().gap(8.0).center_y().child(
        col()
            .grow(1.0)
            .min_w(0.0)
            .gap(2.0)
            .child(text(sign_in.name.as_str()).font(STRONG.mono()).color(color(TEXT)).truncate())
            .child(hint(&facts(sign_in, settings.now_ms)).key(format!("{key}/facts")))
            .child(text(format!("Token starting {}", sign_in.prefix)).font(BODY).color(color(MUTED))),
    );
    if !asking {
        let id = sign_in.sign_in_id.clone();
        top = top.child(button(&format!("{key}/revoke"), "Revoke", false).on_press(move |s: &mut Shell| {
            s.settings.you.revoking = Some(id.clone());
        }));
    }
    let mut line = block().key(key.clone()).child(top);
    if asking {
        let id = sign_in.sign_in_id.clone();
        line = line.child(super::asking(&key, vec![
            warn(
                &format!("{key}/ask"),
                &format!("Sign out {}'s command line? It stops working at once, and the runs its sessions joined end.", sign_in.name),
            ),
            actions(&format!("{key}/confirm"), vec![
                button(&format!("{key}/revoke/confirm"), "Revoke", true).on_press(move |s: &mut Shell| {
                    s.settings.you.revoking = None;
                    call_account(s, "people.revokeSignIn", arg("signInId", id.as_str()));
                }),
                button(&format!("{key}/revoke/cancel"), "Cancel", false).on_press(|s: &mut Shell| s.settings.you.revoking = None),
            ]),
        ], |s: &mut Shell| s.settings.you.revoking = None));
    }
    line
}

pub(super) fn diagnostics(s: &Shell) -> El {
    let summary = summary(s);
    let copied = if crate::shell::confirming(s, "settings/diagnostics/copy") { "Copied" } else { "Copy diagnostics" };
    page("Diagnostics", None, vec![panel("settings/diagnostics", vec![block()
        .child(label("Logs"))
        .child(hint("Never includes messages, terminal output, names, tokens, or file contents."))
        .child(actions("settings/diagnostics/actions", vec![
            steady_button("settings/diagnostics/copy", &["Copy diagnostics", "Copied"], copied, false).on_press_tx(
                move |s: &mut Shell, tx| {
                    tx.copy(summary.clone());
                    crate::shell::confirm(s, tx, "settings/diagnostics/copy");
                },
            ),
        ]))
        .child(hint("Copies the app version, system info, and whether the app reaches the room."))
        .child(hint("Logs aren't available in this build."))])])
}

/// What Copy diagnostics copies: plain text, with nothing of the person's in it.
fn summary(s: &Shell) -> String {
    let room = if s.room.is_some() { "signed in" } else { "not signed in" };
    format!(
        "Uplink Room diagnostics\nApp {}, {} {}\nRoom: {room}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}

#[cfg(test)]
mod tests {
    use super::super::Section;
    use super::super::tests::{app, settle, shown_text};

    #[test]
    fn revoking_a_sign_in_asks_once_more_in_place() {
        let mut rt = app(Section::CommandLine);
        rt.click("settings/sign-in/si-laptop/revoke");
        settle(&mut rt);
        assert_eq!(
            shown_text(&rt, "settings/sign-in/si-laptop/ask"),
            "Sign out work laptop's command line? It stops working at once, and the runs its sessions joined end."
        );
        assert!(rt.presented("settings/sign-in/si-laptop/revoke").is_none());
        rt.click("settings/sign-in/si-laptop/revoke/cancel");
        settle(&mut rt);
        assert!(rt.presented("settings/sign-in/si-laptop/ask").is_none());
    }

    #[test]
    fn banners_turn_off_with_their_text_switch_and_say_what_stops_them() {
        let mut rt = app(Section::Notifications);
        assert!(rt.presented("settings/notifications/text").is_some());
        assert!(rt.presented("settings/notifications/banners/state").is_none());
        rt.click("settings/notifications/text/off");
        settle(&mut rt);
        assert!(!rt.state.notify.shown_prefs().show_text);
        rt.update(|s, _| s.notify.permission = Some(rune_notify::Permission::Denied));
        settle(&mut rt);
        assert!(shown_text(&rt, "settings/notifications/banners/state").starts_with("Banners from Uplink Room are turned off in "));
        rt.update(|s, _| {
            s.notify.permission = Some(rune_notify::Permission::Allowed);
            crate::sounds::change(s, |p| p.paused = true);
        });
        settle(&mut rt);
        assert_eq!(shown_text(&rt, "settings/notifications/banners/state"), "Banners are quiet while sounds are paused.");
        rt.click("settings/notifications/banners/off");
        settle(&mut rt);
        assert!(!rt.state.notify.shown_prefs().banners);
        assert!(rt.presented("settings/notifications/text").is_none());
        assert!(rt.presented("settings/notifications/banners/state").is_none());
    }

    #[test]
    fn the_email_line_says_where_emails_go_or_that_there_is_no_address() {
        let mut rt = app(Section::Notifications);
        assert_eq!(shown_text(&rt, "settings/notifications/email/to"), "Sent to julio@example.com.");
        rt.update(|s, _| s.settings.you.email = serde_json::from_value(serde_json::json!({ "email": null, "joined": "on" })).ok());
        settle(&mut rt);
        assert_eq!(shown_text(&rt, "settings/notifications/email/to"), "No email address on your account.");
    }
}
