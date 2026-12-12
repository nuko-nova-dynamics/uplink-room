//! The app's sounds: a chime for a new message, a mention or a direct message, a soft tick when
//! yours is sent, a ring when someone asks you into a call, notes as people join and leave it and
//! as you mute, and a chime when an agent finishes or needs you (docs/sounds.md).
//!
//! Each kind can be turned off in Settings, Notifications, and all of them paused. They stay quiet
//! while the system asks apps to be (`quiet`), for the conversation you're looking at, and in a
//! burst, where one sound stands for many.

mod player;
mod quiet;
pub mod synth;

use std::time::{Duration, Instant};

use rune::{Tx, WakeKey};
use serde::{Deserialize, Serialize};

use crate::shell::Shell;

pub use player::Player;

/// Where the settings are kept in the app's preferences.
const KEY: &str = "sounds";

/// The wake that closes the output after the last sound.
const WAKE: WakeKey = WakeKey::new(11);

/// How long a ring goes on before it stops by itself, as an unanswered phone does.
const RING_FOR: Duration = Duration::from_secs(40);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sound {
    Message,
    Mention,
    Direct,
    Sent,
    Ring,
    Joined,
    Left,
    OtherJoined,
    OtherLeft,
    Muted,
    Unmuted,
    Finished,
    NeedsYou,
}

impl Sound {
    /// Every sound.
    #[cfg(test)]
    pub const ALL: [Sound; 13] = [
        Sound::Message,
        Sound::Mention,
        Sound::Direct,
        Sound::Sent,
        Sound::Ring,
        Sound::Joined,
        Sound::Left,
        Sound::OtherJoined,
        Sound::OtherLeft,
        Sound::Muted,
        Sound::Unmuted,
        Sound::Finished,
        Sound::NeedsYou,
    ];

    /// The switch in Settings that turns it on and off.
    pub fn kind(self) -> Kind {
        match self {
            Sound::Message => Kind::Messages,
            Sound::Mention | Sound::Direct => Kind::Mentions,
            Sound::Sent => Kind::Sent,
            Sound::Ring => Kind::Ring,
            Sound::Joined | Sound::Left | Sound::OtherJoined | Sound::OtherLeft => Kind::Calls,
            Sound::Muted | Sound::Unmuted => Kind::Mute,
            Sound::Finished => Kind::Finished,
            Sound::NeedsYou => Kind::NeedsYou,
        }
    }

    /// The least time between two plays of it: more in that time is one burst.
    fn gap(self) -> Duration {
        Duration::from_millis(match self {
            Sound::Message => 2_000,
            Sound::Mention | Sound::Direct => 1_200,
            Sound::Sent | Sound::Muted | Sound::Unmuted => 150,
            Sound::OtherJoined | Sound::OtherLeft => 1_000,
            Sound::Finished | Sound::NeedsYou => 1_500,
            Sound::Ring | Sound::Joined | Sound::Left => 500,
        })
    }

    /// How loud it is next to the others.
    fn level(self) -> f32 {
        match self {
            Sound::Sent => 0.7,
            Sound::OtherJoined | Sound::OtherLeft => 0.8,
            _ => 1.0,
        }
    }
}

/// A switch in Settings, for one kind of sound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Messages,
    Mentions,
    Sent,
    Ring,
    Calls,
    Mute,
    Finished,
    NeedsYou,
}

