use std::time::{Duration, Instant};

use rune::{Env, Runtime};
use serde_json::{Value, json};

use super::*;
use crate::shell::{Place as ShellPlace, view};
use crate::sounds::Unread;
use crate::{chat, sample};

fn alert(seq: f64, channel: &str, kind: &str, reason: &str, preview: &str) -> Value {
    let label = if kind == "direct" { "Maria".to_owned() } else { format!("#{channel}") };
    json!({
        "messageId": format!("msg-{seq}"),
        "channelId": channel,
        "channel": { "kind": kind, "label": label },
        "author": { "memberId": "mmaria0001", "name": "Maria", "kind": "person" },
        "reason": reason,
        "preview": preview,
        "at": 0,
        "seq": seq,
    })
}

fn parsed(value: Value) -> Alert {
    serde_json::from_value(value).expect("an alert")
}

/// The sample team with its channels, the window behind another app, and the system's quiet
/// left out so the test doesn't hang on what this computer says.
fn shell() -> Shell {
    let mut s = Shell::default();
    s.teams = sample::teams(&["Nuko Nova"]);
    chat::show_sample_channels(&mut s);
    crate::sounds::change(&mut s, |p| p.follow_system = false);
    s.people.window_focus(false);
    s
}

/// The room's first list, which is what was waiting, then `alerts` as its next.
fn after_first(s: &mut Shell, alerts: Vec<Value>) {
    arrived(s, "team-0", Ok(json!([alert(1.0, "ch-general", "channel", "all", "Old news")])));
    arrived(s, "team-0", Ok(Value::Array(alerts)));
}

#[test]
fn banners_need_them_on_a_window_in_the_background_and_no_quiet() {
    let on = Prefs::default();
    assert!(may_show(&on, false, false));
    assert!(!may_show(&on, true, false));
    assert!(!may_show(&on, false, true));
    assert!(!may_show(&Prefs { banners: false, ..on }, false, false));
}

#[test]
fn a_channels_level_lets_through_what_the_room_would() {
    assert!(level_allows(Some("all"), "all"));
    assert!(level_allows(Some("mentions"), "mention"));
    assert!(level_allows(Some("mentions"), "reply"));
    assert!(level_allows(Some("mentions"), "everyone"));
    assert!(!level_allows(Some("mentions"), "all"));
    assert!(!level_allows(Some("mentions"), "direct"));
    assert!(!level_allows(Some("none"), "mention"));
    assert!(level_allows(None, "all"));
    let alerts = vec![
        parsed(alert(2.0, "ch-general", "channel", "all", "a")),
        parsed(alert(3.0, "ch-website", "channel", "mention", "b")),
        parsed(alert(4.0, "ch-reef", "channel", "all", "c")),
        parsed(alert(5.0, "ch-maria", "direct", "direct", "d")),
    ];
    let levels = |id: &str| match id {
        "ch-general" => Some("mentions"),
        "ch-website" => Some("none"),
        _ => Some("all"),
    };
    let kept: Vec<String> = allowed(alerts, levels, Some("ch-reef")).into_iter().map(|a| a.channel_id).collect();
    assert_eq!(kept, ["ch-maria"]);
}

#[test]
fn a_banner_says_who_where_and_what_or_only_who_and_where() {
    let one = parsed(alert(2.0, "design", "channel", "mention", "  Can you look\nat the tiles?  "));
    assert_eq!(words(&one, 1, true), ("Maria in #design".to_owned(), "Can you look at the tiles?".to_owned()));
    assert_eq!(words(&one, 1, false), ("Maria in #design".to_owned(), "Mentioned you".to_owned()));
    let direct = parsed(alert(3.0, "ch-maria", "direct", "direct", ""));
    assert_eq!(words(&direct, 1, true), ("Maria".to_owned(), "Sent you a message".to_owned()));
    let mut run = alert(4.0, "ch-maria", "direct", "direct", "Done");
    run["asRun"] = json!({ "runId": "r1", "label": "Claude Code (Maria)" });
    assert_eq!(words(&parsed(run), 2, true), ("2 new messages".to_owned(), "Claude Code (Maria): Done".to_owned()));
    let long = parsed(alert(5.0, "ch-maria", "direct", "direct", &"word ".repeat(100)));
    let (_, body) = words(&long, 1, true);
    assert!(body.ends_with('\u{2026}') && body.chars().count() <= SHOWN + 1, "{body}");
}

