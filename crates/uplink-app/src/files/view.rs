//! The files view: the project's files down the left, the open file in the middle and its
//! comments on the right, as the Electron app laid them out (styles.css, `.files-layout`).

use jiff::Timestamp;
use rune::{El, Icon, ScrollSpec, TextStyle, auto_grow, col, edit_access, el, icon, row, text, text_input};

use super::canvas::{self, ShapeKind};
use super::glyphs;
use super::{
    Draft, File, Files, Format, Member, NewKind, Open, Pin, Row, Thread, add_shape, comment_on_shape,
    create, delete_file, delete_shape, download, full_name, load_theirs, new_kind, open, save_doc, save_mine,
    select, send_comment, send_reply, settle_comment, show_project, show_resolved, show_source, start_comment,
    start_doc_edit, start_new, start_shape, upload,
};
use crate::icons;
use crate::markdown;
use crate::inbox::{ago, button, count};
use crate::look::{
    BODY, CURRENT, FAINT, FIELD_FOCUS, HOVER, LINE, LIVE, MESSAGE, MUTED, ON_PRIMARY, PRIMARY,
    PRIMARY_HOVER, RAISED, SIDEBAR, SMALL, STRONG, TAG, TAG_NUM, TEXT, TITLE, color, motion, press_row,
    pressable,
};
use crate::shell::{Place, Shell, icon_button, nav};
use crate::work::{self, Scope};

/// A doc's or page's source: the mono face, as code reads (DESIGN.md, Type).
const SOURCE: TextStyle = TextStyle::new(13.0, 400.0).lh(20.0).mono();

/// `.files-layout`'s outer columns: the list and the comments (styles.css).
const LIST_WIDTH: f32 = 220.0;
const RAIL_WIDTH: f32 = 300.0;

/// The project a board or its files show, while one does.
fn project(s: &Shell) -> Option<String> {
    match s.place {
        Place::Files => s.files.project.clone(),
        Place::Board => s.work.shown_project().map(str::to_owned),
        _ => None,
    }
}

/// Tasks and Files, in the middle of a project's header.
pub fn tabs(s: &Shell) -> Option<El> {
    let project = project(s)?;
    let tab = |key: &str, label: &str, on: bool| {
        let tab = button(format!("project/tab/{key}"), label).role("tab").checked(on);
        if on { tab.fill(color(CURRENT)) } else { tab.fill(color(SIDEBAR)) }
    };
    let board = project.clone();
    Some(
        row()
            .key("project/tabs")
            .role("tablist")
            .label("Project")
            .gap(4.0)
            .child(
                tab("tasks", "Tasks", s.place == Place::Board)
                    .on_press_tx(nav(move |s| work::show_board(s, Scope::Project(board.clone())))),
            )
            .child(tab("files", "Files", s.place == Place::Files).on_press_tx(nav(move |s| show_project(s, &project)))),
    )
}

/// The main view's header on a project's files: the project's name, and the tabs.
pub fn head(s: &Shell) -> (Option<El>, Option<El>) {
    let name = s.files.project.as_deref().and_then(|id| s.work.project_name(id)).unwrap_or("Project");
    (Some(text(name).key("main/title").font(BODY).color(color(TEXT)).truncate()), tabs(s))
}

/// The list, the file and its comments. `roomy` (the window leaves the main view a side panel's
/// width to spare, as `shell::view` reckons it) puts the comments beside the file; narrower, they
/// sat beside it too and left the file 80pt, so there they open over it from the file's header.
pub fn view(s: &Shell, roomy: bool) -> El {
    let files = &s.files;
    let middle = match &files.open {
        Some(open) => viewer(files, open, roomy),
        None => nothing_open(files),
    };
    let mut layout = row().key("files").w_full().h_full().child(list(files)).child(middle);
    if let Some(open) = &files.open {
        if roomy {
            layout = layout.child(rail(files, open, false));
        } else if open.comments_open {
            layout = layout.child(
                rail(files, open, true)
                    .pin(None, Some(0.0), Some(0.0), Some(0.0))
                    .raise()
                    .shadow(8.0, 24.0, rune::Color { a: 0.45, ..color(0x000000) })
                    .on_escape(|s: &mut Shell, _| toggle_comments(s, false)),
            );
        }
    }
    layout
}

fn toggle_comments(s: &mut Shell, open: bool) {
    if let Some(file) = &mut s.files.open {
        file.comments_open = open;
    }
}

