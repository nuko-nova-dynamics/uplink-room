//! The setup's dialog (views/Setup.tsx): an agent's face on the left, the step on the right, and
//! under it the dots, Back, Skip for now and the step's own button. It covers the window, so the
//! shell behind it can't be used meanwhile.

use rune::{El, Icon, TextStyle, Transition, col, el, icon, row, text};

use super::{Link, Outcome, Permission, Preview, Setup, Shell, Status, Step, TOOLS, Tool, Tried, Turn};
use crate::cat::{self, Cat, Eyes};
use crate::icons;
use crate::look::{BODY, FAINT, GROUND, LINE, MUTED, SIDEBAR, SMALL, SPEAK, STRONG, TEXT, WAIT, color, motion};
use crate::people::button;
use crate::pop::field;
use crate::settings::steady_button;

/// `.ob-main h2`.
const HEADING: TextStyle = TextStyle::new(20.0, 600.0).lh(28.0);
/// `.ob-main > p`.
const LEAD: TextStyle = TextStyle::new(15.0, 400.0).lh(22.0);

/// The setup over the whole window, while it's open.
pub fn overlay(s: &Shell) -> Option<El> {
    let setup = &s.setup;
    let step = setup.step?;
    let team = s.teams.get(s.team).map_or("your team", |team| team.name.as_str());
    let (heading, mut body) = match step {
        Step::SignIn => sign_in(setup),
        Step::Team => team_step(setup),
        Step::Join => join_step(setup, crate::inbox::wall_ms()),
        Step::Welcome => welcome(setup, team),
        Step::Permissions => permissions(setup),
        Step::Machine => machine(setup),
        Step::Agents => agents(setup),
        Step::Done => done(setup),
    };
    if let Some(problem) = &setup.problem {
        body.push(
            note("setup/problem", &icons::ALERT, problem, WAIT)
                .key("setup/problem/line")
                .transition(motion::reveal())
                .transition_motion(motion::REVEAL_IN, motion::REVEAL_OUT),
        );
    }
    let checking = match step {
        Step::Machine => setup.link == Link::Checking,
        Step::Join => setup.problem.is_none() && setup.joining.as_ref().is_some_and(|j| j.preview.is_none()),
        _ => false,
    };
    let eyes = if setup.busy || checking { Eyes::Working } else { Eyes::Idle };
    let face = col()
        .key("setup/face")
        .w(236.0)
        .center()
        .fill(color(SIDEBAR))
        .border_sides([0.0, 1.0, 0.0, 0.0], color(LINE))
        .child(cat::face(Cat::Note, eyes, 120.0));
    // The step's heading and body, keyed by the step: a new step replaces the old in place and
    // comes in from the side you went, Continue from the right and Back from the left.
    let enter = match setup.turn {
        // All set's lines come in one after another on their own. Rune plays a child's entrance
        // only when its new parent has none of its own, so this step's box shows whole at once.
        _ if step == Step::Done => Transition::none(),
        Turn::Opened => Transition::none(),
        Turn::Forward => Transition::offset(16.0, 0.0).combined(Transition::opacity()),
        Turn::Back => Transition::offset(-16.0, 0.0).combined(Transition::opacity()),
    };
    let shown = col()
        .key(format!("setup/step/{step:?}"))
        .w_full()
        .gap(12.0)
        // The old step goes the frame the new one comes, so the two never show on top of each other.
        .transition(Transition::asymmetric(enter, Transition::none()))
        .transition_motion(motion::REVEAL_IN, rune::Spring::NONE)
        .child(text(heading.as_str()).key("setup/title").font(HEADING).color(color(TEXT)).wrap().w_full())
        .children(body);
    let main = col()
        .key("setup/main")
        .grow(1.0)
        .min_w(0.0)
        .pt(30.0)
        .px(30.0)
        .pb(22.0)
        .gap(12.0)
        .child(shown)
        .child(nav(setup, step, !s.teams.is_empty()));
    let mut dialog = row()
        .key("setup/dialog")
        .role("dialog")
        .label(heading.as_str())
        .w_full()
        .max_w(820.0)
        .min_h(384.0)
        .radius(16.0)
        .clip_rounded(16.0)
        .fill(color(GROUND))
        .border(1.0, color(LINE))
        // A dialog grows a little from its centre, and its height follows each step's on one
        // spring.
        .transition(motion::dialog())
        .transition_motion(motion::DIALOG_IN, motion::DIALOG_OUT)
        .motion(motion::LAYOUT)
        .child(face)
        .child(main);
    // Signing in and a team come before anything else can open; an invite closes with Escape
    // once you have a team, and the first-run setup closes with it, as skipping the rest of it.
    dialog = match step {
        Step::SignIn | Step::Team => dialog.modal_trap(),
        Step::Join if s.teams.is_empty() => dialog.modal_trap(),
        Step::Join => dialog.modal(false, super::put_invite_away),
        _ => dialog.modal(false, super::finish),
    };
    Some(
        el().key("setup")
            .transition(Transition::opacity())
            .transition_motion(motion::SCRIM_IN, motion::SCRIM_OUT)
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .padding(24.0)
            .center()
            .fill(color(GROUND).alpha(0.7))
            .child(dialog),
    )
}

