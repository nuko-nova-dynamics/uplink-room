//! A project's files (spec #9): docs, HTML pages, canvases, PDFs and images, each with pinned
//! comments that people and agents discuss and resolve. The list, the open file and its comments
//! are live from the room. Docs and HTML pages are edited as text against the version they were
//! read at, so nobody's edits are overwritten; a canvas shows its shapes, takes new ones and
//! deletes the one picked. Rune draws no PDFs or web pages, so a PDF or image opens in the
//! browser or downloads.

mod canvas;
mod glyphs;
mod sample;
#[cfg(test)]
mod tests;
mod view;

use std::path::PathBuf;

use rune::{FileDialogOptions, TextEdit, Tx};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::room::{Answer, Watch};
use crate::shell::{Place, Shell};

pub use sample::{show_sample, show_sample_source};
pub use view::{head, tabs, view};

use canvas::{Element, ShapeKind};

/// What an upload may be, as the Electron app's picker took it (FilesView.tsx, `UPLOAD_ACCEPT`).
const UPLOAD_KINDS: [&str; 6] = ["pdf", "png", "jpg", "jpeg", "gif", "webp"];

#[derive(Default)]
pub struct Files {
    team: Option<String>,
    /// You, as a member of the team.
    me: Option<String>,
    /// The project whose files are shown.
    project: Option<String>,
    /// The project's files by name (`files.list`), none before the first answer.
    rows: Option<Result<Vec<Row>, String>>,
    _rows_watch: Option<Watch>,
    open: Option<Open>,
    new_file: Option<NewFile>,
    /// The name of the file being uploaded: one upload at a time, as the Electron app did.
    uploading: Option<String>,
    /// What the last upload or download came to.
    note: Option<Result<String, String>>,
    /// A file to open once the list has it: a new file's row comes with the list's next answer.
    waiting: Option<String>,
    // Held so the upload and download go on; dropping them stops the work.
    _upload: Option<Watch>,
    _download: Option<Watch>,
    /// A field that's been taken away still gets the edit on its way to it.
    dropped: TextEdit,
}

/// One file in the list.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    file_id: String,
    name: String,
    format: Format,
    #[serde(default)]
    open_comments: usize,
}

#[derive(Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Format {
    Markdown,
    Html,
    Pdf,
    Image,
    Canvas,
}

impl Format {
    /// What a file of this kind is called (FilesView.tsx, `KIND`).
    fn label(self) -> &'static str {
        match self {
            Format::Markdown => "Doc",
            Format::Html => "HTML page",
            Format::Pdf => "PDF",
            Format::Image => "Image",
            Format::Canvas => "Canvas",
        }
    }

    /// Edited as text with `files.edit`.
    fn text(self) -> bool {
        matches!(self, Format::Markdown | Format::Html)
    }
}