/// `.btn` with an icon.
fn icon_label(key: &str, label: &str, glyph: &'static Icon) -> El {
    let button = row()
        .key(key.to_owned())
        .role("button")
        .label(label)
        .focusable(true)
        .h(32.0)
        .px(12.0)
        .gap(6.0)
        .center_y()
        .radius(99.0)
        .fill(color(HOVER))
        .hover_fill(color(crate::look::BUTTON_HOVER))
        .child(icon(glyph, 16.0).color(color(TEXT)))
        .child(text(label).font(STRONG).color(color(TEXT)).a11y_hidden());
    pressable(button, false)
}

/// `.btn.pri`.
fn primary(key: &str, label: &str) -> El {
    let button = row()
        .key(key.to_owned())
        .role("button")
        .label(label)
        .focusable(true)
        .h(32.0)
        .px(16.0)
        .center_y()
        .radius(99.0)
        .fill(color(PRIMARY))
        .hover_fill(color(PRIMARY_HOVER))
        .child(text(label).font(STRONG).color(color(ON_PRIMARY)).a11y_hidden());
    pressable(button, false)
}

fn format_icon(format: Format) -> &'static Icon {
    match format {
        Format::Markdown => &glyphs::DOC,
        Format::Html => &glyphs::FILE,
        Format::Pdf => &glyphs::PDF,
        Format::Image => &glyphs::PICTURE,
        Format::Canvas => &glyphs::CANVAS,
    }
}

fn upload_button(files: &Files, key: &str, label: &str) -> El {
    match &files.uploading {
        Some(_) => icon_label(key, "Uploading\u{2026}", &glyphs::UPLOAD).disabled(true),
        None => icon_label(key, label, &glyphs::UPLOAD).on_press_tx(|s: &mut Shell, tx| upload(s, tx)),
    }
}

/// `.file-list`: New and Upload, then each file with its open comments.
fn list(files: &Files) -> El {
    let mut list = col()
        .key("files/list")
        .role("navigation")
        .label("Files")
        .w(LIST_WIDTH)
        .h_full()
        .padding(8.0)
        .gap(2.0)
        .fill(color(SIDEBAR))
        .border_sides([0.0, 1.0, 0.0, 0.0], color(LINE))
        .scroll(ScrollSpec { stick_bottom: false })
        .child(
            row()
                .key("files/actions")
                .w_full()
                .pb(6.0)
                .gap(6.0)
                .child(icon_label("files/new", "New", &icons::PLUS).on_press(start_new))
                .child(upload_button(files, "files/upload", "Upload")),
        );
    if let Some(note) = &files.note {
        let (said, tint) = match note {
            Ok(said) => (said, MUTED),
            Err(problem) => (problem, LIVE),
        };
        // The note opens its own room under the buttons rather than pushing the list at once.
        list = list.child(
            text(said.as_str())
                .key("files/note")
                .font(SMALL)
                .color(color(tint))
                .wrap()
                .px(4.0)
                .pb(4.0)
                .transition(motion::reveal())
                .transition_motion(motion::REVEAL_IN, motion::REVEAL_OUT),
        );
    }
    if let Some(form) = &files.new_file {
        list = list.child(new_file(form));
    }
    match &files.rows {
        None => {}
        Some(Err(problem)) => {
            list = list.child(text(problem.as_str()).key("files/problem").font(SMALL).color(color(LIVE)).wrap().px(4.0));
        }
        Some(Ok(rows)) if rows.is_empty() => {
            list = list.child(text("No files yet.").key("files/empty").font(SMALL).color(color(FAINT)).px(8.0).py(6.0));
        }
        Some(Ok(rows)) => {
            let open = files.open.as_ref().map(|open| open.file_id.as_str());
            list = list.children(rows.iter().map(|row| file_row(row, open == Some(row.file_id.as_str()))));
        }
    }
    list
}

fn file_row(file: &Row, on: bool) -> El {
    let tint = color(if on { TEXT } else { MUTED });
    let id = file.file_id.clone();
    let mut line = row()
        .key(format!("files/row/{}", file.file_id))
        .role("button")
        .label(&file.name)
        .focusable(true)
        .w_full()
        .min_h(32.0)
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(8.0)
        .hover_group()
        .hover_fill(color(HOVER))
        .on_press_tx(nav(move |s| open(s, &id)))
        .child(icon(format_icon(file.format), 16.0).color(tint).group_color(color(TEXT)))
        .child(text(file.name.as_str()).font(BODY).color(tint).group_color(color(TEXT)).grow(1.0).min_w(0.0).truncate().a11y_hidden());
    if file.open_comments > 0 {
        let n = file.open_comments;
        line = line.child(
            row()
                .key(format!("files/row/{}/comments", file.file_id))
                .gap(3.0)
                .center_y()
                .help(format!("{n} open comment{}", if n == 1 { "" } else { "s" }))
                .child(icon(&glyphs::COMMENT, 14.0).color(color(FAINT)))
                .child(text(n.to_string()).font(TAG_NUM).color(color(FAINT))),
        );
    }
    if on {
        line = line.current(rune::Current::Page).fill(color(CURRENT));
    }
    press_row(line)
}

