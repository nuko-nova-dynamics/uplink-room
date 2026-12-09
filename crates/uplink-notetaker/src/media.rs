//! Hearing a call: joining its LiveKit room with the token from `calls.join` (ADR 0007) and
//! getting each participant's microphone as 16 kHz mono frames.

use std::future::Future;
use std::time::{SystemTime, UNIX_EPOCH};

use tokio::sync::mpsc::UnboundedReceiver;

#[cfg(feature = "livekit")]
pub mod livekit;

pub const SAMPLE_RATE: u32 = 16_000;

/// What a joined call's media tells the Notetaker.
#[derive(Debug)]
pub enum Heard {
    /// One frame of a participant's microphone. `speaker` is the LiveKit identity of that join,
    /// `<member id>.<participation id>`, so a member on two devices is heard as two speakers.
    Audio {
        speaker: String,
        samples: Vec<i16>,
        /// Wall-clock milliseconds when the frame started.
        at: u64,
    },
    /// That join's microphone stopped (they left, or unpublished it).
    SpeakerGone(String),
    /// Disconnected for good after the media layer's own retries, not because the Notetaker left.
    Disconnected,
    /// Another client joined with this identity, such as a restarted Notetaker: it takes over.
    Replaced,
}

/// Joins calls' media. The `livekit` feature gives the real one, [`livekit::LiveKit`].
pub trait Media: Send + Sync + 'static {
    type Session: Send + 'static;

    fn join(
        &self,
        url: &str,
        token: &str,
    ) -> impl Future<Output = Result<(Self::Session, UnboundedReceiver<Heard>), String>> + Send;

    fn leave(&self, session: Self::Session) -> impl Future<Output = ()> + Send;
}

/// The member a LiveKit identity belongs to.
pub fn member_of(identity: &str) -> &str {
    identity.split('.').next().unwrap_or(identity)
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}
