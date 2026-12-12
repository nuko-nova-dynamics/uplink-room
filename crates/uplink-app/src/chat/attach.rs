//! Files in chat: the composer's + picks a file and uploads it (`messages.attachUrl`), and so
//! does a picture pasted into the field (a screenshot), a file copied in a file manager and
//! pasted, or files dropped on the conversation. The message carries them (`messages.post`
//! attachments), and a message shows each file it has, from anyone or any agent, with Open and
//! Download (`messages.attachmentLink`); a picture shows itself too, small.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use rune::{ClipboardContent, ClipboardImage, El, FileDialogOptions, Image, SurfaceFit, Tx, col, el, icon, row, text};
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::icons;
use crate::look::{BODY, FAINT, HOVER, LINE, MUTED, RAISED, SMALL, TEXT, WAIT, color};
use crate::room::Watch;
use crate::shell::{Shell, icon_button};

/// The most files one message can carry (packages/backend/convex/lib/attachments.ts).
pub(crate) const MOST: usize = 10;
/// The largest file the room takes, in bytes: 50 MB (`messages.attachUrl`).
const LARGEST: u64 = 50 * 1024 * 1024;
/// The pictures the room shows in place, by extension (packages/backend/convex/lib/messages.ts,
/// `IMAGE_TYPES`). Any other file is a card with its name.
const PICTURES: [&str; 5] = ["png", "jpg", "jpeg", "gif", "webp"];
/// The largest picture a message shows small, in bytes; a bigger one is a card to open.
const LARGEST_SHOWN: f64 = 20.0 * 1024.0 * 1024.0;
/// The box a picture in a message fits in, in points: it keeps its shape and is never made
/// bigger than it is.
const PICTURE_BOX: (f32, f32) = (360.0, 240.0);
/// The side of a picture's square on its chip in the composer, in points.
const CHIP_PICTURE: f32 = 32.0;
/// Device pixels per point the small pictures are decoded for, so they're sharp on a Retina
/// screen.
const SHARP: f32 = 2.0;
/// How many messages' pictures stay decoded once they're out of view, so going back to a
/// conversation shows them at once.
const PICTURES_KEPT: usize = 64;

/// A file a message carries, as `messages.list` gives it.
#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Attachment {
    /// Its place on the message, which `messages.attachmentLink` takes.
    pub index: usize,
    pub name: String,
    #[serde(default)]
    pub size: f64,
    /// "image", "pdf" or "file", as the room sorted it when it was attached.
    #[serde(default)]
    pub kind: Option<String>,
    /// Where an image shows from, in a team channel; none in a direct message or private
    /// channel, whose files are reached only through `messages.attachmentLink`.
    #[serde(default)]
    pub url: Option<String>,
}

impl Attachment {
    /// Whether the message shows it as a picture: an image the room took, not too big to fetch
    /// for a look.
    fn shows_picture(&self) -> bool {
        let image = match self.kind.as_deref() {
            Some(kind) => kind == "image",
            None => is_picture(&self.name),
        };
        image && self.size <= LARGEST_SHOWN
    }
}

/// Whether a file's name says it's a picture the room shows in place.
pub(crate) fn is_picture(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, ext)| PICTURES.iter().any(|p| p.eq_ignore_ascii_case(ext)))
}

/// A file picked in a composer: on its way up, ready to send, or refused.
pub(crate) struct Attaching {
    /// Names its chip, so removing one leaves the others where they are.
    pub id: u64,
    pub name: String,
    pub size: u64,
    pub state: State,
    /// A picture's own look, small, for its chip.
    pub preview: Option<Image>,
    /// Held so the upload goes on; dropping it stops the upload.
    pub _work: Option<Watch>,
}

/// Where a file to attach comes from: a file on this computer, or what was pasted.
enum Source {
    File(PathBuf),
    Pasted(Arc<[u8]>),
}

/// A message's picture, fetched from the room and decoded small.
pub(crate) enum Picture {
    /// Its bytes are on their way; dropping the watch stops the download.
    Fetching { _work: Watch },
    Decoding(Image),
    /// Ready to show, at this size in points.
    Shown(Image, (f32, f32)),
    /// It couldn't be fetched or isn't a picture after all: the message shows it as a card.
    Failed,
}

/// A message's picture, and when it was last wanted, so the ones out of view longest go first.
pub(crate) struct Kept {
    pub picture: Picture,
    pub(super) wanted: u64,
}