/// A text field in the files view's style; `lens` finds its edit in the state.
fn field(
    key: &str,
    label: &str,
    edit: &rune::TextEdit,
    lens: impl for<'a> Fn(&'a mut Files) -> Option<&'a mut rune::TextEdit> + 'static,
) -> El {
    text_input(edit, BODY)
        .key(key.to_owned())
        .label(label)
        .w_full()
        .color(color(TEXT))
        .placeholder(label, color(FAINT))
        .caret(color(TEXT), color(FIELD_FOCUS))
        .on_edit(edit_access(move |s: &mut Shell| {
            let files = &mut s.files;
            // Looked up twice: the borrow checker can't hand back either of two borrows.
            if lens(files).is_none() {
                return &mut files.dropped;
            }
            lens(files).unwrap_or_else(|| unreachable!())
        }))
}

/// `.field`'s box around a field.
fn boxed(key: &str, edit: &rune::TextEdit, field: El) -> El {
    row()
        .key(key.to_owned())
        .w_full()
        .min_h(32.0)
        .px(10.0)
        .py(5.0)
        .center_y()
        .radius(8.0)
        .fill(color(RAISED))
        .border(1.0, color(if edit.focused { FIELD_FOCUS } else { LINE }))
        .child(field)
}

/// The New file form: its kind, its name and, for an HTML page, its HTML.
fn new_file(form: &super::NewFile) -> El {
    let kinds = NewKind::ALL.map(|kind| {
        let on = form.kind == kind;
        let key = format!("files/new/kind/{}", kind.label().to_lowercase().replace(' ', "-"));
        let choice = button(key, kind.label()).role("radio").checked(on).on_press(move |s: &mut Shell| new_kind(s, kind));
        if on { choice.fill(color(CURRENT)) } else { choice }
    });
    let name = field("files/new/name", "Name", &form.name, |f| f.new_file.as_mut().map(|form| &mut form.name))
        .on_submit(|s: &mut Shell, _| create(s))
        .on_escape(|s: &mut Shell, _| s.files.new_file = None);
    let mut lines = col()
        .key("files/new/form")
        .w_full()
        .padding(8.0)
        .gap(6.0)
        .radius(8.0)
        .fill(color(RAISED))
        .child(row().key("files/new/kinds").w_full().gap(4.0).flex_wrap().children(kinds))
        .child(text(form.kind.hint()).font(SMALL).color(color(FAINT)).wrap())
        .child(boxed("files/new/name/box", &form.name, name))
        .child(
            text(full_name(&form.name.text, form.kind).unwrap_or_default())
                .key("files/new/full-name")
                .font(SMALL)
                .color(color(MUTED))
                .truncate(),
        );
    if form.kind == NewKind::Html {
        let html = field("files/new/html", "HTML", &form.html, |f| f.new_file.as_mut().map(|form| &mut form.html))
            .return_inserts_newline(true)
            .on_submit(|s: &mut Shell, _| create(s));
        lines = lines.child(boxed("files/new/html/box", &form.html, auto_grow(html, 4, 10)));
    }
    if let Some(problem) = &form.problem {
        lines = lines.child(text(problem.as_str()).key("files/new/problem").font(SMALL).color(color(LIVE)).wrap());
    }
    let label = format!("Create {}", form.kind.label().to_lowercase());
    lines.child(
        row()
            .gap(6.0)
            .child(primary("files/new/create", &label).on_press(create))
            .child(button("files/new/cancel".into(), "Cancel").on_press(|s: &mut Shell| s.files.new_file = None)),
    )
}

/// The middle with no file open.
fn nothing_open(files: &Files) -> El {
    col()
        .key("file/none")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .center()
        .gap(12.0)
        .child(text("No file open.").font(BODY).color(color(FAINT)))
        .child(
            row()
                .gap(8.0)
                .child(icon_label("file/none/new", "New doc or canvas", &icons::PLUS).on_press(start_new))
                .child(upload_button(files, "file/none/upload", "Upload a PDF or image")),
        )
}

