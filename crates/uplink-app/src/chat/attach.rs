//! Files in chat: the composer's + picks a file and uploads it (`messages.attachUrl`), the
//! message carries it (`messages.post` attachments), and a message shows each file it has, from
//! anyone or any agent, with Open and Download (`messages.attachmentLink`).

use std::path::PathBuf;

use rune::{El, FileDialogOptions, Tx, col, el, icon, row, text};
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

/// A file a message carries, as `messages.list` gives it.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Attachment {
    /// Its place on the message, which `messages.attachmentLink` takes.
    pub index: usize,
    pub name: String,
    #[serde(default)]
    pub size: f64,
}

/// A file picked in a composer: on its way up, ready to send, or refused.
pub(crate) struct Attaching {
    /// Names its chip, so removing one leaves the others where they are.
    pub id: u64,
    pub name: String,
    pub size: u64,
    pub state: State,
    /// Held so the upload goes on; dropping it stops the upload.
    pub _work: Option<Watch>,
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
    let size = std::fs::metadata(&path).map_or(0, |m| m.len());
    let id = s.chat.next_out;
    s.chat.next_out += 1;
    let files = s.chat.attached.entry(draft.to_owned()).or_default();
    if files.len() >= MOST {
        s.chat.problem = Some(format!("A message can have at most {MOST} files."));
        return;
    }
    let refused = if size > LARGEST { Some(format!("{name} is over 50 MB, the most the room takes.")) } else { None };
    files.push(Attaching { id, name: name.clone(), size, state: State::Uploading, _work: None });
    if let Some(problem) = refused {
        finish(s, draft, id, Err(problem));
        return;
    }
    let (Some(room), Some(team)) = (s.room.clone(), s.chat.team.clone()) else { return };
    let client = room.client();
    let owner = draft.to_owned();
    let work = room.spawn(
        async move {
            let bytes = std::fs::read(&path).map_err(|e| format!("Couldn't read {name}: {e}"))?;
            client.upload(bytes, &name, None, Some(&team), false).await.map_err(|e| e.to_string())
        },
        move |s, _, uploaded| finish(s, &owner, id, uploaded.map(|u| (u.upload_id, u.storage_id))),
    );
    if let Some(file) = s.chat.attached.get_mut(draft).and_then(|files| files.iter_mut().find(|f| f.id == id)) {
        file._work = Some(work);
    }
}

fn finish(s: &mut Shell, draft: &str, id: u64, uploaded: Result<(String, String), String>) {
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
        row()
            .key(chip_key.clone())
            .label(format!("{}, {said}", file.name))
            .max_w(320.0)
            .pl(10.0)
            .pr(4.0)
            .py(4.0)
            .gap(8.0)
            .center_y()
            .radius(10.0)
            .fill(color(RAISED))
            .border(1.0, color(LINE))
            .child(icon(&icons::PAPERCLIP, 16.0).color(color(MUTED)))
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

/// The files a message carries, under its words: each with its name and size, Open and Download.
/// `message_id` is None for one of yours still on its way, whose files can't be opened yet.
pub(crate) fn message_files(key: &str, message_id: Option<&str>, files: &[Attachment]) -> Option<El> {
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
        if let Some(message) = message_id {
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
        }
        line
    });
    Some(col().key(format!("{key}/files")).w_full().mt(6.0).gap(6.0).children(cards))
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
    use super::{Attaching, State, ready, size_label};

    #[test]
    fn sizes_read_as_people_say_them() {
        assert_eq!(size_label(820.0), "820 B");
        assert_eq!(size_label(14_000.0), "14 KB");
        assert_eq!(size_label(3_355_443.0), "3.2 MB");
        assert_eq!(size_label(48.0 * 1024.0 * 1024.0), "48 MB");
    }

    #[test]
    fn a_message_waits_for_its_files_to_finish_uploading() {
        let file = |id, state| Attaching { id, name: format!("f{id}.log"), size: 1, state, _work: None };
        let ready_one = || State::Ready { upload_id: "u1".into(), storage_id: "s1".into() };
        assert_eq!(ready(&[file(1, ready_one()), file(2, State::Uploading)]), None);
        let sent = ready(&[file(1, ready_one()), file(2, State::Failed("too big".into()))]).expect("ready");
        assert_eq!(sent.len(), 1, "a refused file is left out");
        assert_eq!(sent[0]["name"], "f1.log");
        assert_eq!(sent[0]["uploadId"], "u1");
    }
}
