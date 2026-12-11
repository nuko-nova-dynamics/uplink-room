//! A project's files without a room, for the sample scenes and the tests.

use serde_json::{Value, json};

use super::{Files, open, show_project};
use crate::sample::JULIO;
use crate::shell::Shell;
use crate::work::{self, Scope};

const PROJECT: &str = "p-reef";
pub(super) const DOC: &str = "f-plan";
pub(super) const CANVAS: &str = "f-sketch";
pub(super) const PDF: &str = "f-brief";
const MARIA: &str = "mmaria0001";
const AGENT: &str = "mreefbot01";

fn person(id: &str, name: &str) -> Value {
    json!({ "memberId": id, "name": name, "kind": "person" })
}

/// Julio's agent.
fn agent() -> Value {
    json!({ "memberId": AGENT, "name": "Reef bot", "kind": "agent", "addedBy": { "memberId": JULIO, "name": "Julio" } })
}

/// A `files.list` answer.
pub(super) fn rows() -> Value {
    json!([
        { "fileId": PDF, "name": "brief.pdf", "format": "pdf", "size": 1_572_864, "updatedAt": 0, "openComments": 0 },
        { "fileId": DOC, "name": "launch-plan.md", "format": "markdown", "size": 412, "version": 4, "updatedAt": 0, "openComments": 2 },
        { "fileId": CANVAS, "name": "reef-map.excalidraw", "format": "canvas", "size": 2048, "updatedAt": 0, "openComments": 1 },
    ])
}

/// A `files.get` answer for one of the sample's files, read at `version` for the doc.
pub(super) fn file(file_id: &str, version: u64, by: Value, now_ms: f64) -> Value {
    let updated_at = now_ms - 25.0 * 60_000.0;
    match file_id {
        DOC => json!({
            "fileId": DOC, "name": "launch-plan.md", "format": "markdown", "version": version,
            "updatedAt": updated_at, "updatedBy": by,
            "content": format!("# Launch plan\n\nShip the reef tiles on Friday.\n\n- Tiles render at 60 fps\n- Boss fight playtested (draft {version})\n"),
        }),
        CANVAS => json!({
            "fileId": CANVAS, "name": "reef-map.excalidraw", "format": "canvas", "size": 2048, "elementCount": 6,
            "updatedAt": updated_at, "updatedBy": by,
        }),
        _ => json!({
            "fileId": PDF, "name": "brief.pdf", "format": "pdf", "size": 1_572_864, "contentType": "application/pdf",
            "url": "https://example.invalid/storage/brief", "updatedAt": updated_at, "updatedBy": by,
        }),
    }
}

/// A `canvas.scene` answer: two labeled shapes joined by an arrow, a note, and a deleted shape.
pub(super) fn scene() -> Value {
    json!({ "elements": [
        { "id": "s-reef", "type": "rectangle", "x": 0, "y": 0, "width": 200, "height": 100, "version": 3, "index": "a0",
          "strokeColor": "#1e1e1e", "backgroundColor": "#a5d8ff" },
        { "id": "s-reef-label", "type": "text", "x": 60, "y": 38, "width": 80, "height": 25, "version": 1, "index": "a1",
          "text": "Reef", "containerId": "s-reef" },
        { "id": "s-boss", "type": "ellipse", "x": 320, "y": 10, "width": 160, "height": 80, "version": 2, "index": "a2",
          "strokeColor": "#e03131", "backgroundColor": "transparent" },
        { "id": "s-boss-label", "type": "text", "x": 370, "y": 38, "width": 60, "height": 25, "version": 1, "index": "a3",
          "text": "Boss", "containerId": "s-boss" },
        { "id": "s-path", "type": "arrow", "x": 200, "y": 50, "width": 120, "height": 0, "version": 1, "index": "a4",
          "points": [[0, 0], [120, 0]], "endArrowhead": "arrow" },
        { "id": "s-note", "type": "text", "x": 0, "y": 160, "width": 220, "height": 25, "version": 1, "index": "a5",
          "text": "Tiles load left to right" },
        { "id": "s-gone", "type": "diamond", "x": 600, "y": 0, "width": 80, "height": 80, "version": 5, "index": "a6",
          "isDeleted": true, "text": "Old idea" },
    ]})
}

/// A `comments.list` answer for one of the sample's files.
pub(super) fn threads(file_id: &str, now_ms: f64) -> Value {
    let at = |minutes: f64| now_ms - minutes * 60_000.0;
    match file_id {
        DOC => json!([
            { "commentId": "c-date", "body": "Is Friday still right with the boss fight open?", "author": person(MARIA, "Maria"),
              "createdAt": at(90.0), "pin": { "kind": "file" },
              "replies": [{ "commentId": "c-date-1", "body": "Yes, the fight ships behind a flag.", "author": agent(), "createdAt": at(80.0) }] },
            { "commentId": "c-fps", "body": "Measured 58 fps on the old laptop.", "author": agent(), "createdAt": at(30.0),
              "pin": { "kind": "text", "quote": "Tiles render at 60 fps" }, "replies": [] },
        ]),
        CANVAS => json!([
            { "commentId": "c-boss", "body": "The boss room needs a second exit.", "author": person(JULIO, "Julio"), "createdAt": at(12.0),
              "pin": { "kind": "point", "x": 400, "y": 50, "elementId": "s-boss" }, "replies": [] },
        ]),
        _ => json!([]),
    }
}

/// The sample team's reef project with its files shown and `file_id` open.
pub fn show_sample(s: &mut Shell, file_id: &str) {
    let now_ms = jiff::Timestamp::now().as_millisecond() as f64;
    work::show_sample(s, Scope::Project(PROJECT.into()));
    let me = s.teams.get(s.team).and_then(|team| team.me.clone());
    s.files = Files::default();
    s.files.show_team(s.team_id().map(str::to_owned), me);
    show_project(s, PROJECT);
    s.files.apply_rows(Ok(rows()));
    open(s, file_id);
    s.files.apply_file(file_id, Ok(file(file_id, 4, person(MARIA, "Maria"), now_ms)));
    if file_id == CANVAS {
        s.files.apply_scene(file_id, Ok(scene()));
    }
    s.files.apply_threads(file_id, false, Ok(threads(file_id, now_ms)));
}
