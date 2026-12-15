//! What calls draw: the voice rooms with who is in them (`.voice`, `.vp`), the Voice connected
//! panel (`.vc`) with the camera and share pickers, the stage of cameras and shared screens over
//! the call's conversation, mute and deafen in the user bar (`.me`), the list of who to ask to
//! join, and an ask to join you got.

use rune::{Align, Beat, Easing, El, Icon, Sequence, SurfaceFit, Transition, col, el, icon, row, text};

use super::{
    CameraQuality, Calls, Feed, InCall, LiveCall, NO_SHARE_SOUND, Participant, Picker, SHARE_SOUND, Share, SourceKind,
    Sources, Status,
};
use crate::cat::{self, Cat, Eyes};
use crate::icons;
use crate::look::{
    BODY, CURRENT, DOCK, FAINT, HOVER, LINE, LIVE, LIVE_BADGE, MUTED, ON_PRIMARY, PRIMARY, RAISED, SIDEBAR, SMALL, SPEAK,
    STRONG, TEXT, WAIT, color, motion, pressable, press_row,
};
use crate::pop;
use crate::people::button;
use crate::shell::{Place, Shell, icon_button, nav};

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
    // Joining opens the room's conversation, so it's a cut like any other place you go; the
    // Voice connected panel still rises (`connected_panel`).
    line(&format!("voice/{id}"), name, &icons::VOLUME, here)
        .label(label)
        .on_press_tx(nav(move |s: &mut Shell| super::join(s, &channel)))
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
    press_row(if on { line.fill(color(CURRENT)) } else { line })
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
        Some(call) => (call.camera.is_some(), calls.silent(), calls.deafened, call.screen.is_some()),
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
    if here.is_some() {
        // `.vp.speaking img`: a ring in --speak, 2 points off the face. It stays for everyone in
        // your call and only its colour comes and goes, so speech that starts and stops often
        // fades the ring rather than blinking it.
        avatar = avatar.child(speaking_ring(format!("voice/{channel_id}/{}/speaking", p.member_id), speaking, 32.0, 16.0, -4.0));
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
            // Joining turns to Voice connected when the room answers your join: the mark's colour
            // moves from waiting to speaking and the words cross over.
            row()
                .key("call/status")
                .min_w(0.0)
                .gap(6.0)
                .center_y()
                .motion(motion::STATE)
                .child(icon(&icons::SIGNAL, 14.0).color(color(tint)))
                .child(status_words(status, tint)),
        )
        .child({
            // Where the call is, which opens its conversation from wherever you are.
            let channel = call.channel_id.clone();
            text(format!("{room} in {team}"))
                .key("call/where")
                .role("button")
                .help("Open the call")
                .focusable(true)
                .font(SMALL)
                .color(color(MUTED))
                .hover_group()
                .group_color(color(TEXT))
                .truncate()
                .on_press_tx(nav(move |s: &mut Shell| super::join(s, &channel)))
        });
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
    // Settings, Audio & video: the microphone, speaker and camera this call uses.
    let settings = icon_button("call/settings", "Audio and video settings", &icons::SETTINGS, 32.0)
        .on_press_tx(nav(|s: &mut Shell| crate::settings::open_at(s, crate::settings::Section::AudioVideo)));
    // The buttons sit close, each with its own round hover, so the status keeps its words.
    let buttons = row().gap(2.0).center_y().children([noise, settings, invite, disconnect]);
    let top = row().w_full().gap(6.0).center_y().child(words).child(buttons);
    let camera = act("call/camera", call.camera.is_some(), ("Camera", &icons::VIDEO), ("Camera on", &icons::VIDEO_OFF))
        .on_press(super::toggle_camera);
    let screen = act(
        "call/screen",
        call.screen.is_some(),
        ("Share screen", &icons::SCREEN_SHARE),
        ("Stop sharing", &icons::SCREEN_SHARE_OFF),
    )
    .on_press(super::toggle_screen);
    let mut panel_acts = vec![col().w_full().mt(8.0).equal_columns(2).gap(8.0).children([camera, screen])];
    panel_acts.extend(sharing(&s.calls, call));
    Some(
        col()
            .key("call")
            .role("region")
            .label("Voice connected")
            // It rises from the window's bottom edge, where it sits, as you join; joining is a
            // cut for the conversation it opens, so the panel plays its entrance even then.
            .transition(rises())
            .transition_motion(motion::REVEAL_IN, motion::REVEAL_OUT)
            .enter_in_instant()
            .w_full()
            .pt(10.0)
            .px(10.0)
            .pb(8.0)
            .fill(color(DOCK))
            .border_sides([1.0, 0.0, 0.0, 0.0], color(LINE))
            .child(top)
            .children(panel_acts),
    )
}