pub(crate) enum State {
    Uploading,
    Ready { upload_id: String, storage_id: String },
    Failed(String),
}

/// A file's size as people read it: "820 B", "14 KB", "3.2 MB".
pub(crate) fn size_label(bytes: f64) -> String {
    const KB: f64 = 1024.0;
    if bytes < KB {
        format!("{} B", bytes.max(0.0) as u64)
    } else if bytes < KB * KB {
        format!("{} KB", (bytes / KB).round() as u64)
    } else if bytes < KB * KB * 10.0 {
        format!("{:.1} MB", bytes / (KB * KB))
    } else {
        format!("{} MB", (bytes / (KB * KB)).round() as u64)
    }
}

/// What the files in a composer add to its message: each ready one as `messages.post` takes it.
/// None while one is still uploading, so nothing is sent without it.
pub(crate) fn ready(files: &[Attaching]) -> Option<Vec<Value>> {
    files
        .iter()
        .filter(|f| !matches!(f.state, State::Failed(_)))
        .map(|f| match &f.state {
            State::Ready { upload_id, storage_id } => {
                let mut one = Map::new();
                one.insert("uploadId".into(), Value::String(upload_id.clone()));
                one.insert("storageId".into(), Value::String(storage_id.clone()));
                one.insert("name".into(), Value::String(f.name.clone()));
                Some(Value::Object(one))
            }
            _ => None,
        })
        .collect()
}

/// Asks for a file and uploads it into composer `draft`'s message.
pub(crate) fn choose(draft: String, tx: &mut Tx) {
    let options = FileDialogOptions { title: "Attach a file".into(), ..FileDialogOptions::default() };
    tx.open_file(options, move |s: &mut Shell, chosen, _| match chosen {
        Ok(Some(path)) => upload(s, &draft, path),
        Ok(None) => {}
        Err(problem) => s.chat.problem = Some(problem.to_string()),
    });
}

/// Uploads `path` for composer `draft`; its chip shows at once and says when it's ready.
pub(crate) fn upload(s: &mut Shell, draft: &str, path: PathBuf) {
    let name = path.file_name().map_or_else(String::new, |name| name.to_string_lossy().into_owned());
    let meta = std::fs::metadata(&path);
    let folder = meta.as_ref().is_ok_and(std::fs::Metadata::is_dir);
    let size = meta.map_or(0, |m| m.len());
    let preview = (!folder && is_picture(&name)).then(|| s.chat.images().file_scaled(&path, CHIP_PICTURE, SHARP));
    let refused = folder.then(|| format!("{name} is a folder. Attach the files in it."));
    attach(s, draft, name, size, Source::File(path), preview, refused);
}

/// Attaches a pasted picture, such as a screenshot, to composer `draft`'s message as a PNG
/// named for when it was pasted.
pub(crate) fn upload_picture(s: &mut Shell, draft: &str, picture: &ClipboardImage) {
    let when = jiff::Timestamp::now().to_zoned_datetime(jiff::tz::TimeZone::system()).strftime("%Y-%m-%d %H.%M.%S").to_string();
    let bytes: Arc<[u8]> = picture.png().into();
    let preview = Some(s.chat.images().load_scaled(bytes.clone(), CHIP_PICTURE, SHARP));
    attach(s, draft, format!("Pasted image {when}.png"), bytes.len() as u64, Source::Pasted(bytes), preview, None);
}

/// What a paste into composer `draft` attaches: files copied in a file manager, or a picture
/// such as a screenshot. True when it took the paste. Words, and a picture that comes with
/// words (a spreadsheet's cells copy as both), paste as words.
pub(crate) fn paste(s: &mut Shell, draft: &str, content: &ClipboardContent) -> bool {
    if !content.files().is_empty() {
        drop_files(s, draft, content.files());
        return true;
    }
    match content.image() {
        Some(picture) if content.text().trim().is_empty() => {
            upload_picture(s, draft, picture);
            true
        }
        _ => false,
    }
}

/// Attaches files dropped on a conversation, or pasted, to composer `draft`'s message.
pub(crate) fn drop_files(s: &mut Shell, draft: &str, paths: &[PathBuf]) {
    for path in paths {
        upload(s, draft, path.clone());
    }
}