#[test]
fn the_first_list_is_what_was_waiting_and_shows_nothing() {
    let mut s = shell();
    arrived(&mut s, "team-0", Ok(json!([alert(1.0, "ch-maria", "direct", "direct", "Hi")])));
    assert!(s.notify.posted.is_empty());
    arrived(&mut s, "team-0", Ok(json!([alert(1.0, "ch-maria", "direct", "direct", "Hi")])));
    assert!(s.notify.posted.is_empty());
}

#[test]
fn a_new_direct_message_in_the_background_shows_a_banner_that_opens_it() {
    let mut s = shell();
    after_first(&mut s, vec![alert(2.0, "ch-maria", "direct", "direct", "Are the tiles in?"), alert(1.0, "ch-general", "channel", "all", "Old news")]);
    let banner = s.notify.posted.last().expect("a banner").clone();
    assert_eq!((banner.title.as_str(), banner.body.as_str()), ("Maria", "Are the tiles in?"));
    assert_eq!((banner.team.as_str(), banner.channel.as_str()), ("team-0", "ch-maria"));
    clicked(&mut s, banner.team, banner.channel);
    assert_eq!(s.place, ShellPlace::Conversation);
    assert_eq!(s.chat.open_id(), Some("ch-maria"));
}

#[test]
fn no_banner_while_the_window_has_the_focus_sounds_are_paused_or_banners_are_off() {
    let new = || vec![alert(2.0, "ch-maria", "direct", "direct", "Hi")];
    let mut s = shell();
    s.people.window_focus(true);
    after_first(&mut s, new());
    assert!(s.notify.posted.is_empty());
    let mut s = shell();
    crate::sounds::change(&mut s, |p| p.paused = true);
    after_first(&mut s, new());
    assert!(s.notify.posted.is_empty());
    let mut s = shell();
    change(&mut s, |p| p.banners = false);
    after_first(&mut s, new());
    assert!(s.notify.posted.is_empty());
}

#[test]
fn a_muted_channel_shows_no_banner_even_for_an_alert_written_before() {
    let mut s = shell();
    // ch-website is set to nothing in the sample.
    after_first(&mut s, vec![alert(2.0, "ch-website", "channel", "mention", "Ping")]);
    assert!(s.notify.posted.is_empty());
}

#[test]
fn hidden_text_keeps_the_words_out_of_the_banner() {
    let mut s = shell();
    change(&mut s, |p| p.show_text = false);
    after_first(&mut s, vec![alert(2.0, "ch-maria", "direct", "direct", "The door code is 4512")]);
    let banner = s.notify.posted.last().expect("a banner");
    assert_eq!(banner.body, "Sent you a message");
}

#[test]
fn a_burst_is_one_banner_that_counts_it() {
    let mut s = shell();
    after_first(&mut s, vec![alert(2.0, "ch-maria", "direct", "direct", "One")]);
    let first = s.notify.posted.last().expect("a banner").id.clone();
    arrived(&mut s, "team-0", Ok(json!([alert(3.0, "ch-maria", "direct", "direct", "Two"), alert(2.0, "ch-maria", "direct", "direct", "One")])));
    let second = s.notify.posted.last().expect("a banner");
    assert_eq!(second.id, first, "the same banner, replaced");
    assert_eq!(second.title, "2 new messages");
    assert_eq!(second.body, "Maria: Two");
    // Once the burst is over, the next message has a banner of its own.
    let later = Instant::now() + BURST + Duration::from_millis(10);
    show(&mut s, "team-0", vec![parsed(alert(4.0, "ch-maria", "direct", "direct", "Three"))], true, later);
    let third = s.notify.posted.last().expect("a banner");
    assert_ne!(third.id, first);
    assert_eq!(third.title, "Maria");
}

