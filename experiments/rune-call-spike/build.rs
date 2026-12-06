fn main() {
    // WebRTC's static library on macOS defines Objective-C categories (e.g., `NSString+StdString`).
    // Without `-ObjC`, Apple's ld strips unreferenced category object files from `libwebrtc.a`,
    // causing an immediate `unrecognized selector sent to class` crash at PeerConnectionFactory init.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-arg=-ObjC");
    }
}
