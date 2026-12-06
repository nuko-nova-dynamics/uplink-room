# Rune + LiveKit + Embedded WebView Go/No-Go Spike

Standalone experiment (not wired into the main app or pnpm workspace) validating the riskiest technical dependencies for porting Uplink Room's desktop app from Electron to Rust on [Rune](https://github.com/anomalyco/rune).

See [`docs/research/rust-rune-port.md`](../../docs/research/rust-rune-port.md) for the full port plan, findings, and benchmarks.

## Binaries

1. **`rune-call-spike`** (`src/main.rs`) — Minimal Rune GPU desktop window that:
   - joins a LiveKit room (`livekit 0.12.2`);
   - publishes microphone audio (`cpal 0.18` -> WebRTC `AudioProcessingModule` -> `NativeAudioSource`, with optional synthetic fallback);
   - publishes camera video (`nokhwa 0.10` AVFoundation -> `I420Buffer` -> `NativeVideoSource` + local `NativeSurface` preview, with synthetic fallback if macOS camera permission is not granted to a bare CLI binary);
   - subscribes to remote video and renders it live into a Rune `NativeSurface`;
   - subscribes to remote audio and plays it via `cpal` with controllable per-participant gain up to **200%**;
   - on macOS, captures a display or window **with 48 kHz stereo system audio** via `screencapturekit 12.0.1`, previews it zero-copy via `CVPixelBuffer` -> `NativeSurface`, and publishes both `TrackSource::Screenshare` and `TrackSource::ScreenshareAudio` to LiveKit.
2. **`peer_bot`** (`src/bin/peer_bot.rs`) — Second LiveKit participant publishing an animated 640×360@30fps video pattern and 440 Hz audio tone, and verifying received video/audio frames from `rune-call-spike`.
3. **`webview_spike`** (`src/bin/webview_spike.rs`) — Embeds a native OS webview (`wry 0.58.2`, `WKWebView` on macOS) directly inside a Rune window using `rune::WindowHandle::with_raw_handle` + `wry::WebViewBuilder::build_as_child`, loading `https://example.com` with bidirectional JS ↔ Rust IPC.

## Running locally (zero real secrets)

Start a local loopback-only `livekit-server` in dev mode (see `docs/calls.md`):

```sh
~/.local/opt/livekit-server-1.13.11/livekit-server --dev \
  --bind 127.0.0.1 --node-ip 127.0.0.1 \
  --config-body $'rtc:\n  tcp_port: 0\n  enable_loopback_candidate: true\n  use_external_ip: false\n  ips:\n    includes:\n      - 127.0.0.1/32\n'
```

Build and run in release mode:

```sh
cd experiments/rune-call-spike
cargo build --release --bins

# Terminal 1: remote peer bot
./target/release/peer_bot --url ws://127.0.0.1:7880 --room spike-test --duration-secs 60

# Terminal 2: Rune call spike (add --auto-share for macOS ScreenCaptureKit + system audio)
./target/release/rune-call-spike --url ws://127.0.0.1:7880 --room spike-test --auto-share

# Embedded webview check
./target/release/webview_spike --url https://example.com
```

## Notes

- On macOS, `build.rs` passes `-ObjC` to the linker so Apple's `ld` keeps WebRTC's Objective-C categories (such as `NSString+StdString`) from `libwebrtc.a`. Without it, `PeerConnectionFactory::Create` throws `NSInvalidArgumentException`.
- Screenshots in `screenshots/` were captured from live release runs on macOS ARM64 with `--sanitize-ui`.
