use std::env;

fn main() {
    // On Linux webrtc-sys links its own copy of the cxx runtime, built against WebRTC's libc++,
    // besides the cxx crate's copy, built against libstdc++. whisper.cpp's libstdc++ code pulls in
    // the cxx crate's copy too, for the templates it also holds. Both define the runtime's
    // functions; WebRTC's must win, as the bridges and every C++ string the cxx crate sees are
    // WebRTC's. GNU ld keeps the first definition in link order, which is webrtc-sys's.
    if env::var_os("CARGO_FEATURE_LIVEKIT").is_some()
        && env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux")
    {
        println!("cargo:rustc-link-arg=-fuse-ld=bfd");
        println!("cargo:rustc-link-arg=-Wl,--allow-multiple-definition");
    }
}
