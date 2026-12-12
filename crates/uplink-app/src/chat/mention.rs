//! @-mentions in the composer: typing @ offers the people and agents who can read the place,
//! picking one writes `@Name`, and sending turns each name picked into the `<@memberId>` token
//! `messages.post` reads (lib/chat.ts, `encodeMentions`).

use std::collections::HashMap;

use rune::{Align, El, Key, KeyEvent, Side, TextEdit, Tx, col, row, text};

use crate::cat::{self, Cat, Eyes};
use crate::look::{BODY, CURRENT, HOVER, LINE, RAISED, TEXT, color, motion, press_row};
use crate::shell::Shell;

/// How many people the popover offers at once.
const SHOWN: usize = 6;
/// A name being written is at most this long; past it, the @ isn't a mention being written.
const LONGEST: usize = 40;

/// Someone who can be mentioned: their member id, name, and whether they're an agent.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Person {
    pub id: String,
    pub name: String,
    pub agent: bool,
}

/// The mention being written at the caret: where its `@` is in the text, and what follows it.
/// None with a selection, or when the `@` is part of a word, such as an address.
pub(crate) fn query(edit: &TextEdit) -> Option<(usize, &str)> {
    let (start, end) = edit.range();
    if start != end {
        return None;
    }
    let before = &edit.text[..end];
    let at = before.rfind('@')?;
    let written = &before[at + 1..];
    if written.chars().count() > LONGEST || written.contains(char::is_whitespace) || written.contains('@') {
        return None;
    }
    let prev = before[..at].chars().next_back();
    if prev.is_some_and(|c| !(c.is_whitespace() || "([{\"'".contains(c))) {
        return None;
    }
    Some((at, written))
}

/// The people whose names match what's written after the @, best first: a name that is it, then
/// names that start with it, names with a word that starts with it, and names that contain it.
pub(crate) fn matches(written: &str, people: &[Person]) -> Vec<Person> {
    let written = written.to_lowercase();
    let rank = |name: &str| {
        let name = name.to_lowercase();
        if name == written {
            Some(0)
        } else if name.starts_with(&written) {
            Some(1)
        } else if name.split(|c: char| !c.is_alphanumeric()).any(|word| word.starts_with(&written)) {
            Some(2)
        } else if name.contains(&written) {
            Some(3)
        } else {
            None
        }
    };
    let mut found: Vec<(u8, &Person)> = people.iter().filter_map(|p| rank(&p.name).map(|r| (r, p))).collect();
    found.sort_by(|(a, p), (b, q)| a.cmp(b).then_with(|| p.name.to_lowercase().cmp(&q.name.to_lowercase())));
    found.into_iter().take(SHOWN).map(|(_, p)| p.clone()).collect()
}

