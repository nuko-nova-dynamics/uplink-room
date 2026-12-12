//! The emoji picker: a popover with a search field and the common emoji in groups, for the
//! composer's Add an emoji and a message's Add a reaction.

use rune::{Align, El, ScrollSpec, TextEdit, Tx, col, row, text};

use crate::look::{FAINT, HOVER, MUTED, SECTION, SMALL, color, press_row};
use crate::pop;
use crate::shell::Shell;

/// A group of emoji with its heading, each emoji with the words it's found by.
pub(crate) struct Group {
    pub title: &'static str,
    pub emoji: &'static [(&'static str, &'static str)],
}

/// The emoji the picker offers, in the order it shows them.
pub(crate) const GROUPS: &[Group] = &[
    Group {
        title: "Smileys",
        emoji: &[
            ("😀", "grinning smile happy"), ("😃", "smiley happy joy"), ("😄", "smile happy laugh"), ("😁", "grin beaming"),
            ("😆", "laughing satisfied"), ("😅", "sweat smile relief"), ("😂", "joy tears laugh lol"), ("🤣", "rofl rolling laugh"),
            ("🙂", "slight smile"), ("🙃", "upside down"), ("😉", "wink"), ("😊", "blush smile happy"),
            ("😇", "innocent halo angel"), ("🥰", "love hearts adore"), ("😍", "heart eyes love"), ("🤩", "star struck wow"),
            ("😘", "kiss blow"), ("😋", "yum tasty"), ("😛", "tongue playful"), ("😜", "wink tongue crazy"),
            ("🤪", "zany crazy goofy"), ("🤔", "thinking hmm think"), ("🤨", "raised eyebrow skeptical"), ("😐", "neutral meh"),
            ("😑", "expressionless blank"), ("😶", "no mouth silent"), ("🙄", "eye roll rolling eyes"), ("😏", "smirk"),
            ("😬", "grimace awkward yikes"), ("😌", "relieved calm"), ("😴", "sleeping tired zzz"), ("🤤", "drool"),
            ("😷", "mask sick"), ("🤒", "sick thermometer ill"), ("🥵", "hot heat sweat"), ("🥶", "cold freezing"),
            ("🤯", "mind blown exploding head"), ("🥳", "party celebrate birthday"), ("😎", "cool sunglasses"), ("🤓", "nerd geek"),
            ("😕", "confused unsure"), ("😟", "worried concern"), ("😮", "open mouth surprised wow"), ("😲", "astonished shocked"),
            ("🥺", "pleading please puppy"), ("😢", "cry sad tear"), ("😭", "sob crying sad"), ("😱", "scream fear shocked"),
            ("😤", "triumph huff steam"), ("😡", "angry mad rage"), ("🤬", "cursing swearing angry"), ("💀", "skull dead dying"),
            ("🤖", "robot bot agent"), ("👻", "ghost boo"), ("👀", "eyes look watching"), ("🫡", "salute respect"),
        ],
    },
    Group {
        title: "Gestures",
        emoji: &[
            ("👍", "thumbs up yes approve like plus one +1"), ("👎", "thumbs down no dislike minus one -1"),
            ("👏", "clap applause bravo"), ("🙌", "raised hands hooray celebrate"), ("🙏", "pray please thanks thank you"),
            ("🤝", "handshake deal agree"), ("👋", "wave hello hi bye"), ("✋", "raised hand stop high five"),
            ("👌", "ok okay perfect"), ("✌️", "victory peace"), ("🤞", "crossed fingers luck hope"), ("🤙", "call me shaka"),
            ("👉", "point right"), ("👈", "point left"), ("👆", "point up"), ("👇", "point down"),
            ("☝️", "index up one"), ("💪", "muscle strong flex"), ("🫶", "heart hands love"), ("✍️", "writing write"),
            ("🤷", "shrug dunno whatever"), ("🤦", "facepalm"), ("🙋", "raising hand me question"), ("🙅", "no gesture nope"),
        ],
    },
    Group {
        title: "Hearts and symbols",
        emoji: &[
            ("❤️", "red heart love"), ("🧡", "orange heart"), ("💛", "yellow heart"), ("💚", "green heart"),
            ("💙", "blue heart"), ("💜", "purple heart"), ("🖤", "black heart"), ("🤍", "white heart"),
            ("💔", "broken heart"), ("💯", "hundred perfect 100 score"), ("✅", "check done yes complete tick"), ("❌", "cross no wrong x"),
            ("⚠️", "warning caution alert"), ("❓", "question"), ("❗", "exclamation important"), ("‼️", "double exclamation"),
            ("⭐", "star favorite"), ("✨", "sparkles shiny new magic"), ("🔥", "fire lit hot"), ("⚡", "zap lightning fast"),
            ("💥", "boom collision explode"), ("🎉", "tada party celebrate hooray"), ("🎊", "confetti celebrate"), ("🏆", "trophy win award"),
            ("🥇", "first gold medal"), ("🚩", "red flag"), ("🟢", "green circle go"), ("🔴", "red circle stop"),
            ("➕", "plus add"), ("➖", "minus remove"), ("♻️", "recycle"), ("🆗", "ok button"),
        ],
    },
    Group {
        title: "Work",
        emoji: &[
            ("🚀", "rocket ship launch deploy"), ("🐛", "bug insect"), ("🛠️", "tools fix build"), ("🔧", "wrench fix"),
            ("⚙️", "gear settings config"), ("🧪", "test tube experiment"), ("🔍", "search magnifier look"), ("🔒", "lock locked secure"),
            ("🔑", "key secret"), ("📌", "pin pushpin"), ("📎", "paperclip attach"), ("📝", "memo note write"),
            ("📄", "page document file"), ("📁", "folder files"), ("📊", "chart bar stats"), ("📈", "chart up growth"),
            ("📉", "chart down decline"), ("📅", "calendar date"), ("⏰", "alarm clock time"), ("⏳", "hourglass waiting"),
            ("💡", "bulb idea"), ("💬", "speech bubble comment"), ("📣", "megaphone announce"), ("🔔", "bell notification"),
            ("📦", "package box ship release"), ("🧹", "broom clean cleanup"), ("🗑️", "wastebasket trash delete"), ("💻", "laptop computer"),
            ("🖥️", "desktop computer monitor"), ("📱", "phone mobile"), ("☕", "coffee break"), ("🍕", "pizza food lunch"),
        ],
    },
    Group {
        title: "Nature",
        emoji: &[
            ("🐶", "dog puppy"), ("🐱", "cat kitten"), ("🦊", "fox"), ("🐻", "bear"),
            ("🐼", "panda"), ("🐸", "frog"), ("🐢", "turtle slow"), ("🐙", "octopus"),
            ("🦄", "unicorn"), ("🐝", "bee"), ("🌱", "seedling sprout grow"), ("🌲", "tree evergreen"),
            ("🌸", "blossom flower"), ("🌻", "sunflower"), ("🍀", "clover luck"), ("🌈", "rainbow"),
            ("☀️", "sun sunny"), ("🌙", "moon night"), ("☁️", "cloud"), ("🌊", "wave ocean sea"),
        ],
    },
];

