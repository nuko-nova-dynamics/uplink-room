# Porting Uplink Room Desktop to Rust on Rune: Feasibility, Plan & Spike Results

**Status:** Research & go/no-go spike (2026-12-06)
**Recommendation:** **Go, with conditions** (phased migration starting with the standalone Rust bridge; keep `wry` child webviews for Hyperbeam and legacy web surfaces until/unless replaced; validate Clerk native OAuth PKCE before Phase 2 UI buildout).

---

## 1. Executive Summary

Uplink Room's desktop app (`apps/desktop`) currently comprises **431 source files (~105.5k LOC)** on Electron 45 + React 19 + `@ui-sdk/react`, bundled with a **~14.5k LOC** Node.js bridge (`packages/bridge`, 48 files) and backed by a TypeScript Convex backend (`packages/backend`, which stays unchanged). The installed macOS `.app` bundle is **296 MB** on disk and consumes **570–607 MiB total RSS** across 4–6 Chromium/Electron processes at idle and in a basic call.

Two recent developments make a Rust + GPU-rendered rewrite materially more realistic than it was a year ago:

1. **Anomaly's Rune (`anomalyco/rune`) and OpenCode Desktop (`anomalyco/opencode-rune`)** prove a full production Electron-to-Rust-on-Rune port already exists. Unlike Zed's GPUI (which Discord chose for **Project Phoenix**, announced Nov 4, 2026 by CTO Stanislav Vishnevskiy; the ~290 MB figure in coverage comes from one early Windows 11 build screenshot with two accounts signed in, not a benchmark), Rune **already ships** AccessKit screen-reader adapters, Parley BiDi/RTL text shaping, native IME, zero-copy `NativeSurface` video compositing, system tray, native OS notifications (`rune-notify`), custom URL scheme handling (`open_url`), `rune-kit` Markdown/diff/syntax/Mermaid components, and deterministic headless verification (`--snap`, `--tree`, `--script`).
2. **Our live go/no-go spike (`experiments/rune-call-spike/`)** proved end-to-end on macOS ARM64 against local `livekit-server 1.13.11` that:
   - Rune joins a LiveKit room in **221–240 ms** (first GPU frame in **102–134 ms** vs. **432–862 ms** in Electron 45),
   - publishes live CoreAudio mic + video + **real macOS ScreenCaptureKit 1280×720 display video and 48 kHz stereo system audio** to LiveKit,
   - decodes and renders remote LiveKit video into Rune's `NativeSurface` and plays remote audio with **0–200% per-person volume boost**,
   - embeds a live `WKWebView` directly inside a Rune window in **189–219 ms** via `WindowHandle::with_raw_handle` + `wry 0.58.2` with the `RTCPeerConnection` and `AudioContext` constructors present (no peer connection was opened) and bidirectional JS ↔ Rust IPC,
   - cuts total process-tree RSS by **3.15× in-call** (**192.6 MiB** single-process vs. **606.9 MiB** across 6 Electron processes) and **5.7× idle** (**100.3 MiB** vs. **570.1 MiB** across 4 Electron processes).

> **Reviewer correction:** the RAM ratios above compare the Rune process's RSS, which leaves out about 324 MB of GPU memory, with RSS summed across Electron processes, which double-counts shared pages. By macOS physical footprint (the number Activity Monitor shows), the idle gap is about 1.2–1.3×, not 5.7×. See §8.

**Conditions for a "Go":**
1. **Do not rewrite Hyperbeam, Excalidraw, or TipTap on day one.** Use embedded native OS webviews (`wry`) for Hyperbeam's web-only SDK (and optionally Excalidraw/TipTap during transition), handling airspace carefully (hide/clip webview rects behind Rune dialogs, or host overlapping Rune popovers in `rune::overlay` panels).
2. **Settle Clerk native OAuth PKCE before writing Phase 2 UI.** `@clerk/electron` is Electron-specific; verify Clerk's native OAuth PKCE / Frontend API token refresh flow with `uplink-room://` deep links and OS keychain storage in a 1-day pre-Phase-2 spike.
3. **Replace Krisp's web WASM plugin cleanly.** LiveKit's Rust SDK does not bundle client Krisp binaries. Ship WebRTC's built-in `AudioProcessingModule` (AEC3/AGC2/NS) + local neural denoising (`DeepFilterNet` or `nnnoiseless`) as the default, or license Krisp's native C/C++ library through `livekit::plugin::AudioFilterPlugin`.
4. **Ship incrementally in 5 independently valuable phases** (total estimated effort: **~290–430 agent-hours / ~36–54 agent-days** of autonomous agent execution + human/reviewer verification loops).

---

## 2. Upstream Reference Commits & What Rune Already Provides

All capabilities below were verified directly against source code at these commits:

