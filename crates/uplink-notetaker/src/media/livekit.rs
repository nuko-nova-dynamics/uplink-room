//! The call's media on LiveKit's Rust SDK.

use std::collections::HashMap;

use futures_util::StreamExt;
use livekit::prelude::*;
use livekit::webrtc::audio_stream::native::NativeAudioStream;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::task::JoinHandle;

use super::{Heard, Media, SAMPLE_RATE, now_ms};

pub struct LiveKit;

impl Media for LiveKit {
    type Session = Room;

    async fn join(&self, url: &str, token: &str) -> Result<(Room, UnboundedReceiver<Heard>), String> {
        let mut options = RoomOptions::default();
        options.auto_subscribe = true;
        options.dynacast = false;
        let (room, events) = Room::connect(url, token, options)
            .await
            .map_err(|e| e.to_string())?;
        let (heard, receiver) = mpsc::unbounded_channel();
        tokio::spawn(relay(events, heard));
        Ok((room, receiver))
    }

    async fn leave(&self, room: Room) {
        let _ = room.close().await;
    }
}

/// Passes on each participant's microphone and how the connection ends.
async fn relay(mut events: UnboundedReceiver<RoomEvent>, heard: UnboundedSender<Heard>) {
    let mut microphones: HashMap<TrackSid, (String, JoinHandle<()>)> = HashMap::new();
    while let Some(event) = events.recv().await {
        match event {
            RoomEvent::TrackSubscribed {
                track: RemoteTrack::Audio(track),
                publication,
                participant,
            } if publication.source() == TrackSource::Microphone => {
                let speaker = participant.identity().0;
                let listening = tokio::spawn(listen(track.clone(), speaker.clone(), heard.clone()));
                microphones.insert(track.sid(), (speaker, listening));
            }
            RoomEvent::TrackUnsubscribed { track, .. } => {
                if let Some((speaker, listening)) = microphones.remove(&track.sid()) {
                    listening.abort();
                    let _ = heard.send(Heard::SpeakerGone(speaker));
                }
            }
            RoomEvent::Disconnected { reason } => {
                let _ = heard.send(if reason == livekit::DisconnectReason::DuplicateIdentity {
                    Heard::Replaced
                } else {
                    Heard::Disconnected
                });
                break;
            }
            _ => {}
        }
    }
    for (_, listening) in microphones.into_values() {
        listening.abort();
    }
}

async fn listen(track: RemoteAudioTrack, speaker: String, heard: UnboundedSender<Heard>) {
    let mut stream = NativeAudioStream::new(track.rtc_track(), SAMPLE_RATE as i32, 1);
    while let Some(frame) = stream.next().await {
        let ms = u64::from(frame.samples_per_channel) * 1000 / u64::from(frame.sample_rate);
        let audio = Heard::Audio {
            speaker: speaker.clone(),
            samples: frame.data.into_owned(),
            at: now_ms().saturating_sub(ms),
        };
        if heard.send(audio).is_err() {
            return;
        }
    }
    let _ = heard.send(Heard::SpeakerGone(speaker));
}
