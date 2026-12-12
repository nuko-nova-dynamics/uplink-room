//! The mockup's call, for headless renders and the tests: Julio, Maria and the Notetaker in Build,
//! and the same call with cameras on, a shared screen and the pickers.

use rune::Pixels;
use serde_json::{Value, json};

use super::{Camera, CameraQuality, Feed, Picker, Share, SourceKind, Sources, Status, joined, name_sources, parse, set_share, sources_listed, start};
use crate::sample::JULIO;
use crate::shell::Shell;

/// A `calls.live` answer as the mockup draws Build: Julio, Maria on camera and sharing her
/// screen, and the Notetaker, muted.
pub fn live() -> Value {
    let joined = |id: &str, name: &str, kind: &str, muted: bool, on: bool| {
        json!({ "memberId": id, "name": name, "kind": kind, "muted": muted, "camera": on, "screen": on, "takesNotes": kind == "agent", "joinedAt": 0 })
    };
    json!([{
        "callId": "call-build", "channelId": "ch-build", "startedAt": 0,
        "participants": [
            joined(JULIO, "Julio", "person", false, false),
            joined("mmaria0001", "Maria", "person", false, true),
            joined("mnote00001", "Notetaker", "agent", true, false),
        ],
    }])
}

/// What `calls.join` answers for Julio in Build.
pub fn join_answer() -> Value {
    json!({ "callId": "call-build", "participationId": "p-julio", "callQuality": "standard", "url": "", "token": "" })
}

/// The team's conversations and calls, as the room would give them.
pub fn show_team(s: &mut Shell) {
    crate::chat::show_sample_channels(s);
    s.calls.team = s.team_id().map(str::to_owned);
    s.calls.me = Some(JULIO.into());
    s.calls.live = parse(Ok(live())).unwrap_or_default();
}

/// You in Build, talking, as the mockup shows it.
pub fn show(s: &mut Shell) {
    show_team(s);
    start(s, "ch-build", None, Status::Joining, true);
    joined(s, s.calls.generation, Ok(join_answer()));
    if let Some(call) = s.calls.call.as_mut() {
        call.status = Status::Connected;
    }
    s.calls.speaking = vec![JULIO.into()];
}

/// Maria asking you to join the call in #reef-runner.
pub fn show_ring(s: &mut Shell) {
    show_team(s);
    let invitations = json!([{
        "inviteId": "inv-reef", "callId": "call-reef", "channelId": "ch-reef",
        "invitedBy": { "memberId": "mmaria0001", "name": "Maria", "kind": "person" }, "at": 0,
    }]);
    s.calls.invitations = parse(Ok(invitations)).unwrap_or_default();
}

/// A `calls.live` answer for Build with cameras on: Julio, Maria and Sam on camera, Maria
/// talking, and the Notetaker.
pub fn live_cameras() -> Value {
    let joined = |id: &str, name: &str, kind: &str, camera: bool| {
        json!({ "memberId": id, "name": name, "kind": kind, "muted": kind == "agent", "camera": camera, "screen": false, "takesNotes": kind == "agent", "joinedAt": 0 })
    };
    json!([{
        "callId": "call-build", "channelId": "ch-build", "startedAt": 0,
        "participants": [
            joined(JULIO, "Julio", "person", true),
            joined("mmaria0001", "Maria", "person", true),
            joined("msam00001", "Sam", "person", true),
            joined("mnote00001", "Notetaker", "agent", false),
        ],
    }])
}

/// You in Build with your camera on beside Maria's and Sam's, made-up pictures standing in for
/// what the cameras send.
pub fn show_cameras(s: &mut Shell) {
    show(s);
    crate::chat::show_sample(s, "ch-build");
    s.calls.live = parse(Ok(live_cameras())).unwrap_or_default();
    if let Some(call) = s.calls.call.as_mut() {
        call.camera = Some(CameraQuality::P720);
    }
    s.calls.speaking = vec!["mmaria0001".into()];
    let faces = [(JULIO, 0x2f4a5c, 0xd9a77c), ("mmaria0001", 0x5c3d4a, 0xc68b6a), ("msam00001", 0x3d5240, 0xe0b48f)];
    for (member, backdrop, skin) in faces {
        s.calls.set_video(member, Feed::Camera, Some(camera_frame(backdrop, skin)));
    }
}

/// You in Build with Maria sharing her screen and on camera, as the mockup's call.
pub fn show_screen(s: &mut Shell) {
    show(s);
    crate::chat::show_sample(s, "ch-build");
    s.calls.set_video("mmaria0001", Feed::Screen, Some(screen_frame()));
    s.calls.set_video("mmaria0001", Feed::Camera, Some(camera_frame(0x5c3d4a, 0xc68b6a)));
}

