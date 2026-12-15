//! Private channels (ADR 0016): making a channel from the Channels +, for the whole team or only
//! the people picked, and a private channel's members, to add people or leave. A private channel
//! opens in the conversation view like any other.

use rune::{Align, El, TextEdit, Tx, icon, row, text};
use serde_json::{Map, Value};

use crate::chat;
use crate::icons;
use crate::look::{BODY, CURRENT, HOVER, MUTED, SMALL, SMALL_NUM, TEXT, color, motion, press_row, pressable};
use crate::people::button;
use crate::pop::{self, foot, item, note, person, pop, title};
use crate::room::Answer;
use crate::shell::{Place, Shell};

#[derive(Default)]
pub struct Private {
    /// The Channels +'s popover, while a channel is being made.
    new: Option<NewChannel>,
    /// The open private channel's members, while they're shown.
    members: Option<Members>,
}

struct NewChannel {
    name: TextEdit,
    private: bool,
    picker: Picker,
    busy: bool,
    /// Why the room refused it.
    problem: Option<String>,
}

#[derive(Default)]
struct Members {
    mode: Mode,
    picker: Picker,
    problem: Option<String>,
}

#[derive(Default, PartialEq)]
enum Mode {
    #[default]
    List,
    /// Picking people to add.
    Add,
    /// Asking once more before you leave.
    Leave,
}

/// Team members picked from a list narrowed by name.
#[derive(Default)]
struct Picker {
    picked: Vec<String>,
    filter: TextEdit,
}

impl Private {
    pub fn close(&mut self) {
        *self = Private::default();
    }
}

/// Opens the popover that makes a channel, or closes it.
pub fn open_new(s: &mut Shell) {
    if s.private.new.take().is_some() {
        return;
    }
    let mut name = TextEdit::new("");
    name.focused = true;
    s.private.new = Some(NewChannel { name, private: false, picker: Picker::default(), busy: false, problem: None });
}

/// The popovers this module shows, for the shell's root.
pub fn overlays(s: &Shell) -> Vec<El> {
    let mut shown = Vec::new();
    if let Some(new) = &s.private.new {
        shown.extend(new_channel(s, new));
    }
    if let (Some(members), Some(open)) = (&s.private.members, s.chat.open_private()) {
        shown.extend(members_pop(s, members, open));
    }
    shown
}

/// The channel's name, as the room keeps it: without a leading # (channels.ts, `channelName`).
fn clean(name: &str) -> &str {
    name.trim().trim_start_matches('#').trim()
}

fn new_channel(s: &Shell, new: &NewChannel) -> [El; 2] {
    let team = s.teams.get(s.team).map_or("the team", |t| t.name.as_str());
    let mut items = vec![
        title("New channel"),
        row().w_full().px(4.0).py(4.0).child(pop::field(&new.name, "private/new/name", "Channel name", "release-plans", |s| {
            &mut s.private.new.as_mut().expect("the popover is open").name
        }, Some(create_channel))),
        row()
            .key("private/new/who")
            .role("radiogroup")
            .label("Who can see it")
            .w_full()
            .px(4.0)
            .py(4.0)
            .gap(4.0)
            .child(segment("private/new/everyone", "Everyone", !new.private, |s| set_private(s, false)))
            .child(segment("private/new/private", "Private", new.private, |s| set_private(s, true))),
        note(
            "private/new/hint",
            &if new.private {
                "Only the people you add can see it, even admins. It can't be made public later.".to_owned()
            } else {
                format!("Visible to everyone in {team}.")
            },
        ),
    ];
    if new.private {
        items.extend(picker(s, "private/new", &new.picker, &[], |s| {
            &mut s.private.new.as_mut().expect("the popover is open").picker
        }));
    }
    if let Some(problem) = &new.problem {
        items.push(problem_note("private/new/problem", problem));
    }
    let picked = match new.picker.picked.len() {
        _ if !new.private => String::new(),
        0 => "Only you so far.".to_owned(),
        n => format!("{n} selected."),
    };
    let mut create = button("private/new/create", "Create", true);
    if !clean(&new.name.text).is_empty() && !new.busy {
        create = create.on_press(create_channel);
    } else {
        create = create.disabled(true).opacity(0.5);
    }
    items.push(foot(vec![
        text(picked).font(SMALL).color(color(MUTED)).grow(1.0).min_w(0.0),
        create,
    ]));
    pop("private/new", "New channel", "section/channels/add", Align::Start, |s| s.private.new = None, items)
}

/// Why the room said no. It grows open under what was pressed rather than pushing the buttons
/// down in one frame; the answer's callback animates it, since the press caused it.
fn problem_note(key: &str, said: &str) -> El {
    note(key, said).transition(motion::reveal()).transition_motion(motion::REVEAL_IN, motion::REVEAL_OUT)
}

