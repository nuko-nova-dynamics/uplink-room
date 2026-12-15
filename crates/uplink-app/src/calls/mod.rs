//! Calls: the team's voice rooms in the sidebar with who is in each, joining and leaving one, the
//! Voice connected panel, your mute and deafen, your camera and screen share with their pickers
//! (the share picker with which screen or window to send),
//! the stage of cameras and shared screens, and asking someone to join (`calls.invite`) or being
//! asked (`calls.invitations`). This side is the room's: it works, and is tested, without sound
//! or pictures. The sound, the camera and the screen go over LiveKit in `media`, built with the
//! `livekit` feature.
//!
//! A join is kept alive the way the Electron app kept it: a heartbeat every
//! 20 seconds, a failed beat tried again, a join the room dropped joined again (a few times), and
//! one the room refused for good ended here.

#[cfg(feature = "livekit")]
mod media;
pub mod sample;
#[cfg(test)]
mod tests;
mod tracks;
mod view;

use std::time::{Duration, Instant};

use rune::Pixels;
use serde::Deserialize;
use serde_json::{Map, Value};
use uplink_core::room::RoomApiError;

use crate::room::{Answer, Watch};
use crate::shell::Shell;

pub use view::{bar, connected_panel, overlays, stage, user_buttons, voice_rooms};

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
/// Whether this computer can send a screen share's own sound (`media::share_sound`): Windows
/// leaves the app's own sound out of what it captures, and Linux records each other app's sound
/// on its own. macOS can't yet.
pub(crate) const SHARE_SOUND: bool = cfg!(any(target_os = "windows", target_os = "linux"));
/// How long someone still counts as speaking after LiveKit hears them stop, so a breath between
/// words fades their ring a little later instead of blinking it.
const SPEAKING_HOLD: Duration = Duration::from_millis(300);
/// What the share picker says when the share's sound can't be sent from this computer.
const NO_SHARE_SOUND: &str = "Sharing your computer's sound isn't available on macOS yet.";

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
    /// Who the call shows talking, by member id: who LiveKit hears now, and who it heard stop less
    /// than `SPEAKING_HOLD` ago.
    speaking: Vec<String>,
    /// Who LiveKit hears talking now.
    heard: Vec<String>,
    /// Who LiveKit heard stop, and when.
    quieted: Vec<(String, Instant)>,
    /// The cameras on this computer, as the system lists them (`media::cameras`). The camera
    /// picked is kept with the other devices, in Settings, Audio & video (`av::Prefs::camera`).
    cameras: Vec<Camera>,
    /// Push to talk, while it's on in this call: whether its shortcut is held, which opens the
    /// microphone.
    talking: Option<bool>,
    /// The camera quality picked on this computer (`uplink.cameraQuality`).
    camera_quality: CameraQuality,
    /// The screen share quality picked on this computer (`uplink.shareQuality`).
    share_quality: Share,
    /// Whether a share sends the computer's sound too, as picked in the share picker.
    share_sound: bool,
    /// The camera or share picker, open over the Voice connected panel.
    picker: Option<Picker>,
    /// The screens and windows a share can send, as last listed for the share picker
    /// (`media::sources`).
    sources: Sources,
    /// The screen or window picked in the share picker, by kind and id: kept while it's listed.
    source: Option<(SourceKind, u64)>,
    /// Listing the screens and windows, off the UI thread.
    #[cfg(feature = "livekit")]
    sources_work: Option<Watch>,
    /// The pictures on the stage: your camera's preview and what LiveKit sends of the others'.
    videos: Vec<Video>,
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
    /// Your camera, at the quality it was turned on with, while it's on.
    camera: Option<CameraQuality>,
    screen: Option<Share>,
    /// The screen or window the share running now sends, where the share picker named it; none
    /// for the first screen, or the one the computer's own picker asked for.
    shared: Option<Source>,
    /// Whether the share running now sends the computer's sound.
    sound: bool,
    /// Noise suppression, which a call at Music quality starts without (lib/callQuality.ts).
    noise: bool,
    /// Whether this device turned its camera or screen off since the room last said who's in
    /// its calls: until it does, the room's flags for you may still be this device's.
    stopped_unheard: bool,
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

/// A screen share's quality (callQuality.ts, `ShareQuality`): Sharp fits the Standard limit,
/// Balanced the High one. The share picker offers these two; the others need a capturer that
/// sends a window or the source's own size, which this app doesn't have yet.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
enum Share {
    Sharp,
    #[default]
    Balanced,
}

/// A camera's quality (callQuality.ts, `CameraQuality`), 30 fps either way.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
enum CameraQuality {
    #[default]
    P720,
    P1080,
}

/// A camera on this computer.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Camera {
    id: String,
    name: String,
}

/// What a screen share sends: a whole screen or one window.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum SourceKind {
    Screen,
    Window,
}

