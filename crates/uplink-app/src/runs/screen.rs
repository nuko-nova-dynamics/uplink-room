//! A terminal's screen: the output the room keeps, run through a VT parser into a grid of cells,
//! drawn as one line of mono text per row with a span for each change of color or style.

use std::num::NonZeroU16;

use rune::{KeyEvent, Key, Span};

use crate::look::{FAINT, SPEAK, TEXT, WAIT, color};

/// `.term`'s background and text (design/rune-mockup, `.term` and `.term pre`).
pub const BACKGROUND: u32 = 0x0c0c0e;
pub const FOREGROUND: u32 = 0xcfcfd6;

/// The sixteen ANSI colors: the mockup's green, amber and red where it has them, the rest from
/// the Electron terminal's theme (views/TerminalView.tsx).
const ANSI: [u32; 16] = [
    0x26282c, 0xf2868b, SPEAK, WAIT, 0x9db0d8, 0xc79be0, 0x7fcbc4, FOREGROUND,
    FAINT, 0xf2868b, SPEAK, WAIT, 0x9db0d8, 0xc79be0, 0x7fcbc4, TEXT,
];

/// The size a bridge opens a terminal at until its driver sends one
/// (crates/uplink-bridge/src/bridge.rs, `DEFAULT_SIZE`).
pub const DEFAULT_COLS: u16 = 120;
pub const DEFAULT_ROWS: u16 = 30;

pub struct Screen {
    parser: vt100::Parser,
}

impl Default for Screen {
    fn default() -> Screen {
        Screen { parser: vt100::Parser::new(nonzero(DEFAULT_ROWS), nonzero(DEFAULT_COLS), 0) }
    }
}

fn nonzero(n: u16) -> NonZeroU16 {
    NonZeroU16::new(n).unwrap_or(NonZeroU16::MIN)
}

/// One row of the screen: its text, and spans in byte offsets for whatever isn't plain.
pub struct Line {
    pub text: String,
    pub spans: Vec<Span>,
}

impl Screen {
    pub fn feed(&mut self, data: &str) {
        self.parser.process(data.as_bytes());
    }

    /// Columns, then rows.
    pub fn size(&self) -> (u16, u16) {
        let (rows, cols) = self.parser.screen().size();
        (cols.get(), rows.get())
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.parser.set_size(nonzero(rows), nonzero(cols));
    }

    /// Whether the program asked for the arrow keys' application form (DECCKM).
    pub fn application_cursor(&self) -> bool {
        self.parser.screen().application_cursor()
    }