/// One side of a two-way choice, as `.seg` draws it. The chosen side's fill follows the press
/// quickly (`motion::STATE`).
fn segment(key: &str, label: &str, on: bool, pick: fn(&mut Shell)) -> El {
    let segment = row()
        .key(key.to_owned())
        .role("radio")
        .label(label)
        .focusable(true)
        .checked(on)
        .grow(1.0)
        .h(30.0)
        .center()
        .radius(8.0)
        .fill(color(if on { CURRENT } else { HOVER }))
        .motion(motion::STATE)
        .on_press(pick)
        .child(text(label).font(BODY).color(color(if on { TEXT } else { MUTED })).a11y_hidden());
    pressable(segment, false)
}

fn set_private(s: &mut Shell, private: bool) {
    if let Some(new) = &mut s.private.new {
        new.private = private;
    }
}

/// Makes the channel: a team channel (`channels.create`), or a private one with the people picked
/// (`channels.createPrivate`). It opens once the sidebar lists it.
fn create_channel(s: &mut Shell) {
    let team = s.team_id().map(str::to_owned);
    let Some(new) = &mut s.private.new else { return };
    let name = clean(&new.name.text).to_owned();
    if name.is_empty() || new.busy {
        return;
    }
    new.busy = true;
    new.problem = None;
    let (Some(room), Some(team)) = (&s.room, team) else { return };
    let mut args = team_args(&team);
    args.insert("name".into(), Value::String(name));
    let function = if new.private {
        args.insert("memberIds".into(), Value::Array(new.picker.picked.iter().cloned().map(Value::String).collect()));
        "channels.createPrivate"
    } else {
        "channels.create"
    };
    room.call(function, args, created);
}

/// The room's answer to making a channel: its id, which opens it, or why not. The channel
/// lands still, as anything the room sends does; a refusal grows open, since your press asked.
fn created(s: &mut Shell, tx: &mut Tx, answer: Answer) {
    let Some(new) = &mut s.private.new else { return };
    new.busy = false;
    match answer {
        Ok(id) => {
            let Some(id) = id.as_str().map(str::to_owned) else { return };
            s.private.new = None;
            chat::open_when_listed(s, &id);
        }
        Err(problem) => {
            new.problem = Some(problem);
            tx.animated();
        }
    }
}

/// The team's members to pick from, leaving out you and those in `already`, narrowed by the
/// filter, and whether each is picked.
fn picker(
    s: &Shell,
    key: &str,
    picker: &Picker,
    already: &[&str],
    access: fn(&mut Shell) -> &mut Picker,
) -> Vec<El> {
    let find = picker.filter.text.trim().to_lowercase();
    let me = s.chat.me();
    let mut candidates: Vec<(&String, &String)> = s
        .chat
        .names()
        .iter()
        .filter(|(id, _)| Some(id.as_str()) != me && !already.contains(&id.as_str()))
        .collect();
    let any = !candidates.is_empty();
    candidates.retain(|(_, name)| name.to_lowercase().contains(&find));
    candidates.sort_by_key(|(_, name)| name.to_lowercase());
    let mut items = vec![
        row().w_full().px(4.0).py(4.0).child(pop::field(
            &picker.filter,
            &format!("{key}/find"),
            "Find a teammate or agent",
            "Find a teammate or agent",
            move |s| &mut access(s).filter,
            None,
        )),
    ];
    if candidates.is_empty() {
        let said = if any { format!("Nobody named \u{201c}{}\u{201d}.", picker.filter.text.trim()) } else { "Everyone in the team is already in it.".to_owned() };
        items.push(note(&format!("{key}/nobody"), &said));
    }
    for (id, name) in candidates {
        let on = picker.picked.contains(id);
        let toggle = id.clone();
        let mut line = person(id, name, None)
            .key(format!("{key}/pick/{id}"))
            .role("menuitemcheckbox")
            .label(name.as_str())
            .focusable(true)
            .checked(on)
            .radius(8.0)
            .hover_fill(color(HOVER))
            .on_press(move |s: &mut Shell| {
                let picked = &mut access(s).picked;
                match picked.iter().position(|p| *p == toggle) {
                    Some(at) => {
                        picked.remove(at);
                    }
                    None => picked.push(toggle.clone()),
                }
            });
        if on {
            line = line.child(icon(&icons::CHECK, 14.0).color(color(TEXT)));
        }
        items.push(press_row(line));
    }
    items
}