/// A screen or window on this computer that a share can send, named for the share picker.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Source {
    kind: SourceKind,
    /// The system's id for it, as the capturer lists it.
    id: u64,
    /// What the picker calls it: "Screen 1", or the window's title.
    name: String,
    /// The system's own name for a screen, where it has one.
    detail: Option<String>,
}

/// What the share picker can offer to send.
#[cfg_attr(not(feature = "livekit"), allow(dead_code))]
#[derive(Clone, PartialEq, Debug, Default)]
pub(crate) enum Sources {
    /// Not listed: before the share picker first opens, or in a build without call media.
    #[default]
    Unlisted,
    /// Being listed for the share picker.
    Listing,
    /// The computer's own picker asks which screen or window once the share starts: macOS's
    /// ScreenCaptureKit picker, and the desktop portal's on Linux under Wayland. The capturer
    /// lists nothing to choose from there (`media::system_picks`).
    SystemPicks,
    /// The screens, then the windows, in the system's order.
    Listed(Vec<Source>),
}

/// Which picker is open over the Voice connected panel.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Picker {
    Camera,
    Share,
}

/// What a picture on the stage is of.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Feed {
    Camera,
    Screen,
}

/// Someone's camera or screen, as it arrives: LiveKit replaces the pixels with every frame.
struct Video {
    member: String,
    feed: Feed,
    pixels: Pixels,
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
    /// The others in the call you're connected to, by member id; None outside a connected call
    /// or before the room lists you in it.
    fn others(&self) -> Option<Vec<String>> {
        let call = self.call.as_ref().filter(|call| call.status == Status::Connected)?;
        let call_id = call.call_id.as_deref()?;
        let live = self.live.iter().find(|live| live.call_id == call_id)?;
        let me = self.me.as_deref();
        let mine = live.participants.iter().any(|p| Some(p.member_id.as_str()) == me);
        mine.then(|| live.participants.iter().filter(|p| Some(p.member_id.as_str()) != me).map(|p| p.member_id.clone()).collect())
    }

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

    /// Whether your microphone is closed: muted, or push to talk without its shortcut held. Push
    /// to talk isn't told to the room, which shows you as muted only when you are.
    #[cfg_attr(not(feature = "livekit"), allow(dead_code))]
    fn mic_closed(&self) -> bool {
        self.silent() || self.talking == Some(false)
    }

    /// The team's limit, as callQuality.ts `limitOf` reads it: absent is none.
    fn standard_limit(&self) -> bool {
        self.limit.as_deref() == Some("standard")
    }

    /// callQuality.ts, `shareAllowed`: Balanced is above the Standard limit.
    fn share_allowed(&self, share: Share) -> bool {
        share == Share::Sharp || !self.standard_limit()
    }

    /// callQuality.ts, `effectiveShare`: the share picked, or Sharp when the limit is below it.
    fn share_to_send(&self) -> Share {
        if self.share_allowed(self.share_quality) { self.share_quality } else { Share::Sharp }
    }

    /// The screens and windows to choose from in the share picker: there's a choice only with
    /// more than one screen, or a window.
    fn source_choice(&self) -> Option<&[Source]> {
        match &self.sources {
            Sources::Listed(sources) if sources.len() > 1 => Some(sources),
            _ => None,
        }
    }

    /// The screen or window a share sends: the one picked while it's still listed, or else the
    /// first screen. None when nothing is listed, or the computer's own picker asks.
    fn source_to_send(&self) -> Option<Source> {
        let Sources::Listed(sources) = &self.sources else { return None };
        let picked = self.source.and_then(|(kind, id)| sources.iter().find(|s| s.kind == kind && s.id == id));
        picked.or_else(|| sources.iter().find(|s| s.kind == SourceKind::Screen)).or(sources.first()).cloned()
    }

    /// callQuality.ts, `cameraAllowed`: 1080p is above the Standard limit.
    fn camera_allowed(&self, quality: CameraQuality) -> bool {
        quality == CameraQuality::P720 || !self.standard_limit()
    }

    /// callQuality.ts, `effectiveCamera`: the quality picked, or 720p under the Standard limit.
    fn camera_to_send(&self) -> CameraQuality {
        if self.camera_allowed(self.camera_quality) { self.camera_quality } else { CameraQuality::P720 }
    }

    /// Whether `member` is muted in the call you're in, as the room says.
    fn call_here_muted(&self, member: &str) -> bool {
        let live = self.call.as_ref().and_then(|call| self.call_in(&call.channel_id));
        live.and_then(|live| live.participants.iter().find(|p| p.member_id == member)).is_some_and(|p| p.muted)
    }

    /// The picture LiveKit sends for `member`'s camera or screen, once it arrives.
    fn video(&self, member: &str, feed: Feed) -> Option<&Pixels> {
        self.videos.iter().find(|v| v.member == member && v.feed == feed).map(|v| &v.pixels)
    }