/// A size as the list shows it (FilesView.tsx, `sizeText`).
fn size_text(bytes: f64) -> String {
    if bytes >= 1024.0 * 1024.0 {
        format!("{:.1} MB", bytes / 1024.0 / 1024.0)
    } else {
        format!("{} KB", (bytes / 1024.0).round().max(1.0))
    }
}

fn now_ms() -> f64 {
    Timestamp::now().as_millisecond() as f64
}

/// `.viewer-col`: the file's header over the file.
fn viewer(files: &Files, open: &Open, roomy: bool) -> El {
    let mut column = col().key("file").grow(1.0).min_w(0.0).h_full();
    let file = match &open.file {
        None => return column.child(note("file/loading", "Opening\u{2026}")),
        Some(Err(problem)) => return column.child(note("file/problem", problem)),
        Some(Ok(file)) => file,
    };
    column = column.child(viewer_head(files, open, file, roomy));
    if open.deleting {
        column = column.child(
            row()
                .key("file/deleting")
                .w_full()
                .px(16.0)
                .py(10.0)
                .gap(8.0)
                .center_y()
                .fill(color(RAISED))
                .child(
                    text("Permanently deletes this file and all its comments for everyone. This can't be undone.")
                        .font(BODY)
                        .color(color(TEXT))
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(button("file/deleting/keep".into(), "Keep it").on_press(|s: &mut Shell| {
                    if let Some(open) = &mut s.files.open {
                        open.deleting = false;
                    }
                }))
                .child(button("file/deleting/delete".into(), "Delete file").on_press(delete_file)),
        );
    }
    if let Some(problem) = &open.problem {
        column = column.child(
            text(problem.as_str()).key("file/refused").font(SMALL).color(color(LIVE)).wrap().px(16.0).py(6.0),
        );
    }
    let body = match file.format {
        Format::Markdown | Format::Html => doc(open, file),
        Format::Pdf | Format::Image => elsewhere(files, file),
        Format::Canvas => board(open),
    };
    column.child(body)
}

/// A quiet line in place of what can't be shown yet.
fn note(key: &str, said: &str) -> El {
    col().key(key.to_owned()).w_full().grow(1.0).center().padding(24.0).child(text(said).font(BODY).color(color(FAINT)).wrap())
}

/// `.viewer-head`: the kind, name and size, who changed it last, and what can be done to it.
fn viewer_head(files: &Files, open: &Open, file: &File, roomy: bool) -> El {
    let mut head = row()
        .key("file/head")
        .w_full()
        .h(48.0)
        .px(16.0)
        .gap(8.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], color(LINE))
        .child(icon(format_icon(file.format), 18.0).color(color(TEXT)))
        .child(text(file.name.as_str()).key("file/name").font(STRONG).color(color(TEXT)).truncate().min_w(0.0))
        .child(
            el().px(6.0)
                .radius(4.0)
                .fill(color(RAISED))
                .child(text(file.format.label()).key("file/kind").font(TAG).color(color(MUTED))),
        );
    if matches!(file.format, Format::Pdf | Format::Image)
        && let Some(size) = file.size.filter(|size| *size > 0.0)
    {
        head = head.child(text(size_text(size)).key("file/size").font(SMALL).color(color(FAINT)));
    }
    head = head.child(el().grow(1.0)).child(
        text(format!("{}, {}", file.updated_by.name, ago(file.updated_at, now_ms())))
            .key("file/changed")
            .font(SMALL)
            .color(color(FAINT))
            .truncate()
            .max_w(220.0),
    );
    if file.format.text() && open.doc.is_none() {
        head = head.child(icon_button("file/edit", "Edit", &glyphs::PEN, 28.0).on_press(start_doc_edit));
    }
    if let Some(url) = file.url.clone() {
        head = head
            .child(icon_button("file/open", "Open in the browser", &icons::EXTERNAL_LINK, 28.0).on_press_tx(
                move |_: &mut Shell, tx| {
                    // A link the system can't open has nowhere better to go.
                    let _ = tx.open_url(&url);
                },
            ))
            .child(icon_button("file/download", "Download", &glyphs::DOWNLOAD, 28.0).on_press_tx(|s: &mut Shell, tx| download(s, tx)));
    }
    if !roomy {
        let count = files.row(&open.file_id).map_or(0, |row| row.open_comments);
        let said = if count > 0 { format!("Comments, {count} open") } else { "Comments".to_owned() };
        let shown = open.comments_open;
        head = head.child(
            icon_button("file/comments", &said, &crate::icons::MESSAGE_CIRCLE, 28.0)
                .checked(shown)
                .on_press(move |s: &mut Shell| toggle_comments(s, !shown)),
        );
    }
    head.child(icon_button("file/delete", "Delete file", &glyphs::TRASH, 28.0).on_press(|s: &mut Shell| {
        if let Some(open) = &mut s.files.open {
            open.deleting = true;
        }
    }))
}

