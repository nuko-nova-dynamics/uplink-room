//! What `media` keeps track of between LiveKit's events, kept apart from LiveKit so it's tested
//! without it: your camera's captures one after another (`InTurn`), and which of a member's
//! tracks the stage shows when they send the same camera or screen from two devices (`Supplies`).

#![cfg_attr(not(feature = "livekit"), allow(dead_code))]

use std::future::Future;

use rune::Pixels;
use tokio::runtime::Handle;
use tokio::task::JoinHandle;

use super::Feed;

/// Jobs run in turn: each starts once the one before it has ended. A camera opens only once the
/// capture before it has let go of the device, which some cameras give to one capture at a time.
#[derive(Default)]
pub(super) struct InTurn {
    last: Option<JoinHandle<()>>,
}

impl InTurn {
    pub(super) fn spawn(&mut self, runtime: &Handle, job: impl Future<Output = ()> + Send + 'static) {
        let before = self.last.take();
        self.last = Some(runtime.spawn(async move {
            if let Some(before) = before {
                let _ = before.await;
            }
            job.await;
        }));
    }
}

/// The member's camera or screen tracks that have sent a picture, newest last. The stage shows
/// one picture for each member's camera and one for their screen: the newest track's, and the
/// one before it again when the newest ends.
pub(super) struct Supplies<K> {
    tracks: Vec<Supply<K>>,
}

struct Supply<K> {
    track: K,
    member: String,
    feed: Feed,
    pixels: Pixels,
}

impl<K> Default for Supplies<K> {
    fn default() -> Self {
        Supplies { tracks: Vec::new() }
    }
}

impl<K: PartialEq> Supplies<K> {
    /// `track`'s first picture arrived: it's what the stage shows for its member and feed now.
    pub(super) fn started(&mut self, track: K, member: &str, feed: Feed, pixels: Pixels) {
        self.tracks.retain(|supply| supply.track != track);
        self.tracks.push(Supply { track, member: member.to_owned(), feed, pixels });
    }

    /// `track` ended. When its picture was the one shown, what the stage shows instead for its
    /// member and feed: another track's picture, or none; when it wasn't, nothing changes.
    pub(super) fn ended(&mut self, track: &K) -> Option<(String, Feed, Option<Pixels>)> {
        let at = self.tracks.iter().position(|supply| supply.track == *track)?;
        let ended = self.tracks.remove(at);
        let same = |supply: &&Supply<K>| supply.member == ended.member && supply.feed == ended.feed;
        if self.tracks[at..].iter().any(|supply| same(&supply)) {
            return None;
        }
        let instead = self.tracks.iter().rev().find(same).map(|supply| supply.pixels.clone());
        Some((ended.member, ended.feed, instead))
    }
}