#[test]
fn a_long_burst_counts_every_message_and_keeps_only_the_count() {
    let mut s = shell();
    let start = Instant::now();
    for i in 0..40u32 {
        let at = start + Duration::from_secs(u64::from(i));
        show(&mut s, "team-0", vec![parsed(alert(f64::from(i) + 2.0, "ch-maria", "direct", "direct", "More"))], true, at);
    }
    let banner = s.notify.posted.last().expect("a banner");
    assert_eq!(banner.title, "40 new messages");
    assert_eq!(s.notify.burst.as_ref().map(|b| b.count), Some(40));
}

/// `n` direct messages from Maria, from seq `from` on, newest first as the room lists them.
fn many(from: u32, n: u32) -> Vec<Value> {
    (from..from + n).rev().map(|seq| alert(f64::from(seq), "ch-maria", "direct", "direct", &format!("Message {seq}"))).collect()
}

#[test]
fn a_list_that_doesnt_reach_back_to_what_was_handled_may_have_left_some_out() {
    let alerts: Vec<Alert> = many(2, 20).into_iter().map(parsed).collect();
    assert!(!holds_all_since(&alerts, 1.0));
    assert!(holds_all_since(&alerts, 2.0));
    assert!(holds_all_since(&alerts, 30.0));
}

#[test]
fn more_messages_than_a_list_holds_are_paged_and_all_counted() {
    let mut s = shell();
    arrived(&mut s, "team-0", Ok(json!([alert(1.0, "ch-general", "channel", "all", "Old news")])));
    // 30 came while the app was away; the room's list holds the newest 20, from seq 12. The
    // app asks for the rest a page at a time, and meanwhile the room's next list waits.
    let latest: Vec<Alert> = many(12, 20).into_iter().map(parsed).collect();
    s.notify.seen[0].catching_up = Some(latest);
    arrived(&mut s, "team-0", Ok(Value::Array(many(13, 20))));
    assert!(s.notify.posted.is_empty(), "nothing shows until the pages are in");
    let paged: Vec<Alert> = many(2, 30).into_iter().rev().map(parsed).collect();
    caught_up(&mut s, "team-0", Ok(paged));
    let banner = s.notify.posted.last().expect("a banner");
    assert_eq!(banner.title, "31 new messages", "the 30 paged, and the one the next list brought");
    assert_eq!(banner.body, "Maria: Message 32");
    assert_eq!(s.notify.seen[0].seq, 32.0);
}

#[test]
fn when_the_pages_cant_be_had_the_list_shows_what_it_holds() {
    let mut s = shell();
    arrived(&mut s, "team-0", Ok(json!([alert(1.0, "ch-general", "channel", "all", "Old news")])));
    s.notify.seen[0].catching_up = Some(many(12, 20).into_iter().map(parsed).collect());
    caught_up(&mut s, "team-0", Err("offline".into()));
    assert_eq!(s.notify.posted.last().map(|b| b.title.as_str()), Some("20 new messages"));
    assert_eq!(s.notify.seen[0].seq, 31.0);
}

fn unread(kind: &str, unread: usize, mentions: usize, notify: Option<&str>) -> Unread {
    Unread { channel_id: format!("{kind}-{unread}-{mentions}"), kind: kind.into(), unread, mentions, notify: notify.map(str::to_owned) }
}

