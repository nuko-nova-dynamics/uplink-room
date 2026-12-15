//! Every scene, at the window's usual and smallest sizes, checked for layout a person would see
//! as broken: words drawn over other words or over a control, words running out of the row that
//! holds them, and controls past the window's edge where nothing scrolls them into reach.
//!
//! A popover, menu or picker lies over what's under it on purpose, and a canvas draws its
//! labels on its shapes, so overlaps with either aren't counted.

use rune::motion_gate::Run;
use rune::{ElementInfo, Env, Runtime};

use crate::shell::{Shell, view};
use crate::{MIN_SIZE, SCENES, SIZE};

/// Less than this, in pt², is a rounding touch, not an overlap.
const TOUCH: f32 = 4.0;

fn findings(scene: fn(&mut Shell), size: (f32, f32)) -> Vec<String> {
    let mut state = Shell::default();
    scene(&mut state);
    let mut r = Run::new(Runtime::new(state, view, size, Env::new(true, 1.0)), 60.0);
    r.idle(1.0);
    r.step();
    let els = r.rt.elements();
    // Rune shortens the paths in its findings to their last keyed segments: an exact path, else
    // the one element whose path ends with it.
    let by_path = |path: &str| {
        let path = path.trim();
        els.iter().position(|e| e.path == path).or_else(|| {
            let mut ends = els.iter().enumerate().filter(|(_, e)| e.path.ends_with(path));
            match (ends.next(), ends.next()) {
                (Some((i, _)), None) => Some(i),
                _ => None,
            }
        })
    };
    let mut found: Vec<String> = r
        .finish()
        .into_iter()
        .filter(|f| f.kind == "ink-overlap")
        .filter(|f| {
            // "<a> overlaps <b> by …", across the finding's element and detail.
            let said = format!("{} {}", f.element, f.detail);
            let Some((a, rest)) = said.split_once(" overlaps ") else { return true };
            let b = rest.split(" by ").next().unwrap_or("");
            // A popover's scrim and its catcher of clicks outside lie over everything.
            if [a, b].iter().any(|p| p.contains("scrim") || p.contains("outside") || p.contains("canvas%2Fboard")) {
                return false;
            }
            match (by_path(a), by_path(b)) {
                (Some(a), Some(b)) => layer(&els, a) == layer(&els, b) && !in_canvas(&els, a),
                _ => true,
            }
        })
        .map(|f| format!("overlap {} {}", f.element, f.detail))
        .collect();
    for (i, e) in els.iter().enumerate() {
        // A control past the window's edge, on an axis nothing scrolls it along, can't be
        // reached: checked before visibility, since one clipped from view entirely is the worst.
        if e.focusable && !e.inert && !e.exiting && e.opacity >= 0.15 {
            let [x, y, w, h] = e.rect;
            let past_x = x + w > size.0 + 0.5 || x < -0.5;
            let past_y = y + h > size.1 + 0.5 || y < -0.5;
            if (past_x && !scrolls_along(&els, i, 0)) || (past_y && !scrolls_along(&els, i, 1)) {
                found.push(format!("off-window {} at {x:.0},{y:.0} {w:.0}x{h:.0}", name(e)));
            }
        }
        if !counts(e) {
            continue;
        }
        if let Some(words) = e.text.as_deref() {
            if let Some(row) = e.parent.filter(|p| !els[*p].clips && !scrolls(&els, i))
                && right(&e.visible) > right(&els[row].rect) + 1.0
            {
                found.push(format!("spills {} {words:?} out of its row by {:.0}pt", name(e), right(&e.visible) - right(&els[row].rect)));
            }
            for (j, c) in els.iter().enumerate() {
                if c.focusable && counts(c) && !related(&els, i, j) && layer(&els, i) == layer(&els, j) && !in_canvas(&els, i) && meet(&e.visible, &c.visible) > TOUCH {
                    found.push(format!("covers {} {words:?} runs over {}", name(e), name(c)));
                }
            }
        }
    }
    found
}

fn name(e: &ElementInfo) -> &str {
    e.key.as_deref().unwrap_or(&e.path)
}

/// Visible and drawn: some of it is inside the window and its clips.
fn counts(e: &ElementInfo) -> bool {
    !e.exiting && e.opacity >= 0.15 && e.visible[2] > 0.5 && e.visible[3] > 0.5
}

fn right(r: &[f32; 4]) -> f32 {
    r[0] + r[2]
}

/// The area two rects share, in pt².
fn meet(a: &[f32; 4], b: &[f32; 4]) -> f32 {
    let w = (a[0] + a[2]).min(b[0] + b[2]) - a[0].max(b[0]);
    let h = (a[1] + a[3]).min(b[1] + b[3]) - a[1].max(b[1]);
    w.max(0.0) * h.max(0.0)
}

fn ancestors(els: &[ElementInfo], mut i: usize) -> impl Iterator<Item = usize> + '_ {
    std::iter::from_fn(move || {
        let p = els[i].parent?;
        i = p;
        Some(p)
    })
}

/// One holds the other.
fn related(els: &[ElementInfo], a: usize, b: usize) -> bool {
    a == b || ancestors(els, a).any(|p| p == b) || ancestors(els, b).any(|p| p == a)
}

/// Inside something that scrolls, which can bring it into view.
fn scrolls(els: &[ElementInfo], i: usize) -> bool {
    ancestors(els, i).any(|p| els[p].scroll_axes.iter().any(|a| *a))
}

/// Inside something that scrolls along `axis` (0 across, 1 down).
fn scrolls_along(els: &[ElementInfo], i: usize, axis: usize) -> bool {
    ancestors(els, i).any(|p| els[p].scroll_axes[axis])
}

/// The layer an element is drawn in: the nearest popover, menu, picker, dialog, scrim, side
/// panel or floating chip holding it, else the window itself. One layer covers another on
/// purpose, so only overlaps within a layer count.
fn layer(els: &[ElementInfo], i: usize) -> Option<usize> {
    std::iter::once(i).chain(ancestors(els, i)).find(|p| {
        let e = &els[*p];
        let key = e.key.as_deref().unwrap_or("");
        e.raised || matches!(e.role, "dialog" | "menu" | "listbox" | "tooltip") || key.contains("scrim") || key.ends_with("/outside") || matches!(key, "panel" | "sidebar/more")
    })
}

/// A canvas draws its labels on its shapes.
fn in_canvas(els: &[ElementInfo], i: usize) -> bool {
    std::iter::once(i).chain(ancestors(els, i)).any(|p| els[p].key.as_deref() == Some("canvas/board"))
}

#[test]
fn every_scene_lays_out_without_overlaps_spills_or_unreachable_controls() {
    let mut all = Vec::new();
    for (name, scene) in SCENES {
        for (label, size) in [("full", SIZE), ("min", MIN_SIZE)] {
            for f in findings(*scene, size) {
                all.push(format!("{name} {label}: {f}"));
            }
        }
    }
    assert!(all.is_empty(), "{} layout findings:\n{}", all.len(), all.join("\n"));
}