/// `.ob-main > p`.
fn lead(key: &str, said: &str) -> El {
    text(said).key(key.to_owned()).font(LEAD).color(color(MUTED)).wrap().w_full()
}

/// A line with an icon before it: a summary line, a warning, or a problem.
fn note(key: &str, glyph: &'static Icon, said: &str, tint: u32) -> El {
    row()
        .w_full()
        .gap(8.0)
        .child(icon(glyph, 16.0).color(color(tint)).mt(2.0))
        .child(text(said).key(key.to_owned()).font(BODY).color(color(TEXT)).wrap().grow(1.0).min_w(0.0))
}

/// One of a few lines that come in one after another, `i`th of them, as the moments that end a
/// setup do: the whole stagger stays under 300 ms.
fn staggered(line: El, i: usize) -> El {
    line.transition(Transition::asymmetric(Transition::offset(0.0, 6.0).combined(Transition::opacity()), Transition::opacity()))
        .transition_motion(motion::REVEAL_IN, motion::REVEAL_OUT)
        .enter_delay(i as f32 * motion::STAGGER)
}

/// `.label` over a field.
fn label(said: &str) -> El {
    text(said).font(STRONG).color(color(TEXT))
}

fn hint(said: &str) -> El {
    text(said).font(SMALL).color(color(FAINT)).wrap().w_full()
}

/// One row of a list of things to allow or add: its icon, what it is and a line on it, its state,
/// and the one thing to do about it (`.setup-perm`).
fn item(key: &str, glyph: &'static Icon, name: &str, line: &str, state: Option<El>, act: Option<El>) -> El {
    row()
        .key(key.to_owned())
        .w_full()
        .py(10.0)
        .gap(12.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], color(LINE))
        .child(
            el().size(32.0, 32.0)
                .center()
                .radius(8.0)
                .fill(color(SIDEBAR))
                .child(icon(glyph, 18.0).color(color(TEXT))),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(text(name).font(STRONG).color(color(TEXT)))
                .child(text(line).key(format!("{key}/line")).font(SMALL).color(color(MUTED)).wrap().w_full()),
        )
        .children(state)
        .children(act)
}

/// A state beside a row: a check or a cross for the plain answers, words for the rest.
fn state(key: &str, said: &str, glyph: Option<&'static Icon>, tint: u32) -> El {
    row()
        .gap(4.0)
        .center_y()
        .children(glyph.map(|glyph| icon(glyph, 14.0).color(color(tint))))
        .child(text(said).key(key.to_owned()).font(SMALL).color(color(tint)))
}