impl Kind {
    pub const ALL: [Kind; 8] = [
        Kind::Messages,
        Kind::Mentions,
        Kind::Sent,
        Kind::Ring,
        Kind::Calls,
        Kind::Mute,
        Kind::Finished,
        Kind::NeedsYou,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Kind::Messages => "New messages",
            Kind::Mentions => "Mentions and direct messages",
            Kind::Sent => "Message sent",
            Kind::Ring => "Incoming calls",
            Kind::Calls => "Joining and leaving calls",
            Kind::Mute => "Mute and unmute",
            Kind::Finished => "An agent finished",
            Kind::NeedsYou => "An agent needs you",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Kind::Messages => "messages",
            Kind::Mentions => "mentions",
            Kind::Sent => "sent",
            Kind::Ring => "ring",
            Kind::Calls => "calls",
            Kind::Mute => "mute",
            Kind::Finished => "finished",
            Kind::NeedsYou => "needs-you",
        }
    }

    /// The sound Settings plays to show what it sounds like.
    pub fn sample(self) -> Sound {
        match self {
            Kind::Messages => Sound::Message,
            Kind::Mentions => Sound::Mention,
            Kind::Sent => Sound::Sent,
            Kind::Ring => Sound::Ring,
            Kind::Calls => Sound::Joined,
            Kind::Mute => Sound::Muted,
            Kind::Finished => Sound::Finished,
            Kind::NeedsYou => Sound::NeedsYou,
        }
    }
}

/// The sound settings, kept on this computer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Prefs {
    /// Sounds at all.
    pub on: bool,
    /// Paused by hand, for a while of quiet without changing the rest.
    pub paused: bool,
    /// Quiet while the system's Focus or Do Not Disturb is on.
    pub follow_system: bool,
    /// From 0 to 1.
    pub volume: f32,
    /// The kinds turned off.
    pub off: Vec<String>,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            on: true,
            paused: false,
            follow_system: true,
            volume: 0.7,
            off: Vec::new(),
        }
    }
}

impl Prefs {
    pub fn kind_on(&self, kind: Kind) -> bool {
        !self.off.iter().any(|k| k == kind.key())
    }

    pub fn set_kind(&mut self, kind: Kind, on: bool) {
        self.off.retain(|k| k != kind.key());
        if !on {
            self.off.push(kind.key().to_owned());
        }
    }

    /// Paused by hand, or the system asks for quiet and these settings follow it. Banners keep
    /// the same quiet (notify).
    pub fn hushed(&self) -> bool {
        self.paused || (self.follow_system && quiet::system_quiet())
    }
}

#[derive(Default)]
pub struct Sounds {
    /// None until read from the preferences.
    prefs: Option<Prefs>,
    pub player: Player,
    /// When each sound last played.
    last: Vec<(Sound, Instant)>,
    /// When the ask now ringing started to ring. The ring plays while nothing asks for quiet, and
    /// picks up again if the quiet ends before [`RING_FOR`] has passed.
    ringing_since: Option<Instant>,
    /// Whether the ring's loop is playing.
    ring_on: bool,
    /// The ask to join that is ringing, so a new one rings afresh and a stopped one stays quiet.
    ring_for: Option<String>,
}

impl Sounds {
    /// The settings, or the defaults before they're read.
    pub fn prefs(&self) -> Prefs {
        self.prefs.clone().unwrap_or_default()
    }

    /// Whether `sound` may play now, before its gap since the last.
    fn allowed(&self, sound: Sound) -> bool {
        let prefs = self.prefs();
        prefs.on && prefs.kind_on(sound.kind()) && !prefs.hushed()
    }

    fn due(&self, sound: Sound, now: Instant) -> bool {
        self.last
            .iter()
            .find(|(s, _)| *s == sound)
            .is_none_or(|(_, at)| now.duration_since(*at) >= sound.gap())
    }

    fn played(&mut self, sound: Sound, now: Instant) {
        self.last.retain(|(s, _)| *s != sound);
        self.last.push((sound, now));
    }
}

/// Starts asking the system whether it wants quiet, as the app starts, so the first sound goes by
/// its answer.
pub fn start() {
    quiet::start();
}

/// Reads the settings from this computer's preferences.
pub fn load(s: &mut Shell) {
    let prefs = crate::setup::prefs(s).get::<Prefs>(KEY).unwrap_or_default();
    s.sounds.prefs = Some(prefs);
}