/// Under Camera and Share screen while you share one of several screens and windows: what you're
/// sending, so it's never a surprise, and Change, to send another instead.
fn sharing(calls: &Calls, call: &InCall) -> Option<El> {
    let shared = call.shared.as_ref().filter(|_| call.screen.is_some() && calls.source_choice().is_some())?;
    let change = text("Change")
        .key("call/share/change")
        .role("button")
        .help("Share another screen or window")
        .focusable(true)
        .font(SMALL)
        .color(color(MUTED))
        .hover_group()
        .group_color(color(TEXT))
        .on_press(super::change_share);
    Some(
        row()
            .w_full()
            .mt(8.0)
            .px(2.0)
            .gap(8.0)
            .center_y()
            .child(
                text(format!("Sharing {}", shared.name))
                    .key("call/share/what")
                    .font(SMALL)
                    .color(color(MUTED))
                    .truncate()
                    .min_w(0.0)
                    .shrink(),
            )
            .child(el().grow(1.0))
            .child(change),
    )
}

/// The call you're in, over the main view while it shows anything but the call's own
/// conversation, so the call stays in reach: where it is and who's in it, mute, Open call and
/// Leave.
pub fn bar(s: &Shell) -> Option<El> {
    let calls = &s.calls;
    let call = calls.call.as_ref()?;
    if s.place == Place::Conversation && s.chat.is_open(&call.channel_id) {
        return None;
    }
    let (status, tint) = match call.status {
        Status::Connected => ("Voice connected", SPEAK),
        Status::Joining => ("Joining", WAIT),
        Status::Reconnecting => ("Reconnecting", WAIT),
    };
    let room = s.chat.channel_name(&call.channel_id).unwrap_or("the call");
    let here = calls.call_in(&call.channel_id).map_or(0, |live| live.participants.len());
    let who = match here {
        0 | 1 => format!("#{room}"),
        n => format!("#{room} \u{b7} {n} in the call"),
    };
    let mute = if calls.silent() { ("Unmute", &icons::MIC_OFF) } else { ("Mute", &icons::MIC) };
    let channel = call.channel_id.clone();
    let open = button("callbar/open", "Open call", false).on_press_tx(nav(move |s: &mut Shell| super::join(s, &channel)));
    let leave = icon_button("callbar/leave", "Leave the call", &icons::PHONE_OFF, 32.0)
        .hover_fill(color(LIVE))
        .on_press(super::disconnect);
    Some(
        row()
            .key("callbar")
            .role("region")
            .label(format!("{status} in {room}"))
            // Leaving from it closes it up softly; going to another place shows it at once.
            .transition(motion::reveal())
            .transition_motion(motion::REVEAL_IN, motion::REVEAL_OUT)
            .w_full()
            .h(44.0)
            .px(16.0)
            .gap(10.0)
            .center_y()
            .fill(color(DOCK))
            .border_sides([1.0, 0.0, 1.0, 0.0], color(LINE))
            .child(icon(&icons::SIGNAL, 14.0).color(color(tint)).motion(motion::STATE))
            .child(status_words(status, tint).a11y_hidden())
            .child(text(who).key("callbar/where").font(SMALL).color(color(MUTED)).truncate().min_w(0.0).shrink().a11y_hidden())
            .child(el().grow(1.0))
            .child(me_button("callbar/mute", mute, calls.silent()).help(mute.0).on_press(super::toggle_mute))
            .child(open)
            .child(leave),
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

/// Mute and deafen are pressed tens of times a call: the press shows at once, the red comes and
/// goes on a short colour change, and the icon swaps in place.
fn me_button(key: &str, (said, glyph): (&str, &'static Icon), on: bool) -> El {
    let button = el()
        .key(key.to_owned())
        .role("button")
        .label(said)
        .checked(on)
        .focusable(true)
        .size(32.0, 32.0)
        .center()
        .radius(8.0)
        .hover_group()
        .hover_fill(color(HOVER))
        .motion(motion::STATE)
        .child(icon(glyph, 18.0).color(color(if on { LIVE } else { MUTED })).group_color(color(if on { LIVE } else { TEXT })));
    pressable(button, true)
}

/// The green ring around someone speaking, kept in place while they're quiet so it fades rather
/// than blinks: `size` across, `inset` outside the face or tile it rings.
fn speaking_ring(key: String, speaking: bool, size: f32, radius: f32, inset: f32) -> El {
    el().key(key)
        .absolute(inset, inset)
        .size(size, size)
        .radius(radius)
        .border(2.0, color(SPEAK).alpha(if speaking { 1.0 } else { 0.0 }))
        .motion(motion::SPEAKING)
        .a11y_hidden()
}

/// The call's state in words, keyed by them so a new state crosses over the old one.
fn status_words(status: &str, tint: u32) -> El {
    text(status)
        .key(format!("call/status/{status}"))
        .font(STRONG)
        .color(color(tint))
        .truncate()
        .min_w(0.0)
        .transition(Transition::opacity())
        .transition_motion(motion::SWAP, motion::SWAP)
}

/// The Voice connected panel's entrance: up a little from the window's bottom edge, where it
/// sits, then out as `motion::reveal` goes.
fn rises() -> Transition {
    Transition::asymmetric(Transition::offset(0.0, 8.0).combined(Transition::opacity()), Transition::opacity()).hold_layout()
}

/// The Join button's breath while a call rings: a green ring that brightens and dims, so a
/// person reaching you is seen without anything moving. Reduce Motion holds its first, calm pose.
const BREATH: &[Beat] = &[
    Beat::new(0.0).opacity(0.35),
    Beat::new(0.8).opacity(1.0).easing(Easing::EASE_IN_OUT),
    Beat::new(1.6).opacity(0.35).easing(Easing::EASE_IN_OUT),
];

/// Over everything: the list of who to ask to join, and an ask to join you got.
pub fn overlays(s: &Shell) -> Vec<El> {
    let mut over = Vec::new();
    if s.calls.inviting && s.calls.call.is_some() {
        over.extend(invite_list(s));
    }
    if s.calls.call.is_some() {
        match s.calls.picker {
            Some(Picker::Camera) => over.extend(camera_picker(s)),
            Some(Picker::Share) => over.extend(share_picker(&s.calls)),
            None => {}
        }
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
    let (decline_id, join_id, escape_id) = (invite.invite_id.clone(), invite.invite_id.clone(), invite.invite_id.clone());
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
        .child(
            el().key("ring/join/breath")
                .absolute(-4.0, -4.0)
                .size(44.0, 44.0)
                .radius(22.0)
                .border(2.0, color(SPEAK))
                .sequence(Sequence::new(BREATH).repeating())
                .a11y_hidden(),
        )
        .child(icon(&icons::PHONE, 18.0).color(color(SIDEBAR)))
        .on_press(move |s: &mut Shell| super::accept(s, &join_id));
    Some(
        row()
            .key("ring")
            .role("alertdialog")
            // Escape declines it, as the topmost thing open.
            .on_escape(move |s: &mut Shell, _| super::decline(s, &escape_id))
            .label(format!("{asked}, in {room}"))
            // A person reaching you is the one thing the room brings that moves: it slides in from
            // the window's edge, beside which it's pinned, and fades when answered.
            .transition(Transition::asymmetric(
                Transition::offset(12.0, 0.0).combined(Transition::opacity()),
                Transition::opacity(),
            ))
            .transition_motion(motion::TOAST_IN, motion::TOAST_OUT)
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
            .child(pressable(join, true)),
    )
}

/// What the team's limit leaves out, and who can change it (DESIGN.md, Call quality).
const ABOVE_LIMIT: &str = "Your team allows Standard call quality at most. An admin can change it in Settings, Calls.";

/// The camera picker: which camera when there are several, its quality, then Turn on camera.
fn camera_picker(s: &Shell) -> [El; 2] {
    let calls = &s.calls;
    let mut children = Vec::new();
    if calls.cameras.len() > 1 {
        children.push(pop::title("Camera"));
        let device = super::camera_device(s);
        let picked = device.as_deref().or(calls.cameras.first().map(|c| c.id.as_str()));
        for (i, camera) in calls.cameras.iter().enumerate() {
            let id = camera.id.clone();
            children.push(
                choice(&format!("call/camera/device/{i}"), &camera.name, None, picked == Some(camera.id.as_str()), true)
                    .on_press(move |s: &mut Shell| super::pick_camera(s, &id)),
            );
        }
    }
    children.push(pop::title("Quality"));
    let picked = calls.camera_to_send();
    for (quality, key, said, detail) in [
        (CameraQuality::P720, "720p", "720p", "1280 by 720 at 30 fps"),
        (CameraQuality::P1080, "1080p", "1080p", "1920 by 1080 at 30 fps"),
    ] {
        let allowed = calls.camera_allowed(quality);
        children.push(
            choice(&format!("call/camera/{key}"), said, Some(detail), picked == quality, allowed)
                .on_press(move |s: &mut Shell| super::pick_camera_quality(s, quality)),
        );
    }
    if !calls.camera_allowed(CameraQuality::P1080) {
        children.push(pop::note("call/camera/limit", ABOVE_LIMIT));
    }
    let actions = row()
        .w_full()
        .px(8.0)
        .pt(10.0)
        .pb(4.0)
        .gap(8.0)
        .justify_end()
        .child(button("call/camera/cancel", "Cancel", false).on_press(super::close_picker))
        .child(button("call/camera/on", "Turn on camera", true).on_press(super::turn_on_camera));
    pop::pop_with_actions("call/camera/picker", "Turn on camera", "call/camera", Align::Start, super::close_picker, children, Some(actions))
}

/// The share picker: which screen or window when there's a choice, the share's quality, whether
/// it sends the computer's sound, then Share. While you share, it changes what's shared.
fn share_picker(calls: &Calls) -> [El; 2] {
    let mut children = sources_to_pick(calls);
    children.push(pop::title("Quality"));
    let picked = calls.share_to_send();
    for (share, key, said, detail) in [
        (Share::Sharp, "sharp", "Sharp", "1080p at 15 fps, for text and detail"),
        (Share::Balanced, "balanced", "Balanced", "1080p at 30 fps"),
    ] {
        let allowed = calls.share_allowed(share);
        children.push(
            choice(&format!("call/share/{key}"), said, Some(detail), picked == share, allowed)
                .on_press(move |s: &mut Shell| super::pick_share(s, share)),
        );
    }
    if !calls.share_allowed(Share::Balanced) {
        children.push(pop::note("call/share/limit", ABOVE_LIMIT));
    }
    let detail = if SHARE_SOUND { "What your computer plays, without this call" } else { NO_SHARE_SOUND };
    children.push(pop::title("Sound"));
    children.push(
        tick("call/share/sound", "Share sound", detail, SHARE_SOUND && calls.share_sound, SHARE_SOUND)
            .on_press(super::toggle_share_sound),
    );
    let actions = row()
        .w_full()
        .px(8.0)
        .pt(10.0)
        .pb(4.0)
        .gap(8.0)
        .justify_end()
        .child(button("call/share/cancel", "Cancel", false).on_press(super::close_picker))
        .child(button("call/share/start", "Share", true).on_press(super::start_share));
    let sharing = calls.call.as_ref().is_some_and(|call| call.screen.is_some());
    let label = if sharing { "Change what you share" } else { "Share your screen" };
    pop::pop_with_actions("call/share/picker", label, "call/screen", Align::End, super::close_picker, children, Some(actions))
}

/// The share picker's screens and windows to choose from, with the one to share marked. With one
/// screen and no window there's nothing to choose: Share sends it, as before. Where the
/// computer's own picker asks once the share starts, the picker says so instead.
fn sources_to_pick(calls: &Calls) -> Vec<El> {
    let mut children = Vec::new();
    match &calls.sources {
        Sources::SystemPicks => {
            children.push(pop::title("Screen or window"));
            children.push(pop::note(
                "call/share/system-picks",
                "Your computer asks which screen or window to share once you press Share.",
            ));
        }
        Sources::Listing => {
            children.push(pop::title("Screen or window"));
            children.push(pop::note("call/share/listing", "Looking for your screens and windows\u{2026}"));
        }
        Sources::Listed(_) | Sources::Unlisted => {}
    }
    let Some(sources) = calls.source_choice() else { return children };
    let picked = calls.source_to_send().map(|source| (source.kind, source.id));
    for (kind, title, key) in [(SourceKind::Screen, "Screens", "screen"), (SourceKind::Window, "Windows", "window")] {
        let of_kind: Vec<_> = sources.iter().filter(|source| source.kind == kind).collect();
        if of_kind.is_empty() {
            continue;
        }
        children.push(pop::title(title));
        for (i, source) in of_kind.into_iter().enumerate() {
            let id = source.id;
            let on = picked == Some((kind, id));
            children.push(
                choice(&format!("call/share/{key}/{i}"), &source.name, source.detail.as_deref(), on, true)
                    .on_press(move |s: &mut Shell| super::pick_source(s, kind, id)),
            );
        }
    }
    children
}

/// One of a picker's choices: a round mark, its name and what it means. One the team's limit
/// leaves out stays in the list, unavailable.
fn choice(key: &str, said: &str, detail: Option<&str>, picked: bool, allowed: bool) -> El {
    let mut mark = el().size(16.0, 16.0).center().radius(8.0).border(1.5, color(if picked { PRIMARY } else { FAINT }));
    if picked {
        mark = mark.child(el().size(8.0, 8.0).radius(4.0).fill(color(PRIMARY)));
    }
    let mut words = col().grow(1.0).min_w(0.0).child(text(said).font(BODY).color(color(TEXT)).a11y_hidden());
    if let Some(detail) = detail {
        words = words.child(text(detail).font(SMALL).color(color(MUTED)).truncate().a11y_hidden());
    }
    let label = detail.map_or_else(|| said.to_owned(), |detail| format!("{said}, {detail}"));
    let line = row()
        .key(key.to_owned())
        .role("radio")
        .label(label)
        .checked(picked)
        .w_full()
        .min_h(36.0)
        .px(8.0)
        .py(4.0)
        .gap(10.0)
        .center_y()
        .radius(8.0)
        .child(mark)
        .child(words);
    if allowed { line.focusable(true).hover_fill(color(HOVER)) } else { line.disabled(true).opacity(0.45) }
}

/// A box to tick in a picker, with what ticking it means.
fn tick(key: &str, said: &str, detail: &str, on: bool, allowed: bool) -> El {
    let mut mark = el().size(16.0, 16.0).center().radius(4.0).border(1.5, color(if on { PRIMARY } else { FAINT }));
    if on {
        mark = mark.fill(color(PRIMARY)).child(icon(&icons::CHECK, 12.0).color(color(ON_PRIMARY)));
    }
    let line = row()
        .key(key.to_owned())
        .role("checkbox")
        .label(said)
        .checked(on)
        .w_full()
        .min_h(36.0)
        .px(8.0)
        .py(4.0)
        .gap(10.0)
        .center_y()
        .radius(8.0)
        .child(mark)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(text(said).font(BODY).color(color(TEXT)).a11y_hidden())
                .child(text(detail).key(format!("{key}/detail")).font(SMALL).color(color(MUTED)).wrap()),
        );
    if allowed { line.focusable(true).hover_fill(color(HOVER)) } else { line.disabled(true) }
}

/// Camera tiles past this many get smaller (DESIGN.md, Calls: "More than six cameras make the
/// tiles compact, up to twelve and then one +N tile").
const ROOMY: usize = 6;
const MOST_CAMERAS: usize = 12;

/// Someone on the stage: their camera or their screen.
#[derive(Clone, Copy)]
struct Tile<'a> {
    member: &'a str,
    name: &'a str,
    agent: bool,
    you: bool,
    /// Yours, sent from another device you're in the call on.
    elsewhere: bool,
}

impl<'a> Tile<'a> {
    fn of(p: &'a Participant) -> Self {
        Tile { member: &p.member_id, name: &p.name, agent: p.kind == "agent", you: false, elsewhere: false }
    }

    /// The tile's key under `stage/screen/` or `stage/camera/`.
    fn key(&self) -> String {
        if self.elsewhere { super::elsewhere(self.member) } else { self.member.to_owned() }
    }
}

/// The stage over the call's conversation (DESIGN.md, Calls): shared screens first and largest,
/// then a tile for each camera that's on, soft gray with no edge, the one speaking with an inset
/// green line. A call with no camera and no screen has no stage, so the conversation stays in view.
///
/// You may be in the call from another device too: the room's flags for you are for all your
/// devices together, so what that device sends shows beside what this one does.
pub fn stage(s: &Shell, window_height: f32) -> Option<El> {
    let calls = &s.calls;
    let call = calls.call.as_ref()?;
    if s.place != Place::Conversation || !s.chat.is_open(&call.channel_id) {
        return None;
    }
    let me = calls.me.as_deref().unwrap_or_default();
    let live = calls.call_in(&call.channel_id);
    let others: Vec<&Participant> =
        live.map(|live| live.participants.iter().filter(|p| p.member_id != me).collect()).unwrap_or_default();
    let myself = live.and_then(|live| live.participants.iter().find(|p| p.member_id == me));
    let my_name = myself.map_or("You", |p| p.name.as_str());
    let mine = Tile { member: me, name: my_name, agent: false, you: true, elsewhere: false };
    let other_device = Tile { elsewhere: true, ..mine };
    // Another device's picture shows once it arrives, or while the room says it's on and this
    // device sends none (when both send, the flag can't tell them apart). Just after this device
    // stops, the room's flag may still be this device's, until the room answers again.
    let from_elsewhere = |feed: Feed, here: bool, flagged: bool| {
        calls.video(&super::elsewhere(me), feed).is_some() || (!here && flagged && !call.stopped_unheard)
    };
    let mut screens: Vec<Tile> = others.iter().filter(|p| p.screen).map(|p| Tile::of(p)).collect();
    if call.screen.is_some() {
        screens.push(mine);
    }
    if from_elsewhere(Feed::Screen, call.screen.is_some(), myself.is_some_and(|p| p.screen)) {
        screens.push(other_device);
    }
    let mut cameras: Vec<Tile> = Vec::new();
    if call.camera.is_some() {
        cameras.push(mine);
    }
    if from_elsewhere(Feed::Camera, call.camera.is_some(), myself.is_some_and(|p| p.camera)) {
        cameras.push(other_device);
    }
    cameras.extend(others.iter().filter(|p| p.camera).map(|p| Tile::of(p)));
    if screens.is_empty() && cameras.is_empty() {
        return None;
    }
    let mut stage = col().key("stage").role("region").label("Call stage").w_full().px(16.0).pt(4.0).pb(12.0).gap(8.0);
    // Beside a screen the cameras are a strip under it; alone they're the stage.
    let (width, gap) = match (screens.is_empty(), cameras.len() > ROOMY) {
        (true, false) => (248.0, 8.0),
        (true, true) | (false, false) => (176.0, 8.0),
        (false, true) => (132.0, 6.0),
    };
    let strip = if cameras.is_empty() { 0.0 } else { width * 9.0 / 16.0 + 8.0 };
    let each = screen_height(window_height, screens.len(), strip);
    for screen in &screens {
        stage = stage.child(screen_tile(calls, screen, each));
    }
    if !cameras.is_empty() {
        let more = cameras.len().saturating_sub(MOST_CAMERAS);
        let shown = if more > 0 { MOST_CAMERAS - 1 } else { cameras.len() };
        let mut strip = row().key("stage/cameras").w_full().gap(gap).flex_wrap().justify_center();
        for camera in &cameras[..shown] {
            strip = strip.child(camera_tile(calls, camera, width));
        }
        if more > 0 {
            let more = cameras.len() - shown;
            strip = strip.child(
                el().key("stage/more")
                    .label(format!("{more} more cameras"))
                    .size(width, width * 9.0 / 16.0)
                    .center()
                    .radius(10.0)
                    .fill(color(RAISED))
                    .child(text(format!("+{more}")).font(STRONG).color(color(MUTED)).a11y_hidden()),
            );
        }
        stage = stage.child(strip);
    }
    Some(stage)
}

/// How tall each shared screen is: up to `SCREEN_HEIGHT`, less when several screens and the
/// cameras under them would leave the conversation under the stage too little room to read the
/// latest messages and write.
fn screen_height(window_height: f32, screens: usize, strip: f32) -> f32 {
    if screens == 0 {
        return SCREEN_HEIGHT;
    }
    let stage = window_height - crate::look::HEAD_HEIGHT - CONVERSATION_KEEPS;
    let gaps = 16.0 + 8.0 * (screens - 1) as f32;
    ((stage - strip - gaps) / screens as f32).clamp(SMALLEST_SCREEN, SCREEN_HEIGHT)
}

/// A shared screen's height when there's room.
const SCREEN_HEIGHT: f32 = 320.0;
/// Shorter than this and a shared screen can't be read: below it, the conversation gives way.
const SMALLEST_SCREEN: f32 = 90.0;
/// What the conversation under the stage keeps: the message box and the latest messages.
const CONVERSATION_KEEPS: f32 = 220.0;

/// A shared screen, letterboxed so nothing of it is cut.
fn screen_tile(calls: &Calls, tile: &Tile, height: f32) -> El {
    let whose = match (tile.you, tile.elsewhere) {
        (_, true) => "Your screen from another device".to_owned(),
        (true, false) => "Your screen".to_owned(),
        (false, false) => format!("{}'s screen", tile.name),
    };
    let mut screen = el()
        .key(format!("stage/screen/{}", tile.key()))
        .role("img")
        .label(whose.clone())
        .w_full()
        .h(height)
        .radius(10.0)
        .fill(color(DOCK));
    match calls.video(&tile.key(), Feed::Screen) {
        Some(pixels) => screen = screen.pixels_fit(pixels, SurfaceFit::Fit),
        None => screen = screen.center().child(text("Connecting to the screen…").font(SMALL).color(color(FAINT)).a11y_hidden()),
    }
    screen.child(plate(&whose, None))
}

/// A camera, filling its tile; a face until its picture arrives.
fn camera_tile(calls: &Calls, tile: &Tile, width: f32) -> El {
    let height = width * 9.0 / 16.0;
    // Who is speaking is by member, so it's marked on this device's tile and not the other's.
    let speaking =
        calls.speaking.iter().any(|m| m == tile.member) && !(tile.you && calls.silent()) && !tile.elsewhere;
    let mut said = vec![if tile.you { format!("{}, you", tile.name) } else { tile.name.to_owned() }, "camera".into()];
    if tile.elsewhere {
        said.push("from another device".into());
    }
    if speaking {
        said.push("speaking".into());
    }
    let key = tile.key();
    let mut camera = el()
        .key(format!("stage/camera/{key}"))
        .role("img")
        .label(said.join(", "))
        .size(width, height)
        .radius(10.0)
        .fill(color(RAISED));
    match calls.video(&key, Feed::Camera) {
        Some(pixels) => camera = camera.pixels_fit(pixels, SurfaceFit::Fill),
        None => {
            let size = (height * 0.42).round();
            let face = if tile.agent {
                cat::face(Cat::of(tile.member, tile.name), Eyes::Idle, size)
            } else {
                crate::chat::face(tile.member, tile.name, size)
            };
            camera = camera.center().child(face.a11y_hidden());
        }
    }
    // `.tile.speaking`: an inset line in --speak, kept in place so it fades as speech comes and goes.
    camera = camera.child(
        el().key(format!("stage/camera/{key}/speaking"))
            .absolute(0.0, 0.0)
            .size(width, height)
            .radius(10.0)
            .border(2.0, color(SPEAK).alpha(if speaking { 1.0 } else { 0.0 }))
            .motion(motion::SPEAKING)
            .a11y_hidden(),
    );
    let muted = !tile.you && calls.call_here_muted(tile.member);
    let name = if tile.elsewhere { format!("{}, another device", tile.name) } else { tile.name.to_owned() };
    camera.child(plate(&name, muted.then_some(&icons::MIC_OFF)))
}

/// A tile's name, on a dark plate at its bottom left.
fn plate(said: &str, glyph: Option<&'static Icon>) -> El {
    let mut plate = row()
        .pin(Some(8.0), None, None, Some(8.0))
        .max_w(220.0)
        .px(6.0)
        .py(2.0)
        .gap(4.0)
        .center_y()
        .radius(6.0)
        .fill(color(0x000000).alpha(0.55))
        .a11y_hidden();
    if let Some(glyph) = glyph {
        plate = plate.child(icon(glyph, 12.0).color(color(TEXT)));
    }
    plate.child(text(said).font(SMALL).color(color(TEXT)).truncate())
}