/// The open file, as `files.get` reads it.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct File {
    name: String,
    format: Format,
    updated_at: f64,
    updated_by: Member,
    /// A doc's Markdown or an HTML page's source.
    content: Option<String>,
    version: Option<u64>,
    /// Where a PDF or image downloads from.
    url: Option<String>,
    size: Option<f64>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Member {
    member_id: String,
    name: String,
    #[serde(default)]
    kind: String,
    added_by: Option<AddedBy>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AddedBy {
    member_id: String,
    name: String,
}

/// A pinned comment and its replies (`comments.list`).
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Thread {
    comment_id: String,
    body: String,
    author: Member,
    created_at: f64,
    pin: Pin,
    resolved_by: Option<Member>,
    #[serde(default)]
    replies: Vec<Reply>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Reply {
    comment_id: String,
    body: String,
    author: Member,
}

/// Where a pinned comment points (`comments.add`'s `pin`).
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Pin {
    File,
    Page {
        page: f64,
    },
    Spot,
    Text {
        quote: String,
    },
    Point {
        x: f64,
        y: f64,
        #[serde(rename = "elementId", skip_serializing_if = "Option::is_none")]
        element_id: Option<String>,
    },
}

impl Pin {
    /// What the comment is on, in words (pins.ts, `pinLabel`).
    fn label(&self) -> String {
        match self {
            Pin::File => "On the file".into(),
            Pin::Page { page } => format!("Page {page}"),
            Pin::Spot => "On the image".into(),
            Pin::Point { .. } => "On the canvas".into(),
            Pin::Text { quote } if quote.chars().count() > 60 => {
                format!("\u{201c}{}\u{2026}\u{201d}", quote.chars().take(57).collect::<String>())
            }
            Pin::Text { quote } => format!("\u{201c}{quote}\u{201d}"),
        }
    }
}

struct Open {
    file_id: String,
    file: Option<Result<File, String>>,
    /// A canvas's shapes, deleted ones included so saves merge.
    scene: Option<Result<Vec<Element>, String>>,
    threads: Option<Result<Vec<Thread>, String>>,
    /// Resolved comments are listed in place of open ones.
    resolved: bool,
    /// The comment picked in the list, which shows its replies and actions.
    selected: Option<String>,
    /// The canvas shape picked.
    shape: Option<String>,
    /// A comment being written, and what it's pinned to.
    draft: Option<Draft>,
    /// A reply to the picked comment.
    reply: TextEdit,
    /// A doc or HTML page being edited.
    doc: Option<DocEdit>,
    /// A doc or HTML page shows its source, not how it reads.
    source: bool,
    /// A shape being added to the canvas.
    adding: Option<Adding>,
    /// Delete was pressed, and waits for Delete file or Keep it.
    deleting: bool,
    /// In a window too narrow for the comments beside the file, they open over it from here.
    comments_open: bool,
    problem: Option<String>,
    _watches: Vec<Watch>,
    _threads_watch: Option<Watch>,
}

struct Draft {
    pin: Pin,
    edit: TextEdit,
    sending: bool,
}

struct DocEdit {
    edit: TextEdit,
    /// The text and version it started from: a save names the version, and the room refuses it
    /// if someone saved since.
    original: String,
    base: u64,
    saving: bool,
    /// Someone saved a newer version while this was being edited.
    conflict: Option<String>,
}

struct Adding {
    kind: ShapeKind,
    edit: TextEdit,
}

/// The New file form.
struct NewFile {
    kind: NewKind,
    name: TextEdit,
    html: TextEdit,
    sending: bool,
    problem: Option<String>,
}

/// What New makes (FilesView.tsx, `NEW_KINDS`).
#[derive(Clone, Copy, PartialEq)]
enum NewKind {
    Doc,
    Canvas,
    Html,
}

impl NewKind {
    const ALL: [NewKind; 3] = [NewKind::Doc, NewKind::Canvas, NewKind::Html];

    fn label(self) -> &'static str {
        match self {
            NewKind::Doc => "Doc",
            NewKind::Canvas => "Canvas",
            NewKind::Html => "HTML page",
        }
    }

    fn extension(self) -> &'static str {
        match self {
            NewKind::Doc => ".md",
            NewKind::Canvas => ".excalidraw",
            NewKind::Html => ".html",
        }
    }

    /// The name the form starts with.
    fn name(self) -> &'static str {
        match self {
            NewKind::Doc => "notes",
            NewKind::Canvas => "sketch",
            NewKind::Html => "page",
        }
    }

    fn hint(self) -> &'static str {
        match self {
            NewKind::Doc => "Markdown document editable by people and agents.",
            NewKind::Canvas => "Shapes, arrows and text that people and agents draw on together.",
            NewKind::Html => "Sandboxed HTML page.",
        }
    }
}

/// The file's whole name: the name as typed, without an extension of its own, then the kind's.
fn full_name(typed: &str, kind: NewKind) -> Option<String> {
    let typed = typed.trim();
    let lower = typed.to_lowercase();
    let base = [".markdown", ".md", ".excalidraw", ".html", ".htm"]
        .iter()
        .find(|ext| lower.ends_with(*ext))
        .map_or(typed, |ext| &typed[..typed.len() - ext.len()]);
    (!base.is_empty()).then(|| format!("{base}{}", kind.extension()))
}

impl Files {
    /// Forgets the shown project, for another team.
    pub fn show_team(&mut self, team: Option<String>, me: Option<String>) {
        *self = Files { team, me, ..Files::default() };
    }

    fn apply_rows(&mut self, answer: Answer) {
        self.rows = Some(parse(answer));
    }

    fn row(&self, file_id: &str) -> Option<&Row> {
        self.rows.as_ref()?.as_ref().ok()?.iter().find(|row| row.file_id == file_id)
    }

