use std::env;

fn main() {
    // On Linux webrtc-sys compiles a second copy of the cxx runtime against WebRTC's own libc++.
    // GNU ld takes the copy that comes first in link order; LLD, Rust's default linker there,
    // takes both and fails on the duplicate symbols.
    if env::var_os("CARGO_FEATURE_LIVEKIT").is_some()
        && env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux")
    {
        println!("cargo:rustc-link-arg=-fuse-ld=bfd");
    }
}
