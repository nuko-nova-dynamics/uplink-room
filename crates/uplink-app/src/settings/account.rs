//! Settings, Account: who is signed in, signing this computer out, and leaving the team shown.
//! Signing out revokes this computer's sign-in as `uplink logout` does and changes nothing in your
//! teams; leaving a team is `members.leave`, which the room refuses for the team's only admin.

use rune::{El, row, text};

use super::{Section, Settings, actions, block, hint, label, page, panel, steady_button, warn};
use crate::look::{BODY, STRONG, TEXT, color};
use crate::people::button;
use crate::room::Answer;
use crate::shell::Shell;

#[derive(Default)]
pub(crate) struct Page {
    /// Sign out waits on one more press.
    pub signing_out: bool,
    /// Leave waits on one more press.
    pub leaving: bool,
    /// `members.leave` is on its way.
    pub leave_busy: bool,
}

pub(super) fn view(s: &Shell) -> El {
    let mut panels = vec![you(s)];
    if let Some(team) = s.teams.get(s.team) {
        panels.push(leave(&s.settings, &team.name));
    }
    page("Account", None, panels)
}

/// Who is signed in, and Sign out.
fn you(s: &Shell) -> El {
    let key = "settings/account/sign-out";
    let mut who = block()
        .child(label("Signed in as"))
        .child(text(s.account.name.as_str()).key("settings/account/name").font(STRONG).color(color(TEXT)));
    if let Some(email) = &s.account.email {
        who = who.child(text(email.as_str()).key("settings/account/email").font(BODY).color(color(TEXT)));
    }
    who = who.child(hint("This computer keeps your sign-in, and the uplink command line here uses it too."));
    if s.account.signing_out {
        who = who.child(row().child(steady_button(key, &["Sign out", "Signing out"], "Signing out", false)));
    } else if s.settings.account.signing_out {
        let sharing = if s.setup.sharing() { ", and this computer stops sharing with your team until you sign in again" } else { "" };
        let said = format!(
            "Sign out of Uplink Room on this computer? The uplink command line here signs out too, and you leave any call{sharing}. Nothing in your teams changes, and you can sign in again with any account."
        );
        who = who.child(super::asking(key, vec![
            warn(&format!("{key}/ask"), &said),
            actions(&format!("{key}/confirm"), vec![
                button(&format!("{key}/yes"), "Sign out", true).on_press(|s: &mut Shell| {
                    s.settings.account.signing_out = false;
                    crate::account::sign_out(s);
                }),
                button(&format!("{key}/cancel"), "Cancel", false).on_press(|s: &mut Shell| s.settings.account.signing_out = false),
            ]),
        ], |s: &mut Shell| s.settings.account.signing_out = false));
    } else {
        who = who.child(row().child(button(key, "Sign out", false).on_press(|s: &mut Shell| s.settings.account.signing_out = true)));
    }
    panel("settings/account/you", vec![who])
}

/// Whether you're the team's only admin, so the room won't let you leave yet.
fn only_admin(settings: &Settings) -> bool {
    let admins = settings.members.iter().flatten().filter(|m| m.kind == "person" && m.role == "admin").count();
    settings.admin() && admins <= 1
}

/// Leave the team shown.
fn leave(settings: &Settings, team: &str) -> El {
    let key = "settings/account/leave";
    let mut line = block()
        .child(label(&format!("Leave {team}")))
        .child(hint(&format!(
            "You lose access to {team}'s channels, calls and work. Agents you added stop, personal machines you linked are unlinked and personal GitHub accounts you connected are disconnected. What you wrote stays."
        )));
    if settings.members.is_some() && only_admin(settings) {
        line = line
            .child(hint(&format!("You're {team}'s only admin. Make someone else an admin in Members, then leave.")).key(format!("{key}/only-admin")))
            .child(row().child(button(&format!("{key}/members"), "Open Members", false).on_press(|s: &mut Shell| super::go(s, Section::Members))));
    } else if settings.account.leave_busy {
        line = line.child(row().child(steady_button(key, &["Leave team", "Leaving"], "Leaving", false)));
    } else if settings.account.leaving {
        line = line.child(super::asking(key, vec![
            warn(&format!("{key}/ask"), &format!("Leave {team}? To come back, someone there has to invite you again.")),
            actions(&format!("{key}/confirm"), vec![
                button(&format!("{key}/yes"), &format!("Leave {team}"), true).on_press(confirm_leave),
                button(&format!("{key}/cancel"), "Cancel", false).on_press(|s: &mut Shell| s.settings.account.leaving = false),
            ]),
        ], |s: &mut Shell| s.settings.account.leaving = false));
    } else {
        let mut leave = button(key, "Leave team", false);
        if settings.members.is_some() {
            leave = leave.on_press(|s: &mut Shell| s.settings.account.leaving = true);
        } else {
            leave = leave.disabled(true);
        }
        line = line.child(row().child(leave));
    }
    panel("settings/account/team", vec![line])
}