/// A doc's or HTML page's two views: how it reads, and its source. A segmented control: the
/// chosen one lifted on `raised` in a `current` track (DESIGN.md, Window chrome).
fn source_toggle(source: bool) -> El {
    let segment = |key: &str, label: &str, on: bool| {
        row()
            .key(format!("file/view/{key}"))
            .role("radio")
            .label(label)
            .checked(on)
            .focusable(true)
            .h(24.0)
            .px(10.0)
            .center_y()
            .radius(99.0)
            .fill(color(if on { RAISED } else { CURRENT }))
            .child(text(label).font(SMALL).color(color(if on { TEXT } else { MUTED })).a11y_hidden())
    };
    row()
        .key("file/view")
        .role("radiogroup")
        .label("Show the file")
        .padding(2.0)
        .gap(2.0)
        .radius(99.0)
        .fill(color(CURRENT))
        .child(segment("rendered", "Preview", !source).on_press(|s: &mut Shell| show_source(s, false)))
        .child(segment("source", "Source", source).on_press(|s: &mut Shell| show_source(s, true)))
}

/// A doc's Markdown or an HTML page's source, as it reads or being edited.
fn doc(open: &Open, file: &File) -> El {
    let mut body = col().key("doc").w_full().grow(1.0).min_h(0.0);
    let Some(editing) = &open.doc else {
        let content = file.content.as_deref().unwrap_or("");
        let mut page = col().key("doc/page").w_full().grow(1.0).min_h(0.0).px(32.0).py(16.0).gap(12.0).scroll(ScrollSpec { stick_bottom: false });
        let mut bar = row().key("doc/bar").w_full().gap(8.0).center_y();
        if file.format == Format::Html && !open.source {
            bar = bar.child(
                text("The page as text: its scripts, styles and pictures don't load here.")
                    .key("doc/note")
                    .font(SMALL)
                    .color(color(FAINT))
                    .wrap()
                    .grow(1.0)
                    .min_w(0.0),
            );
        } else {
            bar = bar.child(el().grow(1.0));
        }
        page = page.child(bar.child(source_toggle(open.source)));
        page = if open.source {
            page.child(text(content).key("doc/text").font(SOURCE).color(color(TEXT)).wrap().selectable(true).w_full())
        } else if file.format == Format::Html {
            page.child(markdown::doc("doc/rendered", &markdown::from_html(content)))
        } else {
            page.child(markdown::doc("doc/rendered", content))
        };
        return body.child(page);
    };
    if let Some(conflict) = &editing.conflict {
        body = body.child(
            row()
                .key("doc/conflict")
                .role("alert")
                .w_full()
                .px(16.0)
                .py(8.0)
                .gap(8.0)
                .center_y()
                .fill(color(RAISED))
                .child(text(format!("{conflict} Your edits aren't saved.")).font(BODY).color(color(TEXT)).wrap().grow(1.0).min_w(0.0))
                .child(button("doc/load-theirs".into(), "Load their version").on_press(load_theirs))
                .child(button("doc/save-mine".into(), "Save mine over it").on_press(save_mine)),
        );
    }
    let editor = field("doc/editor", file.format.label(), &editing.edit, |f| {
        f.open.as_mut().and_then(|open| open.doc.as_mut()).map(|doc| &mut doc.edit)
    })
    .font(MESSAGE)
    .return_inserts_newline(true)
    .on_submit(|s: &mut Shell, _| save_doc(s))
    .on_escape(|s: &mut Shell, _| {
        if let Some(open) = &mut s.files.open {
            open.doc = None;
        }
    });
    let status = if editing.saving {
        "Saving\u{2026}"
    } else if editing.edit.text != editing.original {
        "Unsaved changes"
    } else {
        "No changes"
    };
    body.child(
        col()
            .key("doc/editing")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .px(32.0)
            .py(16.0)
            .scroll(ScrollSpec { stick_bottom: false })
            .child(editor),
    )
    .child(
        row()
            .key("doc/actions")
            .w_full()
            .px(16.0)
            .py(10.0)
            .gap(8.0)
            .center_y()
            .border_sides([1.0, 0.0, 0.0, 0.0], color(LINE))
            .child(text(status).key("doc/status").font(SMALL).color(color(FAINT)).grow(1.0))
            .child(button("doc/cancel".into(), "Cancel").on_press(|s: &mut Shell| {
                if let Some(open) = &mut s.files.open {
                    open.doc = None;
                }
            }))
            .child(primary("doc/save", "Save").on_press(save_doc)),
    )
}