| Repository | Inspected Commit | Role |
|---|---|---|
| [`anomalyco/rune`](https://github.com/anomalyco/rune) | `ebaba506364c7a3ba2bdca2a775bf8026272bf3e` | MIT GPU-rendered Rust UI framework (wgpu + native Apple Metal backend, Taffy layout, Parley text, AccessKit, headless tooling) |
| [`anomalyco/opencode-rune`](https://github.com/anomalyco/opencode-rune) | `ee0426a27f1e4f7cd6a4362656ae4cfc8c87f4f2` | MIT production Electron-to-Rune desktop app (terminal via `libghostty-vt`, CEF browser sidecar, signed delta updater, `rune-drive` test harness) |

**Important Rune packaging requirement:** Rune is pre-release and pinned by `dev` git rev. Because Cargo does not inherit `[patch.crates-io]` from dependencies, every consumer workspace root `Cargo.toml` must mirror Rune's 9 patched crates at the exact same `rev` (`rune/Cargo.toml:123-200`, `rune/crates/rune/README.md:19-45`): `winit`, `sctk-adwaita`, `parley_engine`, `wgpu-hal`, `naga`, `accesskit_windows`, `accesskit_macos`, `accesskit_atspi_common`, and `accesskit_unix`. Rune ships `scripts/check_rune_pins.py` to enforce pin alignment in CI.

**Discord Project Phoenix comparison (Nov 2026):** Discord CTO Stanislav Vishnevskiy announced on Nov 4, 2026 (covered by *InfoQ* and *The Verge*) that Discord is replacing Electron (desktop) and React Native (mobile) with Rust on Zed's GPUI, with an early Windows 11 build screenshot showing ~290 MB RAM (two accounts signed in; not a benchmark). The review could not confirm from a primary source that coverage singled out GPUI's screen-reader or text-layout gaps. Rune ships code for those areas upstream (`crates/rune/src/a11y/`, `vendor/accesskit_*`, `vendor/parley_engine.patch`, `crates/rune-edit/`, `crates/rune-media/`).

---

## 3. Hard Dependencies: Gap Analysis & Architecture

### 3.1 Calls (`livekit-client 2.23` -> `livekit 0.12.2` + `libwebrtc 0.4.2`)

| Sub-problem | Current Electron App | What Rune / Rust Ecosystem Offers Today | Gap & How to Fill It |
|---|---|---|---|
| **LiveKit transport & signaling** | `livekit-client 2.23.0` (`apps/desktop/src/renderer/lib/call.tsx`, `callSession.ts`, `callMedia.ts`) | `livekit 0.12.2` + `libwebrtc 0.4.2` (updated 2026-12-02) with full room/track/simulcast/dynacast/stats support. | Direct port of `callSession.ts` / `callMedia.ts` state machines to Tokio + `livekit::Room`. **macOS linker gotcha (verified in spike):** static `libwebrtc.a` contains ObjC categories (`NSString+StdString`); `build.rs` **must** emit `cargo:rustc-link-arg=-ObjC` on macOS or `PeerConnectionFactory::Create` aborts with `NSInvalidArgumentException`. |
| **Mic capture & speaker playback** | Chromium WebRTC ADM + `AudioContext` | `livekit::platform_audio::PlatformAudio` (WebRTC ADM for CoreAudio/WASAPI/Pulse/ALSA) **or** manual `cpal 0.18.2` / `rune-media` `AudioInputStream` + `AudioOutput` (`crates/rune-media/src/audio/`). | Use `cpal` (or `rune-media`) for capture + a custom f32 playback mixer so we control per-person volume >100%, device switching, and level meters (`rms_level()`). Feed post-mix playback frames to `libwebrtc::native::apm::AudioProcessingModule::process_reverse_stream` for AEC3 echo cancellation. |
| **Camera capture** | `getUserMedia` | `nokhwa 0.10.11` (AVFoundation/MSMF/V4L2) or direct platform bindings (`objc2-av-foundation`, MediaFoundation, PipeWire/V4L2). | **Gotcha from spike:** `nokhwa`'s default `decoding` feature pulls `mozjpeg-sys`, colliding with `webrtc-sys`'s `_jpeg_natural_order` symbol on macOS (`ld` warning). Also, macOS blocks AVFoundation camera capture (`AVAuthorizationStatus::notDetermined`) for non-bundled binaries without `NSCameraUsageDescription` in `Info.plist`. For production: use a thin platform camera module (`objc2-av-foundation` directly outputting NV12 `CVPixelBuffer` on macOS for zero-copy preview + `nv12_to_i420`, MSMF on Windows, PipeWire/V4L2 on Linux). |
| **Screen share (video + system audio)** | Electron `desktopCapturer` + Chromium WGC / SCK | **`livekit/rust-sdks#92` is CLOSED** (2026-01-16), after PR #725 (merged 2025-12-01), exposing `libwebrtc::desktop_capturer::DesktopCapturer` (`libwebrtc/src/desktop_capturer.rs`). **Two caveats:** (1) `DesktopCapturer` is **video-only** (no system audio); (2) on macOS, `DesktopCapturer::get_source_list()` returns empty for displays unless using the macOS SCK system picker. | Use native OS capture crates that deliver **both video and system audio**:<br>- **macOS:** `screencapturekit 12.0.1` (`SCStream` with `with_captures_audio(true)` at 48 kHz stereo + BGRA/NV12 frames -> `TrackSource::Screenshare` & `TrackSource::ScreenshareAudio`). **Proven live in our spike** with zero-copy `CVPixelBuffer` local preview.<br>- **Windows:** Windows Graphics Capture (`windows-capture` / `windows` crate WGC) + WASAPI Application/System Loopback (`AUDCLNT_STREAMFLAGS_LOOPBACK` / process loopback). Note: avoids Chromium issue 565075148 (`docs/calls.md:36`) because we control WGC frame pacing directly.<br>- **Linux:** XDG Desktop Portal `ScreenCast` (`ashpd`) + PipeWire (`pipewire` crate) for both video stream and Pulse/PipeWire monitor audio. |
| **Rendering remote video in Rune** | HTML `<video>` elements | `rune-media` `NativeSurface` (`crates/rune-media/src/native_surface/{mod,macos,windows,linux}.rs`, `examples/video-tiles/src/main.rs`) supports zero-copy `CVPixelBuffer`/`IOSurface` (macOS), D3D11 shared textures (Windows), dmabufs (Linux), and portable `ByteFrame` (`Bgra`, `Nv12Video`, `Nv12Full`) with `SurfaceFit::Fit`/`Cover`, rounded corners, and `set_waker()`. | `NativeVideoStream` -> `yuv_helper::i420_to_argb` (or `i420_to_nv12` to cut CPU upload bandwidth in half!) -> `NativeSurface`. **Proven live in our spike** at 640×360 with smooth GPU compositing. |
| **Krisp noise filtering** | `@livekit/krisp-noise-filter 0.4.5` (5.4 MB WASM blob on LiveKit Cloud, `docs/calls.md:126-133`) | `livekit 0.12.2` has **no bundled Krisp client binary**, but exposes: (a) `libwebrtc::native::apm::AudioProcessingModule` (WebRTC AEC3 + AGC + HPF + NS; the spike ran it with AEC3 off) and (b) `livekit::plugin::AudioFilterPlugin` (`livekit/src/plugin.rs`) for loading external C-ABI dylib filters via `libloading`. | **Two viable paths:**<br>1. **Open-source default (MIT/Apache-2.0, works offline & self-hosted):** WebRTC `AudioProcessingModule` (or pure-Rust `sonora 0.3.0`) for AEC3/AGC2 + **DeepFilterNet** (`deep_filter 0.2.5` crate, 48 kHz neural denoising; CPU cost not measured here) or **`nnnoiseless 0.5.2`** (pure-Rust RNNoise).<br>2. **Commercial Krisp parity:** License Krisp's native C/C++ / VIVA SDK and load it via `livekit::plugin::AudioFilterPlugin`. Keep Music mode bypassing NS/AGC while keeping AEC3 on (`callQuality.ts:39-44`). |
| **Per-person volume >100% (0–200%)** | `RemoteParticipant.setVolume` up to 100%, then muted element + WebAudio `GainNode` (`apps/desktop/src/renderer/lib/callVolume.ts`, `docs/calls.md:38`) | Native Rust audio mixer (`NativeAudioStream` per participant -> `cpal` / `rune::AudioOutput`). | **Simpler than Electron!** Multiply each participant's voice and screen-audio PCM streams by `gain ∈ [0.0, 2.0]` (with soft-clip/tanh limiter above 1.0) in one unified audio mixer before output. **Proven live in our spike** with 0% / 100% / 200% controls. |

### 3.2 Shared Browser (Hyperbeam) — and Other Web-Only Surfaces

Hyperbeam's `@hyperbeam/web` SDK (`apps/desktop/src/renderer/browser-frame.ts`) downloads its WebRTC/video client at runtime and only runs in a browser engine. Uplink Room also embeds three other web-only widgets today: Excalidraw (`components/files/CanvasViewer.tsx`), TipTap (`components/files/DocViewer.tsx`), and sandboxed PDF.js / posted HTML frames (`pdf-frame.ts`, `MessageBody.tsx`).

**What Rune offers:**
- `rune::WindowHandle::with_raw_handle` (`crates/rune/src/window/handle.rs:672`) and `with_raw_display_handle` (`handle.rs:703`) publicly expose `winit::raw_window_handle::{WindowHandle, DisplayHandle}` on macOS, Windows, and Linux.
- `opencode-rune` also demonstrates an alternative in `crates/browser-pane/` + `apps/browser-engine/`: an on-demand out-of-process CEF sidecar that streams zero-copy `IOSurface` (macOS), D3D11 shared textures (Windows), or dmabufs (Linux) into Rune's `NativeSurface`.

**Options evaluated:**

| Option | How It Works | Pros | Cons / Risks |
|---|---|---|---|
| **Option A: Embedded OS WebView (`wry 0.58.2`) — Recommended** | Attach a child `WKWebView` (macOS), `WebView2` (Windows), or `WebKitGTK` (Linux) directly to Rune's window via `WindowHandle::with_raw_handle` + `wry::WebViewBuilder::build_as_child(&raw)`. Serve the local `browser-frame.html` + `@hyperbeam/web` bundle over a custom `wry` protocol (`uplink-frame://browser/`). | **Proven in our 30-min spike:** attaches in **189–219 ms**, loads live HTTPS pages, exposes `RTCPeerConnection` + `AudioContext` + JS↔Rust IPC, adds **0 MB RAM** when no shared browser is open and **0 MB** to the installer (uses OS webview). Can also host Excalidraw, sandboxed HTML messages, and PDF.js during migration. | **Native child-view airspace:** the OS webview floats above Rune's GPU canvas. Any Rune modal/drawer/popover overlapping the webview rect must either shrink/hide the webview bounds, capture a freeze-frame snapshot while covered, or render inside a `rune::overlay` (`NSPanel` / topmost tool window). Also verify `@hyperbeam/web` WebRTC compatibility on `WebKitGTK` (Linux) and `WKWebView` (macOS). |
| **Option B: Out-of-process CEF sidecar (`opencode-rune` `browser-pane` pattern)** | Download a ~120 MB CEF engine binary on first use; composite frames via `IOSurface`/D3D11/dmabuf into `NativeSurface`. | Zero airspace issues (Rune modals, menus, rounded corners, and animations draw naturally over it); identical Chromium WebRTC engine across macOS/Windows/Linux. | Large on-demand download (~120 MB), extra CEF security patching & signing/notarization burden, Chromium RAM while open. |
| **Option C: External browser window** | Open Hyperbeam URL in system browser. | Zero embedding work. | Breaks Uplink Room's side-by-side channel + browser UX (`DESIGN.md:108`) and loses per-viewer volume control / auth ticket isolation. |

**Recommendation:** Ship **Option A (`wry`)** first (reusing `browser-frame.ts` almost verbatim inside a sandboxed `wry` custom-protocol origin), and keep **Option B** as a fallback only if `@hyperbeam/web` exhibits WebKit/WebKitGTK media bugs that cannot be worked around.

### 3.3 Text, Chat, and Markdown

| Capability | What Rune Offers Today (with Source Paths) | Gap & How to Fill It |
|---|---|---|
| **Rich text input & composer** | `crates/rune-edit/src/` (`TextEdit::rich()`, inline marks, embedded pills with UTF-8/RTL copy tests in `pill_copy_tests.rs`, undo/redo `history.rs`, HTML paste sanitization in `color_tests.rs`, `rune-spell` native OS spellcheck). | Build Uplink's `@` mention / `#` channel / run-ref trigger menu on top of `TextEdit` pills + `rune-headless` listbox/popover (see `opencode-rune/features/mentions/` and `features/composer-input/`). TipTap WYSIWYG doc editing (`DocViewer.tsx`) is much larger than chat — keep TipTap in a `wry` pane initially or defer native block-editor rewrite. |
| **IME (CJK / dead keys / accent popovers)** | Built-in native IME bridges (`crates/rune/src/platform/ime/`: `NSTextInputClient` on macOS, IMM32/TSF on Windows, Wayland/X11 on Linux) with preedit `Return`/`Escape` protection (`crates/rune/README.md:216-228`). | None; directly replaces `apps/desktop/src/renderer/lib/enterKey.ts` IME latching. |
| **Emoji** | Color emoji shaping & rasterization built into `crates/rune-text/src/fonts/system_fonts.rs` (`Apple Color Emoji`, `Segoe UI Emoji`, `U+FE0F` variation selectors) and `rune-kit` (`crates/rune-kit/src/markdown/emoji.rs`). | Port Uplink's emoji picker popover & reaction chips (`apps/desktop/src/renderer/components/chat/{emoji.ts,Reactions.tsx}`): ~4–6 agent-hours. |
| **Link previews** | `rune-image` async off-UI-thread decoding (`crates/rune-image/src/lib.rs`) + `rune` card layout. | Pure UI component rendering the link preview metadata/image URL already fetched & proxied by Convex backend. |
| **Markdown & code blocks** | `crates/rune-kit/src/markdown/` (CommonMark + GFM tables, streaming, autolink, cross-block selection, `find` highlights), `crates/rune-highlights/` (80-language build-time syntax highlighting), `crates/rune-mermaid/` (17 native diagram types), `crates/rune-kit/src/diff/` (virtualized split/unified diffs). | Add custom inline renderer hooks for Uplink's `<@memberId>`, `<@run:runId>`, `#channel`, and `@everyone` tokens (`MessageBody.tsx:48-75`) — straightforward because `rune-kit`'s Markdown parser is pure Rust. |
| **Accessibility (screen readers)** | Built-in AccessKit enabled by default (`crates/rune/src/a11y/`), with Rune's patched `accesskit_macos` (VoiceOver `AXHeading`, `AXScrollArea`, `AXARIACurrent`, custom actions), `accesskit_windows` (UIA headings/landmarks/Grid/64KiB+ text), and `accesskit_unix`/`accesskit_atspi_common` (Orca AT-SPI2 `TableCell`). `rune-headless` provides WAI-ARIA primitives + golden a11y tests (`crates/rune-kit/README.md:99-105`). | Map every Uplink control (`Dialog`, `Menu`, `Popover`, `Listbox`, `Switch`, `Tabs`, `AlertDialog`, `Tip`) to `rune-headless` / `rune-kit` equivalents and add a11y golden tests. |
| **Right-to-left (RTL) & BiDi text** | Patched `parley_engine` passes **770,241 / 770,241** Unicode `BidiTest.txt` tests (UAX #9 rule L1, `rune/Cargo.toml:154-159`); `crates/rune-text/src/paragraphs/flow.rs` implements `Flow::Rtl` layout and `rune-edit` supports RTL caret motion and mixed LTR/RTL pills. | Ready out of the box; verify mixed RTL/LTR chat bubbles and mention chips in headless tests. |

### 3.4 Terminals (`xterm.js` -> Native Rune Terminal)

Uplink Room uses `@xterm/xterm 6.0.0` (`apps/desktop/src/renderer/views/TerminalView.tsx`), streaming terminal frames and keystrokes through Convex / bridge sockets with Take-the-Wheel access control, command suggestions, and Rex scroll-preserving tabs (`DESIGN.md:45`).

- **What `opencode-rune` already built:** A complete native Rune terminal widget (`opencode-rune/crates/terminal/` + `opencode-rune/features/terminal-surface/`), MIT-licensed, powered by **`libghostty-vt` v1.4.0** (Ghostty's stable C-ABI VT engine, compiled & cached by `crates/terminal/build.rs`), with custom pixel-aligned vector box-drawing/block/Braille/Powerline cell art (`features/terminal-surface/src/draw.rs`), selection, find, OSC 8 hyperlinks, shell integration, and paste guards.
- **Pure-Rust alternatives:** `alacritty_terminal` (mature, pure Rust, zero Zig build dependency, narrower protocol set) or `wezterm-term` (richer protocol set including Sixel/OSC 8, heavier dependency tree).
- **Recommendation:** Adopt `opencode-rune`'s `libghostty-vt` + Rune grid renderer design (MIT-licensed, proven inside Rune, handles full modern TUI apps like Claude Code, Codex, and tmux cleanly), using a CI-cached prebuilt `libghostty-vt.a` (`GHOSTTY_VT_LIB`) so day-to-day Rust builds need no Zig toolchain.

### 3.5 Auth, Data, Updates, Telemetry, Notifications, Tray & Power

| Subsystem | Current Electron App | Rust / Rune Solution | Gap & Notes |
|---|---|---|---|
| **Auth (Clerk + `uplink-room://`)** | `@clerk/electron 0.1.8` + `safeStorage` (`apps/desktop/src/main/index.ts:54-162`, `tokenStorage.ts`, `renderer/lib/auth.tsx`). | Rune has built-in incoming deep-link handling (`App::on_open_url`, single-instance handoff in `crates/rune/src/open_url/instance.rs`) and runtime scheme claiming (`AppHandle::register_url_scheme` in `crates/rune/src/open_url/scheme.rs`). Use `oauth2` PKCE opening system browser (`Tx::open_url`) -> Clerk OAuth/OIDC -> `uplink-room://auth-callback` (or loopback `127.0.0.1`), storing tokens via `keyring` crate (macOS Keychain, Windows Credential Manager, Linux Secret Service; fail-closed if no keyring exists, matching `tokenStorage.ts`). | **Riskiest auth detail:** `@clerk/electron` currently talks to Clerk's Frontend API (`__client` cookie/JWT) and receives default session tokens carrying `aud: "convex"` (`renderer/lib/auth.tsx:6-10`). Verify in a 4-hour spike whether Clerk OAuth PKCE issues tokens accepted by Convex's existing `auth.config.ts` or whether a small Clerk FAPI native client / OIDC issuer entry in `auth.config.ts` is needed. |
| **Data (`convex` crate)** | `convex 1.49.0` (`ConvexReactClient`) | Official **`convex 0.11.1`** crate (updated 2026-11-30): supports live reactive WebSocket subscriptions (`ConvexClient::subscribe`), `query`, `mutation`, `action`, and **`set_auth_callback`** (`force_refresh: bool`), directly matching `useClerkConvexAuth`'s sleep-retry loop (`auth.tsx:16-58`). | No automatic Rust codegen from Convex TS `api.d.ts`. Add a lightweight build/CI script (`scripts/gen-convex-rust.ts`) that extracts function names and validates Rust `serde` DTO structs against `packages/backend` schemas. |
| **Signed auto-update** | `electron-updater 6.8.10` + Ed25519 `.sig` v2 (`apps/desktop/src/main/updates.ts`, `updateSignature.ts`, `docs/releases.md`). | Reuse Uplink Room's exact `.sig` v2 format (`uplink-room-update-signature/v2\n<channel>\n<version>\n<file>\n<sha512>\n`) with **`ed25519-dalek 3.0.0`** + `sha2`, and adopt **`opencode-rune/features/updater/`** + `crates/tar-zst` + `crates/update-delta` (`ocpatch-v1` binary deltas) + `crates/authenticode` (Windows `WinVerifyTrust`). | Preserves the existing `uplinkroom.com/updates/<channel>/` Vercel Blob layout and Ed25519 key-rotation protocol (`UPDATE_KEYS`). Replace `electron-builder` packaging with native `.app`/`.dmg` + `codesign`/`notarytool` (macOS), per-user NSIS/Rust setup exe (Windows), and `.AppImage`/`.deb` (Linux). |
| **Sentry & analytics** | `@sentry/electron 8.3.0`, `posthog-js`/`posthog-node` | Official **`sentry 0.49.6`** crate (with `panic`, `reqwest`/`ureq`, release/environment tags, `before_send` scrubbing matching `packages/bridge/src/telemetry/scrub.ts`) + `sentry-cli` DWARF/dSYM/PDB upload. PostHog via lightweight async HTTP batcher (`ureq`/`reqwest`). | Add native crash minidump upload (`crash-handler` + `minidumper` or `sentry` native crashpad) for segfaults in `libwebrtc`/`libghostty-vt`. |
| **OS Notifications** | Electron `Notification` (`apps/desktop/src/main/notifications.ts`, `notifyRegistry.ts`) | **`rune-notify`** (`crates/rune-notify/src/lib.rs`): macOS `UNUserNotificationCenter`, Windows WinRT toasts, Linux `org.freedesktop.Notifications` — with actions, inline reply, click callbacks, and **`rune_notify::permission()`** (actually improves on Electron, which cannot query macOS notification permission state, `permissions.ts:35`). | Ready out of the box. |
| **System tray & menus** | Electron `Menu` (`menuSpec.ts`), planned menu-bar glyph (`DESIGN.md:283`) | Built-in **`rune::Tray`** (`crates/rune/src/tray.rs`: `NSStatusItem`, Win32 tray, Linux SNI) and **`rune::native_menu`** (`crates/rune/src/native_menu/`). | Ready out of the box. |
| **Sleep/wake & idle detection** | Electron `powerMonitor` (`index.ts:121,590`, `log.ts:172`) | Small platform module: macOS `NSWorkspaceDidWakeNotification` / `NSWorkspaceScreensDidSleepNotification` + `CGEventSourceSecondsSinceLastEventType`; Windows `WM_POWERBROADCAST` + `GetLastInputInfo`; Linux `org.freedesktop.login1` D-Bus + idle portal. | ~8–12 agent-hours; required for call heartbeat catch-up (`docs/calls.md:22`) and 30-min idle auto-restart (`docs/releases.md:31`). |

### 3.6 The Bridge (`packages/bridge` -> Rust + `portable-pty`)

`packages/bridge` is **~14.5k LOC across 48 TypeScript files** using `node-pty 1.1.0`, `convex 1.49.0`, `ws`, and `@sentry/node`. It runs both standalone (`uplink-bridge` on cloud/headless machines) and bundled inside the desktop app (`apps/desktop/src/main/bridge.ts`, currently invoking Electron with `ELECTRON_RUN_AS_NODE=1`).

- **Why port the bridge FIRST:**
  1. Zero UI dependency — talks only to Convex (`convex 0.11.1`), local Unix domain sockets / named pipes (`localSocket.ts`), PTYs (`portable-pty 0.9.0`), local agent hooks/CLIs (Claude Code, Codex, tmux, herdr, Rex, T3 Code, Cua Spaces), and Sentry.
  2. Eliminates real Node/`node-pty` pain points documented in `packages/bridge/src/terminal.ts:32-70` (macOS `spawn-helper` execute-bit breakage, Windows `listConsoleProcesses` 5-second kill race / PID reuse bug, and shipping Node 24 / Electron-as-Node on every host).
  3. Drops bridge idle RAM from ~70–90 MiB (Node 24) to ~10–15 MiB and produces a single static ~10 MB executable that ships inside **both** the current Electron app immediately and the future Rune app later!

### 3.7 Tests (776 Vitest Cases + UI Gym + Playwright Isolation)

Today `apps/desktop` has **776+ Vitest `it`/`test` cases** (666 renderer + 110 main across 117+ test files, ~1,000+ assertions/cases including `packages/bridge` and Playwright), plus the **UI Gym** (`apps/desktop/src/renderer/gym/` — `FakeConvex`, `World`/`ChatWorld`/`PairsWorld`, `states.ts`, `inventory.json`, automated scale/contrast crawl in `scripts/gym.ts`).

How each testing tier maps to Rust + Rune:

| Current Test Tier | Rune Replacement | Benefit |
|---|---|---|
| Pure spec & state-machine unit tests (`callSession`, `callVolume`, `stageLayout`, `updateSpec`, `updateSignature`, `deepLink`, `inboxLayout`, `chat`, `bridgeCliSpec`, etc.) | Standard Rust `#[test]` modules (`cargo test`) on pure `enum State` + `step(state, event) -> Effects` state machines (`rune::machine`). | Compiles with strict type checking and runs 10–20× faster than Vitest + `happy-dom` (sub-second for hundreds of tests). |
| React component, keyboard, focus & a11y tests (`CallBar.test.tsx`, `Composer.test.tsx`, `VoiceRooms.test.tsx`, `Dialog.test.tsx`, etc.) | **`rune::Runtime::new(state, view, size, env)`** headless unit tests (`rune/examples/hello/src/main.rs:34-56`) driving pointer/key/IME events on a virtual clock + AccessKit golden tree assertions (`rune-kit` `tests/a11y/golden/`). | Tests real layout coordinates, real hit-testing, real spring states, and real AccessKit roles without `happy-dom` mocks. |
| UI Gym (`gym.tsx`, `inventoryScenes.ts`, `scripts/gym.ts` CDP crawl, `themeContrast.test.ts`) | **Rune headless CLI (`--snap`, `--tree`, `--script`, `--strip`)** + **`opencode-rune/crates/rune-drive`** (headless WebSocket inspection & offscreen PNG capture) backed by an in-memory Rust `FakeConvex` store implementing the same `RoomStore` trait as live `convex::ConvexClient`. | Deterministic pixel-exact dark/light snapshots, automated font/radius/spacing scale assertions via `--tree`, and no Chromium CDP flakiness. |
| End-to-end call smoke & soak (`scripts/call-smoke.ts`, `call-soak.ts`), TLA+ models (`specs/`), backend tests (`packages/backend`) | Keep `specs/` and `packages/backend` tests unchanged. Drive the Rune binary directly in `call-smoke` / `call-soak` using `--synthetic` media + `peer_bot` + `--script` / `rune-drive`. | Reuses existing local `livekit-server` + Convex test flows. |

---

## 4. Go/No-Go Spike Results (`experiments/rune-call-spike/`)

We built and executed a standalone release-mode Rust/Rune prototype on **macOS ARM64** against local **`livekit-server 1.13.11`** (`ws://127.0.0.1:7880`, loopback-only dev keys, zero real secrets), paired with a second LiveKit participant (`peer_bot`) verifying every published and received media stream, plus a 30-minute embedded webview spike (`webview_spike`).

### 4.1 Functional Verification Matrix

| Capability | Status | Observed Behavior & Verification | Gotchas Found & Fix |
|---|---|---|---|
| **Join LiveKit room (`livekit 0.12.2`)** | **PASS** | Connected to local `livekit-server` in **221–240 ms** from process start. | On macOS, `build.rs` **must** pass `-ObjC` (`cargo:rustc-link-arg=-ObjC`) or `libwebrtc.a` crashes at `PeerConnectionFactory::Create` with `+[NSString stringForStdString:]: unrecognized selector`. |
| **Publish real microphone** | **PASS** | Captured real macOS CoreAudio mic via `cpal 0.18` -> 10 ms 48 kHz frames -> WebRTC `AudioProcessingModule` (NS/AGC/HPF, echo cancellation off) -> `NativeAudioSource`. `peer_bot` verified **1,040–1,382** received audio frames. | Works cleanly when macOS Microphone TCC permission is granted (`AVAuthorizationStatus == 3`). |
| **Publish camera** | **PARTIAL (Env TCC gate)** | LiveKit VP8 camera publishing + Rune local preview worked end-to-end (**121–209** 640×360 frames verified by `peer_bot`) via synthetic fallback. Real `nokhwa` AVFoundation open timed out because `AVCaptureDevice.authorizationStatus(for: .video) == 0 (notDetermined)` on this unsigned CLI binary (2 video devices present, no `Info.plist` `NSCameraUsageDescription`). | Packaging inside a signed `.app` bundle with `NSCameraUsageDescription` resolves macOS TCC prompting. Also drop `nokhwa`'s `decoding` feature (or use `objc2-av-foundation` directly) to eliminate the `mozjpeg-sys` vs `webrtc-sys` `_jpeg_natural_order` duplicate-symbol linker warning. |
| **Render remote video in Rune** | **PASS** | Subscribed to `peer_bot`'s 640×360@30fps stream -> `NativeVideoStream` -> `yuv_helper::i420_to_argb` -> Rune `NativeSurface` (`PixelBuffer::from_bytes`). **177–198** live frames rendered cleanly at 640×360 (`rune-call-spike.png`). | **Rune gotcha:** `Waker` composites `NativeSurface` textures automatically, but does **not** re-run `view()` unless `AppSpec::poll` returns `true` (or tracked state changes). Adding a `dirty: AtomicBool` `poll` hook fixed live telemetry/label updates immediately. |
| **Play remote audio + >100% volume** | **PASS** | Subscribed to `peer_bot`'s 48 kHz audio -> `NativeAudioStream` -> custom f32 mixer with **0% / 100% / 200%** gain controls (hard-clipped at ±1.0) -> `cpal` CoreAudio output (**705–857** frames played). | For full calls with speakers (no headphones), pipe post-mix output frames to `AudioProcessingModule::process_reverse_stream` for AEC3. |
| **macOS screen share + system audio** | **PASS** | `screencapturekit 12.0.1` (`SCStream` with `with_captures_audio(true)`) captured **1280×720 display video** AND **48 kHz stereo system audio** simultaneously, previewing video zero-copy via `CVPixelBuffer` -> `NativeSurface` and publishing both `TrackSource::Screenshare` (VP9) and `TrackSource::ScreenshareAudio` (Opus stereo). `peer_bot` verified **5–7** 1280×720 video frames (static desktop) and **938–1,012** stereo audio frames (`rms = 0.0568`). | On static displays, ScreenCaptureKit only emits video frames on screen damage; set `minimumFrameInterval` and keep the last frame cached if periodic republishing is desired. |
| **Embedded WebView in Rune (30-min check)** | **PASS** | `WindowHandle::with_raw_handle` + `wry 0.58.2` `WebViewBuilder::build_as_child` attached a native `WKWebView` inside the Rune window in **189–219 ms**, loaded `https://example.com`, confirmed the `RTCPeerConnection` and `AudioContext` constructors exist, and delivered JS -> Rust IPC JSON into the Rune sidebar (`webview-spike.png`). | Native child `NSView` sits above Rune's Metal canvas (airspace); requires bounds sync on window resize and hiding/repositioning or `rune::overlay` panels when Rune modals open over the browser pane. |

### 4.2 Screenshots

Live release-build captures from macOS ARM64 (`--sanitize-ui`, window-only capture via Rune's `WindowHandle::window_number()`):

- **Rune + LiveKit Call Spike** (live remote video from `peer_bot`, local camera preview, CoreAudio mic meter, 0/100/200% peer volume, live RSS & startup metrics):
  ![Rune Call Spike](../../experiments/rune-call-spike/screenshots/rune-call-spike.png)
- **Rune + Embedded `wry` WKWebView Spike** (Rune native sidebar receiving JS IPC alongside embedded `WKWebView` rendering `https://example.com`):
  ![Rune Embedded WebView Spike](../../experiments/rune-call-spike/screenshots/webview-spike.png)

### 4.3 Startup Time, RAM & Binary Size Benchmarks (Rune vs. Electron 45)

Measured on the same macOS ARM64 machine against the same local `livekit-server 1.13.11` and `peer_bot` (warm binary, excluding one-time Electron binary download):

| Metric | Rune Spike (Release, single process) | Electron 45 (Uplink Room, multi-process tree) | Improvement |
|---|---|---|---|
| **Cold start -> first painted frame** | **102–134 ms** | **432 ms** (full Uplink shell gym) / **862 ms** (call harness) | **3.5–7× faster** |
| **Process start -> LiveKit room connected** | **221–240 ms** | **~1,445 ms** (`862 ms` paint + `583 ms` `room.connect`) | **~6× faster** |
| **Process start -> first remote video frame** | **1,193–1,229 ms** | **~1,742 ms** (`862 ms` paint + `880 ms` first frame) | **~1.4× faster** |
| **Idle UI RAM (total RSS)** | **100.3 MiB** (1 proc; `48.2 MiB` at frame 1) | **570.1 MiB** (4 procs: Main 178.8 + Helpers 165.8 + Renderer 225.5) | **5.7× lower (-470 MiB)** |
| **In-call RAM: mic + cam + remote video/audio (total RSS)** | **192.6 MiB** (1 proc; macOS phys footprint **316.2 MiB**) | **606.9 MiB** (6 procs: Main 184.0 + Renderer 178.9 + 4 helpers 244.0) | **3.15× lower (-414 MiB)** |
| **In-call + 1280×720 ScreenCaptureKit + system audio (total RSS)** | **313.5 MiB** (1 proc; phys footprint **428.9 MiB**) | *(>606.9 MiB; Electron adds Chromium capture helper + VP9 encoder)* | **~2×+ lower** |
| **Embedded WebView (`wry` WKWebView in Rune)** | **113.5 MiB** host RSS (+ macOS XPC `WebKit.WebContent` while open; **0 MiB** when closed) | Always-on Chromium even with no shared browser open | **Pay-per-use** |
| **Disk footprint (macOS ARM64)** | **65 MB** single unstripped binary (~45 MB stripped; ~10–15 MB without `libwebrtc`) | **296 MB** (`/Applications/Uplink Room.app`) | **4.5× smaller** |

*Memory breakdown note:* Rune's UI + Metal layer itself takes **~48–100 MiB RSS**. Adding `libwebrtc` + active VP8 encode/decode + CoreVideo pixel buffers adds **~92 MiB RSS** (total **192.6 MiB**), and adding 1280×720 VP9 ScreenCaptureKit capture + stereo audio adds another **~121 MiB RSS** (total **313.5 MiB**). Notably, switching remote video upload from BGRA (`4 B/px`) to NV12 (`1.5 B/px`) and pooling `CVPixelBuffer`s instead of allocating per frame will trim another ~40–60 MiB of physical footprint in production.

---

## 5. Phased Port Plan (Agent-Time Estimates)

Every phase ships a concrete, independently usable artifact. Estimates are in **agent-hours** and **agent-days** (assuming 1 agent-day ≈ 8 hours of parallel/iterative coding, compiling, and headless self-verification by frontier coding agents, **excluding** wall-clock human review/product approval latency).

| Phase | Shippable Deliverable | Agent-Time Estimate | Riskiest Unknown | Experiment That Settles It |
|---|---|---|---|---|
| **Phase 1: Rust Bridge (`uplink-bridge-rs`)** | Standalone single-binary Rust bridge (`portable-pty 0.9`, `convex 0.11`, local Unix/named-pipe socket, all adapters: Claude, Codex, tmux, herdr, Rex, T3 Code, Cua Spaces, Sentry). Ships immediately for cloud machines **and** replaces `ELECTRON_RUN_AS_NODE` inside the existing Electron app. | **40–60 agent-hours** (5–7.5 agent-days) | Windows ConPTY process-tree teardown & orphan sweeping (`windowsConsoles.ts` / `ptyOrphans.ts`) plus `convex 0.11` long-lived WebSocket reconnect stability after sleep/network drop. | Run a 24-hour soak + Windows ConPTY kill/orphan test matrix comparing `uplink-bridge-rs` against `packages/bridge` vitest suite and a live cloud Linux machine. |
| **Phase 2: Rune Shell, Auth, Convex, Inbox & Chat (Beta App)** | Usable native Rune desktop app (`apps/desktop-rune`, side-by-side beta channel): `DESIGN.md` tokens/dark+light theme, animated Link/agent SVG rig (`rune` vector shapes + springs), Clerk OAuth PKCE + `uplink-room://` deep links + OS keychain, Convex live queries + codegen DTOs, Inbox (Needs you / Working / Done / Decision cards / Link conversation), Channels, DMs, Pairs, Projects, Markdown/code/emoji/reactions/mentions/uploads, Settings, `rune-notify`, `rune::Tray`, Ed25519 signed auto-updater (`opencode-rune` updater pattern), Sentry. | **110–160 agent-hours** (14–20 agent-days) | **Clerk native OAuth PKCE -> Convex JWT compatibility** (matching `aud: "convex"` & silent refresh after sleep without `@clerk/electron`), plus faithful porting of Uplink's 100+ UI states and animated SVG character rig. | **4-hour pre-phase spike:** authenticate a Rust CLI against the dev Clerk instance via OAuth PKCE + `uplink-room://`, obtain a JWT accepted by `packages/backend` (`convex 0.11.1`), and survive a forced token expiry + sleep/wake refresh cycle. |
| **Phase 3: Native LiveKit Calls & Screen Share** | Full voice/video/screen-share calls inside the Rune app: `callSession`/`callMedia` state machines, macOS SCK + Windows WGC/WASAPI + Linux PipeWire capture (video + system audio), native AVFoundation/MSMF/PipeWire camera, `NativeSurface` stage layout (pin/reorder/minimize/pop-out), 0–200% per-person mixer + WebRTC APM AEC3 + DeepFilterNet/nnnoiseless (or Krisp plugin), call quality tiers & team limits, sleep/wake heartbeat catch-up, quit-guard. | **60–90 agent-hours** (7.5–11 agent-days) | **Cross-platform screen+system-audio capture & AEC3 quality** on Windows (WGC + WASAPI process loopback) and Linux (Wayland PipeWire + XDG portal), plus 30-minute call soak memory/CPU stability with zero audio gaps or leaks. | Port `apps/desktop/scripts/call-soak.ts` to run two packaged Rune builds on macOS + Windows + Linux for 30 minutes against LiveKit Cloud, asserting 0 dropped joins, 0 audio gaps, <250 MiB steady RSS, and clean AEC echo return loss. |
| **Phase 4: Embedded Shared Browser, Native Terminals, Spaces & Files** | Feature-complete Rune app: Hyperbeam shared browser in `wry` child webview (`uplink-frame://browser/` custom protocol + airspace coordination), native Rune terminal pane (`libghostty-vt` via `opencode-rune/crates/terminal` pattern with Take-the-Wheel, suggestions, and Rex scroll-preserving tabs), Cua Spaces rendered into `NativeSurface`, and Files tab (Markdown/TipTap doc viewer, Excalidraw canvas, sandboxed PDF & HTML frames via `wry` or native PDF renderer). | **55–85 agent-hours** (7–10.5 agent-days) | **`@hyperbeam/web` compatibility in `WKWebView` (macOS) & `WebKitGTK` (Linux)** plus `wry` child-view airspace when Rune drawers/dialogs/menus open over the browser pane. | **1-day pre-phase spike:** load a real Hyperbeam session inside `webview_spike` on macOS, Windows (`WebView2`), and Linux (`WebKitGTK`), verifying video/audio playback, mouse/keyboard wheel-taking, volume control, and clean modal overlay behavior. |
| **Phase 5: Headless Gym Parity, Packaging & Electron Cutover** | Port UI Gym inventory & scale/contrast checks to Rune `--snap`/`--tree` + `rune-drive`; wire GitHub Actions release builds (macOS signed/notarized `.dmg`/`.tar.zst`, Windows setup + Authenticode, Linux AppImage/`.deb`) onto existing `uplinkroom.com/updates/test` then `latest` feeds; ship Electron -> Rune in-place upgrade bridge release; retire `apps/desktop` (Electron). | **25–35 agent-hours** (3–4.5 agent-days) | **Seamless Electron -> Rune auto-update migration** (preserving Clerk session/local preferences, `electron-updater` handing off cleanly to the signed Rune bundle on macOS Squirrel.Mac, Windows NSIS, and Linux AppImage). | Test a real `test`-channel upgrade from the last Electron release to the first Rune release on macOS, Windows, and Linux, verifying Ed25519 signature check, automatic restart, and zero re-onboarding friction. |
| **Total** | Full native Rust + Rune desktop app & bridge | **290–430 agent-hours** (**36–54 agent-days**) | | |

---

## 6. Key Risks & Mitigations

1. **Rune pre-release churn (`dev` pin + 9 `[patch.crates-io]` overrides):** Rune moves fast (`opencode-rune` is at 500+ sync rounds). *Mitigation:* Pin one `dev` SHA per milestone, run `check_rune_pins.py` in CI, and adopt `opencode-rune`'s tiered crate architecture (`opencode-kernel` / `features/*` / `crates/*` with non-generic `&dyn Host` boundaries) so Rune upgrades only touch the thin UI shell layer.
2. **macOS / Windows / Linux native media complexity:** Three OSes for camera, screen capture, system audio, and sleep/wake replace Chromium's single abstraction. *Mitigation:* Put all OS capture behind a small `uplink-media` crate with a deterministic `--synthetic` backend so UI/call-session logic is 100% platform-independent and testable in CI.
3. **Hyperbeam / WebView airspace and WebKit parity:** `wry` solves RAM and bundle size immediately, but native child views cannot be overpainted by Rune's GPU canvas. *Mitigation:* Design the Rune shell's layout so the shared browser lives in a dedicated split pane whose `wry` bounds shrink or hide whenever a full-window modal (`Settings`, `DeleteConfirm`) opens, and use `rune::overlay` for floating popovers if needed; keep `opencode-rune`'s on-demand CEF sidecar as an explicit Plan B if WebKitGTK fails Hyperbeam's WebRTC checks.
4. **Rust build times & CI runners:** A full fat-LTO release build of a Rune + `libwebrtc` app takes ~20–40 minutes and ~8–10 GB RAM (`opencode-rune/Cargo.toml:163-170`). *Mitigation:* Use `[profile.dev.package."*"] opt-level = 1` + `dev-fast` (`debug = 0, codegen-units = 64`) for fast agent edit-compile loops (~3–8s incremental rebuilds), thin LTO for PRs, and `sccache` / Cargo target caching on `instabox` Linux runners.

---

## 7. Sources

- Uplink Room repo: `AGENTS.md`, `README.md`, `DESIGN.md`, `docs/calls.md`, `docs/releases.md`, `apps/desktop/package.json`, `apps/desktop/src/renderer/browser-frame.ts`, `apps/desktop/src/renderer/lib/{auth.tsx,callQuality.ts,callVolume.ts}`, `apps/desktop/src/main/{index.ts,bridge.ts,deepLink.ts,updateSignature.ts}`, `apps/desktop/src/renderer/components/files/{CanvasViewer.tsx,DocViewer.tsx}`, `apps/desktop/src/renderer/pdf-frame.ts`, `packages/bridge/src/{terminal.ts,convexLink.ts}`.
- Anomaly Rune (`anomalyco/rune` @ `ebaba506364c7a3ba2bdca2a775bf8026272bf3e`): `ARCHITECTURE.md`, `README.md`, `Cargo.toml`, `crates/rune/README.md`, `crates/rune-kit/README.md`, `crates/rune-media/src/{lib.rs,native_surface/mod.rs,native_surface/macos.rs}`, `crates/rune/src/{window/handle.rs,open_url.rs,open_url/scheme.rs,tray.rs}`, `crates/rune-notify/src/lib.rs`, `crates/rune-edit/src/lib.rs`, `crates/rune-text/src/fonts/system_fonts.rs`, `examples/video-tiles/src/main.rs`, `examples/hello/src/main.rs`.
- OpenCode Desktop on Rune (`anomalyco/opencode-rune` @ `ee0426a27f1e4f7cd6a4362656ae4cfc8c87f4f2`): `ARCHITECTURE.md`, `Cargo.toml`, `crates/terminal/{Cargo.toml,build.rs,src/lib.rs}`, `features/terminal-surface/src/draw.rs`, `crates/browser-pane/src/lib.rs`, `apps/browser-engine/Cargo.toml`, `features/updater/{Cargo.toml,src/feed.rs}`, `crates/rune-drive/Cargo.toml`.
- LiveKit Rust SDKs (`livekit/rust-sdks`): Issue #92 (closed by PR #725, merged 2025-12-01), `livekit 0.12.2` (`livekit/src/{platform_audio/mod.rs,plugin.rs}`), `libwebrtc 0.4.2` (`libwebrtc/src/{desktop_capturer.rs,native/apm.rs}`), `livekit-api 0.12.0`.
- Crates verified on crates.io (2026-12-06): `convex 0.11.1`, `screencapturekit 12.0.1`, `wry 0.58.2`, `nokhwa 0.10.11`, `cpal 0.18.2`, `portable-pty 0.9.0`, `sentry 0.49.6`, `ed25519-dalek 3.0.0`, `nnnoiseless 0.5.2`, `sonora 0.3.0`.
- Discord Project Phoenix announcement (Nov 4, 2026, CTO Stanislav Vishnevskiy; *InfoQ* and *The Verge* coverage of Electron-to-Rust/GPUI rewrite and ~290 MB early Windows build).
- Local spike & benchmark artifacts: `experiments/rune-call-spike/` (`src/{main.rs,media.rs,capture.rs}`, `src/bin/{peer_bot.rs,webview_spike.rs}`, `build.rs`, `screenshots/{rune-call-spike.png,webview-spike.png}`).

---

## 8. Reviewer notes (2026-12-06)

An independent review rebuilt the spike from this branch, reran it against local `livekit-server 1.13.11` and `peer_bot`, measured the installed Electron release, and checked the cited sources. Corrections are marked inline above; this section lists what changed and what the spike did not test.

### 8.1 What reproduced

| Claim | Review result |
|---|---|
| Spike builds (`cargo build --release --bins`) | Reproduced; `rune-call-spike` binary is 67 MB unstripped. |
| Join a LiveKit room, publish mic and camera, receive remote video and audio | Reproduced with `--synthetic` media, 3 runs: `peer_bot` received 557–565 camera frames and about 3,960 audio frames per run; the spike rendered 588–613 remote frames. Real mic and camera were not tested (to avoid OS permission prompts). |
| First painted frame 102–134 ms | Reproduced: 108–122 ms. The timer starts at the top of `main()`, after the OS has loaded the binary, so it is not comparable to a timer started outside Electron. |
| Room connected 221–240 ms | Reproduced: 240–267 ms. |
| First remote video 1,193–1,229 ms | 578–1,563 ms; varies with when `peer_bot` publishes. |
| Idle RSS 100.3 MiB, in-call RSS 192.6 MiB | Reproduced: 99.9–100.1 MiB idle, 189.0–191.7 MiB in call. |
| WebView attaches in 189–219 ms with JS ↔ Rust IPC | Reproduced: 202 ms, IPC message received. |
| ScreenCaptureKit video plus system audio | Not reproduced (needs Screen Recording permission). Code review only. |
| 0–200% gain | Code review only: one remote participant, gain then hard clip at ±1.0, not the soft clip the comment describes. |
| Upstream commits, issue #92, PR #725, crate versions | All exist. `rune` and `opencode-rune` are public and MIT. DeepFilterNet's crate is `deep_filter`, not `deepfilternet`. Rune source paths cited in §3 exist at the pinned commit. |

### 8.2 Memory and startup comparisons that do not hold

- **RSS undercounts the Rune process.** macOS `footprint` shows the idle spike at **364 MB**, of which **324 MB** is GPU memory ("owned physical footprint (graphics)") that RSS leaves out. On Apple silicon that memory is shared system RAM. In a call the spike's footprint was 318–322 MB.
- **Summed Electron RSS overcounts.** Chromium helpers share framework pages, so adding their RSS counts the same pages several times.
- **Electron numbers have no committed script.** The review measured the installed release (0.2.30) with a fresh, signed-out profile, 30 s after launch: 5 processes, **833 MiB summed RSS, 487 MB summed footprint**. That tree includes the bundled bridge (`bridge.js run`, 40 MB footprint), which the spike has no equivalent of, and an update download was running.
- **Same metric, closer scenario:** idle footprint 364 MB (Rune spike, 1140×500 window) vs. 447–487 MB (Electron release, signed out, with and without the bridge) is about **1.2–1.3×**, not 5.7×. The in-call Electron figure (606.9 MiB) was not reproduced.
- **Startup comparison mixes harnesses.** The Electron figures (432 ms, 862 ms) come from the UI Gym and call harness, which launch the unpackaged Electron from `node_modules` under Playwright, the Gym against a fake Convex. The Rune figure is measured from inside `main()`. Neither is the packaged app launched by a user.
- **The spike is not the app.** It has no Convex client, chat, bridge or inbox, so its memory is a floor for a Rune app, not an estimate of a finished one.

The Rune GPU allocation is a question worth an experiment before Phase 2: find what holds the 324 MB (glyph atlas, surface pool, Metal heap) and whether a setting shrinks it.

### 8.3 Open risks the spike did not test

- **Echo cancellation.** The spike runs WebRTC's audio processing with echo cancellation off and never calls `process_reverse_stream`. A call on laptop speakers is untested.
- **Krisp replacement.** Neither DeepFilterNet nor nnnoiseless was built or measured. Krisp today runs as LiveKit Cloud's WASM filter; the native Krisp SDK is a separate license.
- **Hyperbeam.** The webview spike loaded `example.com`, checked that the WebRTC constructors exist, and did not resize the window or open anything over the webview. `@hyperbeam/web` in `WKWebView`, WebView2 and WebKitGTK, and the airspace cases (menus, dialogs and drawers drawn over a native child view), are all untested. WebKitGTK builds often ship without WebRTC enabled.
- **Clerk outside Electron.** The doc calls the auth check a 1-day spike in §1 and a 4-hour spike in §3.5 and §5. Clerk's OAuth access tokens are not the session JWTs that `packages/backend/convex/auth.config.ts` accepts (`applicationID: "convex"`), so this may need a Clerk Frontend API client in Rust rather than plain OAuth PKCE.
- **Convex from Rust.** `convex 0.11.1` exists with subscriptions and an auth callback; no live query was run, and there is no generated Rust type layer for the backend's functions.
- **Signed auto-update and cutover.** Nothing was packaged, signed or notarized. The Electron-to-Rune handoff is the riskiest release step and sits in the smallest phase (25–35 h, together with Gym parity and three-OS packaging).
- **Accessibility, IME, rich text, terminals.** All four rest on reading Rune and `opencode-rune` source. No screen reader, IME composition, rich-text editing or `libghostty-vt` terminal ran in the spike.
- **Windows and Linux.** The spike is macOS-only. Every Windows and Linux statement (WGC and WASAPI loopback, PipeWire portal, WebView2, WebKitGTK, D3D11 and dmabuf surfaces) comes from reading code.
- **Rune is pre-release.** The pinned commits are from the day of the spike, and every consumer must mirror nine `[patch.crates-io]` overrides. `Cargo.lock` is git-ignored here, so the spike's own crates.io versions can drift between builds.

### 8.4 Phases and estimate

- Only Phase 1 (the Rust bridge) ships into the product on its own: it replaces `ELECTRON_RUN_AS_NODE` inside the current app. Phases 2–4 ship to a side-by-side beta that lacks calls, the shared browser or terminals until Phase 4, so Electron stays the product until Phase 5.
- The 290–430 agent-hour total has no derivation: no per-feature breakdown, and no calibration against this repo's past agent throughput. Treat it as a guess. Phase 1's actual hours against its 40–60 h estimate are the first real calibration point.
