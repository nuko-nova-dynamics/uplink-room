//! How much a channel tells you about: all messages, mentions only, or nothing
//! (channels.setNotify). A button in the channel's header opens the choice; the room's answer
//! keeps it, and banners, sounds, the sidebar's counts and the app icon's count follow it.

use rune::{Align, El, Tx, icon, row, text};
use serde_json::{Map, Value};

use crate::icons;
use crate::look::{BODY, HOVER, MUTED, SMALL, TEXT, color, pressable};
use crate::pop::{self, note, pop, title};
use crate::room::Answer;
use crate::shell::{Place, Shell};

/// The levels, in the order the choice lists them: the room's word, its name in the list, what it
/// does, and what the header's button says while it's set.
pub(crate) const LEVELS: [(&str, &str, &str, &str); 3] = [
    ("all", "All messages", "A banner and a sound for every new message.", "All messages"),
    ("mentions", "Mentions only", "Only when someone mentions you, @everyone, or replies to you.", "Mentions"),
    ("none", "Nothing", "No banners, sounds or unread counts. The sidebar marks it muted.", "Muted"),
];

/// The choice open for a channel, and why the room refused the last pick.
pub(crate) struct Picking {
    channel: String,
    problem: Option<String>,
}

/// The header's button for the open channel's level; None where the open place isn't a channel.
pub fn head_button(s: &Shell) -> Option<El> {
    if s.place != Place::Conversation {
        return None;
    }
    let (_, level) = s.chat.open_level()?;
    let shown = LEVELS.iter().find(|(word, ..)| *word == level).map_or("Mentions", |(.., shown)| *shown);
    let button = row()
        .key("notify/level")
        .role("button")
        .label(format!("Notifications, {shown}"))
        .focusable(true)
        .checked(s.notify.level.is_some())
        .h(28.0)
        .px(10.0)
        .gap(4.0)
        .center_y()
        .radius(99.0)
        .hover_group()
        .hover_fill(color(HOVER))
        .on_press(toggle)
        .child(text(shown).key("notify/level/said").font(SMALL).color(color(MUTED)).group_color(color(TEXT)).a11y_hidden())
        .child(icon(&icons::CHEVRON_DOWN, 14.0).color(color(MUTED)).group_color(color(TEXT)));
    Some(pressable(button, false))
}

fn toggle(s: &mut Shell) {
    s.notify.level = match (&s.notify.level, s.chat.open_level()) {
        (None, Some((channel, _))) => Some(Picking { channel: channel.to_owned(), problem: None }),
        _ => None,
    };
}

/// The choice, at the shell's root, while it's open over the channel it's for.
pub fn overlays(s: &Shell) -> Vec<El> {
    let (Some(picking), Some((channel, level))) = (&s.notify.level, s.chat.open_level()) else { return Vec::new() };
    if picking.channel != channel || s.place != Place::Conversation {
        return Vec::new();
    }
    let mut items = vec![title("Notify me about")];
    for (word, name, does, _) in LEVELS {
        let picked = word == level;
        let line = row()
            .key(format!("notify/level/{word}"))
            .role("radio")
            .label(name)
            .checked(picked)
            .focusable(true)
            .w_full()
            .px(8.0)
            .py(6.0)
            .gap(10.0)
            .radius(8.0)
            .hover_fill(color(HOVER))
            .on_press_tx(move |s: &mut Shell, tx: &mut Tx| set(s, tx, word))
            .child(
                rune::col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(text(name).font(BODY).color(color(TEXT)).a11y_hidden())
                    .child(text(does).font(SMALL).color(color(MUTED)).wrap().w_full()),
            )
            .child(rune::el().size(18.0, 18.0).center().children(picked.then(|| icon(&icons::CHECK, 18.0).color(color(TEXT)))));
        items.push(crate::look::press_row(line));
    }
    if let Some(problem) = &picking.problem {
        items.push(pop::rule());
        items.push(note("notify/level/problem", problem));
    }
    let channel = s.chat.channel_name(channel).unwrap_or("this channel");
    pop("notify/level/pop", &format!("Notifications for {channel}"), "notify/level", Align::End, |s| s.notify.level = None, items).into()
}

/// Sets the open channel to `level` at once, and puts it back if the room refuses.
fn set(s: &mut Shell, tx: &mut Tx, level: &'static str) {
    let Some(channel) = s.notify.level.as_ref().map(|p| p.channel.clone()) else { return };
    let Some(was) = s.chat.set_level(&channel, level) else { return };
    if was == level {
        s.notify.level = None;
        return;
    }
    let (Some(room), Some(team)) = (s.room.clone(), s.team_id().map(str::to_owned)) else {
        // Nothing to tell: the sample scenes and tests keep the pick.
        s.notify.level = None;
        return;
    };
    tx.instant();
    s.notify.level = None;
    let mut args = Map::new();
    args.insert("teamId".into(), Value::String(team));
    args.insert("channelId".into(), Value::String(channel.clone()));
    args.insert("level".into(), Value::String(level.to_owned()));
    room.call("channels.setNotify", args, move |s, tx, answer| refused(s, tx, &channel, &was, answer));
}

/// The room's answer to a pick: nothing more when it took it, else the level it had, with why.
fn refused(s: &mut Shell, tx: &mut Tx, channel: &str, was: &str, answer: Answer) {
    let Err(problem) = answer else { return };
    s.chat.set_level(channel, was);
    // Said in the choice, opened again, while the channel is still the one shown.
    if s.chat.open_level().is_some_and(|(open, _)| open == channel) {
        s.notify.level = Some(Picking { channel: channel.to_owned(), problem: Some(format!("Couldn't change it: {problem}")) });
        tx.animated();
    }
}

/// Opens the choice for the open channel, for headless renders.
pub fn show_sample(s: &mut Shell) {
    toggle(s);
}