/// The open private channel's members button, in its header: how many are in it.
pub fn members_button(s: &Shell) -> El {
    let count = s.chat.open_private().map_or(0, |(_, _, members, _)| members.len());
    let button = row()
        .key("private/members")
        .role("button")
        .label(format!("Members, {count}"))
        .focusable(true)
        .checked(s.private.members.is_some())
        .h(28.0)
        .px(8.0)
        .gap(6.0)
        .center_y()
        .radius(99.0)
        .hover_group()
        .hover_fill(color(HOVER))
        .on_press(|s: &mut Shell| {
            s.private.members = if s.private.members.is_some() { None } else { Some(Members::default()) };
        })
        .child(icon(&icons::USERS, 16.0).color(color(MUTED)).group_color(color(TEXT)))
        .child(text(count.to_string()).font(SMALL_NUM).color(color(MUTED)).group_color(color(TEXT)).a11y_hidden());
    pressable(button, false)
}

type Open<'a> = (&'a str, &'a str, Vec<(&'a str, &'a str)>, Option<&'a str>);

fn members_pop(s: &Shell, members: &Members, (_, name, listed, created_by): Open) -> [El; 2] {
    let me = s.chat.me();
    let mut items = Vec::new();
    match members.mode {
        Mode::Add => {
            items.push(title("Add people"));
            items.push(note("private/members/hint", "New members see past messages."));
            let already: Vec<&str> = listed.iter().map(|(id, _)| *id).collect();
            items.extend(picker(s, "private/members", &members.picker, &already, |s| {
                &mut s.private.members.as_mut().expect("the members are shown").picker
            }));
        }
        Mode::List | Mode::Leave => {
            items.push(title("Members"));
            for (id, member) in &listed {
                let aside = if Some(*id) == me {
                    Some("You")
                } else if Some(*id) == created_by {
                    Some("Created it")
                } else {
                    None
                };
                items.push(person(id, member, aside).key(format!("private/member/{id}")));
            }
        }
    }
    if let Some(problem) = &members.problem {
        items.push(problem_note("private/members/problem", problem));
    }
    match members.mode {
        Mode::List => {
            items.push(pop::rule());
            items.push(item("private/add", &icons::USER_ADD, "Add people").on_press(|s: &mut Shell| {
                set_mode(s, Mode::Add);
            }));
            items.push(item("private/leave", &icons::EXIT, &format!("Leave {name}")).on_press(|s: &mut Shell| {
                set_mode(s, Mode::Leave);
            }));
        }
        Mode::Add => {
            let mut add = button("private/add/confirm", "Add", true);
            if !members.picker.picked.is_empty() {
                add = add.on_press(add_members);
            } else {
                add = add.disabled(true).opacity(0.5);
            }
            items.push(foot(vec![button("private/add/back", "Back", false).on_press(|s: &mut Shell| set_mode(s, Mode::List)), add]));
        }
        Mode::Leave => {
            items.push(note("private/leave/ask", &format!("Leave {name}? A member must add you back.")));
            items.push(foot(vec![
                button("private/leave/cancel", "Cancel", false).on_press(|s: &mut Shell| set_mode(s, Mode::List)),
                button("private/leave/confirm", "Leave", true).on_press(leave),
            ]));
        }
    }
    pop("private/members/pop", &format!("Members of {name}"), "private/members", Align::Start, |s| s.private.members = None, items)
}

fn set_mode(s: &mut Shell, mode: Mode) {
    if let Some(members) = &mut s.private.members {
        *members = Members { mode, ..Members::default() };
    }
}

/// Adds the people picked to the open private channel (`channels.addMembers`).
fn add_members(s: &mut Shell) {
    let (Some(members), Some((channel, ..))) = (&s.private.members, s.chat.open_private()) else { return };
    let (Some(room), Some(team)) = (&s.room, s.team_id()) else { return };
    let mut args = team_args(team);
    args.insert("channelId".into(), Value::String(channel.to_owned()));
    args.insert("memberIds".into(), Value::Array(members.picker.picked.iter().cloned().map(Value::String).collect()));
    room.call("channels.addMembers", args, added);
}

/// The room's answer to adding people: back to the list, which the channel's next answer fills.
fn added(s: &mut Shell, tx: &mut Tx, answer: Answer) {
    match answer {
        Ok(_) => set_mode(s, Mode::List),
        Err(problem) => {
            if let Some(members) = &mut s.private.members {
                members.problem = Some(problem);
                tx.animated();
            }
        }
    }
}

/// Leaves the open private channel (`channels.leave`). It's gone for you at once.
fn leave(s: &mut Shell) {
    let Some((channel, ..)) = s.chat.open_private() else { return };
    let channel = channel.to_owned();
    if let (Some(room), Some(team)) = (&s.room, s.team_id()) {
        let mut args = team_args(team);
        args.insert("channelId".into(), Value::String(channel.clone()));
        room.call("channels.leave", args, left);
    }
}