/// The words the picker searches: lowercase, and an emoji's own words. Every word of the query
/// must start one of an emoji's words.
pub(crate) fn search(query: &str) -> Vec<&'static str> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    GROUPS
        .iter()
        .flat_map(|group| group.emoji.iter())
        .filter(|(_, names)| words.iter().all(|word| names.split(' ').any(|name| name.starts_with(word.as_str()))))
        .map(|(emoji, _)| *emoji)
        .collect()
}

/// Where a picked emoji goes.
#[derive(Clone)]
pub(crate) enum Target {
    /// Into a composer, by its draft's key. `key` is the composer's own key, which its emoji
    /// button's key starts with.
    Composer { draft: String, key: String },
    /// As your reaction to a message, from the button with key `anchor`.
    React { message_id: String, anchor: String },
}

/// The open picker: what it picks for, and what's searched.
pub(crate) struct Picker {
    pub target: Target,
    pub search: TextEdit,
}

impl Target {
    /// The key of the button the picker opens from.
    fn anchor(&self) -> String {
        match self {
            Target::Composer { key, .. } => format!("{key}/emoji"),
            Target::React { anchor, .. } => anchor.clone(),
        }
    }
}

/// Opens the picker for `target`, or closes it when it's open for the same place.
pub(crate) fn toggle(s: &mut Shell, target: Target) {
    if s.chat.picker.as_ref().is_some_and(|p| p.target.anchor() == target.anchor()) {
        s.chat.picker = None;
        return;
    }
    let mut search = TextEdit::new("");
    search.focused = true;
    s.chat.picker = Some(Picker { target, search });
}