/// A PDF or image, which opens in the browser or downloads.
fn elsewhere(files: &Files, file: &File) -> El {
    let what = if file.format == Format::Pdf { "PDFs" } else { "images" };
    let mut card = col()
        .key("file/elsewhere")
        .w_full()
        .grow(1.0)
        .center()
        .gap(12.0)
        .padding(24.0)
        .child(icon(format_icon(file.format), 48.0).color(color(MUTED)))
        .child(text(format!("Rune doesn't show {what} here yet. Open it in your browser, or download it.")).font(BODY).color(color(FAINT)).wrap());
    if file.url.is_none() {
        card = card.child(text("This file's bytes are gone.").font(SMALL).color(color(LIVE)));
    }
    if let Some(Ok(said)) = &files.note {
        card = card.child(
            text(said.as_str())
                .key("file/saved")
                .font(SMALL)
                .color(color(MUTED))
                .transition(motion::reveal())
                .transition_motion(motion::REVEAL_IN, motion::REVEAL_OUT),
        );
    }
    card
}

/// A canvas: what can be added, the picked shape's actions, and the board.
fn board(open: &Open) -> El {
    let elements = match &open.scene {
        None => return note("canvas/loading", "Opening the canvas\u{2026}"),
        Some(Err(problem)) => return note("canvas/problem", problem),
        Some(Ok(elements)) => elements,
    };
    let mut tools = row()
        .key("canvas/tools")
        .w_full()
        .px(16.0)
        .py(8.0)
        .gap(6.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], color(LINE))
        .children(ShapeKind::ALL.map(|kind| {
            let glyph = match kind {
                ShapeKind::Rectangle => &glyphs::RECTANGLE,
                ShapeKind::Ellipse => &glyphs::ELLIPSE,
                ShapeKind::Diamond => &glyphs::DIAMOND,
                ShapeKind::Text => &glyphs::TEXT,
            };
            let key = format!("canvas/add/{}", kind.label().to_lowercase());
            let on = open.adding.as_ref().is_some_and(|adding| adding.kind == kind);
            let tool = icon_button(&key, &match kind.label() {
                "Text" => "Add text".to_owned(),
                "Ellipse" => "Add an ellipse".to_owned(),
                other => format!("Add a {}", other.to_lowercase()),
            }, glyph, 32.0)
                .checked(on)
                .on_press(move |s: &mut Shell| start_shape(s, kind));
            if on { tool.fill(color(CURRENT)) } else { tool }
        }));
    if let Some(adding) = &open.adding {
        let label = if adding.kind == ShapeKind::Text { "Text" } else { "Label (optional)" };
        let input = field("canvas/adding/field", label, &adding.edit, |f| {
            f.open.as_mut().and_then(|open| open.adding.as_mut()).map(|adding| &mut adding.edit)
        })
        .on_submit(|s: &mut Shell, _| add_shape(s))
        .on_escape(|s: &mut Shell, _| {
            if let Some(open) = &mut s.files.open {
                open.adding = None;
            }
        });
        tools = tools
            .child(el().w(240.0).child(boxed("canvas/adding", &adding.edit, input)))
            .child(button("canvas/adding/add".into(), "Add").on_press(add_shape));
    }
    tools = tools.child(el().grow(1.0));
    if open.shape.is_some() {
        tools = tools
            .child(icon_label("canvas/comment", "Comment", &glyphs::COMMENT).on_press(comment_on_shape))
            .child(icon_button("canvas/delete", "Delete shape", &glyphs::TRASH, 32.0).on_press(delete_shape));
    }
    let pins: Vec<(usize, [f32; 2])> = numbered(open)
        .filter_map(|(n, thread)| match &thread.pin {
            Pin::Point { x, y, .. } => Some((n, [*x as f32, *y as f32])),
            _ => None,
        })
        .collect();
    let surface = if canvas::is_empty(elements) && pins.is_empty() {
        note("canvas/empty", "Nothing on this canvas yet. Add a shape above.")
    } else {
        col()
            .key("canvas/scroll")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll_xy()
            .child(canvas::board(elements, open.shape.as_deref(), &pins))
    };
    col().key("canvas").w_full().grow(1.0).min_h(0.0).child(tools).child(surface)
}