fn sign_in(setup: &Setup) -> (String, Vec<El>) {
    let mut body = vec![lead(
        "setup/lead",
        "I'll open your browser to sign in. This computer keeps the sign-in, so the uplink command line uses it too.",
    )];
    if setup.busy {
        body.push(hint("Finish signing in in your browser, then come back here."));
    } else if setup.signed_out {
        body.push(hint("You're signed out. Sign in with any account. If your browser signs you straight back in, sign out of Uplink Room there first to use another.").key("setup/signed-out"));
    }
    ("Sign in to Uplink Room".into(), body)
}

fn team_step(setup: &Setup) -> (String, Vec<El>) {
    let creating = setup.busy && setup.tried == Some(Tried::Create);
    let said = if creating {
        "Creating"
    } else if setup.problem.is_some() && setup.tried == Some(Tried::Create) {
        "Try again"
    } else {
        "Create"
    };
    let mut create = steady_button("setup/team/create", &["Create", "Creating", "Try again"], said, true);
    // Dimmed while it can't be pressed: a bright Create over an empty name did nothing.
    if !setup.busy && !setup.team_name.text.trim().is_empty() {
        create = create.on_press(super::create_team);
    } else {
        create = create.disabled(true).opacity(0.5);
    }
    let mut join = button("setup/team/join", "Continue", false);
    if !setup.busy && !setup.invite.text.trim().is_empty() {
        join = join.on_press(super::paste_invite);
    } else {
        join = join.disabled(true).opacity(0.5);
    }
    let body = vec![
        lead("setup/lead", "Teams add channels, calls, projects and shared agents. Pairs work without a team."),
        label("Create a team"),
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(el().grow(1.0).min_w(0.0).child(field(
                &setup.team_name,
                "setup/team/name",
                "Team name",
                "Team name",
                |s| &mut s.setup.team_name,
                Some(super::create_team),
            )))
            .child(create),
        hint("You'll be its first admin. It starts with a #general channel."),
        label("Join a team"),
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(el().grow(1.0).min_w(0.0).child(field(
                &setup.invite,
                "setup/team/invite",
                "Invite link or code",
                "Paste the link or code from your invite",
                |s| &mut s.setup.invite,
                Some(super::paste_invite),
            )))
            .child(join),
        hint("The link is in your invite email. Whoever invited you can send the code instead."),
    ];
    ("Make or join a team".into(), body)
}

/// What an invite joins (the Electron app's Join dialog): the team and who invited you, or why
/// it can't be used and what to do about that.
fn join_step(setup: &Setup, now_ms: f64) -> (String, Vec<El>) {
    let Some(preview) = setup.joining.as_ref().and_then(|j| j.preview.as_ref()) else {
        let said = if setup.problem.is_some() { "Check your connection, then try again." } else { "Checking the invite…" };
        return ("Join a team".into(), vec![lead("setup/lead", said)]);
    };
    let team = preview.team_name.as_str();
    let from = preview.inviter_name.as_deref().unwrap_or("whoever invited you");
    if preview.state == "invalid" {
        return (
            "This invite doesn't work".into(),
            vec![lead(
                "setup/lead",
                "The link or code may be incomplete, or a newer invite replaced it. Ask whoever invited you for a new one.",
            )],
        );
    }
    if preview.already_member {
        return (format!("You're already in {team}"), vec![lead("setup/lead", "This invite stays unused.")]);
    }
    match preview.state.as_str() {
        "expired" => return ("This invite expired".into(), vec![lead("setup/lead", &format!("Ask {from} for a new invite to join {team}."))]),
        "used" => {
            return (
                "This invite was already used".into(),
                vec![lead("setup/lead", &format!("An invite works once. Ask {from} for a new one to join {team}."))],
            );
        }
        "revoked" => return ("This invite was revoked".into(), vec![lead("setup/lead", &format!("Ask {from} for a new invite to join {team}."))]),
        _ => {}
    }
    match preview.account.as_str() {
        "other" => {
            let you = preview.signed_in_as.as_deref().unwrap_or("another address");
            return (
                "This invite is for another account".into(),
                vec![
                    lead("setup/lead", &format!("It's for {}, and you're signed in as {you}.", preview.invite_for)),
                    hint(&format!("Sign in again with {} to join {team}. The invite waits here meanwhile.", preview.invite_for)),
                ],
            );
        }
        "unverified" => {
            return (
                "Sign in again to join".into(),
                vec![
                    lead("setup/lead", &format!("This invite to {team} is for {}, and this computer's sign-in doesn't show that address as verified.", preview.invite_for)),
                    hint("Sign in again with that address. The invite waits here meanwhile."),
                ],
            );
        }
        _ => {}
    }
    let role = if preview.role == "admin" { "an admin" } else { "a member" };
    let mut body = vec![lead("setup/lead", &format!("{from} invited you to join as {role}."))];
    if let Some(email) = &preview.email {
        body.push(note("setup/join/for", &icons::USERS, &format!("For {email}"), MUTED));
    }
    if let Some(at) = preview.expires_at {
        body.push(note("setup/join/expires", &icons::CALENDAR_CLOCK, &format!("Expires {}", crate::settings::day(at, now_ms)), MUTED));
    }
    body.push(hint("You'll see its channels, projects and agents. You can leave a team any time."));
    (format!("Join {team}?"), body)
}