    fn set_video(&mut self, member: &str, feed: Feed, pixels: Option<Pixels>) {
        self.videos.retain(|v| !(v.member == member && v.feed == feed));
        if let Some(pixels) = pixels {
            self.videos.push(Video { member: member.to_owned(), feed, pixels });
        }
    }

    /// A picture LiveKit sends, or its end: someone's camera or screen (`member`), or your own
    /// from this device (no member). Yours from another device in the same call is kept apart
    /// from this device's, under [`elsewhere`].
    #[cfg_attr(not(feature = "livekit"), allow(dead_code))]
    fn video_arrived(&mut self, member: Option<String>, feed: Feed, pixels: Option<Pixels>) {
        let me = self.me.clone().unwrap_or_default();
        match member {
            Some(member) if member == me => self.set_video(&elsewhere(&me), feed, pixels),
            Some(member) => self.set_video(&member, feed, pixels),
            None => {
                // A picture from a camera or share turned off since is late.
                let on = self.call.as_ref().is_some_and(|call| match feed {
                    Feed::Camera => call.camera.is_some(),
                    Feed::Screen => call.screen.is_some(),
                });
                if on || pixels.is_none() {
                    self.set_video(&me, feed, pixels);
                }
            }
        }
    }

    /// LiveKit says who is talking now (`now` is when). Whoever stopped still shows talking for
    /// `SPEAKING_HOLD`; says whether anyone did, so the caller lets them go after it.
    #[cfg_attr(not(feature = "livekit"), allow(dead_code))]
    fn hear_speaking(&mut self, members: Vec<String>, now: Instant) -> bool {
        let stopped: Vec<String> = self.heard.iter().filter(|was| !members.contains(was)).cloned().collect();
        self.quieted.retain(|(member, _)| !members.contains(member) && !stopped.contains(member));
        self.quieted.extend(stopped.iter().map(|member| (member.clone(), now)));
        self.heard = members;
        self.settle_speaking(now);
        !stopped.is_empty()
    }

    /// Lets go of whoever has been quiet for the whole of `SPEAKING_HOLD` by `now`.
    #[cfg_attr(not(feature = "livekit"), allow(dead_code))]
    fn settle_speaking(&mut self, now: Instant) {
        self.quieted.retain(|(_, at)| now.saturating_duration_since(*at) < SPEAKING_HOLD);
        let mut speaking = self.heard.clone();
        for (member, _) in &self.quieted {
            if !speaking.contains(member) {
                speaking.push(member.clone());
            }
        }
        self.speaking = speaking;
    }

    fn may_rejoin(&mut self) -> bool {
        self.rejoins.retain(|at| at.elapsed() <= REJOIN_WINDOW);
        self.rejoins.len() < MAX_REJOINS
    }
}

/// The screens and windows as the capturer lists them, by id and title, named for the share
/// picker. Screens are numbered in the system's order, since a screen's title is empty on
/// Windows and a connector's name ("DP-1") on Linux; that name goes beside the number. Windows go
/// by their title, and one with none is left out, since nothing would say which window it is.
fn name_sources(screens: Vec<(u64, String)>, windows: Vec<(u64, String)>) -> Vec<Source> {
    let screens = screens.into_iter().enumerate().map(|(i, (id, title))| {
        let title = title.trim();
        Source {
            kind: SourceKind::Screen,
            id,
            name: format!("Screen {}", i + 1),
            detail: (!title.is_empty()).then(|| title.to_owned()),
        }
    });
    let windows = windows.into_iter().filter_map(|(id, title)| {
        let title = title.trim();
        (!title.is_empty()).then(|| Source { kind: SourceKind::Window, id, name: title.to_owned(), detail: None })
    });
    screens.chain(windows).collect()
}