/// Puts a file's chip on composer `draft` and uploads it, unless it's `refused` or too big.
fn attach(s: &mut Shell, draft: &str, name: String, size: u64, from: Source, preview: Option<Image>, refused: Option<String>) {
    let id = s.chat.next_out;
    s.chat.next_out += 1;
    let files = s.chat.attached.entry(draft.to_owned()).or_default();
    if files.len() >= MOST {
        s.chat.problem = Some(format!("A message can have at most {MOST} files."));
        return;
    }
    let refused = refused.or_else(|| (size > LARGEST).then(|| format!("{name} is over 50 MB, the most the room takes.")));
    files.push(Attaching { id, name: name.clone(), size, state: State::Uploading, preview, _work: None });
    if let Some(problem) = refused {
        finish(s, draft, id, Err(problem));
        return;
    }
    let (Some(room), Some(team)) = (s.room.clone(), s.chat.team.clone()) else { return };
    let client = room.client();
    let owner = draft.to_owned();
    let work = room.spawn(
        async move {
            let bytes = match from {
                Source::File(path) => std::fs::read(&path).map_err(|e| format!("Couldn't read {name}: {e}"))?,
                Source::Pasted(bytes) => bytes.to_vec(),
            };
            client.upload(bytes, &name, None, Some(&team), false).await.map_err(|e| e.to_string())
        },
        move |s, _, uploaded| finish(s, &owner, id, uploaded.map(|u| (u.upload_id, u.storage_id))),
    );
    if let Some(file) = s.chat.attached.get_mut(draft).and_then(|files| files.iter_mut().find(|f| f.id == id)) {
        file._work = Some(work);
    }
}

pub(super) fn finish(s: &mut Shell, draft: &str, id: u64, uploaded: Result<(String, String), String>) {
    let Some(file) = s.chat.attached.get_mut(draft).and_then(|files| files.iter_mut().find(|f| f.id == id)) else { return };
    file._work = None;
    file.state = match uploaded {
        Ok((upload_id, storage_id)) => State::Ready { upload_id, storage_id },
        Err(problem) => State::Failed(problem),
    };
}

/// Takes a file out of composer `draft`, stopping its upload if it's still going.
fn remove(s: &mut Shell, draft: &str, id: u64) {
    if let Some(files) = s.chat.attached.get_mut(draft) {
        files.retain(|f| f.id != id);
    }
}

/// The files picked in a composer, over its field: each with its size or how its upload is
/// going, and a button that takes it out.
pub(crate) fn composer_files(key: &str, draft: &str, files: &[Attaching]) -> Option<El> {
    if files.is_empty() {
        return None;
    }
    let chips = files.iter().map(|file| {
        let (said, tint) = match &file.state {
            State::Uploading => ("Uploading\u{2026}".to_owned(), FAINT),
            State::Ready { .. } => (size_label(file.size as f64), FAINT),
            State::Failed(problem) => (problem.clone(), WAIT),
        };
        let (owner, id) = (draft.to_owned(), file.id);
        let chip_key = format!("{key}/file/{}", file.id);
        // A picture shows itself in a small square; anything else, or a picture that couldn't
        // be read, the paperclip.
        let look = match file.preview.as_ref().filter(|p| p.error().is_none()) {
            Some(preview) => el()
                .key(format!("{chip_key}/picture"))
                .size(CHIP_PICTURE, CHIP_PICTURE)
                .radius(6.0)
                .fill(color(HOVER))
                .pixels_fit(preview.pixels(), SurfaceFit::Fill)
                .a11y_hidden(),
            None => icon(&icons::PAPERCLIP, 16.0).color(color(MUTED)),
        };
        let left = if file.preview.is_some() { 4.0 } else { 10.0 };
        row()
            .key(chip_key.clone())
            .label(format!("{}, {said}", file.name))
            .max_w(320.0)
            .pl(left)
            .pr(4.0)
            .py(4.0)
            .gap(8.0)
            .center_y()
            .radius(10.0)
            .fill(color(RAISED))
            .border(1.0, color(LINE))
            .child(look)
            .child(
                col()
                    .min_w(0.0)
                    .shrink()
                    .child(text(file.name.as_str()).font(BODY).color(color(TEXT)).truncate().a11y_hidden())
                    .child(text(said).font(SMALL).color(color(tint)).truncate().a11y_hidden()),
            )
            .child(
                icon_button(&format!("{chip_key}/remove"), &format!("Remove {}", file.name), &icons::X, 24.0)
                    .on_press(move |s: &mut Shell| remove(s, &owner, id)),
            )
    });
    Some(row().key(format!("{key}/files")).w_full().gap(6.0).flex_wrap().children(chips))
}