/// The nav's buttons on the invite step: put it away, and the one thing to do next.
fn join_nav(setup: &Setup, has_teams: bool) -> Vec<El> {
    let away = if has_teams { "Not now" } else { "Back" };
    let mut buttons = vec![button("setup/join/away", away, false).on_press(super::put_invite_away)];
    let preview: Option<&Preview> = setup.joining.as_ref().and_then(|j| j.preview.as_ref());
    let primary = match preview {
        None if setup.problem.is_some() => Some(("Try again", Some(super::look_up as fn(&mut Shell)))),
        None => Some(("Checking", None)),
        Some(p) if p.state == "invalid" => None,
        Some(p) if p.already_member => Some(("Open the team", Some(super::open_invited_team as fn(&mut Shell)))),
        Some(p) if p.state != "valid" => None,
        Some(p) if p.account != "match" && setup.busy => Some(("Waiting for the browser", None)),
        Some(p) if p.account != "match" => Some(("Sign in again", Some(super::start_sign_in as fn(&mut Shell)))),
        Some(_) if setup.busy => Some(("Joining", None)),
        Some(_) if setup.problem.is_some() => Some(("Try again", Some(super::accept_invite as fn(&mut Shell)))),
        Some(_) => Some(("Join the team", Some(super::accept_invite as fn(&mut Shell)))),
    };
    if let Some((said, press)) = primary {
        // One width for every word it can say as the invite is checked and joined.
        let next = steady_button("setup/next", &JOIN_SAYS, said, true);
        buttons.push(match press {
            Some(press) => next.on_press(press),
            None => next.disabled(true).opacity(0.5),
        });
    }
    buttons
}

/// Everything the invite step's button can say.
const JOIN_SAYS: [&str; 7] =
    ["Try again", "Checking", "Open the team", "Waiting for the browser", "Sign in again", "Joining", "Join the team"];

fn welcome(setup: &Setup, team: &str) -> (String, Vec<El>) {
    let heading = match setup.first_name() {
        "" => "Hi.".to_owned(),
        first => format!("Hi {first}."),
    };
    let allow = format!("Allow what calls use on this {}", super::device());
    let plan = setup
        .steps()
        .into_iter()
        .filter_map(|step| match step {
            Step::Permissions => Some(("permissions", &icons::LOCK, allow.as_str())),
            Step::Machine => Some(("machine", &icons::COMPUTER, "Link this computer")),
            Step::Agents => Some(("agents", &icons::TERMINAL, "Add Uplink Room to your agents")),
            _ => None,
        })
        .enumerate()
        .map(|(i, (key, glyph, said))| staggered(note(&format!("setup/plan/{key}"), glyph, said, MUTED).key(format!("setup/plan/{key}/line")), i))
        .filter(|_| !setup.held);
    let mut body = vec![lead(
        "setup/lead",
        &format!(
            "Welcome to {team}. I'll get this computer ready for your team's agents. You can change any of it later in Settings."
        ),
    )];
    body.extend(plan);
    (heading, body)
}