/// The settings, read from the preferences the first time they're needed.
pub fn prefs(s: &mut Shell) -> Prefs {
    if s.sounds.prefs.is_none() {
        load(s);
    }
    s.sounds.prefs()
}

/// Changes the settings with `change` and keeps them.
pub fn change(s: &mut Shell, change: impl FnOnce(&mut Prefs)) {
    if s.sounds.prefs.is_none() {
        load(s);
    }
    let mut prefs = s.sounds.prefs();
    change(&mut prefs);
    if crate::setup::prefs(s).set(KEY, &prefs).is_err() {
        eprintln!("sounds: couldn't save the sound settings");
    }
    let stop_ring = !(prefs.on && !prefs.paused && prefs.kind_on(Kind::Ring));
    s.sounds.prefs = Some(prefs);
    if stop_ring {
        s.sounds.stop_ring();
    }
}

/// Plays `sound` if the settings allow it and it hasn't just played.
pub fn play(s: &mut Shell, sound: Sound) {
    if s.sounds.prefs.is_none() {
        load(s);
    }
    let now = Instant::now();
    let sounds = &mut s.sounds;
    if !sounds.allowed(sound) || !sounds.due(sound, now) {
        return;
    }
    sounds.played(sound, now);
    let gain = sounds.prefs().volume.clamp(0.0, 1.0) * sound.level();
    sounds.player.play(sound, gain, false);
}

/// Plays `sound` from Settings, to hear it: at the volume set, even with its kind off or paused.
pub fn preview(s: &mut Shell, sound: Sound) {
    let gain = s.sounds.prefs().volume.clamp(0.0, 1.0) * sound.level();
    s.sounds.stop_ring();
    s.sounds.ringing_since = None;
    s.sounds.player.play(sound, gain, false);
}

/// Rings while someone is asking you into a call (`invite`, the ask's id), once per ask, until you
/// answer, it's withdrawn, or [`RING_FOR`] passes. In a call already, a new ask chimes once
/// instead, so it doesn't talk over the call.
pub fn ring(s: &mut Shell, invite: Option<String>, in_call: bool) {
    let sounds = &mut s.sounds;
    // In a call now, perhaps another than the one asked into: the ring stops, not to talk over it.
    if in_call {
        sounds.stop_ring();
        sounds.ringing_since = None;
    }
    if invite == sounds.ring_for {
        return;
    }
    sounds.ring_for = invite.clone();
    sounds.stop_ring();
    sounds.ringing_since = None;
    if invite.is_none() {
        return;
    }
    if sounds.prefs.is_none() {
        load(s);
    }
    let now = Instant::now();
    let sounds = &mut s.sounds;
    if in_call {
        if sounds.allowed(Sound::Ring) {
            sounds.played(Sound::Ring, now);
            let gain = sounds.prefs().volume.clamp(0.0, 1.0);
            sounds.player.play(Sound::Mention, gain * 0.8, false);
        }
    } else {
        sounds.ringing_since = Some(now);
        sounds.ring_now(now);
    }
}

impl Sounds {
    /// Plays the ring's loop while the ask rings and nothing asks for quiet, and stops it while
    /// something does.
    fn ring_now(&mut self, now: Instant) {
        let wanted = self
            .ringing_since
            .is_some_and(|since| now.duration_since(since) < RING_FOR)
            && self.allowed(Sound::Ring);
        if wanted && !self.ring_on {
            self.played(Sound::Ring, now);
            let gain = self.prefs().volume.clamp(0.0, 1.0);
            self.player.play(Sound::Ring, gain, true);
            self.ring_on = true;
        } else if !wanted {
            self.stop_ring();
        }
    }

    fn stop_ring(&mut self) {
        self.player.stop(Sound::Ring);
        self.ring_on = false;
    }
}