/// The files a message carries, under its words: each with its name and size, Open and Download,
/// and a picture over its card once it's fetched. `message_id` is None for one of yours still on
/// its way, whose files can't be opened yet.
pub(crate) fn message_files(key: &str, message_id: Option<&str>, files: &[Attachment], pictures: &HashMap<String, Kept>) -> Option<El> {
    if files.is_empty() {
        return None;
    }
    let cards = files.iter().map(|file| {
        let card = format!("{key}/file/{}", file.index);
        let mut line = row()
            .key(card.clone())
            .label(format!("{}, {}", file.name, size_label(file.size)))
            .w_full()
            .max_w(420.0)
            .pl(12.0)
            .pr(6.0)
            .py(6.0)
            .gap(10.0)
            .center_y()
            .radius(10.0)
            .fill(color(RAISED))
            .border(1.0, color(LINE))
            .child(icon(&icons::PAPERCLIP, 18.0).color(color(MUTED)))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .child(text(file.name.as_str()).font(BODY).color(color(TEXT)).truncate().a11y_hidden())
                    .child(text(size_label(file.size)).font(SMALL).color(color(FAINT)).a11y_hidden()),
            );
        let Some(message) = message_id else { return line };
        let (open_id, save_id, index, name) = (message.to_owned(), message.to_owned(), file.index, file.name.clone());
        line = line
            .child(
                icon_button(&format!("{card}/open"), &format!("Open {}", file.name), &icons::EXTERNAL_LINK, 28.0)
                    .on_press_tx(move |s: &mut Shell, _: &mut Tx| open(s, &open_id, index)),
            )
            .child(
                icon_button(&format!("{card}/download"), &format!("Download {}", file.name), &icons::ARROW_DOWN, 28.0)
                    .on_press_tx(move |_: &mut Shell, tx: &mut Tx| download(&save_id, index, &name, tx)),
            );
        let Some(Kept { picture: Picture::Shown(image, (w, h)), .. }) = pictures.get(&picture_key(message, file.index)) else { return line };
        // The picture opens as Open does: in the browser, at its full size.
        let open_id = message.to_owned();
        let picture = el()
            .key(format!("{card}/picture"))
            .role("button")
            .label(format!("Open {}", file.name))
            .help(format!("Open {}", file.name))
            .focusable(true)
            .size(*w, *h)
            .radius(10.0)
            .fill(color(RAISED))
            .border(1.0, color(LINE))
            .pixels(image.pixels())
            .on_press_tx(move |s: &mut Shell, _: &mut Tx| open(s, &open_id, index));
        col().key(format!("{card}/shown")).w_full().gap(6.0).child(picture).child(line)
    });
    let files_el = col().key(format!("{key}/files")).w_full().mt(6.0).gap(6.0).children(cards);
    // A message with a picture says where it is, so only the ones in or near view are fetched.
    let Some(message) = message_id.filter(|_| files.iter().any(Attachment::shows_picture)) else { return Some(files_el) };
    let id = message.to_owned();
    Some(files_el.on_layout_tx(move |s: &mut Shell, rect, tx: &mut Tx| {
        s.chat.picture_rows.insert(id.clone(), rect);
        tx.live_only();
        tx.request_poll();
    }))
}

/// Keeps where a scrolling feed is, so the pictures near it are the ones fetched.
pub(crate) fn feed_laid_out(s: &mut Shell, feed: &'static str, rect: [f32; 4], tx: &mut Tx) {
    s.chat.feeds.insert(feed, rect);
    tx.live_only();
    tx.request_poll();
}

/// Whether a message laid out at `row` is in or near one of the feeds: within a feed's own
/// height above or below it, so a picture is ready by the time it scrolls in.
pub(crate) fn near_view(row: [f32; 4], feeds: &HashMap<&'static str, [f32; 4]>) -> bool {
    let [x, y, w, h] = row;
    feeds.values().any(|&[fx, fy, fw, fh]| {
        let across = x < fx + fw && fx < x + w;
        let down = y < fy + 2.0 * fh && fy - fh < y + h;
        across && down && fw > 0.0 && fh > 0.0
    })
}