    fn open_file(&self) -> Option<&File> {
        self.open.as_ref()?.file.as_ref()?.as_ref().ok()
    }

    fn apply_file(&mut self, file_id: &str, answer: Answer) {
        let Some(open) = self.open.as_mut().filter(|open| open.file_id == file_id) else { return };
        let file = parse::<File>(answer);
        if let (Ok(file), Some(doc)) = (&file, &mut open.doc)
            && let (Some(version), Some(content)) = (file.version, &file.content)
            // A version at or before the base is one this editor has (its own saves can be
            // answered before the watch catches up).
            && version > doc.base
            && !doc.saving
        {
            if doc.edit.text == doc.original {
                // Nothing written here yet: take their version.
                *doc = DocEdit::of(content, version);
            } else {
                doc.conflict = Some(format!("{} saved a newer version while you were editing.", file.updated_by.name));
            }
        }
        open.file = Some(file);
    }

    /// A save of the open doc went through: the editor closes, unless more was written meanwhile.
    fn saved_doc(&mut self, file_id: &str, sent: &str, version: u64) {
        let Some(open) = self.open.as_mut().filter(|open| open.file_id == file_id) else { return };
        let Some(doc) = &mut open.doc else { return };
        if doc.edit.text == sent {
            open.doc = None;
            return;
        }
        doc.saved(sent, version);
        // Someone may have saved after this, while it was pending: their version has come
        // already and showed no conflict then, so it shows one now.
        if let Some(Ok(file)) = &open.file
            && file.version.is_some_and(|latest| latest > version)
        {
            doc.conflict = Some(format!("{} saved a newer version while you were editing.", file.updated_by.name));
        }
    }

    fn apply_scene(&mut self, file_id: &str, answer: Answer) {
        let Some(open) = self.open.as_mut().filter(|open| open.file_id == file_id) else { return };
        let scene = answer.and_then(|value| canvas::elements(&value["elements"]));
        if let (Ok(elements), Some(shape)) = (&scene, &open.shape)
            && !elements.iter().any(|e| &e.id == shape && e.shown())
        {
            open.shape = None;
        }
        open.scene = Some(scene);
    }

    fn apply_threads(&mut self, file_id: &str, resolved: bool, answer: Answer) {
        let Some(open) = self.open.as_mut().filter(|open| open.file_id == file_id && open.resolved == resolved) else {
            return;
        };
        open.threads = Some(parse(answer));
    }

    /// Whether you may delete a comment: your own, or your agent's. Admins may delete any, which
    /// the room allows them.
    fn can_delete(&self, author: &Member) -> bool {
        let Some(me) = &self.me else { return false };
        &author.member_id == me || author.added_by.as_ref().is_some_and(|by| &by.member_id == me)
    }
}

impl DocEdit {
    /// The room took `sent` as `version`. What was written while it saved stays in the editor, on
    /// top of that version, for the next save.
    fn saved(&mut self, sent: &str, version: u64) {
        self.original = sent.to_owned();
        self.base = version;
        self.saving = false;
        self.conflict = None;
    }

    fn of(content: &str, version: u64) -> DocEdit {
        let mut edit = TextEdit::new(content);
        edit.focused = true;
        DocEdit { edit, original: content.to_owned(), base: version, saving: false, conflict: None }
    }
}

fn parse<T: for<'de> Deserialize<'de>>(answer: Answer) -> Result<T, String> {
    answer.and_then(|value| serde_json::from_value(value).map_err(|e| e.to_string()))
}