/// The listed comments with their numbers, from 1.
fn numbered(open: &Open) -> impl Iterator<Item = (usize, &Thread)> {
    let threads = match &open.threads {
        Some(Ok(threads)) => threads.as_slice(),
        _ => &[],
    };
    threads.iter().enumerate().map(|(i, thread)| (i + 1, thread))
}

/// `.comment-rail`: Open and Resolved, what a new comment can be on, then the comments.
fn rail(files: &Files, open: &Open, drawer: bool) -> El {
    let open_count = files.row(&open.file_id).map_or(0, |row| row.open_comments);
    let toggle = |key: &str, label: String, on: bool, resolved: bool| {
        let choice = button(format!("comments/{key}"), &label)
            .role("radio")
            .checked(on)
            .on_press(move |s: &mut Shell| show_resolved(s, resolved));
        if on { choice.fill(color(CURRENT)) } else { choice }
    };
    let open_label = if open_count > 0 { format!("Open {open_count}") } else { "Open".into() };
    let mut rail = col()
        .key("comments")
        .role("complementary")
        .label("Comments")
        .w(RAIL_WIDTH)
        .h_full()
        .fill(color(SIDEBAR))
        .border_sides([0.0, 0.0, 0.0, 1.0], color(LINE))
        .child(
            row()
                .key("comments/head")
                .w_full()
                .h(48.0)
                .px(12.0)
                .gap(4.0)
                .center_y()
                .border_sides([0.0, 0.0, 1.0, 0.0], color(LINE))
                .child(text("Comments").font(TITLE).color(color(TEXT)).grow(1.0))
                .child(toggle("open", open_label, !open.resolved, false))
                .child(toggle("resolved", "Resolved".into(), open.resolved, true))
                // Over the file, it covers the header's Comments button: it closes from here.
                .children(drawer.then(|| icon_button("comments/close", "Close comments", &crate::icons::X, 28.0).on_press(|s: &mut Shell| toggle_comments(s, false)))),
        );
    rail = rail.child(match &open.draft {
        Some(draft) => draft_card(draft),
        None => {
            let mut actions = row().key("comments/actions").w_full().px(12.0).py(10.0).gap(6.0).flex_wrap().child(
                icon_label("comments/on-file", "On the whole file", &glyphs::COMMENT).on_press(|s: &mut Shell| start_comment(s, Pin::File)),
            );
            if open.shape.is_some() {
                actions = actions.child(icon_label("comments/on-shape", "On the shape", &icons::PIN).on_press(comment_on_shape));
            }
            actions
        }
    });
    let mut list = col().key("comments/list").w_full().grow(1.0).min_h(0.0).px(12.0).pb(12.0).gap(8.0).scroll(ScrollSpec { stick_bottom: false });
    match &open.threads {
        None => {}
        Some(Err(problem)) => list = list.child(text(problem.as_str()).font(SMALL).color(color(LIVE)).wrap()),
        Some(Ok(threads)) if threads.is_empty() => {
            let empty = if open.resolved { "Nothing resolved yet." } else { "No open comments." };
            list = list.child(text(empty).key("comments/empty").font(SMALL).color(color(FAINT)).py(8.0));
        }
        Some(Ok(_)) => list = list.children(numbered(open).map(|(n, thread)| thread_card(files, open, n, thread))),
    }
    rail.child(list)
}

/// A comment being written, under what it's pinned to.
fn draft_card(draft: &Draft) -> El {
    let input = field("comments/draft/field", "Write a comment", &draft.edit, |f| {
        f.open.as_mut().and_then(|open| open.draft.as_mut()).map(|draft| &mut draft.edit)
    })
    .on_submit(|s: &mut Shell, _| send_comment(s))
    .on_escape(|s: &mut Shell, _| {
        if let Some(open) = &mut s.files.open {
            open.draft = None;
        }
    });
    col()
        .key("comments/draft")
        .w_full()
        .padding(12.0)
        .gap(8.0)
        .child(
            row()
                .gap(6.0)
                .center_y()
                .child(icon(&icons::PIN, 14.0).color(color(MUTED)))
                .child(text(draft.pin.label()).key("comments/draft/pin").font(SMALL).color(color(MUTED)).truncate()),
        )
        .child(boxed("comments/draft/box", &draft.edit, auto_grow(input, 2, 8)))
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(text("Enter sends").font(SMALL).color(color(FAINT)).grow(1.0))
                .child(button("comments/draft/cancel".into(), "Cancel").on_press(|s: &mut Shell| {
                    if let Some(open) = &mut s.files.open {
                        open.draft = None;
                    }
                }))
                .child(primary("comments/send", if draft.sending { "Sending\u{2026}" } else { "Comment" }).on_press(send_comment)),
        )
}