fn permissions(setup: &Setup) -> (String, Vec<El>) {
    let rows = setup.permissions.iter().map(|&(permission, status)| {
        let key = match permission {
            Permission::Microphone => "setup/permission/microphone",
            Permission::ScreenRecording => "setup/permission/screen",
        };
        let opened = setup.opened.contains(&permission);
        let line = match (opened, permission) {
            (true, Permission::ScreenRecording) => "Switch it on in the list, then reopen the app.",
            (true, Permission::Microphone) => "Switch it on in System Settings, then reopen the app.",
            (false, _) => permission.why(),
        };
        let shown = match status {
            Status::Allowed => state(&format!("{key}/status"), "Allowed", Some(&icons::CHECK), SPEAK),
            Status::Off => state(&format!("{key}/status"), "Off", Some(&icons::X), MUTED),
            Status::NotAsked => state(&format!("{key}/status"), "Not requested", None, MUTED),
            Status::Managed => state(&format!("{key}/status"), "Managed by your organization", None, MUTED),
        };
        let act = match (status, permission) {
            (Status::Allowed | Status::Managed, _) => None,
            (Status::NotAsked, Permission::Microphone) => Some(("Allow", format!("Allow the {}", permission.label()))),
            _ => Some(("System Settings", format!("Open {} in System Settings", permission.label()))),
        }
        .map(|(said, label)| {
            button(&format!("{key}/act"), said, false)
                .label(label.as_str())
                .on_press(move |s: &mut Shell| super::ask(s, permission))
        });
        let glyph = match permission {
            Permission::Microphone => &icons::MIC,
            Permission::ScreenRecording => &icons::COMPUTER,
        };
        item(key, glyph, permission.label(), line, Some(shown), act)
    });
    let mut body = vec![lead("setup/lead", "Calls use these. I'll never ask for anything else.")];
    body.extend(rows);
    (format!("What I need on this {}", super::device()), body)
}

fn machine(setup: &Setup) -> (String, Vec<El>) {
    let mut body = vec![lead(
        "setup/lead",
        "Then your team's agents can run terminals here, within limits you set. You can stop sharing any time in Settings, Machines.",
    )];
    match &setup.link {
        Link::Checking => body.push(hint("Checking link status…")),
        Link::Form => body.extend([
            label("Machine name"),
            field(&setup.machine, "setup/machine/name", "Machine name", "Machine name", |s| &mut s.setup.machine, Some(super::link)),
            hint("Shown in the Roster and on terminals."),
        ]),
        Link::Paired(name) => body.extend([
            note("setup/machine/linked", &icons::CHECK, &format!("Linked as {name}. The app shares it while it's open."), SPEAK),
            row().child(button("setup/machine/replace", "Replace pairing…", false).on_press(|s: &mut Shell| {
                if let Link::Paired(name) = &s.setup.link {
                    s.setup.link = Link::ConfirmReplace(name.clone());
                }
            })),
        ]),
        Link::ConfirmReplace(name) => body.extend([
            note(
                "setup/machine/warning",
                &icons::ALERT,
                &format!("Replace pairing for {name}? This stops running terminals, deletes saved profiles and threads on this computer, and assigns a new identity. Teammates can't reach it until linked again."),
                WAIT,
            ),
            row()
                .gap(8.0)
                .child(button("setup/machine/keep", "Keep pairing", false).on_press(|s: &mut Shell| {
                    if let Link::ConfirmReplace(name) = &s.setup.link {
                        s.setup.link = Link::Paired(name.clone());
                    }
                }))
                .child(button("setup/machine/confirm", "Replace pairing", false).on_press(|s: &mut Shell| s.setup.link = Link::Form)),
        ]),
        Link::Linked(name) => body.push(note("setup/machine/linked", &icons::CHECK, &format!("{name} is linked and shared."), SPEAK)),
        Link::Unknown(why) => body.extend([
            note(
                "setup/machine/unknown",
                &icons::ALERT,
                &format!("Couldn't check link status ({}). Retry before linking again, so an existing pairing isn't replaced.", why.trim_end_matches('.')),
                WAIT,
            ),
            row().child(button("setup/machine/retry", "Retry", false).on_press(super::check_link)),
        ]),
    }
    ("Can I link this computer?".into(), body)
}

