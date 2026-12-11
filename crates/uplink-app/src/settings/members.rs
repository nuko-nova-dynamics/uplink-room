//! Settings, Members: everyone in the team with their kind and role, which an admin changes or
//! removes them from; the invites nobody has accepted yet, to copy, resend or revoke; inviting
//! someone by email; and the team's invite reminders (views/settings/Members.tsx).

use rune::{El, TextEdit, col, row, text};
use serde::Deserialize;
use serde_json::Value;

use super::{
    Settings, actions, arg, block, call, check, day, field, hint, label, on_off, page, panel, secret, tag, warn,
};
use crate::chat::face;
use crate::look::{BODY, MUTED, TEXT, color};
use crate::people::button;
use crate::shell::Shell;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Member {
    pub member_id: String,
    pub name: String,
    pub kind: String,
    pub role: String,
    pub added_by: Option<Named>,
    /// For an agent, the id its keys, webhook and endpoint go by.
    pub agent_id: Option<String>,
    /// For an agent, how the room reaches it.
    pub reach: Option<String>,
}

#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Named {
    pub member_id: String,
    pub name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Invite {
    invite_id: String,
    email: String,
    role: String,
    invited_at: f64,
    invited_by: Option<Named>,
    expires_at: Option<f64>,
    can_copy_link: bool,
    email_state: Option<EmailState>,
    send_email: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EmailState {
    kind: String,
    status: String,
    error: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TeamSettings {
    invite_reminders: String,
}

#[derive(Default)]
pub(crate) struct Page {
    pub invites: Option<Vec<Invite>>,
    pub team_settings: Option<TeamSettings>,
    /// The invite being written, or the one just made.
    pub inviting: Option<Inviting>,
    /// The member a Remove waits on once more.
    pub removing: Option<String>,
    /// The invite a Revoke waits on once more.
    pub revoking: Option<String>,
    /// A link and token the room just gave for an invite, shown once.
    pub made: Option<Made>,
}

#[derive(Default)]
pub(crate) struct Inviting {
    pub email: TextEdit,
    pub admin: bool,
    /// Whether the room emails them the link (on unless unticked).
    pub keep_link: bool,
    pub(super) busy: bool,
}

/// A new link and token to hand out, from `invites.create`, `invites.link`, `invites.regenerate`
/// or `invites.resend`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Made {
    pub url: String,
    pub token: String,
    pub expires_at: Option<f64>,
    #[serde(default)]
    pub emailed: bool,
    #[serde(skip)]
    pub email: String,
    /// The token before this one stopped working.
    #[serde(skip)]
    pub replaced: bool,
}

pub(super) fn view(s: &Shell) -> El {
    let settings = &s.settings;
    let admin = settings.admin();
    let mut invite = button("settings/members/invite", "Invite someone", true);
    if admin {
        invite = invite.on_press(open_invite);
    } else {
        invite = invite.disabled(true);
    }
    let mut children = Vec::new();
    if let Some(made) = &settings.members_page.made {
        children.push(made_panel(s, made));
    } else if let Some(inviting) = &settings.members_page.inviting {
        children.push(invite_form(inviting));
    }
    let team = s.teams.get(s.team).map_or("", |t| t.name.as_str());
    match &settings.members {
        Some(members) => {
            let rows = members.iter().map(|m| member_row(settings, m, admin, team)).collect();
            children.push(panel("settings/members/list", rows));
        }
        None => children.push(hint("Reading the team's members\u{2026}").key("settings/members/loading")),
    }
    if !admin {
        children.push(hint("Only admins can manage members and invites."));
    }
    let waiting = settings.members_page.invites.iter().flatten().map(|i| invite_row(settings, i, admin)).collect::<Vec<_>>();
    if !waiting.is_empty() {
        children.push(label("Waiting invites"));
        children.push(panel("settings/members/invites", waiting));
    }
    children.push(reminders(settings, admin));
    page("Members", Some(invite), children)
}

fn member_row(settings: &Settings, m: &Member, admin: bool, team: &str) -> El {
    let you = settings.me.as_deref() == Some(m.member_id.as_str());
    let kind = match (&m.kind[..], &m.added_by) {
        ("agent", Some(by)) => format!("Agent, added by {}", by.name),
        ("agent", None) => "Agent".to_owned(),
        _ => "Person".to_owned(),
    };
    let key = format!("settings/member/{}", m.member_id);
    let name = if you { format!("{} (you)", m.name) } else { m.name.clone() };
    let mut line = row()
        .w_full()
        .gap(12.0)
        .center_y()
        .child(face(&m.member_id, &m.name, 24.0))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(text(name).key(format!("{key}/name")).font(BODY).color(color(TEXT)).truncate())
                .child(text(kind).font(crate::look::SMALL).color(color(MUTED))),
        );
    let admin_role = m.role == "admin";
    if admin {
        let (id, next) = (m.member_id.clone(), if admin_role { "member" } else { "admin" });
        line = line.child(
            button(&format!("{key}/role"), if admin_role { "Admin" } else { "Member" }, false)
                .label(format!("Role of {}: {}. Make {}", m.name, if admin_role { "admin" } else { "member" }, next))
                .on_press(move |s: &mut Shell| set_role(s, &id, next)),
        );
        if !you {
            let id = m.member_id.clone();
            line = line.child(
                button(&format!("{key}/remove"), "Remove", false).on_press(move |s: &mut Shell| {
                    s.settings.members_page.removing = Some(id.clone());
                }),
            );
        }
    } else {
        line = line.child(tag(if admin_role { "Admin" } else { "Member" }));
    }
    let mut row_block = block().key(key.clone()).child(line);
    if settings.members_page.removing.as_deref() == Some(m.member_id.as_str()) {
        let said = if m.kind == "person" {
            format!("Remove {}? They lose access to {team}, and agents they added stop.", m.name)
        } else {
            format!("Remove {}? It loses access to {team}.", m.name)
        };
        let id = m.member_id.clone();
        row_block = row_block.child(warn(&format!("{key}/ask"), &said)).child(actions(&format!("{key}/confirm"), vec![
            button(&format!("{key}/remove/confirm"), "Remove", true).on_press(move |s: &mut Shell| remove(s, &id)),
            button(&format!("{key}/remove/cancel"), "Cancel", false).on_press(|s: &mut Shell| s.settings.members_page.removing = None),
        ]));
    }
    row_block
}

