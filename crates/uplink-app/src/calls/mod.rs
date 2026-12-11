//! Calls: the team's voice rooms in the sidebar with who is in each, joining and leaving one, the
//! Voice connected panel, your mute and deafen, and asking someone to join (`calls.invite`) or
//! being asked (`calls.invitations`). This side is the room's: it works, and is tested, without
//! sound. The sound and the screen go over LiveKit in `media`, built with the `livekit` feature.
//!
//! A join is kept as apps/desktop/src/renderer/lib/callSession.ts keeps it: a heartbeat every
//! 20 seconds, a failed beat tried again, a join the room dropped joined again (a few times), and
//! one the room refused for good ended here.

#[cfg(feature = "livekit")]
mod media;
pub mod sample;
#[cfg(test)]
mod tests;
mod view;

use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Map, Value};
use uplink_core::room::RoomApiError;

use crate::room::{Answer, Watch};
use crate::shell::Shell;

pub use view::{connected_panel, overlays, user_buttons, voice_rooms};

/// callSession.ts: `heartbeatMs ?? 20_000`; the room keeps a join 60 seconds without one.
const HEARTBEAT: Duration = Duration::from_secs(20);
/// callSession.ts: how long a failed beat waits before it's tried again, the last one repeating.
const RETRY_MS: [u64; 3] = [2_000, 4_000, 8_000];
/// callSession.ts: `MAX_REJOINS` within `REJOIN_WINDOW_MS`, so a room that keeps dropping the
/// join doesn't keep it joining forever.
const MAX_REJOINS: usize = 4;
const REJOIN_WINDOW: Duration = Duration::from_secs(5 * 60);
/// lib/call.tsx: what the app says when the room ends your join for good.
const REMOVED: &str = "You're no longer in this call.";

#[derive(Default)]
pub struct Calls {
    team: Option<String>,
    me: Option<String>,
    /// The team's live calls (`calls.live`).
    live: Vec<LiveCall>,
    /// Calls you've been asked to join (`calls.invitations`), and the asks you declined here.
    invitations: Vec<Invitation>,
    declined: Vec<String>,
    /// The team's `callQualityLimit` (`teams.settings`): "standard", "high" or "none".
    limit: Option<String>,
    call: Option<InCall>,
    /// Kept from call to call, as Discord keeps them.
    muted: bool,
    deafened: bool,
    /// Every voice room, not only the first few.
    all_rooms: bool,
    /// The list of who to ask to join is open.
    inviting: bool,
    /// What last went wrong, said under the voice rooms or in the list of who to ask.
    problem: Option<String>,
    /// Moves on with every join and leave, so an answer for an older one is left alone.
    generation: u64,
    rejoins: Vec<Instant>,
    failures: usize,
    /// Who's talking now, by member id, as LiveKit hears it.
    speaking: Vec<String>,
    watches: Vec<Watch>,
    #[cfg(feature = "livekit")]
    media: Option<media::Media>,
    /// Connecting to LiveKit, then listening to it.
    #[cfg(feature = "livekit")]
    media_work: Option<Watch>,
}

/// The call you're in, or joining.
struct InCall {
    channel_id: String,
    status: Status,
    call_id: Option<String>,
    participation_id: Option<String>,
    voice: Voice,
    camera: bool,
    screen: Option<Share>,
    /// Noise suppression, which a call at Music quality starts without (lib/callQuality.ts).
    noise: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Status {
    Joining,
    Connected,
    Reconnecting,
}

/// A channel's voice quality (packages/backend/convex/lib/callQuality.ts, `VOICE`).
#[derive(Clone, Copy, PartialEq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Voice {
    #[default]
    Standard,
    High,
    Music,
}

