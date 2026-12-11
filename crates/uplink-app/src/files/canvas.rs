//! A canvas's shapes, as `canvas.scene` keeps them in Excalidraw's JSON: drawn on a board you
//! scroll around, picked to comment on or delete, and new ones described to `canvas.draw`.

use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;

use jiff::Timestamp;
use rune::{Color, El, LineCap, Shape, TextStyle, canvas, el, text};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::look::{GROUND, LINE, LINK, TEXT, color};

/// Room around the shapes, so the outermost ones don't touch the board's edge.
const MARGIN: f32 = 48.0;
/// Excalidraw's own defaults for a shape that names none.
const FONT_SIZE: f32 = 20.0;
const STROKE_WIDTH: f32 = 2.0;
/// The gap `canvas.draw`'s new shapes keep from what's there.
const GAP: f32 = 40.0;

/// One shape, with its JSON as the room keeps it, which a delete saves back changed.
#[derive(Clone)]
pub(super) struct Element {
    pub(super) id: String,
    kind: String,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    angle: f32,
    deleted: bool,
    stroke: String,
    fill: String,
    stroke_width: f32,
    text: String,
    font_size: f32,
    /// The shape a label is inside.
    container: Option<String>,
    points: Vec<[f32; 2]>,
    arrowhead: bool,
    index: Option<String>,
    raw: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Fields {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    x: f32,
    #[serde(default)]
    y: f32,
    #[serde(default)]
    width: f32,
    #[serde(default)]
    height: f32,
    #[serde(default)]
    angle: f32,
    #[serde(default)]
    is_deleted: bool,
    stroke_color: Option<String>,
    background_color: Option<String>,
    stroke_width: Option<f32>,
    text: Option<String>,
    font_size: Option<f32>,
    container_id: Option<String>,
    #[serde(default)]
    points: Vec<[f32; 2]>,
    end_arrowhead: Option<String>,
    index: Option<String>,
}

/// The shapes of a `canvas.scene` answer, bottom first.
pub(super) fn elements(value: &Value) -> Result<Vec<Element>, String> {
    let rows = value.as_array().ok_or("The canvas had an unexpected shape.")?;
    let mut elements = rows
        .iter()
        .map(|raw| {
            let f: Fields = serde_json::from_value(raw.clone()).map_err(|e| e.to_string())?;
            Ok(Element {
                id: f.id,
                kind: f.kind,
                x: f.x,
                y: f.y,
                width: f.width,
                height: f.height,
                angle: f.angle,
                deleted: f.is_deleted,
                stroke: f.stroke_color.unwrap_or_default(),
                fill: f.background_color.unwrap_or_default(),
                stroke_width: f.stroke_width.unwrap_or(STROKE_WIDTH),
                text: f.text.unwrap_or_default(),
                font_size: f.font_size.unwrap_or(FONT_SIZE),
                container: f.container_id,
                points: f.points,
                arrowhead: f.end_arrowhead.is_some(),
                index: f.index,
                raw: raw.clone(),
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    // The room keeps shapes by id; Excalidraw's `index` is their order from the bottom.
    elements.sort_by(|a, b| a.index.cmp(&b.index));
    Ok(elements)
}

impl Element {
    /// On the canvas: not deleted, and not a selection box.
    pub(super) fn shown(&self) -> bool {
        !self.deleted && self.kind != "selection"
    }

    /// The box it fills, `[x, y, width, height]`; a line's from its points.
    fn bounds(&self) -> [f32; 4] {
        if self.points.is_empty() {
            return [self.x, self.y, self.width, self.height];
        }
        let xs = self.points.iter().map(|p| self.x + p[0]);
        let ys = self.points.iter().map(|p| self.y + p[1]);
        let (left, right) = xs.fold((f32::MAX, f32::MIN), |(l, r), x| (l.min(x), r.max(x)));
        let (top, bottom) = ys.fold((f32::MAX, f32::MIN), |(t, b), y| (t.min(y), b.max(y)));
        [left, top, right - left, bottom - top]
    }

    pub(super) fn middle(&self) -> [f32; 2] {
        let [x, y, w, h] = self.bounds();
        [x + w / 2.0, y + h / 2.0]
    }

    /// What it is, for its label: its text, or its kind.
    pub(super) fn describe(&self, label: Option<&Element>) -> String {
        let text = label.map_or(self.text.as_str(), |label| label.text.as_str()).trim();
        let kind = match self.kind.as_str() {
            "freedraw" => "Drawing",
            "rectangle" => "Rectangle",
            "ellipse" => "Ellipse",
            "diamond" => "Diamond",
            "arrow" => "Arrow",
            "line" => "Line",
            "frame" => "Frame",
            _ => "Text",
        };
        if text.is_empty() { kind.into() } else { format!("{kind}: {text}") }
    }

    /// Its outline, in canvas coordinates, turned by its angle about its middle.
    fn outline(&self) -> Vec<[f32; 2]> {
        let [x, y, w, h] = [self.x, self.y, self.width, self.height];
        let points = match self.kind.as_str() {
            "ellipse" => (0..48)
                .map(|i| {
                    let t = i as f32 / 48.0 * std::f32::consts::TAU;
                    [x + w / 2.0 * (1.0 + t.cos()), y + h / 2.0 * (1.0 + t.sin())]
                })
                .collect(),
            "diamond" => vec![[x + w / 2.0, y], [x + w, y + h / 2.0], [x + w / 2.0, y + h], [x, y + h / 2.0]],
            "arrow" | "line" | "freedraw" => self.points.iter().map(|p| [x + p[0], y + p[1]]).collect(),
            _ => vec![[x, y], [x + w, y], [x + w, y + h], [x, y + h]],
        };
        if self.angle == 0.0 {
            return points;
        }
        let [cx, cy] = [x + w / 2.0, y + h / 2.0];
        let (sin, cos) = self.angle.sin_cos();
        points
            .into_iter()
            .map(|[px, py]| [cx + (px - cx) * cos - (py - cy) * sin, cy + (px - cx) * sin + (py - cy) * cos])
            .collect()
    }
}

/// A shape's colour on the dark board: Excalidraw's dark theme turns its dark ink light, so dark
/// strokes take the text colour.
fn ink(hex: &str) -> Color {
    match parse_hex(hex) {
        Some(rgb) if luminance(rgb) > 0.25 => color(rgb),
        _ => color(TEXT),
    }
}

fn parse_hex(hex: &str) -> Option<u32> {
    let digits = hex.strip_prefix('#')?;
    match digits.len() {
        6 => u32::from_str_radix(digits, 16).ok(),
        3 => {
            let short = u32::from_str_radix(digits, 16).ok()?;
            let (r, g, b) = ((short >> 8) & 0xf, (short >> 4) & 0xf, short & 0xf);
            Some((r * 0x11) << 16 | (g * 0x11) << 8 | (b * 0x11))
        }
        _ => None,
    }
}

fn luminance(rgb: u32) -> f32 {
    let channel = |shift: u32| ((rgb >> shift) & 0xff) as f32 / 255.0;
    0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
}

/// The board: every shape drawn, its text laid over it, and a target to pick each by. `pins` are
/// the canvas's pinned comments, numbered, where they point.
pub(super) fn board(elements: &[Element], picked: Option<&str>, pins: &[(usize, [f32; 2])]) -> El {
    let shown: Vec<&Element> = elements.iter().filter(|e| e.shown()).collect();
    let mut left = f32::MAX;
    let mut top = f32::MAX;
    let mut right = f32::MIN;
    let mut bottom = f32::MIN;
    for e in &shown {
        let [x, y, w, h] = e.bounds();
        (left, top, right, bottom) = (left.min(x), top.min(y), right.max(x + w), bottom.max(y + h));
    }
    for (_, [x, y]) in pins {
        (left, top, right, bottom) = (left.min(*x), top.min(*y), right.max(*x), bottom.max(*y));
    }
    if left > right {
        (left, top, right, bottom) = (0.0, 0.0, 0.0, 0.0);
    }
    let origin = [left - MARGIN, top - MARGIN];
    let at = |[x, y]: [f32; 2]| [x - origin[0], y - origin[1]];
    let size = [right - left + 2.0 * MARGIN, bottom - top + 2.0 * MARGIN];

    let mut shape = Shape::new();
    for e in &shown {
        let points: Vec<[f32; 2]> = e.outline().into_iter().map(at).collect();
        let stroke = ink(&e.stroke);
        match e.kind.as_str() {
            "text" => continue,
            "arrow" | "line" | "freedraw" => {
                if e.arrowhead && points.len() >= 2 {
                    let [tip, from] = [points[points.len() - 1], points[points.len() - 2]];
                    let heading = (tip[1] - from[1]).atan2(tip[0] - from[0]);
                    for turn in [0.45_f32, -0.45] {
                        let back = heading + std::f32::consts::PI + turn;
                        let end = [tip[0] + 14.0 * back.cos(), tip[1] + 14.0 * back.sin()];
                        shape = shape.line(tip, end, e.stroke_width, LineCap::Round, stroke);
                    }
                }
                shape = shape.stroke(points, e.stroke_width, stroke);
            }
            _ => {
                if let Some(fill) = parse_hex(&e.fill) {
                    shape = shape.fill(points.clone(), color(fill).alpha(0.35));
                }
                shape = shape.stroke_with(points, true, e.stroke_width, LineCap::Round, stroke);
            }
        }
    }

    let mut surface = el()
        .key("canvas/board")
        .size(size[0], size[1])
        .fill(color(GROUND))
        .child(canvas(shape).size(size[0], size[1]).absolute(0.0, 0.0).a11y_hidden());
    for e in shown.iter().filter(|e| e.kind == "text") {
        let [x, y] = at([e.x, e.y]);
        let style = TextStyle::new(e.font_size, 400.0).lh(e.font_size * 1.25);
        surface = surface.child(
            text(e.text.as_str())
                .key(format!("canvas/text/{}", e.id))
                .font(style)
                .color(ink(&e.stroke))
                .absolute(x, y)
                .a11y_hidden(),
        );
    }
    // A label is picked with its shape.
    for e in shown.iter().filter(|e| e.container.is_none()) {
        let label = shown.iter().find(|l| l.container.as_deref() == Some(e.id.as_str())).copied();
        let [x, y, w, h] = e.bounds();
        let [x, y] = at([x, y]);
        let id = e.id.clone();
        let mut target = el()
            .key(format!("canvas/shape/{}", e.id))
            .role("button")
            .label(e.describe(label))
            .focusable(true)
            .absolute(x - 4.0, y - 4.0)
            .size(w.max(8.0) + 8.0, h.max(8.0) + 8.0)
            .radius(4.0)
            .on_press(move |s: &mut crate::shell::Shell| super::pick_shape(s, &id));
        if picked == Some(e.id.as_str()) {
            target = target.border(2.0, color(LINK)).checked(true);
        }
        surface = surface.child(target);
    }
    for (n, point) in pins {
        let [x, y] = at(*point);
        surface = surface.child(
            el().key(format!("canvas/pin/{n}"))
                .absolute(x - 11.0, y - 11.0)
                .size(22.0, 22.0)
                .center()
                .radius(11.0)
                .fill(color(LINK))
                .border(2.0, color(LINE))
                .child(text(n.to_string()).font(crate::look::TAG).color(color(GROUND)))
                .a11y_hidden(),
        );
    }
    surface
}

/// The shapes a new file's board starts with: none.
pub(super) fn is_empty(elements: &[Element]) -> bool {
    !elements.iter().any(Element::shown)
}

/// What can be added, as `canvas.draw` takes it.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum ShapeKind {
    Rectangle,
    Ellipse,
    Diamond,
    Text,
}

impl ShapeKind {
    pub(super) const ALL: [ShapeKind; 4] = [ShapeKind::Rectangle, ShapeKind::Ellipse, ShapeKind::Diamond, ShapeKind::Text];

    pub(super) fn label(self) -> &'static str {
        match self {
            ShapeKind::Rectangle => "Rectangle",
            ShapeKind::Ellipse => "Ellipse",
            ShapeKind::Diamond => "Diamond",
            ShapeKind::Text => "Text",
        }
    }

    fn kind(self) -> &'static str {
        match self {
            ShapeKind::Rectangle => "rectangle",
            ShapeKind::Ellipse => "ellipse",
            ShapeKind::Diamond => "diamond",
            ShapeKind::Text => "text",
        }
    }
}

/// A shape for `canvas.draw`, to the right of what's on the canvas, with `words` as its label or,
/// for text, its text. Text needs words.
pub(super) fn new_shape(kind: ShapeKind, words: &str, elements: &[Element]) -> Option<Value> {
    let shown: Vec<[f32; 4]> = elements.iter().filter(|e| e.shown()).map(Element::bounds).collect();
    let x = shown.iter().map(|[x, _, w, _]| x + w + GAP).fold(0.0_f32, f32::max);
    let y = shown.iter().map(|[_, y, _, _]| *y).reduce(f32::min).unwrap_or(0.0);
    let mut shape = json!({ "type": kind.kind(), "x": x, "y": y });
    match kind {
        ShapeKind::Text if words.is_empty() => return None,
        ShapeKind::Text => shape["text"] = words.into(),
        _ if !words.is_empty() => shape["label"] = words.into(),
        _ => {}
    }
    Some(shape)
}

/// The shapes `canvas.save` takes to delete shape `id` and the text inside it: each marked
/// deleted at a higher version, which the room keeps over the stored one.
pub(super) fn deleted(elements: &[Element], id: &str) -> Vec<Value> {
    let nonce = RandomState::new().hash_one(id);
    let now = Timestamp::now().as_millisecond();
    elements
        .iter()
        .filter(|e| e.id == id || e.container.as_deref() == Some(id))
        .map(|e| {
            let mut raw = e.raw.clone();
            let version = raw["version"].as_i64().unwrap_or(0);
            raw["version"] = (version + 1).into();
            raw["versionNonce"] = (nonce & 0x7fff_ffff).into();
            raw["isDeleted"] = true.into();
            raw["updated"] = now.into();
            raw
        })
        .collect()
}