/// Names a message's picture among the ones kept.
fn picture_key(message_id: &str, index: usize) -> String {
    format!("{message_id}/{index}")
}

/// How big a picture shows in a message, in points, from its decoded size in pixels: as big as
/// it is, made smaller to fit the picture box if it's bigger, keeping its shape.
pub(crate) fn picture_size([w, h]: [u32; 2]) -> (f32, f32) {
    let (w, h) = (w.max(1) as f32, h.max(1) as f32);
    let fit = (PICTURE_BOX.0 / w).min(PICTURE_BOX.1 / h).min(1.0);
    ((w * fit).round().max(1.0), (h * fit).round().max(1.0))
}

/// Runs at the start of every frame: fetches the pictures of the messages shown that it hasn't
/// yet, and shows the ones that finished decoding. True when one is ready to show, or turned out
/// not to be a picture.
pub(crate) fn poll_pictures(s: &mut Shell) -> bool {
    let chat = &mut s.chat;
    chat.picture_turn += 1;
    let turn = chat.picture_turn;
    let thread = chat.thread.as_ref().and_then(|t| t.replies.as_deref()).unwrap_or_default();
    let open = chat.open.as_ref().and_then(|o| o.shown()).map(Vec::as_slice).unwrap_or_default();
    let shown = open.iter().chain(chat.thread_root()).chain(thread);
    let (rows, feeds) = (&chat.picture_rows, &chat.feeds);
    // Only the messages in or near view: a long history's pictures aren't all fetched at once,
    // and the ones scrolled away can be let go past the ones kept.
    let wanted: Vec<(String, Attachment)> = shown
        .filter(|m| m.deleted_at.is_none() && m.system.is_none())
        .filter(|m| rows.get(&m.message_id).is_some_and(|&row| near_view(row, feeds)))
        .flat_map(|m| m.attachments.iter().filter(|f| f.shows_picture()).map(|f| (m.message_id.clone(), f.clone())))
        .collect();
    // Where messages no longer shown were, and feeds no longer open, aren't kept.
    let shown_ids: std::collections::HashSet<String> = open.iter().chain(chat.thread_root()).chain(thread).map(|m| m.message_id.clone()).collect();
    let (has_open, has_thread) = (chat.open.is_some(), chat.thread.is_some());
    chat.picture_rows.retain(|id, _| shown_ids.contains(id));
    chat.feeds.retain(|&feed, _| if feed == "thread/feed" { has_thread } else { has_open });
    for (message_id, file) in wanted {
        match s.chat.pictures.get_mut(&picture_key(&message_id, file.index)) {
            Some(kept) => kept.wanted = turn,
            None => fetch_picture(s, &message_id, &file, turn),
        }
    }
    let mut changed = false;
    for kept in s.chat.pictures.values_mut() {
        let Picture::Decoding(image) = &kept.picture else { continue };
        if let Some(size) = image.size() {
            kept.picture = Picture::Shown(image.clone(), picture_size(size));
            changed = true;
        } else if image.error().is_some() {
            kept.picture = Picture::Failed;
            changed = true;
        }
    }
    forget_pictures(&mut s.chat.pictures, turn);
    changed
}

/// Lets the pictures out of view longest go, past the ones kept.
fn forget_pictures(pictures: &mut HashMap<String, Kept>, turn: u64) {
    if pictures.len() <= PICTURES_KEPT {
        return;
    }
    let mut old: Vec<(u64, String)> = pictures.iter().filter(|(_, k)| k.wanted != turn).map(|(key, k)| (k.wanted, key.clone())).collect();
    old.sort();
    let over = pictures.len() - PICTURES_KEPT;
    for (_, key) in old.into_iter().take(over) {
        pictures.remove(&key);
    }
}