fn agents(setup: &Setup) -> (String, Vec<El>) {
    let rows = TOOLS.iter().zip(&setup.tools).map(|(&tool, outcome)| {
        let (key, glyph, name, line, verb, past) = match tool {
            Tool::Skill => ("skill", &icons::BULB, "The uplink skill", "Teaches Claude Code and Codex to join, pair and answer with uplink.", "Install", "Installed"),
            Tool::Claude => ("claude", &icons::TERMINAL, "Claude Code", "Adds uplink mcp for every project.", "Add", "Added"),
            Tool::Codex => ("codex", &icons::TERMINAL, "Codex", "Adds uplink mcp.", "Add", "Added"),
            Tool::Hermes => ("hermes", &icons::TERMINAL, "Hermes", "Adds uplink mcp.", "Add", "Added"),
        };
        let key = format!("setup/tool/{key}");
        let (line, shown, act) = match outcome {
            Outcome::Not => (line, None, Some(verb)),
            Outcome::Busy => (line, Some(state(&format!("{key}/status"), "Adding…", None, MUTED)), None),
            Outcome::Done => (line, Some(state(&format!("{key}/status"), past, Some(&icons::CHECK), SPEAK)), None),
            Outcome::Failed(why) => (why.as_str(), None, Some("Try again")),
        };
        let act = act.map(|said| {
            button(&format!("{key}/act"), said, false)
                .label(format!("{said}: {name}").as_str())
                .on_press(move |s: &mut Shell| super::install(s, tool))
        });
        item(&key, glyph, name, line, shown, act)
    });
    let mut body = vec![lead(
        "setup/lead",
        "I can teach the agents on this computer to use Uplink Room, as uplink skills install and uplink mcp install do.",
    )];
    body.extend(rows);
    ("Should your agents know Uplink Room?".into(), body)
}

fn done(setup: &Setup) -> (String, Vec<El>) {
    let allowed = setup.permissions.iter().filter(|(_, status)| *status == Status::Allowed).count();
    let all_allowed = allowed == setup.permissions.len();
    let linked = match &setup.link {
        Link::Paired(name) | Link::Linked(name) => Some(name.as_str()),
        _ => None,
    };
    let added = setup.tools.iter().filter(|tool| **tool == Outcome::Done).count();
    let mut results = Vec::new();
    if !setup.permissions.is_empty() {
        results.push(if all_allowed {
            note("setup/done/permissions", &icons::CHECK, "Microphone and screen sharing allowed.", SPEAK)
        } else {
            let said = format!("{allowed} of {} call permissions allowed.", setup.permissions.len());
            note("setup/done/permissions", &icons::CALENDAR_CLOCK, &said, MUTED)
        });
    }
    results.push(match linked {
        Some(name) => note("setup/done/machine", &icons::CHECK, &format!("Linked as {name}."), SPEAK),
        None => note("setup/done/machine", &icons::CALENDAR_CLOCK, "Not linked. Link it any time in Settings, Machines.", MUTED),
    });
    results.push(match added {
        0 => note(
            "setup/done/agents",
            &icons::CALENDAR_CLOCK,
            "No agent tools added. uplink skills install and uplink mcp install add them any time.",
            MUTED,
        ),
        n => note("setup/done/agents", &icons::CHECK, &format!("{n} of {} agent tools added.", TOOLS.len()), SPEAK),
    });
    // The end of the setup: what it did comes in line by line, the one small flourish it has.
    let mut body: Vec<El> = results
        .into_iter()
        .enumerate()
        .map(|(i, line)| staggered(line.key(format!("setup/done/{i}")), i))
        .collect();
    body.extend([
        label("How Uplink Room works"),
        note("setup/idea/inbox", &icons::INBOX, "Your Inbox holds what needs you, what's working and what's done.", MUTED),
        note("setup/idea/agents", &icons::USERS, "Agents and People show who's working, and on what.", MUTED),
        note("setup/idea/wheel", &icons::WHEEL, "Control passes between teammates, one person at a time.", MUTED),
    ]);
    let heading = if all_allowed && linked.is_some() { "All set" } else { "Ready to start" };
    (heading.into(), body)
}

