//! Settings, Profiles: your own logins, settings and skills on one machine, kept apart from its
//! setup until they expire. Lists yours on every machine, makes one on a machine that keeps
//! profiles, and deletes one (views/settings/Profiles.tsx).

use rune::{El, TextEdit, col, row, text};
use serde::Deserialize;
use serde_json::Value;

use super::machines::{BelongsTo, DAY, Machine};
use super::{Asked, Settings, actions, arg, block, call_answer, check, field, hint, label, page, panel, steady_button, warn};
use crate::look::{BODY, TEXT, color};
use crate::people::button;
use crate::room::Answer;
use crate::shell::Shell;

/// How long a new profile is kept, at most the machine's own longest.
const KEEP: [(f64, &str); 3] = [(DAY, "1 day"), (7.0 * DAY, "7 days"), (30.0 * DAY, "30 days")];

/// A row of `profiles.mine`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Profile {
    profile_id: String,
    name: String,
    status: String,
    expires_at: f64,
    machine: Option<OnMachine>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OnMachine {
    name: String,
}

#[derive(Default)]
pub(crate) struct Page {
    pub mine: Option<Vec<Profile>>,
    pub making: Option<Making>,
    /// The profile a Delete waits on once more.
    pub removing: Option<String>,
    /// The profile the room is deleting.
    pub busy: Option<String>,
    /// The profile the room wouldn't delete, and why.
    pub failed: Option<(String, String)>,
}

#[derive(Default)]
pub(crate) struct Making {
    pub machine: Option<String>,
    pub name: TextEdit,
    pub keep_ms: f64,
    /// Whether you said you understand that the person a machine belongs to can read the profile.
    pub accepted: bool,
    pub busy: bool,
    /// The request it waits on.
    pub asked: Option<Asked>,
    pub failed: Option<String>,
}

pub(super) fn view(s: &Shell) -> El {
    let settings = &s.settings;
    let new = button("settings/profiles/new", "New profile", true).on_press(open_new);
    let mut children = vec![hint(
        "Your own logins, settings and skills on one machine, kept apart from its setup. A profile exists only on that machine, and its bridge deletes it, with your logins, when it expires.",
    )];
    if let Some(making) = &settings.profiles.making {
        children.push(new_form(settings, making));
    }
    match &settings.profiles.mine {
        None => children.push(hint("Reading your profiles\u{2026}").key("settings/profiles/loading")),
        Some(mine) if mine.is_empty() => children.push(panel("settings/profiles/empty", vec![
            block().child(label("No profiles yet")).child(hint(
                "Press New profile to keep your own logins and settings on a machine, for a day up to a month.",
            )),
        ])),
        Some(mine) => children.push(panel("settings/profiles/list", mine.iter().map(|p| profile_block(settings, p)).collect())),
    }
    page("Profiles", Some(new), children)
}

fn profile_block(settings: &Settings, p: &Profile) -> El {
    let key = format!("settings/profile/{}", p.profile_id);
    let on = p.machine.as_ref().map_or("a machine that was unlinked", |m| m.name.as_str());
    let state = if p.status == "creating" { "Being set up" } else { "Ready" };
    let busy = settings.profiles.busy.as_deref() == Some(p.profile_id.as_str());
    let mut delete = steady_button(&format!("{key}/delete"), &["Delete", "Deleting"], if busy { "Deleting" } else { "Delete" }, false);
    if busy {
        delete = delete.disabled(true).opacity(0.5);
    } else {
        let id = p.profile_id.clone();
        delete = delete.on_press(move |s: &mut Shell| s.settings.profiles.removing = Some(id.clone()));
    }
    let mut content = block().key(key.clone()).child(
        row()
            .w_full()
            .gap(12.0)
            .center_y()
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .child(text(p.name.as_str()).key(format!("{key}/name")).font(BODY).color(color(TEXT)).truncate())
                    .child(hint(&format!("On {on}. {state}, expires {}.", super::day(p.expires_at, settings.now_ms))).key(format!("{key}/meta"))),
            )
            .child(delete),
    );
    if settings.profiles.removing.as_deref() == Some(p.profile_id.as_str()) {
        let id = p.profile_id.clone();
        content = content
            .child(warn(&format!("{key}/ask"), &format!("Delete {}? The bridge removes it, with your logins, from {on}.", p.name)))
            .child(actions(&format!("{key}/confirm"), vec![
                button(&format!("{key}/delete/confirm"), "Delete profile", true).on_press(move |s: &mut Shell| remove(s, &id)),
                button(&format!("{key}/delete/cancel"), "Cancel", false).on_press(|s: &mut Shell| s.settings.profiles.removing = None),
            ]));
    }
    if let Some((id, problem)) = &settings.profiles.failed
        && *id == p.profile_id
    {
        let id = id.clone();
        content = content
            .child(warn(&format!("{key}/failed"), &format!("Couldn't delete {}: {}", p.name, problem.trim_end_matches('.'))))
            .child(actions(&format!("{key}/failed/actions"), vec![
                button(&format!("{key}/again"), "Try again", true).on_press(move |s: &mut Shell| remove(s, &id)),
                button(&format!("{key}/failed/dismiss"), "Dismiss", false).on_press(|s: &mut Shell| s.settings.profiles.failed = None),
            ]));
    }
    content
}

