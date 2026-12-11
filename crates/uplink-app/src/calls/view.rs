//! What calls draw: the voice rooms with who is in them (`.voice`, `.vp`), the Voice connected
//! panel (`.vc`), mute and deafen in the user bar (`.me`), the list of who to ask to join, and an
//! ask to join you got.

use rune::{Align, El, Icon, col, el, icon, row, text};

use super::{Calls, InCall, LiveCall, Participant, Status};
use crate::cat::{self, Cat, Eyes};
use crate::icons;
use crate::look::{
    BODY, CURRENT, DOCK, FAINT, HOVER, LINE, LIVE, LIVE_BADGE, MUTED, ON_PRIMARY, RAISED, SIDEBAR, SMALL, SPEAK, STRONG,
    TEXT, WAIT, color,
};
use crate::pop;
use crate::shell::{Place, Shell, icon_button};

/// VoiceRooms.tsx: how many rooms show before "All voice rooms". The live ones, the one you're
/// in and the open one always show.
const VOICE_SHOWN: usize = 5;
/// Call.tsx: how many in a call are listed under its room before "and N more".
const SHOWN_IN_SIDEBAR: usize = 5;

/// The Voice section's rows: every channel is a room to talk in, and a direct message is one
/// while it has a call. Rooms with someone in them come first.
pub fn voice_rooms(s: &Shell) -> Vec<El> {
    let calls = &s.calls;
    let mut rooms = s.chat.voice_rooms(|id| calls.call_in(id).is_some());
    rooms.sort_by_key(|(id, ..)| calls.call_in(id).is_none());
    let pinned = |id: &str| {
        calls.call_in(id).is_some()
            || calls.here() == Some(id)
            || (s.place == Place::Conversation && s.chat.is_open(id))
    };
    let shown: Vec<_> = rooms
        .iter()
        .enumerate()
        .filter(|(i, (id, ..))| calls.all_rooms || pinned(id) || *i < VOICE_SHOWN)
        .map(|(_, room)| *room)
        .collect();
    let mut rows = Vec::new();
    for &(id, name, direct) in &shown {
        rows.push(room_row(calls, id, name, direct));
        if let Some(live) = calls.call_in(id) {
            rows.extend(people(calls, live));
        }
    }
    if rooms.len() > shown.len() || calls.all_rooms {
        let label = if calls.all_rooms { "Show less".to_owned() } else { format!("All voice rooms ({})", rooms.len()) };
        let glyph = if calls.all_rooms { &icons::CHEVRON_RIGHT } else { &icons::CHEVRON_DOWN };
        rows.push(
            line("voice/all", &label, glyph, false)
                .checked(calls.all_rooms)
                .on_press(|s: &mut Shell| s.calls.all_rooms = !s.calls.all_rooms),
        );
    }
    if let Some(problem) = &calls.problem
        && !calls.inviting
    {
        rows.push(text(problem.as_str()).key("voice/problem").font(SMALL).color(color(MUTED)).wrap().w_full().px(8.0).py(4.0));
    }
    rows
}

/// A voice room: joins its call, or opens its conversation when you're in it.
fn room_row(calls: &Calls, id: &str, name: &str, direct: bool) -> El {
    let here = calls.here() == Some(id);
    let place = if direct { name.to_owned() } else { format!("#{name}") };
    let who: Vec<&str> = calls.call_in(id).map(|c| c.participants.iter().map(|p| p.name.as_str()).collect()).unwrap_or_default();
    // VoiceRooms.tsx: in a call in another room, a press here moves your call.
    let label = if here {
        format!("{place}, in this call")
    } else if calls.here().is_some() {
        let with = if who.is_empty() { String::new() } else { format!(", with {}", who.join(", ")) };
        format!("{place}, switch your call here{with}")
    } else if !who.is_empty() {
        format!("{place}, join call with {}", who.join(", "))
    } else {
        format!("{place}, join voice")
    };
    let channel = id.to_owned();
    line(&format!("voice/{id}"), name, &icons::VOLUME, here)
        .label(label)
        .on_press(move |s: &mut Shell| super::join(s, &channel))
}