/// You in Build, about to share your screen with its sound.
pub fn show_share_picker(s: &mut Shell) {
    show_screen(s);
    s.calls.share_sound = true;
    s.calls.picker = Some(Picker::Share);
}

/// What a computer with two screens lists to share, with made-up names: two screens by their
/// connectors and three windows.
pub fn sources() -> Sources {
    let screens = vec![(1, "DP-1".into()), (2, "HDMI-1".into())];
    let windows = vec![
        (101, "Release notes - Editor".into()),
        (102, "Build dashboard - Browser".into()),
        (103, "Terminal".into()),
    ];
    Sources::Listed(name_sources(screens, windows))
}

/// You in Build, about to share, with two screens and three windows to choose from.
pub fn show_share_picker_sources(s: &mut Shell) {
    show_screen(s);
    sources_listed(s, sources());
    s.calls.picker = Some(Picker::Share);
}

/// You in Build sharing a window, picked from two screens and three windows.
pub fn show_sharing_window(s: &mut Shell) {
    show(s);
    crate::chat::show_sample(s, "ch-build");
    sources_listed(s, sources());
    s.calls.source = Some((SourceKind::Window, 101));
    let source = s.calls.source_to_send();
    set_share(s, Some(Share::Balanced), source);
    let me = s.calls.me.clone().unwrap_or_default();
    s.calls.set_video(&me, Feed::Screen, Some(screen_frame()));
}

/// You in Build, about to turn your camera on, with two cameras to choose from.
pub fn show_camera_picker(s: &mut Shell) {
    show_screen(s);
    s.calls.cameras = vec![
        Camera { id: "cam-built-in".into(), name: "Built-in camera".into() },
        Camera { id: "cam-usb".into(), name: "USB camera".into() },
    ];
    s.calls.picker = Some(Picker::Camera);
}

const FRAME: (u32, u32) = (640, 360);

/// A made-up camera picture: a soft backdrop with a head and shoulders in front of it.
pub fn camera_frame(backdrop: u32, skin: u32) -> Pixels {
    let (width, height) = FRAME;
    let rgb = |hex: u32| [(hex >> 16) as f32, ((hex >> 8) & 0xff) as f32, (hex & 0xff) as f32];
    let (back, face, shirt) = (rgb(backdrop), rgb(skin), rgb(0x2a2a30));
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let (fx, fy) = (x as f32 / width as f32, y as f32 / height as f32);
            // Lighter toward the top left, as a window's light would fall.
            let light = 1.15 - 0.35 * (fx * 0.6 + fy * 0.4);
            let mut px = back.map(|c| c * light);
            let head = ((fx - 0.5) * 16.0 / 9.0).hypot((fy - 0.42) * 1.0) / 0.17;
            let shoulders = ((fx - 0.5) * 16.0 / 9.0 / 0.42).hypot((fy - 1.08) / 0.38);
            if shoulders < 1.0 {
                px = shirt;
            } else if head < 1.0 {
                let shade = 1.05 - 0.25 * head * head;
                px = face.map(|c| c * shade);
            }
            pixels.extend(px.map(|c| c.clamp(0.0, 255.0) as u8));
            pixels.push(255);
        }
    }
    Pixels::from_rgba(width, height, pixels)
}

/// A made-up shared screen: an editor with a file list and lines of code.
pub fn screen_frame() -> Pixels {
    let (width, height) = (1280u32, 720u32);
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    let mut paint = |x0: u32, y0: u32, w: u32, h: u32, hex: u32| {
        for y in y0..(y0 + h).min(height) {
            for x in x0..(x0 + w).min(width) {
                let at = ((y * width + x) * 4) as usize;
                pixels[at..at + 4].copy_from_slice(&[(hex >> 16) as u8, (hex >> 8) as u8, hex as u8, 255]);
            }
        }
    };
    paint(0, 0, width, height, 0x1e1e22);
    paint(0, 0, width, 36, 0x161619);
    paint(0, 36, 240, height - 36, 0x19191c);
    for (i, w) in [120, 150, 96, 132, 170, 110, 88].iter().enumerate() {
        paint(24, 64 + i as u32 * 30, *w, 10, if i == 2 { 0x7fb2ff } else { 0x4a4a52 });
    }
    let colors = [0xc678dd, 0x61afef, 0x98c379, 0xe5c07b, 0xabb2bf];
    for line in 0..30u32 {
        let indent = [0, 1, 2, 2, 1, 2, 3, 3, 2, 1][line as usize % 10] * 28;
        let mut x = 280 + indent;
        for word in 0..(2 + (line * 7) % 4) {
            let w = 30 + ((line * 13 + word * 29) % 90);
            paint(x, 64 + line * 21, w, 10, colors[((line + word) % 5) as usize]);
            x += w + 10;
        }
    }
    Pixels::from_rgba(width, height, pixels)
}