/// Deletes one of your profiles (`profiles.remove`); the list drops it as the room answers.
fn remove(s: &mut Shell, profile: &str) {
    if s.room.is_none() {
        return;
    }
    let page = &mut s.settings.profiles;
    page.removing = None;
    page.failed = None;
    page.busy = Some(profile.to_owned());
    let id = profile.to_owned();
    call_answer(s, "profiles.remove", arg("profileId", profile), move |s, answer| removed(s, id, answer));
}

pub(super) fn removed(s: &mut Shell, profile: String, answer: Answer) {
    let page = &mut s.settings.profiles;
    if page.busy.as_deref() == Some(profile.as_str()) {
        page.busy = None;
    }
    if let Err(problem) = answer {
        page.failed = Some((profile, problem));
    }
}

fn open_new(s: &mut Shell) {
    let mut name = TextEdit::new("");
    name.focused = true;
    s.settings.profiles.making = Some(Making { name, keep_ms: 7.0 * DAY, ..Making::default() });
}

/// The machines a profile can be made on: those that keep profiles.
fn hosts(settings: &Settings) -> impl Iterator<Item = &Machine> {
    settings.machines.list.iter().flatten().filter(|m| m.longest_profile_ms > 0.0)
}

/// "7 days", "1 day" or "12 hours": how long something is kept.
fn span(ms: f64) -> String {
    if ms >= DAY {
        let days = (ms / DAY).floor() as u32;
        format!("{days} {}", if days == 1 { "day" } else { "days" })
    } else {
        let hours = (ms / (DAY / 24.0)).floor().max(1.0) as u32;
        format!("{hours} {}", if hours == 1 { "hour" } else { "hours" })
    }
}

/// The lengths the form offers on a machine that keeps profiles for at most `longest`, and the
/// one it picks for `wanted`: that one if it's offered, or else the longest offered under it, or
/// else the shortest offered. The form shows this pick and sends it.
fn keep_lengths(longest: f64, wanted: f64) -> (Vec<(f64, String)>, f64) {
    let mut keep: Vec<(f64, String)> = KEEP.iter().filter(|(ms, _)| *ms <= longest).map(|(ms, said)| (*ms, (*said).to_owned())).collect();
    if keep.is_empty() {
        keep.push((longest, span(longest)));
    }
    let under = keep.iter().map(|(ms, _)| *ms).filter(|ms| *ms <= wanted).reduce(f64::max);
    let picked = under.unwrap_or(keep[0].0);
    (keep, picked)
}