/// `.voice .row`, and `.row.on` for the room you're in.
fn line(key: &str, said: &str, glyph: &'static Icon, on: bool) -> El {
    let tint = color(if on { TEXT } else { MUTED });
    let line = row()
        .key(key.to_owned())
        .role("button")
        .label(said)
        .focusable(true)
        .w_full()
        .min_h(30.0)
        .px(8.0)
        .py(6.0)
        .gap(10.0)
        .center_y()
        .radius(8.0)
        .hover_group()
        .hover_fill(color(HOVER))
        .child(icon(glyph, 18.0).color(tint).group_color(color(TEXT)))
        .child(text(said).font(BODY).color(tint).group_color(color(TEXT)).grow(1.0).min_w(0.0).truncate().a11y_hidden());
    if on { line.fill(color(CURRENT)) } else { line }
}

/// `.vp`: who is in a room's call, each with what they have on.
fn people(calls: &Calls, live: &LiveCall) -> Vec<El> {
    let here = calls.call.as_ref().filter(|call| call.call_id.as_deref() == Some(live.call_id.as_str()));
    let mut rows: Vec<El> =
        live.participants.iter().take(SHOWN_IN_SIDEBAR).map(|p| person(calls, &live.channel_id, p, here)).collect();
    if live.participants.len() > SHOWN_IN_SIDEBAR {
        let more = format!("and {} more", live.participants.len() - SHOWN_IN_SIDEBAR);
        rows.push(
            text(more)
                .key(format!("voice/{}/more", live.channel_id))
                .font(BODY)
                .color(color(MUTED))
                .pl(34.0)
                .pr(8.0)
                .py(3.0),
        );
    }
    rows
}

fn person(calls: &Calls, channel_id: &str, p: &Participant, here: Option<&InCall>) -> El {
    // Your own row shows what you just pressed, and deafened, which the room doesn't know.
    let me = here.filter(|_| calls.me.as_deref() == Some(p.member_id.as_str()));
    let (camera, muted, deafened, screen) = match me {
        Some(call) => (call.camera, calls.silent(), calls.deafened, call.screen.is_some()),
        None => (p.camera, p.muted, false, p.screen),
    };
    // Muting yourself stops your ring at once, before LiveKit hears the quiet (the mockup's `flags`).
    let speaking = here.is_some() && calls.speaking.contains(&p.member_id) && !(me.is_some() && calls.silent());
    let face = if p.kind == "agent" {
        cat::face(Cat::of(&p.member_id, &p.name), Eyes::Idle, 24.0)
    } else {
        crate::chat::face(&p.member_id, &p.name, 24.0)
    };
    let mut avatar = el().size(24.0, 24.0).child(face);
    if speaking {
        // `.vp.speaking img`: a ring in --speak, 2 points off the face.
        avatar = avatar.child(
            el().key(format!("voice/{channel_id}/{}/speaking", p.member_id))
                .absolute(-4.0, -4.0)
                .size(32.0, 32.0)
                .radius(16.0)
                .border(2.0, color(SPEAK)),
        );
    }
    let mut flags = row().gap(6.0).center_y();
    let mut said = vec![p.name.clone()];
    for (on, glyph, what) in [
        (camera, &icons::VIDEO, "camera on"),
        (muted, &icons::MIC_OFF, "muted"),
        (deafened, &icons::HEADPHONE_OFF, "deafened"),
    ] {
        if on {
            flags = flags.child(icon(glyph, 14.0).color(color(FAINT)));
            said.push(what.into());
        }
    }
    if screen {
        flags = flags.child(
            el().radius(4.0).px(5.0).py(1.0).fill(color(LIVE)).child(text("LIVE").font(LIVE_BADGE).color(color(0xffffff))),
        );
        said.push("sharing their screen".into());
    }
    if speaking {
        said.push("speaking".into());
    }
    row()
        .key(format!("voice/{channel_id}/{}", p.member_id))
        .label(said.join(", "))
        .w_full()
        .pl(34.0)
        .pr(8.0)
        .py(3.0)
        .gap(8.0)
        .center_y()
        .radius(8.0)
        .hover_fill(color(HOVER))
        .child(avatar)
        .child(text(p.name.as_str()).font(BODY).color(color(MUTED)).grow(1.0).min_w(0.0).truncate().a11y_hidden())
        .child(flags)
}