fn close(s: &mut Shell) {
    s.chat.picker = None;
}

/// Puts `emoji` where the picker picks for, and closes it.
pub(crate) fn pick(s: &mut Shell, emoji: &str) {
    let Some(picker) = s.chat.picker.take() else { return };
    match picker.target {
        Target::Composer { draft, .. } => {
            let edit = s.chat.draft(&draft);
            edit.insert(emoji);
            edit.focused = true;
            s.chat.follow_mentions(&draft);
        }
        Target::React { message_id, .. } => super::react_with(s, &message_id, emoji),
    }
}

/// Return in the search field picks the first match.
fn pick_first(s: &mut Shell) {
    let Some(first) = s.chat.picker.as_ref().and_then(|p| search(&p.search.text).first().copied()) else { return };
    pick(s, first);
}

/// The picker's popover, while it's open.
pub(crate) fn overlay(s: &Shell) -> Option<[El; 2]> {
    let picker = s.chat.picker.as_ref()?;
    let label = match picker.target {
        Target::Composer { .. } => "Add an emoji",
        Target::React { .. } => "Add a reaction",
    };
    let field = pop::field(
        &picker.search,
        "emoji/search",
        "Search emoji",
        "Search emoji",
        |s: &mut Shell| &mut s.chat.picker.as_mut().expect("the picker is open").search,
        Some(pick_first),
    );
    let query = picker.search.text.trim();
    let mut grid = col().key("emoji/grid").w_full().h(264.0).gap(2.0).scroll(ScrollSpec { stick_bottom: false });
    if query.is_empty() {
        for group in GROUPS {
            grid = grid.child(text(group.title).font(SECTION).color(color(FAINT)).px(4.0).pt(6.0).pb(2.0));
            grid = grid.children(rows(group.emoji.iter().map(|(emoji, _)| *emoji)));
        }
    } else {
        let found = search(query);
        if found.is_empty() {
            grid = grid.child(text(format!("No emoji match \u{201c}{query}\u{201d}.")).key("emoji/none").font(SMALL).color(color(MUTED)).px(4.0).py(8.0));
        }
        grid = grid.children(rows(found.into_iter()));
    }
    let children = vec![row().w_full().px(2.0).pt(2.0).pb(6.0).child(field), grid];
    Some(pop::pop("emoji/picker", label, &picker.target.anchor(), Align::End, close, children))
}

/// The emoji in rows of eight, each a button that picks it.
fn rows(emoji: impl Iterator<Item = &'static str>) -> Vec<El> {
    let all: Vec<&'static str> = emoji.collect();
    all.chunks(8)
        .map(|chunk| {
            row().gap(2.0).children(chunk.iter().map(|emoji| {
                let picked = *emoji;
                let cell = row()
                    .key(format!("emoji/{emoji}"))
                    .role("button")
                    .label(*emoji)
                    .focusable(true)
                    .size(34.0, 34.0)
                    .center()
                    .radius(8.0)
                    .hover_fill(color(HOVER))
                    .on_press_tx(move |s: &mut Shell, tx: &mut Tx| {
                        pick(s, picked);
                        tx.instant();
                    })
                    .child(text(*emoji).font(crate::look::TITLE).a11y_hidden());
                press_row(cell)
            }))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{GROUPS, search};

    #[test]
    fn search_finds_emoji_by_the_start_of_their_words() {
        assert_eq!(search("thumbs").first(), Some(&"👍"));
        assert!(search("heart").contains(&"❤️"));
        assert!(search("HEART").contains(&"💙"), "case doesn't matter");
        assert_eq!(search("thumbs down"), ["👎"], "every word must match");
        assert!(search("zzzzz").is_empty());
        assert!(search("party").contains(&"🎉"));
    }

    #[test]
    fn an_empty_search_offers_every_emoji_once() {
        let all = search("  ");
        let count: usize = GROUPS.iter().map(|g| g.emoji.len()).sum();
        assert_eq!(all.len(), count);
        let mut unique = all.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), all.len(), "no emoji is offered twice");
    }
}