fn new_form(settings: &Settings, making: &Making) -> El {
    let picked = hosts(settings).find(|m| making.machine.as_deref() == Some(m.machine_id.as_str()));
    let owner = picked.and_then(|m| match &m.belongs_to {
        BelongsTo::Person { member } if settings.me.as_deref() != Some(member.member_id.as_str()) => Some(member.name.clone()),
        _ => None,
    });
    let machines = hosts(settings)
        .map(|m| {
            let on = picked.is_some_and(|p| p.machine_id == m.machine_id);
            let id = m.machine_id.clone();
            button(&format!("settings/new-profile/machine/{}", m.machine_id), &m.name, on).role("radio").checked(on).on_press(move |s: &mut Shell| {
                if let Some(making) = &mut s.settings.profiles.making {
                    making.machine = Some(id.clone());
                    making.accepted = false;
                }
            })
        })
        .collect::<Vec<_>>();
    let mut form = block().child(label("New profile"));
    form = if machines.is_empty() {
        form.child(hint("No machine here keeps profiles yet. Whoever a machine belongs to allows them in Settings, Machines.").key("settings/new-profile/none"))
    } else {
        form.child(col().gap(6.0).child(label("Machine")).child(row().key("settings/new-profile/machines").role("radiogroup").label("Machine").w_full().gap(8.0).flex_wrap().children(machines)))
    };
    form = form.child(field(&making.name, "settings/new-profile/name", "Name", "My Claude login", |s| {
        &mut s.settings.profiles.making.as_mut().expect("the profile form is open").name
    }, None));
    let (keep, keep_ms) = keep_lengths(picked.map_or(f64::INFINITY, |m| m.longest_profile_ms), making.keep_ms);
    let lengths = keep
        .iter()
        .map(|(ms, said)| {
            let (ms, on) = (*ms, *ms == keep_ms);
            button(&format!("settings/new-profile/keep/{}", (ms / DAY).round()), said, on).role("radio").checked(on).on_press(move |s: &mut Shell| {
                if let Some(making) = &mut s.settings.profiles.making {
                    making.keep_ms = ms;
                }
            })
        })
        .collect::<Vec<_>>();
    let mut means = "Deleted, with your logins, when it expires.".to_owned();
    if let Some(m) = picked {
        means = format!("{} keeps profiles for at most {}. {means}", m.name, span(m.longest_profile_ms));
    }
    form = form
        .child(col().gap(6.0).child(label("Keep it for")).child(row().role("radiogroup").label("Keep it for").gap(8.0).flex_wrap().children(lengths)))
        .child(hint(&means).key("settings/new-profile/means"));
    if let Some(owner) = &owner {
        form = form.child(warn("settings/new-profile/readable", &format!(
            "This machine belongs to {owner}. {owner} can read everything in this profile, including your logins.",
        ))).child(
            check("settings/new-profile/accept".into(), &format!("I understand {owner} can read my logins here."), None, making.accepted).on_press(|s: &mut Shell| {
                if let Some(making) = &mut s.settings.profiles.making {
                    making.accepted = !making.accepted;
                }
            }),
        );
    }
    if let Some(problem) = &making.failed {
        form = form.child(warn("settings/new-profile/failed", &format!("Couldn't create the profile: {}", problem.trim_end_matches('.'))));
    }
    let ready = picked.is_some() && !making.name.text.trim().is_empty() && (owner.is_none() || making.accepted);
    let mut create = steady_button(
        "settings/new-profile/create",
        &["Create profile", "Creating", "Try again"],
        if making.busy {
            "Creating"
        } else if making.failed.is_some() {
            "Try again"
        } else {
            "Create profile"
        },
        true,
    );
    if ready && !making.busy {
        create = create.on_press(create_profile);
    } else {
        create = create.disabled(true).opacity(0.5);
    }
    panel("settings/new-profile", vec![form.child(actions("settings/new-profile/actions", vec![
        create,
        button("settings/new-profile/cancel", "Cancel", false).on_press(|s: &mut Shell| s.settings.profiles.making = None),
    ]))])
}

/// Makes the profile (`profiles.create`); it shows in the list as the room has it.
fn create_profile(s: &mut Shell) {
    if s.room.is_none() {
        return;
    }
    let settings = &s.settings;
    let Some(making) = &settings.profiles.making else { return };
    let Some(machine) = hosts(settings).find(|m| making.machine.as_deref() == Some(m.machine_id.as_str())) else { return };
    let readable = matches!(&machine.belongs_to, BelongsTo::Person { member } if settings.me.as_deref() != Some(member.member_id.as_str()));
    // Return in the name field comes here too: it waits for what the Create button waits for.
    if making.busy || making.name.text.trim().is_empty() || (readable && !making.accepted) {
        return;
    }
    let mut args = arg("machineId", machine.machine_id.as_str());
    args.insert("name".into(), Value::String(making.name.text.trim().to_owned()));
    let (_, keep_ms) = keep_lengths(machine.longest_profile_ms, making.keep_ms);
    args.insert("keepForMs".into(), Value::from(keep_ms as u64));
    if readable {
        args.insert("acceptReadableByOwner".into(), Value::Bool(true));
    }
    let asked = s.settings.ask();
    if let Some(making) = &mut s.settings.profiles.making {
        making.busy = true;
        making.asked = Some(asked);
        making.failed = None;
    }
    call_answer(s, "profiles.create", args, move |s, answer| made(s, asked, answer));
}