/// Where your pictures from another device in the call are kept, apart from this device's under
/// your member id (an id never has a `/`).
fn elsewhere(member: &str) -> String {
    format!("{member}/elsewhere")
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
        ("calls.live", |c, a| {
            c.live = parse(a).unwrap_or_default();
            if let Some(call) = c.call.as_mut() {
                call.stopped_unheard = false;
            }
        }),
        ("calls.invitations", |c, a| c.invitations = parse(a).unwrap_or_default()),
        ("teams.settings", |c, a| {
            c.limit = parse::<Settings>(a).ok().and_then(|s| s.call_quality_limit);
        }),
    ];
    for (function, apply) in queries {
        let team = team.clone();
        calls.watches.push(room.watch(function, args(&team, &[]), move |s, tx, answer| {
            // An answer already on its way when the team changed is the old team's.
            if s.calls.team.as_deref() == Some(team.as_str()) {
                let rang = s.calls.ringing().map(|i| i.invite_id.clone());
                let others = s.calls.others();
                apply(&mut s.calls, answer);
                if function == "calls.invitations" {
                    ring(s);
                }
                if function == "calls.live"
                    && let (Some(before), Some(after)) = (others, s.calls.others())
                    && let Some(sound) = crate::sounds::for_call(&before, &after)
                {
                    crate::sounds::play(s, sound);
                }
                // What the room brings lands still, but a person asking you to join is reaching
                // you: their ask slides in.
                if s.calls.ringing().is_some_and(|i| Some(&i.invite_id) != rang.as_ref()) {
                    tx.animated();
                }
                if function == "teams.settings" {
                    limit_changed(s);
                }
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
    crate::sounds::answered(s, invite_id);
    // Answered, so it stops asking: until the room answers the join the call has no id to match
    // the ask against, and its card stayed up over the call bar.
    s.calls.declined.push(invite_id.to_owned());
    s.calls.rejoins.clear();
    start(s, &invite.channel_id, Some(invite.call_id), Status::Joining, true);
}

/// Silences an ask on this computer. The room keeps it until the call ends: it has no decline.
fn decline(s: &mut Shell, invite_id: &str) {
    s.calls.declined.push(invite_id.to_owned());
    ring(s);
}

/// Rings for the ask to join that's waiting, or stops when none is.
fn ring(s: &mut Shell) {
    let invite = s.calls.ringing().map(|i| i.invite_id.clone());
    let in_call = s.calls.call.is_some();
    crate::sounds::ring(s, invite, in_call);
}

/// Leaves the call from the Voice connected panel.
fn disconnect(s: &mut Shell) {
    let was_in = s.calls.call.is_some();
    hang_up(s, true);
    if was_in {
        crate::sounds::play(s, crate::sounds::Sound::Left);
    }
}

/// Joins `channel_id`'s call (`call_id` for only that call), out of any call you're in. `leave`
/// ends your old join in the room; a rejoin after the room dropped it has none to end.
fn start(s: &mut Shell, channel_id: &str, call_id: Option<String>, status: Status, leave: bool) {
    hang_up(s, leave);
    let noise = crate::av::prefs(s).noise_suppression;
    let calls = &mut s.calls;
    calls.problem = None;
    calls.call = Some(InCall {
        channel_id: channel_id.to_owned(),
        status,
        call_id: None,
        participation_id: None,
        voice: Voice::Standard,
        camera: None,
        screen: None,
        shared: None,
        sound: false,
        noise,
        stopped_unheard: false,
    });
    let (Some(room), Some(team)) = (&s.room, &calls.team) else { return };
    let mut pairs = vec![("channelId", Value::from(channel_id))];
    if let Some(call_id) = call_id {
        pairs.push(("callId", Value::from(call_id)));
    }
    let generation = calls.generation;
    room.call("calls.join", args(team, &pairs), move |s, tx, answer| {
        // Your press asked for this join, so what it brings (the panel's word, or why not) moves;
        // a rejoin the room caused lands still.
        if status == Status::Joining {
            tx.animated();
        }
        joined(s, generation, answer);
    });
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
    // Music starts without noise suppression, whatever Settings says, so music isn't treated as
    // speech; the call's button still turns it on.
    call.noise = call.noise && joined.call_quality != Voice::Music;
    let rejoin = call.status == Status::Reconnecting;
    s.calls.failures = 0;
    if !rejoin {
        crate::sounds::play(s, crate::sounds::Sound::Joined);
    }
    ring(s);
    if s.calls.silent() || s.calls.call.as_ref().is_some_and(|call| call.camera.is_some()) {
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
    let prefs = crate::av::prefs(s);
    let (Some(room), Some(call)) = (s.room.clone(), s.calls.call.as_ref()) else { return };
    let settings = media::Settings {
        voice: call.voice,
        muted: s.calls.mic_closed(),
        deafened: s.calls.deafened,
        noise: call.noise,
        echo: prefs.echo_cancellation,
        auto_gain: prefs.auto_gain,
        devices: devices(s, &prefs),
    };
    let generation = s.calls.generation;
    let connecting = media::connect(joined.url, joined.token, settings);
    s.calls.media_work = Some(room.spawn(connecting, move |s, tx, connected| {
        if generation != s.calls.generation {
            return;
        }
        match connected {
            Ok((mut media, heard)) => {
                // Mute or deafen pressed while joining reached only the room: the call's sound
                // follows them now, since it started with what was set when joining began.
                media.set_muted(s.calls.mic_closed());
                media.set_deafened(s.calls.deafened);
                // Devices or sound processing changed in Settings while joining.
                let prefs = crate::av::prefs(s);
                media.set_devices(devices(s, &prefs));
                let processed = media.set_echo(prefs.echo_cancellation).and_then(|()| media.set_auto_gain(prefs.auto_gain));
                // A camera turned on while joining, or kept on through a rejoin, starts now.
                if let Some(quality) = s.calls.call.as_ref().and_then(|call| call.camera) {
                    media.camera(Some(media::CameraWanted { device: camera_device(s), quality }));
                }
                if let Some(call) = s.calls.call.as_ref()
                    && let Some(quality) = call.screen
                {
                    let source = call.shared.clone();
                    media.share(Some(media::ShareWanted { quality, sound: call.sound, source }));
                }
                s.calls.media = Some(media);
                if let Err(problem) = processed {
                    s.calls.problem = Some(problem);
                }
                if let Some(call) = s.calls.call.as_mut() {
                    // Your join connected: Joining crosses over to Voice connected. A rejoin the
                    // room caused lands still.
                    if call.status == Status::Joining {
                        tx.animated();
                    }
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
            media::Heard::Speaking(members) => {
                if s.calls.hear_speaking(members, Instant::now())
                    && let Some(room) = &s.room
                {
                    room.after(SPEAKING_HOLD, move |s, _| {
                        if generation == s.calls.generation {
                            s.calls.settle_speaking(Instant::now());
                        }
                    });
                }
            }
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
                    call.shared = None;
                    call.sound = false;
                    call.stopped_unheard = true;
                }
                let me = s.calls.me.clone().unwrap_or_default();
                s.calls.set_video(&me, Feed::Screen, None);
                report_media(s);
                s.calls.problem = Some(problem);
            }
            // The share goes on without its sound.
            media::Heard::SoundEnded(problem) => {
                if let Some(call) = s.calls.call.as_mut() {
                    call.sound = false;
                }
                s.calls.problem = Some(problem);
            }
            media::Heard::CameraEnded(problem) => {
                if let Some(call) = s.calls.call.as_mut() {
                    call.camera = None;
                    call.stopped_unheard = true;
                }
                let me = s.calls.me.clone().unwrap_or_default();
                s.calls.set_video(&me, Feed::Camera, None);
                report_media(s);
                s.calls.problem = Some(problem);
            }
            media::Heard::Cameras(cameras) => {
                s.av.cameras = cameras.iter().map(|c| crate::av::Device { id: c.id.clone(), name: c.name.clone() }).collect();
                s.calls.cameras = cameras;
            }
            media::Heard::Devices(note) => s.calls.problem = Some(note),
            media::Heard::Video { member, feed, pixels } => s.calls.video_arrived(member, feed, pixels),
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
    calls.heard.clear();
    calls.quieted.clear();
    calls.inviting = false;
    calls.picker = None;
    calls.videos.clear();
    // A listing stopped half way is listed again when the share picker next opens.
    if calls.sources == Sources::Listing {
        calls.sources = Sources::Unlisted;
    }
    #[cfg(feature = "livekit")]
    {
        calls.media = None;
        calls.media_work = None;
        calls.sources_work = None;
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

/// Joins the same room again on its own, as reconnecting. A camera that was on comes back on;
/// a screen share needs the picker again (docs/calls.md, "Joining again").
fn rejoin(s: &mut Shell, channel_id: &str, leave: bool) {
    s.calls.rejoins.push(Instant::now());
    let camera = s.calls.call.as_ref().and_then(|call| call.camera);
    start(s, channel_id, None, Status::Reconnecting, leave);
    if let Some(call) = s.calls.call.as_mut() {
        call.camera = camera;
    }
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
        ("camera", Value::from(call.camera.is_some())),
        ("screen", Value::from(call.screen.is_some())),
    ];
    room.call("calls.updateMedia", args(team, &pairs), |_, _, _| {});
}

/// Mute, from the user bar. Unmuting while deafened undeafens too, as Discord does.
fn toggle_mute(s: &mut Shell) {
    let calls = &mut s.calls;
    let sound = if calls.silent() {
        calls.muted = false;
        calls.deafened = false;
        crate::sounds::Sound::Unmuted
    } else {
        calls.muted = true;
        crate::sounds::Sound::Muted
    };
    media_changed(s);
    crate::sounds::play(s, sound);
}

/// The mute shortcut, from any app: mutes or unmutes you as the user bar's button does, only
/// while you're in a call.
pub(crate) fn mute_shortcut(s: &mut Shell) {
    if in_call(s) {
        toggle_mute(s);
    }
}

/// Whether you're muted, deafened or not, for tests.
#[cfg(test)]
pub(crate) fn silent(s: &Shell) -> bool {
    s.calls.silent()
}

/// Leaves the call you're in, if any, as Leave does: signing out leaves it first.
pub(crate) fn leave_now(s: &mut Shell) {
    hang_up(s, true);
}

/// Deafen, from the user bar: you hear nobody, and nobody hears you.
fn toggle_deafen(s: &mut Shell) {
    s.calls.deafened = !s.calls.deafened;
    media_changed(s);
}

/// Camera, from the Voice connected panel: off at once, or the camera picker to turn it on.
fn toggle_camera(s: &mut Shell) {
    let Some(call) = s.calls.call.as_ref() else { return };
    if call.camera.is_some() {
        set_camera(s, None);
    } else {
        open_picker(s, Picker::Camera);
    }
}

/// Share screen, from the Voice connected panel: stops the share, or opens the share picker.
fn toggle_screen(s: &mut Shell) {
    let Some(call) = s.calls.call.as_ref() else { return };
    if call.screen.is_some() {
        set_share(s, None, None);
    } else {
        open_picker(s, Picker::Share);
    }
}

/// "Change" beside what you're sharing: the share picker again, on what's shared now, to send
/// another screen or window instead.
fn change_share(s: &mut Shell) {
    if let Some(shared) = s.calls.call.as_ref().and_then(|call| call.shared.as_ref()) {
        s.calls.source = Some((shared.kind, shared.id));
    }
    open_picker(s, Picker::Share);
}

/// Opens a picker, or closes it when it's the one open. The camera picker lists the cameras
/// again, since one may have been plugged in since, and the share picker the screens and
/// windows, since windows open and close.
fn open_picker(s: &mut Shell, picker: Picker) {
    let calls = &mut s.calls;
    calls.inviting = false;
    calls.picker = if calls.picker == Some(picker) { None } else { Some(picker) };
    #[cfg(feature = "livekit")]
    match calls.picker {
        Some(Picker::Camera) => {
            if let Some(media) = calls.media.as_ref() {
                media.list_cameras();
            }
        }
        Some(Picker::Share) => list_sources(s),
        None => {}
    }
}

/// Lists the screens and windows for the share picker, off the UI thread. A list from before
/// stays shown until the new one comes; it takes a moment.
#[cfg(feature = "livekit")]
fn list_sources(s: &mut Shell) {
    let Some(room) = s.room.clone() else { return };
    if !matches!(s.calls.sources, Sources::Listed(_)) {
        s.calls.sources = Sources::Listing;
    }
    let generation = s.calls.generation;
    let listing = async { tokio::task::spawn_blocking(media::sources).await.unwrap_or_default() };
    s.calls.sources_work = Some(room.spawn(listing, move |s, _, sources| {
        if generation == s.calls.generation {
            sources_listed(s, sources);
        }
    }));
}

/// The screens and windows a share can send, as just listed.
fn sources_listed(s: &mut Shell, sources: Sources) {
    s.calls.sources = sources;
}

/// Picks the screen or window to share in the share picker.
fn pick_source(s: &mut Shell, kind: SourceKind, id: u64) {
    s.calls.source = Some((kind, id));
}

fn close_picker(s: &mut Shell) {
    s.calls.picker = None;
}

/// Picks the camera to use, kept for later calls too, and moves a camera that's on to it.
fn pick_camera(s: &mut Shell, id: &str) {
    let Some(camera) = s.calls.cameras.iter().find(|c| c.id == id) else { return };
    let choice = crate::av::Choice { id: camera.id.clone(), name: camera.name.clone() };
    crate::av::pick_camera(s, Some(choice));
}

/// The cameras as last listed, by Settings or by the call's picker: Settings' list takes each
/// listing, the picker's too, so it's the newest; the picker's alone stands where Settings has
/// listed none.
fn cameras_listed(s: &Shell) -> Vec<crate::av::Device> {
    if s.av.cameras.is_empty() {
        s.calls.cameras.iter().map(|c| crate::av::Device { id: c.id.clone(), name: c.name.clone() }).collect()
    } else {
        s.av.cameras.clone()
    }
}

/// The camera picked's id now, or none for the first. One picked that isn't plugged in gives way
/// to the first.
pub(crate) fn camera_device(s: &Shell) -> Option<String> {
    let prefs = s.av.prefs();
    match crate::av::resolve(prefs.camera.as_ref(), &cameras_listed(s)) {
        crate::av::Pick::Device(device) => Some(device.id.clone()),
        crate::av::Pick::Default | crate::av::Pick::Missing(_) => None,
    }
}

/// The camera picked, when it's listed as not plugged in: its name.
fn camera_missing(s: &Shell) -> Option<String> {
    let cameras = cameras_listed(s);
    if cameras.is_empty() {
        return None;
    }
    let prefs = s.av.prefs();
    match crate::av::resolve(prefs.camera.as_ref(), &cameras) {
        crate::av::Pick::Missing(name) => Some(name.to_owned()),
        _ => None,
    }
}

/// Picks the camera quality on this computer. One above the team's limit stays unavailable.
fn pick_camera_quality(s: &mut Shell, quality: CameraQuality) {
    if s.calls.camera_allowed(quality) {
        s.calls.camera_quality = quality;
    }
}

/// "Turn on camera" in the camera picker.
fn turn_on_camera(s: &mut Shell) {
    s.calls.picker = None;
    if let Some(name) = camera_missing(s) {
        s.calls.problem = Some(format!("Your camera, {name}, isn't connected. Using the first camera."));
    }
    let quality = s.calls.camera_to_send();
    set_camera(s, Some(quality));
}

/// Turns your camera on at `quality`, or off with none, here and for the room.
fn set_camera(s: &mut Shell, quality: Option<CameraQuality>) {
    let Some(call) = s.calls.call.as_mut() else { return };
    call.camera = quality;
    if quality.is_none() {
        call.stopped_unheard = true;
        let me = s.calls.me.clone().unwrap_or_default();
        s.calls.set_video(&me, Feed::Camera, None);
    }
    #[cfg(feature = "livekit")]
    {
        let device = camera_device(s);
        if let Some(media) = s.calls.media.as_mut() {
            media.camera(quality.map(|quality| media::CameraWanted { device, quality }));
        }
    }
    report_media(s);
}

/// Picks the share quality on this computer. One above the team's limit stays unavailable.
fn pick_share(s: &mut Shell, share: Share) {
    if s.calls.share_allowed(share) {
        s.calls.share_quality = share;
    }
}

/// "Share sound" in the share picker, where this computer can send it.
fn toggle_share_sound(s: &mut Shell) {
    if SHARE_SOUND {
        s.calls.share_sound = !s.calls.share_sound;
    }
}

/// "Share" in the share picker: the screen or window picked, or another one instead of what's
/// shared now.
fn start_share(s: &mut Shell) {
    s.calls.picker = None;
    let share = s.calls.share_to_send();
    let source = s.calls.source_to_send();
    set_share(s, Some(share), source);
}

/// Shares `source` (the first screen, or the one the computer's own picker asks for, with none)
/// at `share`, with the computer's sound if picked, or stops with none. A share already sending
/// just that goes on as it is.
fn set_share(s: &mut Shell, share: Option<Share>, source: Option<Source>) {
    let sound = share.is_some() && SHARE_SOUND && s.calls.share_sound;
    let source = source.filter(|_| share.is_some());
    let Some(call) = s.calls.call.as_mut() else { return };
    if share.is_some() && call.screen == share && call.sound == sound && call.shared == source {
        return;
    }
    call.screen = share;
    call.shared = source.clone();
    call.sound = sound;
    if share.is_none() {
        call.stopped_unheard = true;
        let me = s.calls.me.clone().unwrap_or_default();
        s.calls.set_video(&me, Feed::Screen, None);
    }
    #[cfg(feature = "livekit")]
    if let Some(media) = s.calls.media.as_mut() {
        media.share(share.map(|quality| media::ShareWanted { quality, sound, source }));
    }
    report_media(s);
}

/// The team's limit changed: a camera or share above it comes down at once (docs/calls.md, "The
/// team's limit"), and a picked quality above it stays picked for when the limit goes up.
fn limit_changed(s: &mut Shell) {
    let Some(call) = s.calls.call.as_ref() else { return };
    let (camera, screen, shared) = (call.camera, call.screen, call.shared.clone());
    if camera.is_some_and(|quality| !s.calls.camera_allowed(quality)) {
        set_camera(s, Some(CameraQuality::P720));
    }
    if screen.is_some_and(|share| !s.calls.share_allowed(share)) {
        set_share(s, Some(Share::Sharp), shared);
    }
}

/// Noise suppression, from the Voice connected panel: the call's, kept in Settings too, so the
/// next call starts the same way and Settings, Audio & video shows it.
fn toggle_noise(s: &mut Shell) {
    let Some(call) = s.calls.call.as_ref() else { return };
    let on = !call.noise;
    set_noise(s, on);
}

/// Turns noise suppression on or off: in the call you're in, and kept in Settings. A Music call
/// starts with it off whatever Settings says, so the call is set by what it has, not by Settings.
pub(crate) fn set_noise(s: &mut Shell, on: bool) {
    noise_to(s, on);
    crate::av::change(s, |p| p.noise_suppression = on);
}

/// The call you're in suppresses noise or not, as `on` says, if it doesn't already.
fn noise_to(s: &mut Shell, on: bool) {
    let Some(call) = s.calls.call.as_mut().filter(|call| call.noise != on) else { return };
    call.noise = on;
    #[cfg(feature = "livekit")]
    if let Some(media) = s.calls.media.as_ref()
        && let Err(problem) = media.set_noise(on)
    {
        s.calls.problem = Some(problem);
    }
}

/// Noise suppression in the call you're in, now: as its button shows it.
pub(crate) fn noise_now(s: &Shell) -> Option<bool> {
    s.calls.call.as_ref().map(|call| call.noise)
}

/// Settings, Audio & video changed: the call you're in follows at once.
pub(crate) fn prefs_changed(s: &mut Shell, before: &crate::av::Prefs, after: &crate::av::Prefs) {
    if before.noise_suppression != after.noise_suppression {
        noise_to(s, after.noise_suppression);
    }
    #[cfg(feature = "livekit")]
    {
        let Some(media) = s.calls.media.as_ref() else { return };
        let mut done = Ok(());
        if before.echo_cancellation != after.echo_cancellation {
            done = done.and_then(|()| media.set_echo(after.echo_cancellation));
        }
        if before.auto_gain != after.auto_gain {
            done = done.and_then(|()| media.set_auto_gain(after.auto_gain));
        }
        if before.mic != after.mic || before.speaker != after.speaker {
            media.set_devices(devices(s, after));
        }
        if let Err(problem) = done {
            s.calls.problem = Some(problem);
        }
    }
    if before.camera != after.camera
        && let Some(quality) = s.calls.call.as_ref().and_then(|call| call.camera)
    {
        set_camera(s, Some(quality));
    }
}

/// The microphone and speaker the call should use, as picked in Settings.
#[cfg(feature = "livekit")]
fn devices(s: &Shell, prefs: &crate::av::Prefs) -> media::Devices {
    // The microphone's name as Rune lists it, which Settings tests it with; Settings may not
    // have listed it yet, so the name kept stands.
    let mic = match crate::av::resolve(prefs.mic.as_ref(), &s.av.mics) {
        crate::av::Pick::Device(device) => Some(device.name.clone()),
        crate::av::Pick::Missing(name) => Some(name.to_owned()),
        crate::av::Pick::Default => None,
    };
    media::Devices { mic, speaker: prefs.speaker.clone() }
}

/// Whether you're in a call or joining one.
pub(crate) fn in_call(s: &Shell) -> bool {
    s.calls.call.is_some()
}

/// Whether your camera is on in the call.
pub(crate) fn camera_on(s: &Shell) -> bool {
    s.calls.call.as_ref().is_some_and(|call| call.camera.is_some())
}

/// Your camera's picture in the call, as it's sent.
pub(crate) fn own_camera(s: &Shell) -> Option<Pixels> {
    let me = s.calls.me.as_deref()?;
    s.calls.video(me, Feed::Camera).cloned()
}

/// Push to talk: on (`Some`, with whether its shortcut is held) or off. Only the microphone
/// follows; the room isn't told.
pub(crate) fn push_to_talk(s: &mut Shell, talking: Option<bool>) {
    if s.calls.talking == talking {
        return;
    }
    s.calls.talking = talking;
    #[cfg(feature = "livekit")]
    if let Some(media) = s.calls.media.as_ref() {
        media.set_muted(s.calls.mic_closed());
    }
}

/// Push to talk as the call holds it now, for tests.
#[cfg(test)]
pub(crate) fn talking(s: &Shell) -> Option<bool> {
    s.calls.talking
}

/// Says `note` under the voice rooms, as a device that went missing.
pub(crate) fn note(s: &mut Shell, note: String) {
    s.calls.problem = Some(note);
}

/// Mute or deafen changed: the room and the call's sound follow.
fn media_changed(s: &mut Shell) {
    #[cfg(feature = "livekit")]
    if let Some(media) = s.calls.media.as_ref() {
        media.set_muted(s.calls.mic_closed());
        media.set_deafened(s.calls.deafened);
    }
    report_media(s);
}

/// The cameras on this computer, for Settings. One that can't be listed is none.
#[cfg(feature = "livekit")]
pub(crate) fn list_cameras() -> Vec<crate::av::Device> {
    media::camera::list().unwrap_or_default().into_iter().map(|c| crate::av::Device { id: c.id, name: c.name }).collect()
}

/// Your camera outside a call, for Settings to show.
#[cfg(feature = "livekit")]
pub(crate) struct CameraPreview {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    heard: tokio::sync::mpsc::UnboundedReceiver<media::Heard>,
    /// The capture's thread, which ends once it has let go of the camera.
    capture: Option<std::thread::JoinHandle<()>>,
}

#[cfg(feature = "livekit")]
impl CameraPreview {
    /// Opens the camera (`device`, or the first) off the UI thread, once `before`, the capture of
    /// the preview before (from [`CameraPreview::stop`]), has let go of it.
    pub(crate) fn start(device: Option<String>, before: Option<std::thread::JoinHandle<()>>) -> Self {
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (heard, capture) = media::preview_camera(device, stop.clone(), before);
        CameraPreview { stop, heard, capture: Some(capture) }
    }

    /// Stops the preview, and gives its capture's thread, for the next preview to wait on.
    pub(crate) fn stop(mut self) -> Option<std::thread::JoinHandle<()>> {
        self.capture.take()
    }

    /// What came since last asked: the picture once it starts (it changes in place after), or why
    /// the camera stopped.
    pub(crate) fn take(&mut self) -> Option<Result<Pixels, String>> {
        while let Ok(heard) = self.heard.try_recv() {
            match heard {
                media::Heard::Video { pixels: Some(pixels), .. } => return Some(Ok(pixels)),
                media::Heard::CameraEnded(problem) => return Some(Err(problem)),
                _ => {}
            }
        }
        None
    }
}

#[cfg(feature = "livekit")]
impl Drop for CameraPreview {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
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