/// Downloads a message's picture and decodes it small. The room's view link serves it where
/// the message has one; otherwise a link of its own, as Open asks for.
fn fetch_picture(s: &mut Shell, message_id: &str, file: &Attachment, turn: u64) {
    let (Some(room), Some(args)) = (s.room.clone(), link_args(s, message_id, file.index, false)) else { return };
    let client = room.client();
    let url = file.url.clone();
    let key = picture_key(message_id, file.index);
    let owner = key.clone();
    let work = room.spawn(
        async move {
            let url = match url {
                Some(url) => url,
                None => {
                    let link = client.call("messages.attachmentLink", args).await.map_err(|e| e.to_string())?;
                    link["url"].as_str().ok_or("The room gave no link for that file.")?.to_owned()
                }
            };
            client.download(&url).await.map_err(|e| e.to_string())
        },
        move |s, _, fetched| {
            let picture = match fetched {
                Ok(bytes) => Picture::Decoding(s.chat.images().load_scaled(bytes, PICTURE_BOX.0, SHARP)),
                Err(_) => Picture::Failed,
            };
            if let Some(kept) = s.chat.pictures.get_mut(&owner) {
                kept.picture = picture;
            }
        },
    );
    s.chat.pictures.insert(key, Kept { picture: Picture::Fetching { _work: work }, wanted: turn });
}

/// Shows `png` as the picture of `message_id`'s file `index`, decoded at once, for headless
/// renders and tests.
pub(crate) fn show_sample_picture(s: &mut Shell, message_id: &str, index: usize, png: Vec<u8>) {
    let image = s.chat.images().load_scaled(png, PICTURE_BOX.0, SHARP);
    let picture = match image.wait() {
        Ok(size) => Picture::Shown(image.clone(), picture_size(size)),
        Err(_) => Picture::Failed,
    };
    s.chat.pictures.insert(picture_key(message_id, index), Kept { picture, wanted: 0 });
}

/// Hands `png` over as the fetched bytes of `message_id`'s file `index`, still to decode, as a
/// download does.
#[cfg(test)]
pub(super) fn fetched_sample_picture(s: &mut Shell, message_id: &str, index: usize, png: Vec<u8>) {
    let image = s.chat.images().load_scaled(png, PICTURE_BOX.0, SHARP);
    let _ = image.wait();
    s.chat.pictures.insert(picture_key(message_id, index), Kept { picture: Picture::Decoding(image), wanted: 0 });
}

/// Puts a pasted picture on composer `draft`, uploaded and ready to send, for headless renders.
pub(crate) fn show_sample_pasted(s: &mut Shell, draft: &str, name: &str, png: Vec<u8>) {
    let size = png.len() as u64;
    let preview = s.chat.images().load_scaled(png, CHIP_PICTURE, SHARP);
    let _ = preview.wait();
    let id = s.chat.next_out;
    s.chat.next_out += 1;
    let state = State::Ready { upload_id: "upload-sample".into(), storage_id: "storage-sample".into() };
    let file = Attaching { id, name: name.to_owned(), size, state, preview: Some(preview), _work: None };
    s.chat.attached.entry(draft.to_owned()).or_default().push(file);
}

fn link_args(s: &Shell, message_id: &str, index: usize, download: bool) -> Option<Map<String, Value>> {
    let mut args = super::team_args(s.chat.team.as_ref()?);
    args.insert("messageId".into(), Value::String(message_id.to_owned()));
    args.insert("attachmentIndex".into(), Value::from(index));
    if download {
        args.insert("download".into(), Value::Bool(true));
    }
    Some(args)
}

/// Opens a message's file in the browser: an image or PDF shows there, any other file downloads.
fn open(s: &mut Shell, message_id: &str, index: usize) {
    let (Some(room), Some(args)) = (&s.room, link_args(s, message_id, index, false)) else { return };
    room.call("messages.attachmentLink", args, |s, tx, answer| match answer {
        Ok(link) => match link["url"].as_str() {
            Some(url) => {
                let _ = tx.open_url(url);
            }
            None => s.chat.problem = Some("The room gave no link for that file.".into()),
        },
        Err(problem) => s.chat.problem = Some(problem),
    });
}

/// Asks where to save a message's file, and downloads it there.
fn download(message_id: &str, index: usize, name: &str, tx: &mut Tx) {
    let options = FileDialogOptions { title: "Download".into(), file_name: Some(name.to_owned()), ..FileDialogOptions::default() };
    let message = message_id.to_owned();
    tx.save_file(options, move |s: &mut Shell, chosen, _| match chosen {
        Ok(Some(path)) => save(s, &message, index, path),
        Ok(None) => {}
        Err(problem) => s.chat.problem = Some(problem.to_string()),
    });
}

