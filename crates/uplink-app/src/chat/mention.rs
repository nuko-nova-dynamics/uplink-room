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

/// The mentions written in a field: where each `@Name` starts and whom it names, kept in step
/// with the field's text as it changes. Each keeps its own member, so two people who share a name
/// each get their own token, and editing a message keeps who it named.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Mentions {
    /// The text the places below are in.
    text: String,
    /// Each mention, by where its `@` is, in order.
    named: Vec<Named>,
}

#[derive(Clone, Debug, PartialEq)]
struct Named {
    at: usize,
    id: String,
    name: String,
}

impl Named {
    /// Where its `@Name` ends.
    fn end(&self) -> usize {
        self.at + 1 + self.name.len()
    }
}

impl Mentions {
    /// Moves each mention along with the change from the text they were in to `now`: one before
    /// the change stays, one after it moves by what the change added or took, and one the change
    /// touched goes. Called on every change of the field, so each is one edit; `caret`, where the
    /// field's caret is after it, says where the change ends when what's around it repeats (taking
    /// "@Sam and " from "@Sam and @Sam" isn't taking " and @Sam").
    pub(crate) fn follow(&mut self, now: &str, caret: Option<usize>) {
        if self.text == now {
            return;
        }
        let was = std::mem::replace(&mut self.text, now.to_owned());
        let caret = caret.filter(|&c| now.is_char_boundary(c));
        let same_start: usize = was.chars().zip(now.chars()).take_while(|(a, b)| a == b).map(|(c, _)| c.len_utf8()).sum();
        let same_start = caret.map_or(same_start, |c| same_start.min(c));
        let room = (was.len().min(now.len()) - same_start).min(caret.map_or(usize::MAX, |c| now.len() - c));
        let mut same_end = 0;
        for (a, b) in was[same_start..].chars().rev().zip(now[same_start..].chars().rev()) {
            if a != b || same_end + a.len_utf8() > room {
                break;
            }
            same_end += a.len_utf8();
        }
        let (changed_end, grew) = (was.len() - same_end, now.len() as isize - was.len() as isize);
        self.named.retain_mut(|n| {
            if n.end() <= same_start {
                true
            } else if n.at >= changed_end {
                n.at = n.at.wrapping_add_signed(grew);
                true
            } else {
                false
            }
        });
        let text = &self.text;
        self.named.retain(|n| text.get(n.at..).is_some_and(|rest| rest.strip_prefix('@').is_some_and(|r| r.starts_with(&n.name))));
    }

    /// Adds a mention of `id` as `@name` written at `at` in `now`.
    pub(crate) fn add(&mut self, now: &str, at: usize, id: &str, name: &str) {
        self.follow(now, None);
        if !now.get(at..).is_some_and(|rest| rest.strip_prefix('@').is_some_and(|r| r.starts_with(name))) {
            return;
        }
        // A pick over a mention already there (picking Sam again right after "@Sam") takes its place.
        let end = at + 1 + name.len();
        self.named.retain(|n| n.end() <= at || n.at >= end);
        let place = self.named.partition_point(|n| n.at < at);
        self.named.insert(place, Named { at, id: id.to_owned(), name: name.to_owned() });
    }

    /// The mentions of `self` and then, after `between`, those of `after`, in their texts joined.
    pub(crate) fn then(mut self, between: &str, after: Mentions) -> Mentions {
        let shift = self.text.len() + between.len();
        self.text.push_str(between);
        self.text.push_str(&after.text);
        self.named.extend(after.named.into_iter().map(|n| Named { at: n.at + shift, ..n }));
        self
    }
}

/// The body with each `@Name` of someone picked written as their `<@memberId>` token: each
/// mention as `mentions` has it where it's written, so two people of one name each get their own.
/// A name followed by more of a word (`@Marcus` after picking Marc) isn't that name.
pub(crate) fn encode(body: &str, mentions: &Mentions) -> String {
    let mut mentions = mentions.clone();
    mentions.follow(body, None);
    let mut out = String::with_capacity(body.len());
    let mut from = 0;
    for n in &mentions.named {
        let end = n.end();
        // Mentions never overlap, but a body is sent as written rather than risk a bad slice.
        if n.at < from || body[end..].chars().next().is_some_and(|c| c.is_alphanumeric() || c == '_') {
            continue;
        }
        out.push_str(&body[from..n.at]);
        out.push_str(&format!("<@{}>", n.id));
        from = end;
    }
    out.push_str(&body[from..]);
    out
}