/// A screen share's quality: Balanced, or Sharp where the team's limit is Standard
/// (callQuality.ts, `effectiveShare` from the default). The other choices come with a picker.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Share {
    Sharp,
    Balanced,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LiveCall {
    call_id: String,
    channel_id: String,
    participants: Vec<Participant>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Participant {
    member_id: String,
    name: String,
    /// "person" or "agent".
    kind: String,
    #[serde(default)]
    muted: bool,
    #[serde(default)]
    camera: bool,
    #[serde(default)]
    screen: bool,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Invitation {
    invite_id: String,
    call_id: String,
    channel_id: String,
    invited_by: Person,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Person {
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Joined {
    call_id: String,
    participation_id: String,
    call_quality: Voice,
    #[cfg(feature = "livekit")]
    url: String,
    #[cfg(feature = "livekit")]
    token: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Settings {
    call_quality_limit: Option<String>,
}

impl Calls {
    fn call_in(&self, channel_id: &str) -> Option<&LiveCall> {
        self.live.iter().find(|call| call.channel_id == channel_id)
    }

    /// The channel of the call you're in or joining.
    fn here(&self) -> Option<&str> {
        self.call.as_ref().map(|call| call.channel_id.as_str())
    }

    /// The ask to show: the first one you haven't declined, for a call you're not in.
    fn ringing(&self) -> Option<&Invitation> {
        let current = self.call.as_ref().and_then(|call| call.call_id.as_deref());
        self.invitations
            .iter()
            .find(|i| !self.declined.contains(&i.invite_id) && current != Some(i.call_id.as_str()))
    }

    /// What the room is told: deafened is muted too.
    fn silent(&self) -> bool {
        self.muted || self.deafened
    }

    fn may_rejoin(&mut self) -> bool {
        self.rejoins.retain(|at| at.elapsed() <= REJOIN_WINDOW);
        self.rejoins.len() < MAX_REJOINS
    }
}

fn parse<T: for<'de> Deserialize<'de>>(answer: Answer) -> Result<T, String> {
    answer.and_then(|value| serde_json::from_value(value).map_err(|e| e.to_string()))
}

fn args(team: &str, pairs: &[(&str, Value)]) -> Map<String, Value> {
    let mut args = Map::new();
    args.insert("teamId".into(), Value::String(team.into()));
    for (name, value) in pairs {
        args.insert((*name).into(), value.clone());
    }
    args
}

/// Ends the last team's call (the Electron app's `endAppCall` on a team switch) and watches the
/// shown team's calls, your invitations and its quality limit.
pub fn show_team(s: &mut Shell) {
    hang_up(s, true);
    let calls = &mut s.calls;
    calls.team = s.teams.get(s.team).map(|team| team.id.clone());
    calls.me = s.teams.get(s.team).and_then(|team| team.me.clone());
    calls.live.clear();
    calls.invitations.clear();
    calls.limit = None;
    calls.problem = None;
    calls.inviting = false;
    calls.watches.clear();
    let (Some(room), Some(team)) = (&s.room, calls.team.clone()) else { return };
    type Apply = fn(&mut Calls, Answer);
    let queries: [(&'static str, Apply); 3] = [
        ("calls.live", |c, a| c.live = parse(a).unwrap_or_default()),
        ("calls.invitations", |c, a| c.invitations = parse(a).unwrap_or_default()),
        ("teams.settings", |c, a| {
            c.limit = parse::<Settings>(a).ok().and_then(|s| s.call_quality_limit);
        }),
    ];
    for (function, apply) in queries {
        let team = team.clone();
        calls.watches.push(room.watch(function, args(&team, &[]), move |s, _, answer| {
            // An answer already on its way when the team changed is the old team's.
            if s.calls.team.as_deref() == Some(team.as_str()) {
                apply(&mut s.calls, answer);
            }
        }));
    }
}

/// Joins the call in a voice room from the sidebar, starting it if there is none, and opens its
/// conversation. The room you're in only opens.
fn join(s: &mut Shell, channel_id: &str) {
    crate::chat::open(s, channel_id);
    if s.calls.here() == Some(channel_id) {
        return;
    }
    s.calls.rejoins.clear();
    start(s, channel_id, None, Status::Joining, true);
}

/// Answers an ask to join: into that call, leaving the one you're in.
fn accept(s: &mut Shell, invite_id: &str) {
    let Some(invite) = s.calls.invitations.iter().find(|i| i.invite_id == invite_id).cloned() else { return };
    s.calls.rejoins.clear();
    start(s, &invite.channel_id, Some(invite.call_id), Status::Joining, true);
}

/// Silences an ask on this computer. The room keeps it until the call ends: it has no decline.
fn decline(s: &mut Shell, invite_id: &str) {
    s.calls.declined.push(invite_id.to_owned());
}

/// Leaves the call from the Voice connected panel.
fn disconnect(s: &mut Shell) {
    hang_up(s, true);
}

/// Joins `channel_id`'s call (`call_id` for only that call), out of any call you're in. `leave`
/// ends your old join in the room; a rejoin after the room dropped it has none to end.
fn start(s: &mut Shell, channel_id: &str, call_id: Option<String>, status: Status, leave: bool) {
    hang_up(s, leave);
    let calls = &mut s.calls;
    calls.problem = None;
    calls.call = Some(InCall {
        channel_id: channel_id.to_owned(),
        status,
        call_id: None,
        participation_id: None,
        voice: Voice::Standard,
        camera: false,
        screen: None,
        noise: true,
    });
    let (Some(room), Some(team)) = (&s.room, &calls.team) else { return };
    let mut pairs = vec![("channelId", Value::from(channel_id))];
    if let Some(call_id) = call_id {
        pairs.push(("callId", Value::from(call_id)));
    }
    let generation = calls.generation;
    room.call("calls.join", args(team, &pairs), move |s, _, answer| joined(s, generation, answer));
}

/// The room's answer to a join.
fn joined(s: &mut Shell, generation: u64, answer: Answer) {
    let joined = parse::<Joined>(answer);
    if generation != s.calls.generation {
        // You left or moved on meanwhile: the room made this join for nothing.
        if let Ok(joined) = joined {
            leave_in_room(s, &joined.participation_id);
        }
        return;
    }
    let joined = match joined {
        Ok(joined) => joined,
        Err(problem) => {
            s.calls.call = None;
            s.calls.problem = Some(problem);
            return;
        }
    };
    let Some(call) = s.calls.call.as_mut() else { return };
    call.call_id = Some(joined.call_id.clone());
    call.participation_id = Some(joined.participation_id.clone());
    call.voice = joined.call_quality;
    call.noise = joined.call_quality != Voice::Music;
    s.calls.failures = 0;
    if s.calls.silent() {
        report_media(s);
    }
    beat_after(s, HEARTBEAT);
    connect(s, joined);
}

/// Without sound the join is the call: the room lists you in it.
#[cfg(not(feature = "livekit"))]
fn connect(s: &mut Shell, _: Joined) {
    if let Some(call) = s.calls.call.as_mut() {
        call.status = Status::Connected;
    }
}

#[cfg(feature = "livekit")]
fn connect(s: &mut Shell, joined: Joined) {
    let (Some(room), Some(call)) = (s.room.clone(), s.calls.call.as_ref()) else { return };
    let settings = media::Settings {
        voice: call.voice,
        muted: s.calls.silent(),
        deafened: s.calls.deafened,
        noise: call.noise,
    };
    let generation = s.calls.generation;
    let connecting = media::connect(joined.url, joined.token, settings);
    s.calls.media_work = Some(room.spawn(connecting, move |s, _, connected| {
        if generation != s.calls.generation {
            return;
        }
        match connected {
            Ok((media, heard)) => {
                // Mute or deafen pressed while joining reached only the room: the call's sound
                // follows them now, since it started with what was set when joining began.
                media.set_muted(s.calls.silent());
                media.set_deafened(s.calls.deafened);
                s.calls.media = Some(media);
                if let Some(call) = s.calls.call.as_mut() {
                    call.status = Status::Connected;
                }
                listen(s, generation, heard);
            }
            Err(problem) => {
                hang_up(s, true);
                s.calls.problem = Some(problem);
            }
        }
    }));
}

/// Hands what LiveKit hears to the call, one thing at a time, while the join lasts.
#[cfg(feature = "livekit")]
fn listen(s: &mut Shell, generation: u64, mut heard: tokio::sync::mpsc::UnboundedReceiver<media::Heard>) {
    let Some(room) = s.room.clone() else { return };
    let next = async move { (heard.recv().await, heard) };
    s.calls.media_work = Some(room.spawn(next, move |s, _, (next, heard)| {
        if generation != s.calls.generation {
            return;
        }
        let Some(next) = next else { return };
        match next {
            media::Heard::Speaking(members) => s.calls.speaking = members,
            media::Heard::Ended { for_good } => {
                let channel = s.calls.here().map(str::to_owned);
                match channel {
                    Some(channel) if !for_good && s.calls.may_rejoin() => rejoin(s, &channel, true),
                    // callSession.ts ends it here without calls.leave; the room drops the join
                    // once its heartbeats stop.
                    _ => hang_up(s, false),
                }
            }
            media::Heard::ShareEnded(problem) => {
                if let Some(call) = s.calls.call.as_mut() {
                    call.screen = None;
                }
                report_media(s);
                s.calls.problem = Some(problem);
            }
        }
        if generation == s.calls.generation {
            listen(s, generation, heard);
        }
    }));
}

/// Out of the call you're in, if any: its sound stops and the heartbeat with it. `leave` ends
/// the join in the room too; a join the room already ended needs no leave.
fn hang_up(s: &mut Shell, leave: bool) {
    let calls = &mut s.calls;
    calls.generation += 1;
    calls.speaking.clear();
    calls.inviting = false;
    #[cfg(feature = "livekit")]
    {
        calls.media = None;
        calls.media_work = None;
    }
    let Some(call) = calls.call.take() else { return };
    if let (true, Some(participation)) = (leave, call.participation_id) {
        leave_in_room(s, &participation);
    }
}

/// Ends one join in the room. Not waited on: it ends only its own join.
fn leave_in_room(s: &Shell, participation_id: &str) {
    let (Some(room), Some(team)) = (&s.room, &s.calls.team) else { return };
    room.call("calls.leave", args(team, &[("participationId", Value::from(participation_id))]), |_, _, _| {});
}

/// Joins the same room again on its own, as reconnecting.
fn rejoin(s: &mut Shell, channel_id: &str, leave: bool) {
    s.calls.rejoins.push(Instant::now());
    start(s, channel_id, None, Status::Reconnecting, leave);
}

fn beat_after(s: &Shell, delay: Duration) {
    let Some(room) = &s.room else { return };
    let generation = s.calls.generation;
    room.after(delay, move |s, _| beat(s, generation));
}

fn beat(s: &mut Shell, generation: u64) {
    if generation != s.calls.generation {
        return;
    }
    let (Some(room), Some(team)) = (&s.room, &s.calls.team) else { return };
    let Some(participation) = s.calls.call.as_ref().and_then(|call| call.participation_id.clone()) else { return };
    let pairs = [("participationId", Value::from(participation))];
    room.call_coded("calls.heartbeat", args(team, &pairs), move |s, _, answer| beaten(s, generation, answer));
}

/// The room's answer to a heartbeat (callSession.ts, `#beat`).
fn beaten(s: &mut Shell, generation: u64, answer: Result<Value, RoomApiError>) {
    if generation != s.calls.generation {
        return;
    }
    let code = match answer {
        Ok(_) => {
            s.calls.failures = 0;
            beat_after(s, HEARTBEAT);
            return;
        }
        Err(error) => error.code,
    };
    match code.as_str() {
        // Removed from the team or the channel, or the join isn't yours: calls.leave would be
        // refused the same way, so it isn't sent.
        "not_found" | "forbidden" => {
            hang_up(s, false);
            s.calls.problem = Some(REMOVED.into());
        }
        // The room dropped the join, after a minute without a beat.
        "conflict" => match s.calls.here().map(str::to_owned) {
            Some(channel) if s.calls.may_rejoin() => rejoin(s, &channel, false),
            _ => hang_up(s, false),
        },
        _ => {
            let wait = RETRY_MS[s.calls.failures.min(RETRY_MS.len() - 1)];
            s.calls.failures += 1;
            beat_after(s, Duration::from_millis(wait));
        }
    }
}

/// Tells the room whether you're muted, on camera or sharing, for people outside the call.
fn report_media(s: &Shell) {
    let (Some(room), Some(team)) = (&s.room, &s.calls.team) else { return };
    let Some(call) = &s.calls.call else { return };
    let Some(participation) = &call.participation_id else { return };
    let pairs = [
        ("participationId", Value::from(participation.as_str())),
        ("muted", Value::from(s.calls.silent())),
        ("camera", Value::from(call.camera)),
        ("screen", Value::from(call.screen.is_some())),
    ];
    room.call("calls.updateMedia", args(team, &pairs), |_, _, _| {});
}

/// Mute, from the user bar. Unmuting while deafened undeafens too, as Discord does.
fn toggle_mute(s: &mut Shell) {
    let calls = &mut s.calls;
    if calls.silent() {
        calls.muted = false;
        calls.deafened = false;
    } else {
        calls.muted = true;
    }
    media_changed(s);
}

/// Deafen, from the user bar: you hear nobody, and nobody hears you.
fn toggle_deafen(s: &mut Shell) {
    s.calls.deafened = !s.calls.deafened;
    media_changed(s);
}

fn toggle_camera(s: &mut Shell) {
    let Some(call) = s.calls.call.as_mut() else { return };
    call.camera = !call.camera;
    report_media(s);
}

fn toggle_screen(s: &mut Shell) {
    let limit = s.calls.limit.clone();
    let Some(call) = s.calls.call.as_mut() else { return };
    call.screen = match call.screen {
        Some(_) => None,
        None if limit.as_deref() == Some("standard") => Some(Share::Sharp),
        None => Some(Share::Balanced),
    };
    #[cfg(feature = "livekit")]
    if let Some(media) = s.calls.media.as_mut() {
        media.share(call.screen);
    }
    report_media(s);
}

fn toggle_noise(s: &mut Shell) {
    let Some(call) = s.calls.call.as_mut() else { return };
    call.noise = !call.noise;
    #[cfg(feature = "livekit")]
    if let Some(Err(problem)) = s.calls.media.as_ref().map(|media| media.set_noise(call.noise)) {
        s.calls.problem = Some(problem);
    }
}

/// Mute or deafen changed: the room and the call's sound follow.
fn media_changed(s: &mut Shell) {
    #[cfg(feature = "livekit")]
    if let Some(media) = s.calls.media.as_ref() {
        media.set_muted(s.calls.silent());
        media.set_deafened(s.calls.deafened);
    }
    report_media(s);
}

/// Opens or closes the list of who to ask to join.
fn toggle_inviting(s: &mut Shell) {
    s.calls.inviting = !s.calls.inviting;
    s.calls.problem = None;
}

fn close_inviting(s: &mut Shell) {
    s.calls.inviting = false;
}

/// Asks someone to join the call you're in. They're listed in it once they join.
fn invite(s: &mut Shell, member_id: &str) {
    let (Some(room), Some(team)) = (&s.room, &s.calls.team) else { return };
    let Some(call_id) = s.calls.call.as_ref().and_then(|call| call.call_id.clone()) else { return };
    let pairs = [("callId", Value::from(call_id)), ("memberId", Value::from(member_id))];
    room.call("calls.invite", args(team, &pairs), |s, _, answer| match answer {
        Ok(_) => s.calls.inviting = false,
        Err(problem) => s.calls.problem = Some(problem),
    });
}