/// Leaves the team shown (`members.leave`). The answer is taken whatever the window shows by then:
/// a team you left goes from the sidebar even if you closed Settings or moved to another team while
/// the room was busy.
fn confirm_leave(s: &mut Shell) {
    let (Some(room), Some(id)) = (&s.room, s.settings.team.clone()) else { return };
    let name = s.teams.iter().find(|t| t.id == id).map_or_else(|| "the team".to_owned(), |t| t.name.clone());
    s.settings.account.leaving = false;
    s.settings.account.leave_busy = true;
    s.settings.problem = None;
    room.call("members.leave", super::team_args(&id), move |s, tx, answer| {
        if answer.is_err() && s.settings.team.as_deref() == Some(id.as_str()) {
            // A refusal changes what the page says about the user's own press: it comes in softly.
            tx.animated();
        }
        left(s, &id, &name, answer);
    });
}

/// The room's answer to leaving: you're out and the app moves on, or why it refused (the team's
/// only admin, say) shows over the page, if Settings still shows that team.
pub(super) fn left(s: &mut Shell, team: &str, name: &str, answer: Answer) {
    let here = s.settings.team.as_deref() == Some(team);
    if here {
        s.settings.account.leave_busy = false;
    }
    match answer {
        Ok(_) => crate::account::left_team(s, team, name),
        Err(problem) if here => s.settings.refused(problem),
        Err(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime};
    use serde_json::json;

    use super::super::Section;
    use super::super::tests::{app, settle, shown_text};
    use crate::sample;
    use crate::shell::{Place, Shell, view};

    #[test]
    fn signing_out_asks_once_more_and_says_what_stays() {
        let mut rt = app(Section::Account);
        assert_eq!(shown_text(&rt, "settings/account/name"), "Julio");
        assert_eq!(shown_text(&rt, "settings/account/email"), "julio@example.com");
        rt.click("settings/account/sign-out");
        settle(&mut rt);
        let ask = shown_text(&rt, "settings/account/sign-out/ask");
        assert!(ask.starts_with("Sign out of Uplink Room on this computer?"), "{ask}");
        assert!(ask.contains("Nothing in your teams changes"), "{ask}");
        rt.click("settings/account/sign-out/cancel");
        settle(&mut rt);
        assert!(rt.presented("settings/account/sign-out/ask").is_none());
        assert!(rt.presented("settings/account/sign-out").is_some());
    }

    #[test]
    fn signed_out_forgets_the_account_but_keeps_this_computers_settings_and_shows_sign_in() {
        let mut rt = app(Section::Account);
        rt.update(|s, _| {
            crate::av::change(s, |p| p.mute_shortcut = true);
            s.desktop.notice = Some("kept".into());
            crate::account::signed_out(s, Some("The room didn't answer.".into()));
        });
        settle(&mut rt);
        let s = &mut rt.state;
        assert!(s.room.is_none() && s.teams.is_empty() && s.account.name.is_empty());
        assert!(s.settings.members.is_none(), "what the account's pages held is gone");
        assert!(!s.account.signing_out);
        assert!(crate::av::prefs(s).mute_shortcut, "this computer's audio settings stay");
        assert_eq!(s.desktop.notice.as_deref(), Some("kept"));
        assert!(rt.presented("setup/signed-out").is_some(), "the sign-in step says you signed out");
        assert!(crate::setup::problem(&rt.state).is_some_and(|p| p.contains("didn't answer")));
    }

    #[test]
    fn a_sign_out_that_didnt_run_keeps_you_signed_in_and_says_why() {
        let mut rt = app(Section::Account);
        rt.update(|s, _| {
            s.account.signing_out = true;
            crate::account::not_signed_out(s, "uplink isn't installed here: it isn't beside the app or on PATH.");
        });
        settle(&mut rt);
        assert_eq!(rt.state.teams.len(), 1, "nothing was forgotten");
        assert_eq!(rt.state.account.name, "Julio");
        assert!(!rt.state.account.signing_out);
        assert!(rt.state.settings.problem.as_deref().is_some_and(|p| p.starts_with("Couldn't sign out: uplink isn't installed")));
        assert!(rt.presented("settings/account/sign-out").is_some(), "Sign out can be pressed again");
    }

    #[test]
    fn the_only_admin_is_told_to_make_another_admin_instead_of_leaving() {
        let rt = app(Section::Account);
        assert!(shown_text(&rt, "settings/account/leave/only-admin").starts_with("You're Nuko Nova's only admin."));
        assert!(rt.presented("settings/account/leave/members").is_some());
        assert!(rt.presented("settings/account/leave").is_none(), "no Leave button to press");
    }

    /// The sample team with Maria made an admin too, so Julio may leave.
    fn two_admins(names: &[&str]) -> Runtime<Shell> {
        let mut state = Shell::default();
        state.teams = sample::teams(names);
        super::super::show_sample(&mut state, Section::Account);
        let mut members = sample::members();
        for m in members.as_array_mut().into_iter().flatten().filter(|m| m["memberId"] == "mmaria0001") {
            m["role"] = json!("admin");
        }
        state.settings.members = serde_json::from_value(members).ok();
        let mut rt = Runtime::new(state, view, (1920.0, 2400.0), Env::new(true, 1.0));
        settle(&mut rt);
        rt
    }

    #[test]
    fn leaving_asks_naming_the_team_then_moves_to_the_next_team() {
        let mut rt = two_admins(&["Nuko Nova", "Side Project"]);
        assert!(rt.presented("settings/account/leave/only-admin").is_none());
        rt.click("settings/account/leave");
        settle(&mut rt);
        assert_eq!(shown_text(&rt, "settings/account/leave/ask"), "Leave Nuko Nova? To come back, someone there has to invite you again.");
        assert_eq!(shown_text(&rt, "settings/account/leave/yes"), "Leave Nuko Nova");
        let team = rt.state.teams[0].id.clone();
        rt.update(move |s, _| super::left(s, &team, "Nuko Nova", Ok(serde_json::Value::Null)));
        settle(&mut rt);
        let s = &rt.state;
        assert_eq!(s.teams.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["Side Project"]);
        assert_eq!(s.team, 0);
        assert!(s.place == Place::Inbox);
        assert_eq!(s.desktop.notice.as_deref(), Some("You left Nuko Nova."));
    }

    #[test]
    fn leaving_your_last_team_opens_the_setups_team_step() {
        let mut rt = two_admins(&["Nuko Nova"]);
        let team = rt.state.teams[0].id.clone();
        rt.update(move |s, _| super::left(s, &team, "Nuko Nova", Ok(serde_json::Value::Null)));
        settle(&mut rt);
        assert!(rt.state.teams.is_empty());
        assert!(rt.presented("setup/team/name").is_some(), "the setup asks you to make or join a team");
    }

    #[test]
    fn a_refused_leave_shows_why_and_keeps_the_team() {
        let mut rt = two_admins(&["Nuko Nova"]);
        let team = rt.state.teams[0].id.clone();
        let refusal = "You're this team's only admin, so you can't leave it yet. Make someone else an admin in Settings, Members, then leave.";
        rt.update(move |s, _| {
            s.settings.account.leave_busy = true;
            super::left(s, &team, "Nuko Nova", Err(refusal.into()));
        });
        settle(&mut rt);
        assert_eq!(rt.state.teams.len(), 1);
        assert!(rt.state.place == Place::Settings);
        assert!(rt.state.settings.problem.as_deref().is_some_and(|p| p.contains("only admin")));
        assert!(rt.presented("settings/account/leave").is_some(), "Leave team can be pressed again");
    }

    #[test]
    fn a_leave_that_lands_after_moving_to_another_team_still_drops_the_team() {
        let mut rt = two_admins(&["Nuko Nova", "Side Project"]);
        let (left_id, other) = (rt.state.teams[0].id.clone(), rt.state.teams[1].id.clone());
        rt.update(move |s, _| {
            s.open_team(1);
            s.settings.team = Some(other);
            super::left(s, &left_id, "Nuko Nova", Ok(serde_json::Value::Null));
        });
        settle(&mut rt);
        let s = &rt.state;
        assert_eq!(s.teams.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["Side Project"]);
        assert_eq!(s.team_id(), s.teams.first().map(|t| t.id.as_str()), "the team you moved to stays shown");
        assert_eq!(s.desktop.notice.as_deref(), Some("You left Nuko Nova."));
    }
}