/// A body to edit: each `<@memberId>` of someone with a name written as `@Name`, with where each
/// is and whom it names, so saving writes the same tokens back. Other tokens stay as written.
pub(crate) fn decode(body: &str, names: &HashMap<String, String>) -> (String, Mentions) {
    let mut out = String::with_capacity(body.len());
    let mut named = Vec::new();
    let mut rest = body;
    while let Some(at) = rest.find("<@") {
        out.push_str(&rest[..at]);
        let token = &rest[at..];
        match crate::markdown::mention_token(token) {
            Some((id, false, len)) if names.contains_key(id) => {
                let name = &names[id];
                named.push(Named { at: out.len(), id: id.to_owned(), name: name.clone() });
                out.push('@');
                out.push_str(name);
                rest = &token[len..];
            }
            _ => {
                out.push_str("<@");
                rest = &token[2..];
            }
        }
    }
    out.push_str(rest);
    let mentions = Mentions { text: out.clone(), named };
    (out, mentions)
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
    // Escape hid it for this name: it stays hidden while you go on typing it, and comes back
    // once you delete back past what you'd written and type again.
    if let Some((hid_draft, hid_at, hid_written)) = &chat.mention_hidden
        && *hid_draft == draft
        && *hid_at == at
        && written.starts_with(hid_written.as_str())
        && !written.is_empty()
    {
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
    s.chat.follow_mentions(&draft);
    let edit = s.chat.draft(&draft);
    let (_, caret) = edit.range();
    edit.set_selection(at, caret);
    edit.insert(&format!("@{} ", person.name));
    edit.focused = true;
    let now = edit.text.clone();
    s.chat.follow_mentions(&draft);
    s.chat.picked.entry(draft).or_default().add(&now, at, &person.id, &person.name);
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
        Key::Escape => {
            let written = s.chat.drafts.get(&writing.draft).and_then(query).map(|(_, w)| w.to_owned()).unwrap_or_default();
            s.chat.mention_hidden = Some((writing.draft, writing.at, written));
        }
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

    use super::{Mentions, Person, decode, encode, matches, query};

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

    /// The mentions of `text` picked at each `(at, id, name)`.
    fn picked(text: &str, at: &[(usize, &str, &str)]) -> Mentions {
        let mut mentions = Mentions::default();
        for (at, id, name) in at {
            mentions.add(text, *at, id, name);
        }
        mentions
    }

    #[test]
    fn a_picked_name_is_sent_as_its_token() {
        let text = "@Maria Lopez and @Marc, look";
        let mentions = picked(text, &[(0, "mmaria0001", "Maria Lopez"), (17, "mmarc00001", "Marc")]);
        assert_eq!(encode(text, &mentions), "<@mmaria0001> and <@mmarc00001>, look");
        let marc = picked("@Marc", &[(0, "mmarc00001", "Marc")]);
        assert_eq!(encode("@Marcus", &marc), "@Marcus", "more of a word isn't the name picked");
        assert_eq!(encode("mail a@b.c", &Mentions::default()), "mail a@b.c");
        assert_eq!(encode("@Codex", &marc), "@Codex", "only names picked become tokens");
    }

    #[test]
    fn two_people_with_one_name_each_get_their_own_token() {
        let text = "@Sam and @Sam";
        let mut mentions = picked(text, &[(0, "msam00001", "Sam"), (9, "msam00002", "Sam")]);
        assert_eq!(encode(text, &mentions), "<@msam00001> and <@msam00002>");
        // Taking out the first keeps the second's own.
        mentions.follow("@Sam", Some(0));
        assert_eq!(encode("@Sam", &mentions), "<@msam00002>");
        // Writing inside a mention makes it words; writing around it moves it along.
        let mut around = picked("hi @Sam", &[(3, "msam00002", "Sam")]);
        around.follow("oh hi @Sam", Some(3));
        around.follow("oh hi @Sam!", Some(11));
        assert_eq!(encode("oh hi @Sam!", &around), "oh hi <@msam00002>!");
        around.follow("oh hi @Sxam!", Some(8));
        assert_eq!(encode("oh hi @Sxam!", &around), "oh hi @Sxam!");
    }

    #[test]
    fn picking_a_name_again_over_its_mention_keeps_one_and_sends() {
        let mut mentions = picked("@Sam", &[(0, "msam00001", "Sam")]);
        mentions.add("@Sam ", 0, "msam00002", "Sam");
        assert_eq!(encode("@Sam ", &mentions), "<@msam00002> ");
    }

    #[test]
    fn a_message_to_edit_shows_names_and_saves_the_same_tokens() {
        let names = HashMap::from([("mmaria0001".to_owned(), "Maria Lopez".to_owned())]);
        let body = "<@mmaria0001> see <@run:rrun000001> and <@nobody0001>";
        let (text, mentions) = decode(body, &names);
        assert_eq!(text, "@Maria Lopez see <@run:rrun000001> and <@nobody0001>");
        assert_eq!(encode(&text, &mentions), body);
    }

    #[test]
    fn editing_a_message_keeps_who_each_mention_names() {
        let names = HashMap::from([("msam00001".to_owned(), "Sam".to_owned()), ("msam00002".to_owned(), "Sam".to_owned())]);
        let body = "<@msam00002> and <@msam00001>, ready?";
        let (text, mut mentions) = decode(body, &names);
        assert_eq!(text, "@Sam and @Sam, ready?");
        let edited = "So @Sam and @Sam, ready?";
        mentions.follow(edited, Some(3));
        assert_eq!(encode(edited, &mentions), "So <@msam00002> and <@msam00001>, ready?");
    }

    #[test]
    fn a_refused_message_goes_back_before_what_was_written_since_with_both_s_mentions() {
        let names = HashMap::from([("msam00001".to_owned(), "Sam".to_owned())]);
        let (text, back) = decode("hi <@msam00001>", &names);
        let since = picked("and @Sam", &[(4, "msam00002", "Sam")]);
        let joined = format!("{text}\n{}", "and @Sam");
        assert_eq!(encode(&joined, &back.then("\n", since)), "hi <@msam00001>\nand <@msam00002>");
    }
}
