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
pub(super) const GUIDE: &str = "f-guide";
pub(super) const PAGE: &str = "f-page";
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
        { "fileId": GUIDE, "name": "level-guide.md", "format": "markdown", "size": GUIDE_MD.len(), "version": 2, "updatedAt": 0, "openComments": 0 },
        { "fileId": PAGE, "name": "press-kit.html", "format": "html", "size": PAGE_HTML.len(), "version": 1, "updatedAt": 0, "openComments": 0 },
    ])
}

/// A doc with every block a doc uses.
const GUIDE_MD: &str = r#"# Level guide

How a reef level is put together, from the first tile to the boss room. Read it before you add a level, and *keep it short* when you change it.

## Tiles

Every tile is **32 by 32 px** and lives in `assets/tiles/`. A level names its tiles in one sheet:

```json
{ "sheet": "reef-01", "tiles": ["sand", "coral", "kelp", "rock"], "collide": ["rock", "coral"], "animated": { "kelp": { "frames": 4, "fps": 6 } } }
```

## Making a level

1. Copy `levels/template.json`
2. Draw the map in the editor
   - keep the spawn on sand
   - leave two tiles of water around the edge
3. Run the checks:
   ```sh
   cargo run -p reef-tools -- check levels/reef-07.json
   ```

> A level that fails the checks never ships, even behind a flag.

## Who reviews what

| Part | Reviewer | When |
| --- | --- | --- |
| Map | Maria | Before playtest |
| Boss fight | Julio | After playtest |
| Music | Sam | Any time |

---

Questions go to [#reef-runner](uplink-room://open/team/team-0/channel/ch-reef) or the [design notes](https://example.com/reef/design).
"#;

/// An HTML page with what a page has: a title, text, links, a list, a table, an image, and the
/// script and handlers that must never run.
pub(super) const PAGE_HTML: &str = r#"<!doctype html>
<html>
<head>
  <title>Reef Runner press kit</title>
  <style>body { background: hotpink; }</style>
  <script>document.title = "stolen";</script>
</head>
<body onload="alert('loaded')">
  <h1>Reef Runner press kit</h1>
  <p>Reef Runner is a <strong>side-scrolling</strong> game about a diver racing the tide. It comes out on <em>March 3</em>.</p>
  <img src="https://example.com/tracker.png" alt="The diver over the reef at dusk" onerror="alert('img')">
  <h2>Facts</h2>
  <ul>
    <li>Made by a team of four</li>
    <li>Platforms:
      <ol>
        <li>Windows</li>
        <li>macOS</li>
        <li>Linux</li>
      </ol>
    </li>
  </ul>
  <h2>Prices</h2>
  <table>
    <thead><tr><th>Edition</th><th>Price</th></tr></thead>
    <tbody>
      <tr><td>Standard</td><td>$14.99</td></tr>
      <tr><td>Deluxe, with the soundtrack</td><td>$19.99</td></tr>
    </tbody>
  </table>
  <h2>Contact</h2>
  <p>Write to <a href="mailto:press@example.com">press@example.com</a>, or see <a href="javascript:alert('x')" onclick="alert('y')">the trailer</a>.</p>
  <pre><code class="language-sh">curl -O https://example.com/press/reef-runner-kit.zip</code></pre>
  <blockquote>"A calm game with a fast heart." <cite>Example Weekly</cite></blockquote>
</body>
</html>
"#;

/// A `files.get` answer for one of the sample's files, read at `version` for the doc.
pub(super) fn file(file_id: &str, version: u64, by: Value, now_ms: f64) -> Value {
    let updated_at = now_ms - 25.0 * 60_000.0;
    match file_id {
        DOC => json!({
            "fileId": DOC, "name": "launch-plan.md", "format": "markdown", "version": version,
            "updatedAt": updated_at, "updatedBy": by,
            "content": format!("# Launch plan\n\nShip the reef tiles on Friday.\n\n- Tiles render at 60 fps\n- Boss fight playtested (draft {version})\n"),
        }),
        GUIDE => json!({
            "fileId": GUIDE, "name": "level-guide.md", "format": "markdown", "version": 2,
            "updatedAt": updated_at, "updatedBy": by, "content": GUIDE_MD,
        }),
        PAGE => json!({
            "fileId": PAGE, "name": "press-kit.html", "format": "html", "version": 1,
            "updatedAt": updated_at, "updatedBy": by, "content": PAGE_HTML,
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

/// Shows the open doc's source, for headless renders.
pub fn show_sample_source(s: &mut Shell) {
    super::show_source(s, true);
}