fn set_role(s: &mut Shell, member: &str, role: &str) {
    let mut args = arg("memberId", member);
    args.insert("role".into(), Value::String(role.into()));
    call(s, "members.setRole", args, |_, _| {});
}

/// Removes a member (`members.remove`); the list drops them as the room answers.
fn remove(s: &mut Shell, member: &str) {
    s.settings.members_page.removing = None;
    call(s, "members.remove", arg("memberId", member), |_, _| {});
}

fn invite_row(settings: &Settings, invite: &Invite, admin: bool) -> El {
    let key = format!("settings/invite/{}", invite.invite_id);
    let expired = invite.expires_at.is_some_and(|at| at <= settings.now_ms);
    let expiry = match invite.expires_at {
        None => "Doesn't expire".to_owned(),
        Some(at) if expired => format!("Expired {}", day(at, settings.now_ms)),
        Some(at) => format!("Expires {}", day(at, settings.now_ms)),
    };
    let by = invite.invited_by.as_ref().map_or("someone who left", |by| by.name.as_str());
    let mut lines = vec![format!("Invited by {by}, {}", day(invite.invited_at, settings.now_ms)), expiry];
    lines.extend(email_line(invite));
    let mut content = block()
        .key(key.clone())
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(text(invite.email.as_str()).font(BODY).color(color(TEXT)).truncate().grow(1.0).min_w(0.0))
                .child(tag(if invite.role == "admin" { "Admin" } else { "Member" })),
        )
        .child(hint(&lines.join(". ")).key(format!("{key}/meta")));
    if admin {
        let mut buttons = Vec::new();
        if invite.can_copy_link && !expired {
            let id = invite.invite_id.clone();
            let email = invite.email.clone();
            buttons.push(button(&format!("{key}/link"), "Show link", false).on_press(move |s: &mut Shell| {
                show_link(s, &id, &email, "invites.link", false);
            }));
        }
        let (id, email) = (invite.invite_id.clone(), invite.email.clone());
        buttons.push(button(&format!("{key}/resend"), "Resend email", false).on_press(move |s: &mut Shell| {
            show_link(s, &id, &email, "invites.resend", true);
        }));
        let (id, email) = (invite.invite_id.clone(), invite.email.clone());
        buttons.push(button(&format!("{key}/regenerate"), "Regenerate token", false).on_press(move |s: &mut Shell| {
            show_link(s, &id, &email, "invites.regenerate", true);
        }));
        let id = invite.invite_id.clone();
        buttons.push(button(&format!("{key}/revoke"), "Revoke", false).on_press(move |s: &mut Shell| {
            s.settings.members_page.revoking = Some(id.clone());
        }));
        content = content.child(actions(&format!("{key}/actions"), buttons));
        if settings.members_page.revoking.as_deref() == Some(invite.invite_id.as_str()) {
            let id = invite.invite_id.clone();
            content = content
                .child(warn(&format!("{key}/ask"), &format!("Revoke the invite to {}? Its link and token stop working at once.", invite.email)))
                .child(actions(&format!("{key}/confirm"), vec![
                    button(&format!("{key}/revoke/confirm"), "Revoke invite", true).on_press(move |s: &mut Shell| {
                        s.settings.members_page.revoking = None;
                        call(s, "invites.revoke", arg("inviteId", id.as_str()), |_, _| {});
                    }),
                    button(&format!("{key}/revoke/cancel"), "Cancel", false).on_press(|s: &mut Shell| s.settings.members_page.revoking = None),
                ]));
        }
    }
    content
}