/// `.vc`: the call you're in, over the user bar, with what you can do in it.
pub fn connected_panel(s: &Shell) -> Option<El> {
    let call = s.calls.call.as_ref()?;
    let (status, tint) = match call.status {
        Status::Connected => ("Voice connected", SPEAK),
        Status::Joining => ("Joining", WAIT),
        Status::Reconnecting => ("Reconnecting", WAIT),
    };
    let room = s.chat.channel_name(&call.channel_id).unwrap_or("");
    let team = s.teams.get(s.team).map_or("", |team| team.name.as_str());
    let words = col()
        .grow(1.0)
        .min_w(0.0)
        .child(
            row()
                .key("call/status")
                .gap(6.0)
                .center_y()
                .child(icon(&icons::SIGNAL, 14.0).color(color(tint)))
                .child(text(status).font(STRONG).color(color(tint))),
        )
        .child(text(format!("{room} in {team}")).key("call/where").font(SMALL).color(color(MUTED)).truncate());
    let noise = icon_button(
        "call/noise",
        "Noise suppression",
        if call.noise { &icons::WAVEFORM_ON } else { &icons::WAVEFORM },
        32.0,
    )
    .checked(call.noise)
    .on_press(super::toggle_noise);
    let invite = icon_button("call/invite", "Ask someone to join", &icons::USER_ADD, 32.0)
        .checked(s.calls.inviting)
        .on_press(super::toggle_inviting);
    let disconnect = icon_button("call/disconnect", "Disconnect", &icons::PHONE_OFF, 32.0)
        .hover_fill(color(LIVE))
        .on_press(super::disconnect);
    let top = row().w_full().gap(8.0).center_y().child(words).children([noise, invite, disconnect]);
    let camera = act("call/camera", call.camera, ("Camera", &icons::VIDEO), ("Camera on", &icons::VIDEO_OFF))
        .on_press(super::toggle_camera);
    let screen = act(
        "call/screen",
        call.screen.is_some(),
        ("Share screen", &icons::SCREEN_SHARE),
        ("Stop sharing", &icons::SCREEN_SHARE_OFF),
    )
    .on_press(super::toggle_screen);
    Some(
        col()
            .key("call")
            .role("region")
            .label("Voice connected")
            .w_full()
            .pt(10.0)
            .px(10.0)
            .pb(8.0)
            .fill(color(DOCK))
            .border_sides([1.0, 0.0, 0.0, 0.0], color(LINE))
            .child(top)
            .child(col().w_full().mt(8.0).equal_columns(2).gap(8.0).children([camera, screen])),
    )
}

/// `.vc .act`: a wide toggle with its word, filled while it's on.
fn act(key: &str, on: bool, off_look: (&str, &'static Icon), on_look: (&str, &'static Icon)) -> El {
    let (said, glyph) = if on { on_look } else { off_look };
    let ink = color(if on { ON_PRIMARY } else { TEXT });
    let button = row()
        .key(key.to_owned())
        .role("button")
        .label(said)
        .checked(on)
        .focusable(true)
        .h(32.0)
        .gap(8.0)
        .center()
        .radius(8.0)
        .child(icon(glyph, 18.0).color(ink))
        .child(text(said).font(ACT).color(ink).a11y_hidden());
    if on { button.fill(color(TEXT)) } else { button.fill(color(RAISED)).hover_fill(color(HOVER)) }
}

/// `.vc .act`'s words.
const ACT: rune::TextStyle = rune::TextStyle::new(12.5, 500.0).lh(12.5 * 1.45);

/// Mute and deafen, for the user bar beside the settings button (`.me .iconbtn`, red while on).
pub fn user_buttons(s: &Shell) -> [El; 2] {
    let calls = &s.calls;
    let mute = if calls.silent() { ("Unmute", &icons::MIC_OFF) } else { ("Mute", &icons::MIC) };
    let deafen = if calls.deafened { ("Undeafen", &icons::HEADPHONE_OFF) } else { ("Deafen", &icons::HEADPHONES) };
    [
        me_button("me/mute", mute, calls.silent()).on_press(super::toggle_mute),
        me_button("me/deafen", deafen, calls.deafened).on_press(super::toggle_deafen),
    ]
}

