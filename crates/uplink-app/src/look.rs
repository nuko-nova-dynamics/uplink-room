//! The decided look, from the custom properties and rules at the top of
//! design/rune-mockup/index.html (issue 79). Colors are the mockup's sRGB hex values.

use rune::color::srgb_decode;
use rune::{Color, TextStyle};

pub fn color(hex: u32) -> Color {
    let channel = |shift: u32| srgb_decode(((hex >> shift) & 0xff) as f32 / 255.0);
    Color {
        r: channel(16),
        g: channel(8),
        b: channel(0),
        a: 1.0,
    }
}

pub const RAIL: u32 = 0x0d0d0f;
pub const SIDEBAR: u32 = 0x121214;
pub const GROUND: u32 = 0x17171a;
pub const RAISED: u32 = 0x202024;
pub const HOVER: u32 = 0x26262b;
pub const CURRENT: u32 = 0x2c2c32;
pub const LINE: u32 = 0x2a2a30;
pub const TEXT: u32 = 0xececef;
pub const MUTED: u32 = 0xa3a3ab;
pub const FAINT: u32 = 0x8b8b94;
/// `.rail .team.on`: the team you're in.
pub const TEAM_ON: u32 = 0x2f5fd0;

/// `.stage`'s grid columns.
pub const RAIL_WIDTH: f32 = 72.0;
pub const SIDEBAR_WIDTH: f32 = 288.0;
pub const PANEL_WIDTH: f32 = 408.0;
/// `.side .head`, `.mhead` and `.panel .phead`.
pub const HEAD_HEIGHT: f32 = 56.0;

/// `body{font:13px/1.45}`.
const LINE_HEIGHT: f32 = 1.45;
pub const BODY: TextStyle = TextStyle::new(13.0, 400.0).lh(13.0 * LINE_HEIGHT);
/// `.sec`: a sidebar section's heading.
pub const SECTION: TextStyle = TextStyle::new(12.0, 600.0).lh(12.0 * LINE_HEIGHT);
/// `.side .head .name`, `.panel .phead h2` and `.rail .team`.
pub const TITLE: TextStyle = TextStyle::new(15.0, 600.0).lh(15.0 * LINE_HEIGHT);

/// `--on-primary`, `--wait`, `--speak` and `--live`.
pub const ON_PRIMARY: u32 = 0x121214;
pub const WAIT: u32 = 0xf2994a;
pub const SPEAK: u32 = 0x3ecf8e;
pub const LIVE: u32 = 0xc8323a;
/// `.btn.sec2:hover`.
pub const BUTTON_HOVER: u32 = 0x303036;

/// `.col`: the feed's column.
pub const COLUMN_WIDTH: f32 = 780.0;

/// `.bot .who` and `.btn`.
pub const STRONG: TextStyle = TextStyle::new(13.0, 600.0).lh(13.0 * LINE_HEIGHT);
/// `.bot .pre` and `.hint`.
pub const SMALL: TextStyle = TextStyle::new(12.0, 400.0).lh(12.0 * LINE_HEIGHT);
/// `.row .count` and `.msg .tag`.
pub const TAG: TextStyle = TextStyle::new(11.0, 600.0).lh(11.0 * LINE_HEIGHT);
/// `.event > span`: a quiet centered line.
pub const EVENT: TextStyle = TextStyle::new(12.5, 400.0).lh(12.5 * LINE_HEIGHT);