/// Who wrote a comment, and for an agent, who added it.
fn who(key: String, author: &Member) -> El {
    let mut line = row()
        .key(key)
        .gap(6.0)
        .center_y()
        .child(crate::chat::face(&author.member_id, &author.name, 18.0))
        .child(text(author.name.as_str()).font(STRONG).color(color(TEXT)).truncate().min_w(0.0));
    if author.kind == "agent" {
        let tag = match &author.added_by {
            Some(by) => format!("Agent, added by {}", by.name),
            None => "Agent".into(),
        };
        line = line.child(
            el().px(6.0)
                .radius(4.0)
                .fill(color(RAISED))
                .child(text(tag).font(TAG).color(color(MUTED)).truncate()),
        );
    }
    line
}

/// `.comment-card`: the pin, who, what, the replies, and once picked, Reply, Resolve and Delete.
fn thread_card(files: &Files, open: &Open, n: usize, thread: &Thread) -> El {
    let key = format!("comment/{}", thread.comment_id);
    let picked = open.selected.as_deref() == Some(thread.comment_id.as_str());
    let id = thread.comment_id.clone();
    let mut card = col()
        .key(key.clone())
        .role("group")
        .label(format!("Comment {n}"))
        .focusable(true)
        .w_full()
        .padding(10.0)
        .gap(6.0)
        .radius(8.0)
        .fill(color(RAISED))
        .border(1.0, color(if picked { FIELD_FOCUS } else { LINE }))
        .on_press(move |s: &mut Shell| select(s, &id))
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(count(n))
                .child(text(thread.pin.label()).key(format!("{key}/pin")).font(SMALL).color(color(MUTED)).truncate().grow(1.0).min_w(0.0))
                .child(text(ago(thread.created_at, now_ms())).font(SMALL).color(color(FAINT))),
        )
        .child(who(format!("{key}/author"), &thread.author))
        .child(text(thread.body.as_str()).key(format!("{key}/body")).font(BODY).color(color(TEXT)).wrap());
    for reply in &thread.replies {
        card = card.child(
            col()
                .key(format!("{key}/reply/{}", reply.comment_id))
                .w_full()
                .pl(12.0)
                .gap(4.0)
                .border_sides([0.0, 0.0, 0.0, 2.0], color(LINE))
                .child(who(format!("{key}/reply/{}/author", reply.comment_id), &reply.author))
                .child(text(reply.body.as_str()).font(BODY).color(color(TEXT)).wrap()),
        );
    }
    if let Some(by) = &thread.resolved_by {
        card = card.child(
            row()
                .gap(4.0)
                .center_y()
                .child(icon(&icons::CHECK, 14.0).color(color(FAINT)))
                .child(text(format!("Resolved by {}", by.name)).key(format!("{key}/resolved-by")).font(SMALL).color(color(FAINT))),
        );
    }
    if !picked {
        return card;
    }
    if !open.resolved {
        let input = field(&format!("{key}/reply/field"), "Reply", &open.reply, |f| f.open.as_mut().map(|open| &mut open.reply))
            .on_submit(|s: &mut Shell, _| send_reply(s));
        card = card.child(boxed(&format!("{key}/reply/box"), &open.reply, auto_grow(input, 1, 6)));
    }
    let id = thread.comment_id.clone();
    let mut actions = row().key(format!("{key}/actions")).w_full().gap(6.0).center_y();
    actions = if open.resolved {
        actions.child(button(format!("{key}/reopen"), "Reopen").on_press(move |s: &mut Shell| settle_comment(s, "comments.reopen", id.clone())))
    } else {
        actions.child(button(format!("{key}/resolve"), "Resolve").on_press(move |s: &mut Shell| settle_comment(s, "comments.resolve", id.clone())))
    };
    actions = actions.child(el().grow(1.0));
    if files.can_delete(&thread.author) {
        let id = thread.comment_id.clone();
        actions = actions.child(
            icon_button(&format!("{key}/delete"), "Delete comment", &glyphs::TRASH, 28.0)
                .on_press(move |s: &mut Shell| settle_comment(s, "comments.delete", id.clone())),
        );
    }
    card.child(actions)
}