    /// The screen's rows, with the cursor drawn as a block where the program shows it.
    pub fn lines(&self, cursor: bool) -> Vec<Line> {
        let screen = self.parser.screen();
        let (rows, cols) = (screen.size().0.get(), screen.size().1.get());
        let at = (cursor && !screen.hide_cursor()).then(|| screen.cursor_position());
        (0..rows)
            .map(|row| {
                let mut line = Line { text: String::new(), spans: Vec::new() };
                for col in 0..cols {
                    let Some(cell) = screen.cell(row, col) else { continue };
                    if cell.is_wide_continuation() {
                        continue;
                    }
                    let start = line.text.len();
                    match cell.contents() {
                        "" => line.text.push(' '),
                        said => line.text.push_str(said),
                    }
                    let style = Style::of(cell, at == Some((row, col)));
                    if style == Style::PLAIN {
                        continue;
                    }
                    let end = line.text.len();
                    match line.spans.last_mut() {
                        Some(last) if last.end as usize == start && style.matches(last) => last.end = end as u32,
                        _ => line.spans.push(style.span(start, end)),
                    }
                }
                // Trailing blanks drawn on the screen's own background would only widen the row.
                let kept = line.text.trim_end_matches(' ').len().max(line.spans.last().map_or(0, |s| s.end as usize));
                line.text.truncate(kept);
                line
            })
            .collect()
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Style {
    fg: Option<u32>,
    bg: Option<u32>,
    bold: bool,
    italic: bool,
    underline: bool,
}

impl Style {
    const PLAIN: Style = Style { fg: None, bg: None, bold: false, italic: false, underline: false };

    fn of(cell: &vt100::Cell, cursor: bool) -> Style {
        let mut fg = rgb(cell.fgcolor(), cell.bold());
        let mut bg = rgb(cell.bgcolor(), false);
        if cell.inverse() ^ cursor {
            (fg, bg) = (Some(bg.unwrap_or(BACKGROUND)), Some(fg.unwrap_or(FOREGROUND)));
        }
        if cell.dim() {
            fg = Some(halfway(fg.unwrap_or(FOREGROUND), bg.unwrap_or(BACKGROUND)));
        }
        Style { fg, bg, bold: cell.bold(), italic: cell.italic(), underline: cell.underline() }
    }

    fn span(self, start: usize, end: usize) -> Span {
        let mut span = Span::new(start, end);
        span.color = self.fg.map(color);
        span.bg = self.bg.map(color);
        span.underline = self.underline.then(|| color(self.fg.unwrap_or(FOREGROUND)));
        span.italic = self.italic;
        if self.bold {
            span = span.bold();
        }
        span
    }

    fn matches(self, span: &Span) -> bool {
        let next = self.span(0, 0);
        next.color == span.color
            && next.bg == span.bg
            && next.underline == span.underline
            && next.italic == span.italic
            && next.weight == span.weight
    }
}

/// A cell's color as RGB, none for the screen's default. Bold brightens the first eight, as
/// xterm does.
fn rgb(said: vt100::Color, bold: bool) -> Option<u32> {
    match said {
        vt100::Color::Default => None,
        vt100::Color::Idx(i) if i < 8 && bold => Some(ANSI[usize::from(i) + 8]),
        vt100::Color::Idx(i) if i < 16 => Some(ANSI[usize::from(i)]),
        vt100::Color::Idx(i) if i < 232 => {
            let i = u32::from(i) - 16;
            let level = |n: u32| if n == 0 { 0 } else { 55 + n * 40 };
            Some(level(i / 36) << 16 | level(i / 6 % 6) << 8 | level(i % 6))
        }
        vt100::Color::Idx(i) => {
            let gray = 8 + (u32::from(i) - 232) * 10;
            Some(gray << 16 | gray << 8 | gray)
        }
        vt100::Color::Rgb(r, g, b) => Some(u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b)),
    }
}

fn halfway(a: u32, b: u32) -> u32 {
    let mix = |shift: u32| (((a >> shift & 0xff) + (b >> shift & 0xff)) / 2) << shift;
    mix(16) | mix(8) | mix(0)
}

/// What a key sends to the program, as xterm sends it; none for a key the screen leaves to the
/// app, such as Cmd+C on macOS.
pub fn key_input(key: &KeyEvent, application_cursor: bool) -> Option<String> {
    let mods = key.mods;
    let arrow = |letter: char| {
        if mods.shift || mods.alt || mods.ctrl {
            let code = 1 + u8::from(mods.shift) + 2 * u8::from(mods.alt) + 4 * u8::from(mods.ctrl);
            format!("\x1b[1;{code}{letter}")
        } else if application_cursor {
            format!("\x1bO{letter}")
        } else {
            format!("\x1b[{letter}")
        }
    };
    let said = match &key.key {
        Key::Text(text) if mods.ctrl => control(text.chars().next()?)?,
        Key::Text(text) if mods.alt => format!("\x1b{text}"),
        Key::Text(text) => text.clone(),
        // Off macOS Ctrl is the command key; on macOS Cmd stays the app's.
        Key::Command(c) if mods.ctrl => control(*c)?,
        Key::Enter => "\r".into(),
        Key::Backspace if mods.alt => "\x1b\x7f".into(),
        Key::Backspace => "\x7f".into(),
        Key::Tab if mods.shift => "\x1b[Z".into(),
        Key::Tab => "\t".into(),
        Key::Escape => "\x1b".into(),
        Key::Up => arrow('A'),
        Key::Down => arrow('B'),
        Key::Right => arrow('C'),
        Key::Left => arrow('D'),
        Key::Home => arrow('H'),
        Key::End => arrow('F'),
        Key::Insert => "\x1b[2~".into(),
        Key::Delete => "\x1b[3~".into(),
        Key::PageUp => "\x1b[5~".into(),
        Key::PageDown => "\x1b[6~".into(),
        Key::Function(n @ 1..=4) => format!("\x1bO{}", char::from(b'P' + n - 1)),
        Key::Function(n @ 5..=12) => format!("\x1b[{}~", [15, 17, 18, 19, 20, 21, 23, 24][usize::from(n - 5)]),
        _ => return None,
    };
    Some(said)
}

/// Ctrl with a key: the control character it stands for, "^C" as 0x03.
fn control(c: char) -> Option<String> {
    let byte = match c.to_ascii_lowercase() {
        c @ 'a'..='z' => c as u8 - b'a' + 1,
        '@' | ' ' | '2' => 0,
        '[' | '3' => 0x1b,
        '\\' | '4' => 0x1c,
        ']' | '5' => 0x1d,
        '^' | '6' => 0x1e,
        '_' | '/' | '7' => 0x1f,
        '8' | '?' => 0x7f,
        _ => return None,
    };
    Some(char::from(byte).to_string())
}