fn save(s: &mut Shell, message_id: &str, index: usize, path: PathBuf) {
    let (Some(room), Some(args)) = (s.room.clone(), link_args(s, message_id, index, true)) else { return };
    let client = room.client();
    // Each download keeps its own handle, so starting another leaves this one going.
    let id = s.chat.next_out;
    s.chat.next_out += 1;
    let work = room.spawn(
        async move {
            let link = client.call("messages.attachmentLink", args).await.map_err(|e| e.to_string())?;
            let url = link["url"].as_str().ok_or("The room gave no link for that file.")?;
            let bytes = client.download(url).await.map_err(|e| e.to_string())?;
            std::fs::write(&path, bytes).map_err(|e| format!("Couldn't save {}: {e}", path.display()))
        },
        move |s, _, saved| {
            s.chat.downloads.remove(&id);
            if let Err(problem) = saved {
                s.chat.problem = Some(problem);
            }
        },
    );
    s.chat.downloads.insert(id, work);
}

/// A row that keeps the + button's place for a conversation that takes no files: a Pair.
pub(crate) fn no_plus() -> El {
    el().w(0.0).h(40.0)
}

/// The composer's + button: attaches a file to composer `draft`'s message.
pub(crate) fn plus(key: &str, draft: &str) -> El {
    let owner = draft.to_owned();
    el().key(format!("{key}/plus"))
        .role("button")
        .label("Attach a file")
        .help("Attach a file")
        .focusable(true)
        .size(40.0, 40.0)
        .center()
        .radius(20.0)
        .fill(color(RAISED))
        .hover_group()
        .hover_fill(color(HOVER))
        .on_press_tx(move |_: &mut Shell, tx: &mut Tx| choose(owner.clone(), tx))
        .child(icon(&icons::PLUS, 20.0).color(color(MUTED)).group_color(color(TEXT)))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::{Attaching, State, is_picture, near_view, picture_size, ready, size_label};

    #[test]
    fn pictures_are_known_by_their_extension() {
        assert!(is_picture("shot.PNG") && is_picture("a.b.jpeg") && is_picture("cat.webp") && is_picture("x.gif"));
        assert!(!is_picture("report.html") && !is_picture("logo.svg") && !is_picture("png"));
    }

    #[test]
    fn a_picture_keeps_its_shape_and_fits_its_box_without_growing() {
        assert_eq!(picture_size([720, 450]), (360.0, 225.0), "a wide screenshot fits the width");
        assert_eq!(picture_size([300, 900]), (80.0, 240.0), "a tall one fits the height");
        assert_eq!(picture_size([120, 80]), (120.0, 80.0), "a small one stays its own size");
    }

    #[test]
    fn only_messages_in_or_near_a_feed_have_their_pictures_fetched() {
        let feeds = HashMap::from([("chat/feed", [300.0, 100.0, 800.0, 600.0])]);
        assert!(near_view([320.0, 400.0, 700.0, 300.0], &feeds), "in view");
        assert!(near_view([320.0, -400.0, 700.0, 300.0], &feeds), "a screen above, about to scroll in");
        assert!(near_view([320.0, 1200.0, 700.0, 300.0], &feeds), "a screen below");
        assert!(!near_view([320.0, -2000.0, 700.0, 300.0], &feeds), "far up the history");
        assert!(!near_view([320.0, 3000.0, 700.0, 300.0], &feeds), "far down");
        assert!(!near_view([320.0, 400.0, 700.0, 300.0], &HashMap::new()), "no feed laid out yet");
    }

    #[test]
    fn sizes_read_as_people_say_them() {
        assert_eq!(size_label(820.0), "820 B");
        assert_eq!(size_label(14_000.0), "14 KB");
        assert_eq!(size_label(3_355_443.0), "3.2 MB");
        assert_eq!(size_label(48.0 * 1024.0 * 1024.0), "48 MB");
    }

    #[test]
    fn a_message_waits_for_its_files_to_finish_uploading() {
        let file = |id, state| Attaching { id, name: format!("f{id}.log"), size: 1, state, preview: None, _work: None };
        let ready_one = || State::Ready { upload_id: "u1".into(), storage_id: "s1".into() };
        assert_eq!(ready(&[file(1, ready_one()), file(2, State::Uploading)]), None);
        let sent = ready(&[file(1, ready_one()), file(2, State::Failed("too big".into()))]).expect("ready");
        assert_eq!(sent.len(), 1, "a refused file is left out");
        assert_eq!(sent[0]["name"], "f1.log");
        assert_eq!(sent[0]["uploadId"], "u1");
    }
}