/// `.ob-nav`: the dots, Back, Skip for now, and the step's own button.
fn nav(setup: &Setup, step: Step, has_teams: bool) -> El {
    let steps = setup.steps();
    let at = steps.iter().position(|each| *each == step);
    let mut nav = row().key("setup/nav").w_full().mt(10.0).gap(8.0).center_y();
    nav = nav.child(match at {
        Some(at) => row()
            .key("setup/dots")
            .label(format!("Step {} of {}", at + 1, steps.len()).as_str())
            .grow(1.0)
            .gap(6.0)
            .children(steps.iter().enumerate().map(|(i, _)| {
                // The step you're on is a pill; it moves along as you go, keyed by place so the
                // same dot grows and shrinks.
                el().key(format!("setup/dot/{i}"))
                    .size(if i == at { 18.0 } else { 7.0 }, 7.0)
                    .radius(4.0)
                    .fill(color(if i == at { TEXT } else { LINE }))
                    .frame_motion(motion::MOVE)
                    .motion(motion::STATE)
            })),
        None => el().grow(1.0),
    });
    if step == Step::Join {
        return nav.children(join_nav(setup, has_teams));
    }
    // Skip comes first, so that it showing on one step and not the next moves nothing: Back and
    // the step's own button keep their places as a pair at the right.
    if setup.pending(step) {
        nav = nav.child(button("setup/skip", "Skip for now", false).on_press(super::forward));
    }
    if at.is_some_and(|at| at > 0) {
        nav = nav.child(button("setup/back", "Back", false).on_press(super::back));
    }
    let primary = match step {
        Step::SignIn => {
            let said = if setup.busy { "Waiting for the browser" } else { "Sign in" };
            let next = steady_button("setup/next", &["Sign in", "Waiting for the browser"], said, true);
            Some((next, (!setup.busy).then_some(super::start_sign_in as fn(&mut Shell))))
        }
        Step::Team => Some((
            button("setup/next", "Not now", false),
            Some((|s: &mut Shell| s.setup.show(None)) as fn(&mut Shell)),
        )),
        Step::Machine if setup.link == Link::Form => {
            let said = if setup.busy {
                "Linking"
            } else if setup.problem.is_some() {
                "Try again"
            } else {
                "Link this computer"
            };
            let ready = !setup.busy && !setup.machine.text.trim().is_empty();
            let next = steady_button("setup/next", &["Link this computer", "Linking", "Try again"], said, true);
            Some((next, ready.then_some(super::link as fn(&mut Shell))))
        }
        Step::Welcome => Some((button("setup/next", "Get started", true), Some(super::forward as fn(&mut Shell)))),
        Step::Done => Some((button("setup/next", "Open my Inbox", true), Some(super::finish as fn(&mut Shell)))),
        Step::Machine if matches!(setup.link, Link::ConfirmReplace(_) | Link::Unknown(_)) => None,
        _ => Some((button("setup/next", "Continue", true), Some(super::forward as fn(&mut Shell)))),
    };
    if let Some((button, press)) = primary {
        nav = nav.child(match press {
            Some(press) => button.on_press(press),
            None => button.disabled(true).opacity(0.5),
        });
    }
    nav
}