/// The room's answer to leaving: the Inbox in its place, or why not.
fn left(s: &mut Shell, tx: &mut Tx, answer: Answer) {
    match answer {
        Ok(_) => {
            s.private.members = None;
            s.chat.close();
            s.place = Place::Inbox;
        }
        Err(problem) => {
            if let Some(members) = &mut s.private.members {
                members.problem = Some(problem);
                tx.animated();
            }
        }
    }
}

fn team_args(team: &str) -> Map<String, Value> {
    let mut args = Map::new();
    args.insert("teamId".into(), Value::String(team.into()));
    args
}

/// Opens the Channels + popover making a private channel with Maria picked, for headless renders.
pub fn show_sample_new(s: &mut Shell) {
    open_new(s);
    if let Some(new) = &mut s.private.new {
        new.name = TextEdit::new("launch-plans");
        new.private = true;
        new.picker.picked.push("mmaria0001".into());
    }
}

/// Shows the open private channel's members, for headless renders.
pub fn show_sample_members(s: &mut Shell) {
    s.private.members = Some(Members::default());
}

#[cfg(test)]
mod tests {
    use rune::{Env, Key, KeyEvent, Mods, Runtime};
    use serde_json::json;

    use super::{created, left};
    use crate::shell::{Place, Shell, view};
    use crate::{chat, sample};

    fn settle(rt: &mut Runtime<Shell>) {
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
    }

    fn app() -> Runtime<Shell> {
        let mut state = Shell::default();
        state.teams = sample::teams(&["Nuko Nova"]);
        chat::show_sample_channels(&mut state);
        let mut rt = Runtime::new(state, view, (1920.0, 1080.0), Env::new(true, 1.0));
        settle(&mut rt);
        rt
    }

    fn label(rt: &Runtime<Shell>, key: &str) -> String {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .and_then(|e| e.label)
            .unwrap_or_else(|| panic!("{key} has no label"))
    }

    fn shown_text(rt: &Runtime<Shell>, key: &str) -> String {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .and_then(|e| e.text)
            .unwrap_or_else(|| panic!("{key} shows no text"))
    }

    fn type_text(rt: &mut Runtime<Shell>, text: &str) {
        rt.key(KeyEvent { key: Key::Text(text.into()), mods: Mods::default() });
        rt.frame(0.0);
    }

    #[test]
    fn a_private_channel_is_marked_and_opens_with_who_is_in_it() {
        let mut rt = app();
        assert_eq!(label(&rt, "channel/ch-design"), "design-review, private");
        rt.click("channel/ch-design");
        settle(&mut rt);
        assert_eq!(shown_text(&rt, "main/title"), "design-review");
        assert_eq!(label(&rt, "private/members"), "Members, 3");
        rt.click("private/members");
        settle(&mut rt);
        assert_eq!(label(&rt, "private/member/mjulio0001"), "Julio, You");
        assert_eq!(label(&rt, "private/member/mmaria0001"), "Maria, Created it");
        assert!(rt.presented("private/member/msam00001").is_some());
    }

    #[test]
    fn a_new_private_channel_takes_the_people_picked_and_opens_once_made() {
        let mut rt = app();
        rt.click("section/channels/add");
        settle(&mut rt);
        assert!(rt.presented("private/new/create").is_some());
        type_text(&mut rt, "#design-review ");
        rt.click("private/new/private");
        settle(&mut rt);
        assert!(shown_text(&rt, "private/new/hint").starts_with("Only the people you add can see it"));
        assert!(rt.presented("private/new/pick/mjulio0001").is_none(), "you're in it already");
        rt.click("private/new/pick/mmaria0001");
        settle(&mut rt);
        assert_eq!(rt.state.private.new.as_ref().map(|n| n.picker.picked.clone()), Some(vec!["mmaria0001".to_owned()]));
        rt.update(|s, tx| created(s, tx, Err("A channel with that name already exists.".into())));
        settle(&mut rt);
        assert_eq!(shown_text(&rt, "private/new/problem"), "A channel with that name already exists.");
        rt.update(|s, tx| created(s, tx, Ok(json!("ch-design"))));
        settle(&mut rt);
        assert!(rt.presented("private/new").is_none());
        assert_eq!(shown_text(&rt, "main/title"), "design-review");
    }

    #[test]
    fn leaving_a_private_channel_asks_once_more_then_shows_the_inbox() {
        let mut rt = app();
        rt.click("channel/ch-design");
        settle(&mut rt);
        rt.click("private/members");
        settle(&mut rt);
        rt.click("private/leave");
        settle(&mut rt);
        assert_eq!(shown_text(&rt, "private/leave/ask"), "Leave design-review? A member must add you back.");
        rt.update(|s, tx| left(s, tx, Ok(json!(null))));
        settle(&mut rt);
        assert!(rt.state.place == Place::Inbox);
        assert!(rt.presented("private/members/pop").is_none());
    }
}
