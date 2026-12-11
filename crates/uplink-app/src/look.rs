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

/// `--primary` and `--link`.
pub const PRIMARY: u32 = 0xececef;
pub const LINK: u32 = 0x7fb2ff;
/// `.btn.pri:hover`.
pub const PRIMARY_HOVER: u32 = 0xd9d9de;
/// `.msg:hover`.
pub const MESSAGE_HOVER: u32 = 0x1b1b1f;
/// `.react[aria-pressed=true]`: a reaction that's yours.
pub const REACTED: u32 = 0x24314a;
/// `.field:focus-within`.
pub const FIELD_FOCUS: u32 = 0x3d3d45;
/// `.ini`: the backgrounds of a face drawn as initials.
pub const FACES: [u32; 3] = [0x3b4a3a, 0x4a3b46, 0x3a4352];

/// `.row.unread`: a conversation with something new in it.
pub const UNREAD: TextStyle = TextStyle::new(13.0, 600.0).lh(13.0 * LINE_HEIGHT);
/// `.msg .meta b`: who wrote a message.
pub const AUTHOR: TextStyle = TextStyle::new(15.0, 600.0).lh(15.0 * LINE_HEIGHT);
/// `.msg p`.
pub const MESSAGE: TextStyle = TextStyle::new(15.0, 400.0).lh(15.0 * 1.5);
/// `.field textarea`.
pub const COMPOSE: TextStyle = TextStyle::new(15.0, 400.0).lh(22.0);
/// `.pill`: the person a direct message is with, in the header.
pub const PILL: TextStyle = TextStyle::new(14.0, 600.0).lh(14.0 * LINE_HEIGHT);

/// `.person`: a member's name over what they're doing, at `line-height:1.3`.
pub const NAME: TextStyle = TextStyle::new(13.0, 600.0).lh(13.0 * 1.3);
pub const DOING: TextStyle = TextStyle::new(12.0, 400.0).lh(12.0 * 1.3);
/// `.person .you`.
pub const YOU: TextStyle = TextStyle::new(11.0, 400.0).lh(11.0 * 1.3);
/// `.live`: the badge on someone sharing their screen.
pub const LIVE_BADGE: TextStyle = TextStyle::new(11.0, 700.0).lh(11.0 * LINE_HEIGHT);
/// `.person.off`: someone offline.
pub const OFFLINE_OPACITY: f32 = 0.55;

/// `.vc` and `.me`: the call and you, at the sidebar's foot.
pub const DOCK: u32 = 0x0f0f11;
