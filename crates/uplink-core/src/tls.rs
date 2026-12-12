//! The one TLS crypto provider every connection in a process uses.
//!
//! rustls picks a process-wide provider by itself only when exactly one of its `aws-lc-rs` and
//! `ring` features is on. The release build turns on both (LiveKit's reqwest brings `ring` into
//! the same build), and then the first connection that asks for the default panics. The Convex
//! client's websocket asks inside a spawned task, so the panic left every live query and
//! `uplink-bridge pair` waiting forever, with no error shown. Installing one provider before any
//! connection opens makes the choice explicit in every build.

/// Installs aws-lc-rs as the process's TLS provider, unless one is installed already.
pub fn install() {
    // Err means a provider is installed already, which serves as well.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}