/// The room's answer to `asked`, for the form that sent it: a form opened after that one was
/// cancelled stays open.
pub(super) fn made(s: &mut Shell, asked: Asked, answer: Answer) {
    let page = &mut s.settings.profiles;
    let Some(making) = &mut page.making else { return };
    if making.asked != Some(asked) {
        return;
    }
    match answer {
        Ok(_) => page.making = None,
        Err(problem) => {
            making.busy = false;
            making.asked = None;
            making.failed = Some(problem);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Asked, Section};
    use super::super::tests::{app, settle, shown_text};
    use crate::shell::Shell;

    /// As `create_profile` does once the room is asked: the open form waits on a new request.
    fn sent(s: &mut Shell) -> Asked {
        let asked = s.settings.ask();
        let making = s.settings.profiles.making.as_mut().expect("the profile form is open");
        making.busy = true;
        making.asked = Some(asked);
        asked
    }

    #[test]
    fn your_profiles_say_where_they_are_and_when_they_expire() {
        let rt = app(Section::Profiles);
        assert_eq!(shown_text(&rt, "settings/profile/pf-claude/name"), "My Claude login");
        assert!(shown_text(&rt, "settings/profile/pf-claude/meta").starts_with("On build-linux. Ready, expires "));
        assert!(shown_text(&rt, "settings/profile/pf-codex/meta").starts_with("On cloud-build. Being set up"));
    }

    #[test]
    fn no_profiles_says_how_to_make_one() {
        let mut rt = app(Section::Profiles);
        rt.update(|s, _| s.settings.profiles.mine = Some(Vec::new()));
        settle(&mut rt);
        assert!(rt.presented("settings/profiles/empty").is_some());
    }

    #[test]
    fn deleting_a_profile_asks_once_more_and_a_refusal_offers_try_again() {
        let mut rt = app(Section::Profiles);
        rt.click("settings/profile/pf-claude/delete");
        settle(&mut rt);
        assert_eq!(
            shown_text(&rt, "settings/profile/pf-claude/ask"),
            "Delete My Claude login? The bridge removes it, with your logins, from build-linux."
        );
        rt.update(|s, _| {
            s.settings.profiles.removing = None;
            s.settings.profiles.busy = Some("pf-claude".into());
        });
        settle(&mut rt);
        assert_eq!(shown_text(&rt, "settings/profile/pf-claude/delete"), "Deleting");
        rt.update(|s, _| super::removed(s, "pf-claude".into(), Err("The room is offline.".into())));
        settle(&mut rt);
        assert_eq!(shown_text(&rt, "settings/profile/pf-claude/failed"), "Couldn't delete My Claude login: The room is offline");
        assert!(rt.presented("settings/profile/pf-claude/again").is_some());
    }

    #[test]
    fn a_new_profile_on_someone_elses_machine_waits_until_you_accept_they_can_read_it() {
        let mut rt = app(Section::Profiles);
        rt.click("settings/profiles/new");
        settle(&mut rt);
        assert!(rt.presented("settings/new-profile/machine/mc-studio").is_some());
        assert!(rt.presented("settings/new-profile/machine/mc-old").is_none(), "a machine that keeps no profiles isn't offered");
        rt.click("settings/new-profile/machine/mc-studio");
        rt.update(|s, _| {
            if let Some(making) = &mut s.settings.profiles.making {
                making.name = rune::TextEdit::new("Work login");
            }
        });
        settle(&mut rt);
        assert!(shown_text(&rt, "settings/new-profile/readable").contains("Maria can read everything in this profile"));
        assert!(shown_text(&rt, "settings/new-profile/means").starts_with("studio-mac keeps profiles for at most 7 days."));
        assert!(rt.presented("settings/new-profile/keep/30").is_none(), "longer than the machine keeps them");
        assert!(!rt.state.settings.profiles.making.as_ref().unwrap().accepted);
        rt.click("settings/new-profile/accept");
        settle(&mut rt);
        assert!(rt.state.settings.profiles.making.as_ref().unwrap().accepted);
        rt.update(|s, _| {
            let asked = sent(s);
            super::made(s, asked, Err("This machine doesn't allow profiles.".into()));
        });
        settle(&mut rt);
        assert_eq!(shown_text(&rt, "settings/new-profile/failed"), "Couldn't create the profile: This machine doesn't allow profiles");
        assert_eq!(shown_text(&rt, "settings/new-profile/create"), "Try again");
        rt.update(|s, _| {
            let asked = sent(s);
            super::made(s, asked, Ok(serde_json::json!("pf-new")));
        });
        settle(&mut rt);
        assert!(rt.presented("settings/new-profile").is_none());
    }

    #[test]
    fn the_length_a_new_profile_is_kept_is_the_one_shown() {
        use super::super::machines::DAY;
        use super::keep_lengths;
        // A machine that keeps profiles for 3 days offers 1 day, and picks it over the 7 days
        // the form starts with.
        let (offered, picked) = keep_lengths(3.0 * DAY, 7.0 * DAY);
        assert_eq!(offered, [(DAY, "1 day".to_owned())]);
        assert_eq!(picked, DAY);
        // 30 days picked, then a machine that keeps them 10: the longest offered under it.
        assert_eq!(keep_lengths(10.0 * DAY, 30.0 * DAY).1, 7.0 * DAY);
        // Under a day, only that machine's own length.
        assert_eq!(keep_lengths(12.0 * DAY / 24.0, 7.0 * DAY), (vec![(DAY / 2.0, "12 hours".to_owned())], DAY / 2.0));
        assert_eq!(keep_lengths(f64::INFINITY, 30.0 * DAY).1, 30.0 * DAY);

        // The form offers only that one, and sends what it marks (both read `keep_lengths`).
        let mut rt = app(Section::Profiles);
        rt.update(|s, _| {
            for m in s.settings.machines.list.iter_mut().flatten() {
                if m.machine_id == "mc-studio" {
                    m.longest_profile_ms = 3.0 * DAY;
                }
            }
        });
        rt.click("settings/profiles/new");
        settle(&mut rt);
        rt.click("settings/new-profile/machine/mc-studio");
        settle(&mut rt);
        assert!(rt.presented("settings/new-profile/keep/1").is_some());
        assert!(rt.presented("settings/new-profile/keep/7").is_none());
    }

    #[test]
    fn a_profile_made_for_a_cancelled_form_leaves_the_next_one_open() {
        let mut rt = app(Section::Profiles);
        rt.click("settings/profiles/new");
        settle(&mut rt);
        let first = std::cell::Cell::new(None);
        rt.update(|s, _| first.set(Some(sent(s))));
        rt.click("settings/new-profile/cancel");
        rt.click("settings/profiles/new");
        settle(&mut rt);
        rt.update(|s, _| super::made(s, first.get().unwrap(), Ok(serde_json::json!("pf-old"))));
        settle(&mut rt);
        assert!(rt.presented("settings/new-profile").is_some(), "the form opened since stays open");

        // Nor does one from before Settings reopened, though its count starts again.
        let mut rt = app(Section::Profiles);
        rt.click("settings/profiles/new");
        settle(&mut rt);
        let before = std::cell::Cell::new(None);
        rt.update(|s, _| before.set(Some(sent(s))));
        rt.update(|s, _| super::super::go(s, Section::Profiles));
        rt.click("settings/profiles/new");
        settle(&mut rt);
        let after = std::cell::Cell::new(None);
        rt.update(|s, _| after.set(Some(sent(s))));
        assert_ne!(before.get(), after.get());
        rt.update(|s, _| super::made(s, before.get().unwrap(), Ok(serde_json::json!("pf-before"))));
        settle(&mut rt);
        assert!(rt.presented("settings/new-profile").is_some());
    }
}