fn args(team: &str, fields: impl IntoIterator<Item = (&'static str, Value)>) -> Map<String, Value> {
    let mut args = Map::new();
    args.insert("teamId".into(), Value::String(team.into()));
    args.extend(fields.into_iter().map(|(key, value)| (key.to_owned(), value)));
    args
}

/// Whether the main view shows a project's files.
fn showing(s: &Shell, team: &str, project: &str) -> bool {
    s.files.team.as_deref() == Some(team) && s.files.project.as_deref() == Some(project)
}

/// Shows a project's files in the main view.
pub fn show_project(s: &mut Shell, project: &str) {
    s.place = Place::Files;
    s.chat.close();
    if s.files.project.as_deref() == Some(project) {
        return;
    }
    let (team, me) = (s.files.team.take(), s.files.me.take());
    s.files = Files { team: team.clone(), me, project: Some(project.to_owned()), ..Files::default() };
    let (Some(room), Some(team)) = (s.room.clone(), team) else { return };
    let watched = (team.clone(), project.to_owned());
    s.files._rows_watch = Some(room.watch(
        "files.list",
        args(&team, [("projectId", Value::String(project.into()))]),
        move |s, _, answer| {
            if showing(s, &watched.0, &watched.1) {
                s.files.apply_rows(answer);
                follow_list(s);
            }
        },
    ));
}

/// Opens the file waited for once the list has it. Without one, the open file stays while the
/// list has it, and otherwise the list's first file opens, as the Electron app chose
/// (FilesView.tsx, `selectedId`).
fn follow_list(s: &mut Shell) {
    if let Some(file_id) = s.files.waiting.clone() {
        if s.files.row(&file_id).is_some() {
            s.files.waiting = None;
            open(s, &file_id);
        }
        return;
    }
    if s.files.open.as_ref().is_some_and(|open| s.files.row(&open.file_id).is_some()) {
        return;
    }
    s.files.open = None;
    let first = s.files.rows.as_ref().and_then(|rows| rows.as_ref().ok()).and_then(|rows| rows.first());
    if let Some(file_id) = first.map(|row| row.file_id.clone()) {
        open(s, &file_id);
    }
}

/// Shows the open doc's or HTML page's source, or how it reads.
fn show_source(s: &mut Shell, source: bool) {
    if let Some(open) = &mut s.files.open {
        open.source = source;
    }
}

/// Opens a file in the viewer, with its comments.
fn open(s: &mut Shell, file_id: &str) {
    let Some(format) = s.files.row(file_id).map(|row| row.format) else { return };
    let mut open = Open {
        file_id: file_id.to_owned(),
        file: None,
        scene: None,
        threads: None,
        resolved: false,
        selected: None,
        shape: None,
        draft: None,
        reply: TextEdit::new(""),
        doc: None,
        source: false,
        adding: None,
        deleting: false,
        comments_open: false,
        problem: None,
        _watches: Vec::new(),
        _threads_watch: None,
    };
    if let (Some(room), Some(team)) = (s.room.clone(), s.files.team.clone()) {
        let id = file_id.to_owned();
        let file_args = || args(&team, [("fileId", Value::String(id.clone()))]);
        let mine = id.clone();
        open._watches.push(room.watch("files.get", file_args(), move |s, _, answer| s.files.apply_file(&mine, answer)));
        if format == Format::Canvas {
            let mine = id.clone();
            open._watches.push(room.watch("canvas.scene", file_args(), move |s, _, answer| {
                s.files.apply_scene(&mine, answer);
            }));
        }
    }
    s.files.open = Some(open);
    watch_threads(s);
}

/// Watches the open file's open or resolved comments, whichever are listed.
fn watch_threads(s: &mut Shell) {
    let (room, team) = (s.room.clone(), s.files.team.clone());
    let Some(open) = &mut s.files.open else { return };
    open.threads = None;
    open._threads_watch = None;
    let (Some(room), Some(team)) = (room, team) else { return };
    let mut fields = vec![("fileId", Value::String(open.file_id.clone()))];
    if open.resolved {
        fields.push(("status", Value::String("resolved".into())));
    }
    let (id, resolved) = (open.file_id.clone(), open.resolved);
    open._threads_watch = Some(room.watch("comments.list", args(&team, fields), move |s, _, answer| {
        s.files.apply_threads(&id, resolved, answer);
    }));
}

fn show_resolved(s: &mut Shell, resolved: bool) {
    let Some(open) = &mut s.files.open else { return };
    if open.resolved == resolved {
        return;
    }
    open.resolved = resolved;
    open.selected = None;
    watch_threads(s);
}

/// Calls a Room API function for the open file, and shows the room's answer if it refuses.
/// `done` gets a successful answer.
fn act(
    s: &mut Shell,
    function: &'static str,
    fields: Vec<(&'static str, Value)>,
    done: impl FnOnce(&mut Shell, Value) + Send + 'static,
) {
    let (Some(room), Some(team)) = (s.room.clone(), s.files.team.clone()) else { return };
    let Some(open) = &mut s.files.open else { return };
    open.problem = None;
    let id = open.file_id.clone();
    room.call(function, args(&team, fields), move |s, _, answer| match answer {
        Ok(value) => done(s, value),
        Err(problem) => {
            if let Some(open) = s.files.open.as_mut().filter(|open| open.file_id == id) {
                open.problem = Some(problem);
                if let Some(draft) = &mut open.draft {
                    draft.sending = false;
                }
                if let Some(doc) = &mut open.doc {
                    doc.saving = false;
                }
            }
        }
    });
}

fn file_field(open: &Open) -> (&'static str, Value) {
    ("fileId", Value::String(open.file_id.clone()))
}

/// Starts a comment pinned to `pin`.
fn start_comment(s: &mut Shell, pin: Pin) {
    let Some(open) = &mut s.files.open else { return };
    let mut edit = TextEdit::new("");
    edit.focused = true;
    open.draft = Some(Draft { pin, edit, sending: false });
    // In a narrow window the comments are a drawer: it opens to show the comment being written.
    open.comments_open = true;
    open.selected = None;
    if open.resolved {
        open.resolved = false;
        watch_threads(s);
    }
}

/// Starts a comment pinned to the picked canvas shape, at its middle.
fn comment_on_shape(s: &mut Shell) {
    let Some(open) = &s.files.open else { return };
    let Some(Ok(elements)) = &open.scene else { return };
    let Some(shape) = open.shape.as_ref().and_then(|id| elements.iter().find(|e| &e.id == id)) else { return };
    let [x, y] = shape.middle();
    let pin = Pin::Point { x: f64::from(x), y: f64::from(y), element_id: Some(shape.id.clone()) };
    start_comment(s, pin);
}

fn send_comment(s: &mut Shell) {
    let Some(open) = &mut s.files.open else { return };
    let Some(draft) = open.draft.as_mut().filter(|draft| !draft.sending) else { return };
    let body = draft.edit.text.trim().to_owned();
    if body.is_empty() {
        return;
    }
    draft.sending = true;
    let pin = serde_json::to_value(&draft.pin).unwrap_or(Value::Null);
    let fields = vec![file_field(open), ("body", Value::String(body)), ("pin", pin)];
    let id = open.file_id.clone();
    act(s, "comments.add", fields, move |s, comment| {
        if let Some(open) = s.files.open.as_mut().filter(|open| open.file_id == id) {
            open.draft = None;
            open.selected = comment.as_str().map(str::to_owned);
        }
    });
}

/// Picks a comment, or drops the pick.
fn select(s: &mut Shell, comment_id: &str) {
    let Some(open) = &mut s.files.open else { return };
    open.selected = (open.selected.as_deref() != Some(comment_id)).then(|| comment_id.to_owned());
    open.reply = TextEdit::new("");
    open.draft = None;
}

fn send_reply(s: &mut Shell) {
    let Some(open) = &s.files.open else { return };
    let Some(comment) = open.selected.clone() else { return };
    let body = open.reply.text.trim().to_owned();
    if body.is_empty() {
        return;
    }
    let id = open.file_id.clone();
    act(s, "comments.reply", vec![("commentId", Value::String(comment)), ("body", Value::String(body))], move |s, _| {
        if let Some(open) = s.files.open.as_mut().filter(|open| open.file_id == id) {
            open.reply = TextEdit::new("");
        }
    });
}

/// Resolves, reopens or deletes a comment; the list moves it out of view.
fn settle_comment(s: &mut Shell, function: &'static str, comment_id: String) {
    if let Some(open) = &mut s.files.open {
        open.selected = None;
    }
    act(s, function, vec![("commentId", Value::String(comment_id))], |_, _| {});
}

fn start_doc_edit(s: &mut Shell) {
    let Some(open) = &mut s.files.open else { return };
    let Some(Ok(file)) = &open.file else { return };
    let (Some(content), Some(version)) = (&file.content, file.version) else { return };
    open.doc = Some(DocEdit::of(content, version));
}

fn save_doc(s: &mut Shell) {
    let Some(open) = &mut s.files.open else { return };
    let Some(doc) = open.doc.as_mut().filter(|doc| !doc.saving) else { return };
    doc.saving = true;
    let (content, base) = (doc.edit.text.clone(), doc.base);
    let fields =
        vec![file_field(open), ("content", Value::String(content.clone())), ("baseVersion", Value::from(base))];
    let id = open.file_id.clone();
    act(s, "files.edit", fields, move |s, answer| {
        let version = answer["version"].as_u64().unwrap_or(base + 1);
        s.files.saved_doc(&id, &content, version);
    });
}

/// Drops the edits for the version someone else saved.
fn load_theirs(s: &mut Shell) {
    let Some(open) = &mut s.files.open else { return };
    let Some(Ok(file)) = &open.file else { return };
    let (Some(content), Some(version)) = (&file.content, file.version) else { return };
    open.doc = Some(DocEdit::of(content, version));
}

/// Saves the edits over the version someone else saved.
fn save_mine(s: &mut Shell) {
    let Some(open) = &mut s.files.open else { return };
    let latest = open.file.as_ref().and_then(|file| file.as_ref().ok()).and_then(|file| file.version);
    if let (Some(doc), Some(latest)) = (&mut open.doc, latest) {
        doc.base = latest;
        doc.conflict = None;
    }
    save_doc(s);
}

fn pick_shape(s: &mut Shell, shape: &str) {
    let Some(open) = &mut s.files.open else { return };
    open.shape = (open.shape.as_deref() != Some(shape)).then(|| shape.to_owned());
}

fn start_shape(s: &mut Shell, kind: ShapeKind) {
    let Some(open) = &mut s.files.open else { return };
    let mut edit = TextEdit::new("");
    edit.focused = true;
    open.adding = Some(Adding { kind, edit });
}

/// Adds the shape being written to the canvas, beside what's there.
fn add_shape(s: &mut Shell) {
    let Some(open) = &mut s.files.open else { return };
    let Some(adding) = open.adding.take() else { return };
    let elements = match &open.scene {
        Some(Ok(elements)) => elements.as_slice(),
        _ => &[],
    };
    let Some(shape) = canvas::new_shape(adding.kind, adding.edit.text.trim(), elements) else {
        open.adding = Some(adding);
        return;
    };
    let fields = vec![file_field(open), ("shapes", Value::Array(vec![shape]))];
    act(s, "canvas.draw", fields, |_, _| {});
}

/// Deletes the picked shape, with the text inside it.
fn delete_shape(s: &mut Shell) {
    let Some(open) = &mut s.files.open else { return };
    let (Some(Ok(elements)), Some(shape)) = (&open.scene, open.shape.take()) else { return };
    let deleted = canvas::deleted(elements, &shape);
    let fields = vec![file_field(open), ("elements", Value::Array(deleted))];
    act(s, "canvas.save", fields, |_, _| {});
}

fn delete_file(s: &mut Shell) {
    let Some(open) = &s.files.open else { return };
    act(s, "files.delete", vec![file_field(open)], |_, _| {});
}

fn start_new(s: &mut Shell) {
    let mut name = TextEdit::new(NewKind::Doc.name());
    name.focused = true;
    s.files.new_file = Some(NewFile {
        kind: NewKind::Doc,
        name,
        html: TextEdit::new(""),
        sending: false,
        problem: None,
    });
}

fn new_kind(s: &mut Shell, kind: NewKind) {
    let Some(form) = &mut s.files.new_file else { return };
    // A name nobody changed follows the kind.
    if form.name.text == form.kind.name() {
        form.name = TextEdit::new(kind.name());
    }
    form.kind = kind;
}

/// Makes the file the form describes, never over one with its name, and opens it.
fn create(s: &mut Shell) {
    let (Some(room), Some(team), Some(project)) = (s.room.clone(), s.files.team.clone(), s.files.project.clone()) else {
        return;
    };
    let Some(form) = s.files.new_file.as_mut().filter(|form| !form.sending) else { return };
    let Some(name) = full_name(&form.name.text, form.kind) else { return };
    let base = name.trim_end_matches(form.kind.extension());
    let content = match form.kind {
        NewKind::Doc => format!("# {base}\n"),
        NewKind::Html if form.html.text.trim().is_empty() => return,
        NewKind::Html => form.html.text.clone(),
        NewKind::Canvas => String::new(),
    };
    form.sending = true;
    let fields = [
        ("projectId", Value::String(project)),
        ("name", Value::String(name)),
        ("content", Value::String(content)),
        ("onlyIfNew", Value::Bool(true)),
    ];
    room.call("files.save", args(&team, fields), |s, _, answer| match answer {
        Ok(Value::String(file_id)) => {
            s.files.new_file = None;
            s.files.waiting = Some(file_id);
            follow_list(s);
        }
        Ok(_) => s.files.new_file = None,
        Err(problem) => {
            if let Some(form) = &mut s.files.new_file {
                form.sending = false;
                form.problem = Some(problem);
            }
        }
    });
}

/// Asks for a PDF or image and uploads it into the project, replacing a file with its name.
fn upload(s: &mut Shell, tx: &mut Tx) {
    if s.files.uploading.is_some() {
        return;
    }
    let options = FileDialogOptions { title: "Upload a PDF or image".into(), ..FileDialogOptions::default() }
        .filter("PDFs and images", &UPLOAD_KINDS);
    tx.open_file(options, |s: &mut Shell, chosen, _| match chosen {
        Ok(Some(path)) => send_upload(s, path),
        Ok(None) => {}
        Err(problem) => s.files.note = Some(Err(problem.to_string())),
    });
}

fn send_upload(s: &mut Shell, path: PathBuf) {
    let (Some(room), Some(team), Some(project)) = (s.room.clone(), s.files.team.clone(), s.files.project.clone()) else {
        return;
    };
    let name = path.file_name().map_or_else(String::new, |name| name.to_string_lossy().into_owned());
    s.files.uploading = Some(name.clone());
    s.files.note = None;
    let client = room.client();
    let watched = (team.clone(), project.clone());
    // The upload still opens its file if the person hasn't opened another meanwhile.
    let was_open = s.files.open.as_ref().map(|open| open.file_id.clone());
    s.files._upload = Some(room.spawn(
        async move {
            let bytes = std::fs::read(&path).map_err(|e| format!("Couldn't read {name}: {e}"))?;
            let url = args(&team, []);
            let uploaded = client.upload_to("files.uploadUrl", url, bytes, &name, None).await.map_err(|e| e.to_string())?;
            let keep = args(
                &team,
                [
                    ("projectId", Value::String(project)),
                    ("name", Value::String(name.clone())),
                    ("uploadId", Value::String(uploaded.upload_id)),
                    ("storageId", Value::String(uploaded.storage_id)),
                ],
            );
            let file_id = client.call("files.addUpload", keep).await.map_err(|e| e.to_string())?;
            Ok::<_, String>((name, file_id.as_str().map(str::to_owned)))
        },
        move |s, tx, result| {
            if !showing(s, &watched.0, &watched.1) {
                return;
            }
            // The note answers the person's Upload, so it opens with the view's reveal.
            tx.animated();
            s.files.uploading = None;
            match result {
                Ok((name, file_id)) => {
                    s.files.note = Some(Ok(format!("Uploaded {name}")));
                    if s.files.open.as_ref().map(|open| &open.file_id) == was_open.as_ref() {
                        s.files.waiting = file_id;
                        follow_list(s);
                    }
                }
                Err(problem) => s.files.note = Some(Err(problem)),
            }
        },
    ));
}

/// Asks where to save the open PDF or image, and downloads it there.
fn download(s: &mut Shell, tx: &mut Tx) {
    let Some(file) = s.files.open_file() else { return };
    let Some(url) = file.url.clone() else { return };
    let options = FileDialogOptions {
        title: "Download".into(),
        file_name: Some(file.name.clone()),
        ..FileDialogOptions::default()
    };
    tx.save_file(options, move |s: &mut Shell, chosen, _| match chosen {
        Ok(Some(path)) => save_download(s, url, path),
        Ok(None) => {}
        Err(problem) => s.files.note = Some(Err(problem.to_string())),
    });
}

fn save_download(s: &mut Shell, url: String, path: PathBuf) {
    let Some(room) = s.room.clone() else { return };
    let client = room.client();
    s.files._download = Some(room.spawn(
        async move {
            let bytes = client.download(&url).await.map_err(|e| e.to_string())?;
            std::fs::write(&path, bytes).map_err(|e| format!("Couldn't save {}: {e}", path.display()))?;
            Ok::<_, String>(path)
        },
        |s, tx, result| {
            s.files.note = Some(result.map(|path| format!("Saved {}", path.display())));
            // The note answers the person's Download, so it opens with the view's reveal.
            tx.animated();
        },
    ));
}