/// The body with each `@Name` of someone picked written as their `<@memberId>` token. A longer
/// name wins over one it starts with, and a name followed by more of a word isn't that name.
pub(crate) fn encode(body: &str, picked: &[(String, String)]) -> String {
    let mut picked: Vec<&(String, String)> = picked.iter().collect();
    picked.sort_by_key(|(_, name)| std::cmp::Reverse(name.len()));
    let mut out = String::with_capacity(body.len());
    let mut rest = body;
    while let Some(at) = rest.find('@') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let found = picked.iter().find(|(_, name)| {
            after.starts_with(name.as_str()) && after[name.len()..].chars().next().is_none_or(|c| !(c.is_alphanumeric() || c == '_'))
        });
        match found {
            Some((id, name)) => {
                out.push_str(&format!("<@{id}>"));
                rest = &after[name.len()..];
            }
            None => {
                out.push('@');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// A body to edit: each `<@memberId>` of someone with a name written as `@Name`, with who was
/// named, so saving writes the same tokens back. Other tokens stay as written.
pub(crate) fn decode(body: &str, names: &HashMap<String, String>) -> (String, Vec<(String, String)>) {
    let mut out = String::with_capacity(body.len());
    let mut picked: Vec<(String, String)> = Vec::new();
    let mut rest = body;
    while let Some(at) = rest.find("<@") {
        out.push_str(&rest[..at]);
        let token = &rest[at..];
        match crate::markdown::mention_token(token) {
            Some((id, false, len)) if names.contains_key(id) => {
                let name = &names[id];
                out.push('@');
                out.push_str(name);
                if !picked.iter().any(|(p, _)| p == id) {
                    picked.push((id.to_owned(), name.clone()));
                }
                rest = &token[len..];
            }
            _ => {
                out.push_str("<@");
                rest = &token[2..];
            }
        }
    }
    out.push_str(rest);
    (out, picked)
}

/// The composer a mention is being written in: its draft and key, the mention, and who matches.
pub(crate) struct Writing {
    pub draft: String,
    pub key: &'static str,
    pub at: usize,
    pub found: Vec<Person>,
}

/// The mention being written in the open thread's composer or the conversation's, whichever has
/// focus, with who matches it. None when nobody does, or Escape put it away.
pub(crate) fn writing(s: &Shell) -> Option<Writing> {
    let chat = &s.chat;
    let thread = chat.thread.as_ref().map(|t| (t.root.clone(), "thread/composer"));
    let open = chat.open.as_ref().filter(|_| chat.open_pair().is_none()).map(|o| (o.channel_id.clone(), "composer"));
    let (draft, key) = thread.into_iter().chain(open).find(|(draft, _)| chat.drafts.get(draft).is_some_and(|e| e.focused))?;
    let edit = chat.drafts.get(&draft)?;
    let (at, written) = query(edit)?;
    if chat.mention_hidden.as_ref() == Some(&(draft.clone(), at)) {
        return None;
    }
    let found = matches(written, &chat.mentionable());
    (!found.is_empty()).then_some(Writing { draft, key, at, found })
}

/// Writes the `found[i]` mention in place of what was written after the @, and keeps who it is
/// for sending.
pub(crate) fn pick(s: &mut Shell, i: usize) {
    let Some(Writing { draft, at, found, .. }) = writing(s) else { return };
    let Some(person) = found.get(i).cloned() else { return };
    let edit = s.chat.draft(&draft);
    let (_, caret) = edit.range();
    edit.set_selection(at, caret);
    edit.insert(&format!("@{} ", person.name));
    edit.focused = true;
    let picked = s.chat.picked.entry(draft).or_default();
    if !picked.iter().any(|(id, _)| *id == person.id) {
        picked.push((person.id, person.name));
    }
    s.chat.mention_pick = 0;
}

/// Up and Down move the pick, Return or Tab writes it, and Escape puts the popover away, while
/// it shows. Typing starts the pick again at the best match.
pub(crate) fn steer(s: &mut Shell, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(writing) = writing(s) else { return false };
    let shown = writing.found.len();
    match ev.key {
        Key::Down => s.chat.mention_pick = (s.chat.mention_pick.min(shown - 1) + 1) % shown,
        Key::Up => s.chat.mention_pick = (s.chat.mention_pick.min(shown - 1) + shown - 1) % shown,
        Key::Enter | Key::Tab if !ev.mods.shift => pick(s, s.chat.mention_pick.min(shown - 1)),
        Key::Escape => s.chat.mention_hidden = Some((writing.draft, writing.at)),
        _ => {
            s.chat.mention_pick = 0;
            return false;
        }
    }
    tx.instant();
    true
}

/// The people the popover offers over the composer a mention is being written in.
pub(crate) fn overlay(s: &Shell) -> Option<El> {
    let Writing { key, found, .. } = writing(s)?;
    let picked = s.chat.mention_pick.min(found.len() - 1);
    let rows = found.into_iter().enumerate().map(|(i, person)| {
        let face = if person.agent {
            cat::face(Cat::of(&person.id, &person.name), Eyes::Idle, 24.0)
        } else {
            super::face(&person.id, &person.name, 24.0)
        };
        let mut line = row()
            .key(format!("mention/{}", person.id))
            .role("option")
            .label(if person.agent { format!("{}, agent", person.name) } else { person.name.clone() })
            .w_full()
            .min_h(32.0)
            .px(8.0)
            .gap(10.0)
            .center_y()
            .radius(8.0)
            .hover_fill(color(HOVER))
            .on_press_tx(move |s: &mut Shell, tx: &mut Tx| {
                pick(s, i);
                tx.instant();
            })
            .child(face)
            .child(text(person.name.as_str()).font(BODY).color(color(TEXT)).grow(1.0).min_w(0.0).truncate().a11y_hidden());
        if person.agent {
            line = line.child(super::tag("Agent"));
        }
        if i == picked {
            line = line.fill(color(CURRENT));
        }
        press_row(line)
    });
    Some(
        col()
            .key("mention/list")
            .role("listbox")
            .label("People to mention")
            // A press on a row keeps the composer's field focused, so the pick lands in it.
            .preserve_focus_on_press(true)
            .w(300.0)
            .padding(6.0)
            .gap(2.0)
            .radius(12.0)
            .fill(color(RAISED))
            .border(1.0, color(LINE))
            .anchored_fit(format!("{key}/box"), Side::Top, Align::Start, 6.0)
            .transition(motion::popover(0.0))
            .transition_motion(motion::POP_IN, motion::POP_OUT)
            .children(rows),
    )
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use rune::TextEdit;

    use super::{Person, decode, encode, matches, query};

    fn at_end(text: &str) -> TextEdit {
        let mut edit = TextEdit::new(text);
        edit.set_caret(text.len());
        edit
    }

    fn people() -> Vec<Person> {
        let person = |id: &str, name: &str, agent| Person { id: id.into(), name: name.into(), agent };
        vec![
            person("mmaria0001", "Maria Lopez", false),
            person("mmarc00001", "Marc", false),
            person("mcodex0001", "Codex", true),
            person("mann000001", "Ann-Marie", false),
        ]
    }

    #[test]
    fn a_mention_is_being_written_after_an_at_that_starts_a_word() {
        assert_eq!(query(&at_end("hi @ma")), Some((3, "ma")));
        assert_eq!(query(&at_end("@")), Some((0, "")));
        assert_eq!(query(&at_end("(@co")), Some((1, "co")));
        assert_eq!(query(&at_end("mail me at a@b")), None, "an address isn't a mention");
        assert_eq!(query(&at_end("@maria lopez")), None, "a space ends it");
        let mut selected = TextEdit::new("@ma");
        selected.set_selection(0, 3);
        assert_eq!(query(&selected), None);
    }

    #[test]
    fn names_that_start_with_it_come_before_names_that_contain_it() {
        let names = |written| matches(written, &people()).into_iter().map(|p| p.name).collect::<Vec<_>>();
        assert_eq!(names("mar"), ["Marc", "Maria Lopez", "Ann-Marie"]);
        assert_eq!(names("lo"), ["Maria Lopez"], "a later word counts");
        assert_eq!(names("CODEX"), ["Codex"]);
        assert_eq!(names("dex"), ["Codex"]);
        assert!(names("zz").is_empty());
        assert_eq!(names("").len(), 4);
    }

    #[test]
    fn a_picked_name_is_sent_as_its_token() {
        let picked = vec![("mmarc00001".to_owned(), "Marc".to_owned()), ("mmaria0001".to_owned(), "Maria Lopez".to_owned())];
        assert_eq!(encode("@Maria Lopez and @Marc, look", &picked), "<@mmaria0001> and <@mmarc00001>, look");
        assert_eq!(encode("@Marcus isn't @Marc", &picked), "@Marcus isn't <@mmarc00001>");
        assert_eq!(encode("mail a@b.c", &picked), "mail a@b.c");
        assert_eq!(encode("@Codex", &picked), "@Codex", "only names picked become tokens");
    }

    #[test]
    fn a_message_to_edit_shows_names_and_saves_the_same_tokens() {
        let names = HashMap::from([("mmaria0001".to_owned(), "Maria Lopez".to_owned())]);
        let body = "<@mmaria0001> see <@run:rrun000001> and <@nobody0001>";
        let (text, picked) = decode(body, &names);
        assert_eq!(text, "@Maria Lopez see <@run:rrun000001> and <@nobody0001>");
        assert_eq!(picked, [("mmaria0001".to_owned(), "Maria Lopez".to_owned())]);
        assert_eq!(encode(&text, &picked), body);
    }
}