#[test]
fn the_icon_counts_direct_messages_and_what_each_channels_level_lets_through() {
    let counts = [
        unread("direct", 3, 0, Some("all")),
        unread("channel", 7, 1, Some("mentions")),
        unread("channel", 4, 0, Some("all")),
        unread("channel", 9, 2, Some("none")),
        unread("direct", 5, 1, Some("mentions")),
        unread("pair", 2, 0, None),
        unread("channel", 6, 1, None),
    ];
    assert_eq!(badge_count(&counts), 3 + 1 + 4 + 1 + 2 + 1);
    assert_eq!(badge_count(&[]), 0);
}

#[test]
fn the_icon_count_follows_the_sidebar() {
    let mut rt = Runtime::new(shell(), view, (1920.0, 1080.0), Env::new(true, 1.0));
    rt.update(|s, tx| {
        poll(s, tx);
    });
    // Maria's two unread, and general's four (set to all messages); muted website's two don't.
    assert_eq!(rt.state.notify.badge, Some(2 + 4));
    rt.update(|s, tx| {
        s.chat.set_level("ch-general", "mentions");
        poll(s, tx);
    });
    assert_eq!(rt.state.notify.badge, Some(2));
}

#[test]
fn the_icon_counts_your_pairs_too() {
    let mut rt = Runtime::new(shell(), view, (1920.0, 1080.0), Env::new(true, 1.0));
    rt.update(|s, tx| {
        crate::pairs::show_sample(s);
        poll(s, tx);
    });
    // The sidebar's six, and the sample Pair with Ana's two.
    assert_eq!(rt.state.notify.badge, Some(2 + 4 + 2));
}

fn settle(rt: &mut Runtime<Shell>) {
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
}

#[test]
fn a_channels_header_sets_its_level_and_the_sidebar_marks_it_muted() {
    let mut state = shell();
    chat::show_sample(&mut state, "ch-reef");
    let mut rt = Runtime::new(state, view, (1920.0, 1080.0), Env::new(true, 1.0));
    settle(&mut rt);
    let label = |rt: &Runtime<Shell>, key: &str| rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).and_then(|e| e.label).unwrap_or_default();
    assert_eq!(label(&rt, "notify/level"), "Notifications, All messages");
    assert!(rt.presented("channel/ch-reef/muted").is_none());
    rt.click("notify/level");
    settle(&mut rt);
    assert!(rt.presented("notify/level/pop").is_some());
    for (word, ..) in LEVELS {
        assert!(rt.presented(&format!("notify/level/{word}")).is_some(), "{word}");
    }
    rt.click("notify/level/none");
    settle(&mut rt);
    assert!(rt.presented("notify/level/pop").is_none());
    assert_eq!(rt.state.chat.level("ch-reef"), Some("none"));
    assert_eq!(label(&rt, "notify/level"), "Notifications, Muted");
    assert!(rt.presented("channel/ch-reef/muted").is_some());
    assert!(label(&rt, "channel/ch-reef").ends_with(", muted"));
    // Banners and sounds follow it at once.
    assert!(!level_allows(rt.state.chat.level("ch-reef"), "mention"));
}

#[test]
fn a_direct_message_has_no_level_button() {
    let mut state = shell();
    chat::show_sample(&mut state, "ch-maria");
    let mut rt = Runtime::new(state, view, (1920.0, 1080.0), Env::new(true, 1.0));
    settle(&mut rt);
    assert!(rt.presented("notify/level").is_none());
}

#[test]
fn signing_out_keeps_what_the_window_set_and_the_last_count_so_the_next_frame_clears_it() {
    let mut rt = Runtime::new(shell(), view, (1920.0, 1080.0), Env::new(true, 1.0));
    rt.update(|s, tx| {
        poll(s, tx);
        s.notify.permission = Some(rune_notify::Permission::Denied);
        s.forget_account();
    });
    assert_eq!(rt.state.notify.badge, Some(2 + 4), "the count last set stays known, so it can be cleared");
    assert_eq!(rt.state.notify.permission, Some(rune_notify::Permission::Denied));
    rt.update(|s, tx| {
        poll(s, tx);
    });
    assert_eq!(rt.state.notify.badge, Some(0), "signed out, the icon shows no count");
}