/// Where the invite's latest email stands, or none when it wasn't to be emailed.
fn email_line(invite: &Invite) -> Option<String> {
    let Some(state) = &invite.email_state else {
        return Some(if invite.send_email { "No email sent" } else { "Not emailed: send the link yourself" }.to_owned());
    };
    let what = if state.kind == "reminder" { "Reminder" } else { "Email" };
    let error = state.error.as_deref();
    Some(match state.status.as_str() {
        "sent" => format!("{what} sent"),
        "failed" => format!("{what} failed: {}", error.unwrap_or("unknown error")),
        "skipped" => format!("{what} not sent: {}", error.unwrap_or("it no longer applied")),
        _ => match error {
            Some(error) => format!("Sending the {} again after an error: {error}", what.to_lowercase()),
            None => format!("Sending the {}", what.to_lowercase()),
        },
    })
}

/// Asks the room for an invite's link: the one it has (`invites.link`), or a new token that
/// replaces it (`invites.resend`, `invites.regenerate`). It shows once, at the top.
fn show_link(s: &mut Shell, invite: &str, email: &str, function: &'static str, replaced: bool) {
    let email = email.to_owned();
    call(s, function, arg("inviteId", invite), move |s, value| made(s, value, email, replaced));
}

fn made(s: &mut Shell, value: Value, email: String, replaced: bool) {
    match serde_json::from_value::<Made>(value) {
        Ok(made) => {
            s.settings.members_page.inviting = None;
            s.settings.members_page.made = Some(Made { email, replaced, ..made });
        }
        Err(problem) => s.settings.problem = Some(problem.to_string()),
    }
}

fn open_invite(s: &mut Shell) {
    let mut email = TextEdit::new("");
    email.focused = true;
    s.settings.members_page.made = None;
    s.settings.members_page.inviting = Some(Inviting { email, ..Inviting::default() });
}

fn invite_form(inviting: &Inviting) -> El {
    let mut send = button("settings/invite/send", if inviting.keep_link { "Create invite" } else { "Send invite" }, true);
    if !inviting.email.text.trim().is_empty() && !inviting.busy {
        send = send.on_press(send_invite);
    }
    let role = |admin: bool| {
        let said = if admin { "Admin" } else { "Member" };
        button(&format!("settings/invite/{}", said.to_lowercase()), said, inviting.admin == admin)
            .role("radio")
            .checked(inviting.admin == admin)
            .on_press(move |s: &mut Shell| {
                if let Some(inviting) = &mut s.settings.members_page.inviting {
                    inviting.admin = admin;
                }
            })
    };
    panel("settings/invite", vec![
        block()
            .child(label("Invite someone"))
            .child(field(&inviting.email, "settings/invite/email", "Email", "name@example.com", |s| {
                &mut s.settings.members_page.inviting.as_mut().expect("the invite is open").email
            }, Some(send_invite)))
            .child(row().role("radiogroup").label("Role").gap(8.0).child(role(false)).child(role(true)))
            .child(
                check("settings/invite/email-them".into(), "Email them the invite", None, !inviting.keep_link).on_press(|s: &mut Shell| {
                    if let Some(inviting) = &mut s.settings.members_page.inviting {
                        inviting.keep_link = !inviting.keep_link;
                    }
                }),
            )
            .child(hint("Single-use link, valid for 7 days."))
            .child(actions("settings/invite/actions", vec![
                send,
                button("settings/invite/cancel", "Cancel", false).on_press(|s: &mut Shell| s.settings.members_page.inviting = None),
            ])),
    ])
}

/// Invites the email written (`invites.create`); its link and token show once it's made.
fn send_invite(s: &mut Shell) {
    let Some(inviting) = &mut s.settings.members_page.inviting else { return };
    let email = inviting.email.text.trim().to_lowercase();
    if email.is_empty() || inviting.busy {
        return;
    }
    inviting.busy = true;
    let mut args = arg("email", email.as_str());
    args.insert("role".into(), Value::String(if inviting.admin { "admin" } else { "member" }.into()));
    args.insert("sendEmail".into(), Value::Bool(!inviting.keep_link));
    call(s, "invites.create", args, move |s, value| made(s, value, email, false));
}

