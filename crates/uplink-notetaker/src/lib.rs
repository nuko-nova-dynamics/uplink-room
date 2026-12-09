//! The Notetaker (ADR 0008): joins the Uplink Room calls it's asked to join, transcribes each
//! participant on this machine with whisper.cpp, and posts call notes and proposed tasks when the
//! call ends.

pub mod media;
pub mod notetaker;
pub mod summary;
pub mod transcribe;
pub mod utterances;