fn me_button(key: &str, (said, glyph): (&str, &'static Icon), on: bool) -> El {
    el().key(key.to_owned())
        .role("button")
        .label(said)
        .checked(on)
        .focusable(true)
        .size(32.0, 32.0)
        .center()
        .radius(8.0)
        .hover_group()
        .hover_fill(color(HOVER))
        .child(icon(glyph, 18.0).color(color(if on { LIVE } else { MUTED })).group_color(color(if on { LIVE } else { TEXT })))
}

/// Over everything: the list of who to ask to join, and an ask to join you got.
pub fn overlays(s: &Shell) -> Vec<El> {
    let mut over = Vec::new();
    if s.calls.inviting && s.calls.call.is_some() {
        over.extend(invite_list(s));
    }
    if let Some(ring) = ring(s) {
        over.push(ring);
    }
    over
}

/// Your teammates who aren't in the call, to ask to join it.
fn invite_list(s: &Shell) -> [El; 2] {
    let calls = &s.calls;
    let inside: Vec<&str> = calls
        .call
        .as_ref()
        .and_then(|call| calls.call_in(&call.channel_id))
        .map(|live| live.participants.iter().map(|p| p.member_id.as_str()).collect())
        .unwrap_or_default();
    let mut members: Vec<(&String, &String)> = s
        .chat
        .names()
        .iter()
        .filter(|(id, _)| calls.me.as_deref() != Some(id.as_str()) && !inside.contains(&id.as_str()))
        .collect();
    members.sort_by(|a, b| a.1.cmp(b.1));
    let mut children = vec![pop::title("Ask to join")];
    if members.is_empty() {
        children.push(pop::note("call/invite/nobody", "Everyone's already here."));
    }
    for (id, name) in members {
        let member = id.clone();
        children.push(
            pop::person(id, name, None)
                .key(format!("call/invite/{id}"))
                .role("button")
                .label(format!("Ask {name} to join"))
                .focusable(true)
                .radius(8.0)
                .hover_fill(color(HOVER))
                .on_press(move |s: &mut Shell| super::invite(s, &member)),
        );
    }
    if let Some(problem) = &calls.problem {
        children.push(pop::note("call/invite/problem", problem));
    }
    pop::pop("call/invite/list", "Ask to join", "call/invite", Align::End, super::close_inviting, children)
}

/// An ask to join a call, pinned at the window's top right until you answer it.
fn ring(s: &Shell) -> Option<El> {
    let invite = s.calls.ringing()?;
    let room = s.chat.channel_name(&invite.channel_id).unwrap_or("a call");
    let asked = format!("{} asks you to join", invite.invited_by.name);
    let (decline_id, join_id) = (invite.invite_id.clone(), invite.invite_id.clone());
    let decline = icon_button("ring/decline", "Decline", &icons::PHONE_OFF, 36.0)
        .hover_fill(color(LIVE))
        .on_press(move |s: &mut Shell| super::decline(s, &decline_id));
    let join = el()
        .key("ring/join")
        .role("button")
        .label("Join")
        .focusable(true)
        .size(36.0, 36.0)
        .center()
        .radius(18.0)
        .fill(color(SPEAK))
        .child(icon(&icons::PHONE, 18.0).color(color(SIDEBAR)))
        .on_press(move |s: &mut Shell| super::accept(s, &join_id));
    Some(
        row()
            .key("ring")
            .role("alertdialog")
            .label(format!("{asked}, in {room}"))
            .w(320.0)
            .padding(12.0)
            .gap(12.0)
            .center_y()
            .radius(12.0)
            .fill(color(RAISED))
            .border(1.0, color(LINE))
            .pin(None, Some(16.0), Some(16.0), None)
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .child(text(asked).key("ring/who").font(STRONG).color(color(TEXT)).truncate())
                    .child(text(room).key("ring/where").font(SMALL).color(color(MUTED)).truncate()),
            )
            .child(decline)
            .child(join),
    )
}