/// The link and token of an invite just made or replaced, with Copy buttons, shown until Done.
fn made_panel(s: &Shell, made: &Made) -> El {
    let team = s.teams.get(s.team).map_or("the team", |t| t.name.as_str());
    let mut said = if made.emailed {
        format!("Emailing {} an invite to {team}.", made.email)
    } else {
        format!("Send {} this link to join {team}.", made.email)
    };
    if made.replaced {
        said.push_str(" The previous token no longer works.");
    }
    if let Some(at) = made.expires_at {
        said.push_str(&format!(" Single-use, expires {}.", day(at, s.settings.now_ms)));
    }
    panel("settings/invite/made", vec![
        block()
            .child(text(said).key("settings/invite/made/said").font(BODY).color(color(TEXT)).wrap().w_full())
            .child(secret("settings/invite/link", &made.url, "Copy link"))
            .child(secret("settings/invite/token", &made.token, "Copy token"))
            .child(hint("If the link doesn't open the app, they can paste the token when joining."))
            .child(actions("settings/invite/made/actions", vec![
                button("settings/invite/done", "Done", false).on_press(|s: &mut Shell| s.settings.members_page.made = None),
            ])),
    ])
}

/// The team's invite reminders: one email 3 days in, for invites nobody accepted.
fn reminders(settings: &Settings, admin: bool) -> El {
    let on = settings.members_page.team_settings.as_ref().is_none_or(|t| t.invite_reminders == "on");
    let set: Option<fn(&mut Shell, bool)> = (admin && settings.members_page.team_settings.is_some()).then_some(|s: &mut Shell, on: bool| {
        let value = if on { "on" } else { "off" };
        call(s, "teams.setInviteReminders", arg("inviteReminders", value), |_, _| {});
    });
    let mut said = "Sends one reminder email after 3 days if an invite isn't accepted.".to_owned();
    if !admin {
        said.push_str(" Only admins can change this.");
    }
    panel("settings/members/reminders", vec![
        block().child(label("Invite reminders")).child(on_off("settings/members/reminders/switch", "Invite reminders", on, set)).child(hint(&said)),
    ])
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::Section;
    use super::super::tests::{app, settle, shown_text};

    #[test]
    fn removing_a_member_asks_once_more() {
        let mut rt = app(Section::Members);
        assert!(rt.presented("settings/member/mjulio0001/remove").is_none(), "you can't remove yourself");
        rt.click("settings/member/mmaria0001/remove");
        settle(&mut rt);
        assert_eq!(
            shown_text(&rt, "settings/member/mmaria0001/ask"),
            "Remove Maria? They lose access to Nuko Nova, and agents they added stop."
        );
        rt.click("settings/member/mmaria0001/remove/cancel");
        settle(&mut rt);
        assert!(rt.presented("settings/member/mmaria0001/ask").is_none());
    }

    #[test]
    fn a_member_who_isnt_an_admin_sees_roles_but_cant_change_them() {
        let mut rt = app(Section::Members);
        rt.update(|s, _| {
            let mut members = crate::sample::members();
            members[0]["role"] = json!("member");
            s.settings.members = serde_json::from_value(members).ok();
        });
        settle(&mut rt);
        assert!(rt.presented("settings/member/mmaria0001/remove").is_none());
        assert!(rt.presented("settings/invite/mi-ana/revoke").is_none());
        assert!(rt.presented("settings/members/invite").is_some());
        rt.click("settings/members/invite");
        settle(&mut rt);
        assert!(rt.presented("settings/invite/email").is_none(), "only admins invite");
    }

    #[test]
    fn a_new_invites_link_and_token_show_once_with_copy_buttons() {
        let mut rt = app(Section::Members);
        rt.click("settings/members/invite");
        settle(&mut rt);
        assert!(rt.presented("settings/invite/email").is_some());
        rt.update(|s, _| {
            super::made(
                s,
                json!({ "inviteId": "mi-new", "token": "tok-1", "url": "https://room.example/join#tok-1", "expiresAt": null, "emailed": false }),
                "ana@example.com".into(),
                false,
            )
        });
        settle(&mut rt);
        assert!(rt.presented("settings/invite/email").is_none());
        assert_eq!(shown_text(&rt, "settings/invite/link/text"), "https://room.example/join#tok-1");
        assert!(rt.presented("settings/invite/token/copy").is_some());
        rt.click("settings/invite/done");
        settle(&mut rt);
        assert!(rt.presented("settings/invite/made").is_none());
        assert!(rt.state.settings.members_page.made.is_none(), "the token isn't kept once it's put away");
    }
}