/// You answered the ask `invite`: its ring stops, and stays stopped while the join goes through.
pub fn answered(s: &mut Shell, invite: &str) {
    let sounds = &mut s.sounds;
    sounds.stop_ring();
    sounds.ringing_since = None;
    sounds.ring_for = Some(invite.to_owned());
}

/// Ends a ring that has gone on too long, quiets it while the system asks for quiet (and brings
/// it back if that ends first), and closes the output once nothing has played for a while, waking
/// again until it has. Nothing here shows, so it never asks for the view again.
pub fn poll(s: &mut Shell, tx: &mut Tx) -> bool {
    let now = Instant::now();
    let sounds = &mut s.sounds;
    if sounds.ringing_since.is_some() {
        sounds.ring_now(now);
        if sounds.ringing_since.is_some_and(|since| now.duration_since(since) >= RING_FOR) {
            sounds.ringing_since = None;
        }
    }
    let ringing = sounds.ringing_since.is_some();
    if sounds.player.tidy(now) || ringing {
        tx.wake_after_key(WAKE, Duration::from_millis(500));
    }
    false
}

/// A conversation as far as its sounds go: what changed in it between two answers of the room.
#[derive(Clone, Debug, PartialEq)]
pub struct Unread {
    pub channel_id: String,
    /// "channel", "private", "direct" or "pair".
    pub kind: String,
    pub unread: usize,
    pub mentions: usize,
    /// "all", "mentions" or "none".
    pub notify: Option<String>,
}

/// The sound for what came in between two lists of conversations: a direct message, a mention,
/// or a new message, the first that applies to any of them. `viewing` is the conversation open
/// in a window that has the focus, which makes no sound: you see the message arrive.
pub fn for_messages(before: &[Unread], after: &[Unread], viewing: Option<&str>) -> Option<Sound> {
    let mut found = None;
    for now in after {
        if Some(now.channel_id.as_str()) == viewing || now.notify.as_deref() == Some("none") {
            continue;
        }
        let was = before.iter().find(|b| b.channel_id == now.channel_id);
        let (unread, mentions) = was.map_or((0, 0), |was| (was.unread, was.mentions));
        let more = now.unread > unread;
        let all = now.notify.as_deref() != Some("mentions");
        let sound = if more && all && now.kind == "direct" {
            Some(Sound::Direct)
        } else if now.mentions > mentions {
            Some(Sound::Mention)
        } else if more && all {
            Some(Sound::Message)
        } else {
            None
        };
        found = match (found, sound) {
            (Some(Sound::Direct), _) | (_, Some(Sound::Direct)) => Some(Sound::Direct),
            (Some(Sound::Mention), _) | (_, Some(Sound::Mention)) => Some(Sound::Mention),
            (found, sound) => found.or(sound),
        };
    }
    found
}

/// The Inbox's rows as far as its sounds go: the ids of those that need you, and those done.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rows {
    pub needs_you: Vec<String>,
    pub working: Vec<String>,
    pub done: Vec<String>,
}

/// The sound for what changed in the Inbox: something new needing you, or work that was going on
/// now done.
pub fn for_inbox(before: &Rows, after: &Rows) -> Option<Sound> {
    if after
        .needs_you
        .iter()
        .any(|id| !before.needs_you.contains(id))
    {
        return Some(Sound::NeedsYou);
    }
    let was_going = |id: &String| before.working.contains(id) || before.needs_you.contains(id);
    after
        .done
        .iter()
        .any(|id| !before.done.contains(id) && was_going(id))
        .then_some(Sound::Finished)
}

/// The sound for who came and went in your call, given the others in it before and after.
/// Nothing on your own join, which has its own sound.
pub fn for_call(before: &[String], after: &[String]) -> Option<Sound> {
    if after.iter().any(|id| !before.contains(id)) {
        Some(Sound::OtherJoined)
    } else if before.iter().any(|id| !after.contains(id)) {
        Some(Sound::OtherLeft)
    } else {
        None
    }
}

#[cfg(test)]
mod tests;
