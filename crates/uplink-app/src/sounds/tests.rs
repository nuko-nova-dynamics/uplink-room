use super::*;
use crate::shell::Shell;

fn unread(id: &str, kind: &str, unread: usize, mentions: usize, notify: &str) -> Unread {
    Unread {
        channel_id: id.into(),
        kind: kind.into(),
        unread,
        mentions,
        notify: Some(notify.into()),
    }
}

#[test]
fn a_new_message_chimes_and_the_strongest_sound_of_a_burst_wins() {
    let before = [
        unread("a", "channel", 0, 0, "all"),
        unread("b", "channel", 2, 0, "all"),
        unread("d", "direct", 0, 0, "all"),
    ];
    let message = [
        unread("a", "channel", 1, 0, "all"),
        unread("b", "channel", 2, 0, "all"),
        unread("d", "direct", 0, 0, "all"),
    ];
    assert_eq!(for_messages(&before, &message, None), Some(Sound::Message));
    let mention = [
        unread("a", "channel", 1, 0, "all"),
        unread("b", "channel", 3, 1, "all"),
        unread("d", "direct", 0, 0, "all"),
    ];
    assert_eq!(for_messages(&before, &mention, None), Some(Sound::Mention));
    let direct = [
        unread("a", "channel", 1, 0, "all"),
        unread("b", "channel", 3, 1, "all"),
        unread("d", "direct", 1, 0, "all"),
    ];
    assert_eq!(for_messages(&before, &direct, None), Some(Sound::Direct));
}

#[test]
fn reading_or_nothing_new_is_quiet() {
    let before = [unread("a", "channel", 3, 1, "all")];
    assert_eq!(for_messages(&before, &before, None), None);
    assert_eq!(
        for_messages(&before, &[unread("a", "channel", 0, 0, "all")], None),
        None
    );
}

#[test]
fn the_conversation_youre_looking_at_and_muted_ones_are_quiet() {
    let before = [
        unread("a", "channel", 0, 0, "all"),
        unread("m", "channel", 0, 0, "none"),
    ];
    let after = [
        unread("a", "channel", 1, 0, "all"),
        unread("m", "channel", 5, 2, "none"),
    ];
    assert_eq!(for_messages(&before, &after, Some("a")), None);
    assert_eq!(for_messages(&before, &after, None), Some(Sound::Message));
}

#[test]
fn mentions_only_chimes_for_a_mention_alone() {
    let before = [unread("a", "channel", 0, 0, "mentions")];
    assert_eq!(
        for_messages(&before, &[unread("a", "channel", 4, 0, "mentions")], None),
        None
    );
    assert_eq!(
        for_messages(&before, &[unread("a", "channel", 5, 1, "mentions")], None),
        Some(Sound::Mention)
    );
}

#[test]
fn a_direct_message_set_to_mentions_chimes_only_for_a_mention() {
    let before = [unread("d", "direct", 0, 0, "mentions")];
    assert_eq!(
        for_messages(&before, &[unread("d", "direct", 2, 0, "mentions")], None),
        None
    );
    assert_eq!(
        for_messages(&before, &[unread("d", "direct", 3, 1, "mentions")], None),
        Some(Sound::Mention)
    );
}

#[test]
fn a_new_conversation_with_a_message_chimes() {
    assert_eq!(
        for_messages(&[], &[unread("d", "direct", 1, 0, "all")], None),
        Some(Sound::Direct)
    );
}

fn rows(needs: &[&str], working: &[&str], done: &[&str]) -> Rows {
    let ids = |list: &[&str]| list.iter().map(|id| (*id).to_owned()).collect();
    Rows {
        needs_you: ids(needs),
        working: ids(working),
        done: ids(done),
    }
}

#[test]
fn the_inbox_chimes_when_something_needs_you_or_work_finishes() {
    let before = rows(&["a"], &["b"], &["c"]);
    assert_eq!(
        for_inbox(&before, &rows(&["a", "n"], &["b"], &["c"])),
        Some(Sound::NeedsYou)
    );
    assert_eq!(
        for_inbox(&before, &rows(&["a"], &[], &["b", "c"])),
        Some(Sound::Finished)
    );
    assert_eq!(
        for_inbox(&before, &rows(&[], &["b"], &["a", "c"])),
        Some(Sound::Finished)
    );
    // Done before you ever saw it working: an old row coming into view, not work finishing.
    assert_eq!(for_inbox(&before, &rows(&["a"], &["b"], &["c", "z"])), None);
    assert_eq!(for_inbox(&before, &before), None);
}

#[test]
fn others_coming_and_going_in_your_call_have_their_own_notes() {
    let ids = |list: &[&str]| list.iter().map(|id| (*id).to_owned()).collect::<Vec<_>>();
    assert_eq!(
        for_call(&ids(&["m"]), &ids(&["m", "n"])),
        Some(Sound::OtherJoined)
    );
    assert_eq!(
        for_call(&ids(&["m", "n"]), &ids(&["m"])),
        Some(Sound::OtherLeft)
    );
    assert_eq!(for_call(&ids(&["m"]), &ids(&["m"])), None);
}

#[test]
fn settings_turn_kinds_off_and_pause_all() {
    let mut s = Shell::default();
    play(&mut s, Sound::Message);
    assert_eq!(s.sounds.player.played, vec![Sound::Message]);
    change(&mut s, |p| p.set_kind(Kind::Messages, false));
    s.sounds.last.clear();
    play(&mut s, Sound::Message);
    play(&mut s, Sound::Mention);
    assert_eq!(s.sounds.player.played, vec![Sound::Message, Sound::Mention]);
    change(&mut s, |p| p.paused = true);
    play(&mut s, Sound::NeedsYou);
    assert_eq!(s.sounds.player.played.len(), 2);
    change(&mut s, |p| {
        p.paused = false;
        p.on = false;
    });
    play(&mut s, Sound::NeedsYou);
    assert_eq!(s.sounds.player.played.len(), 2);
}

#[test]
fn settings_are_kept_and_read_back() {
    let mut s = Shell::default();
    change(&mut s, |p| {
        p.volume = 0.3;
        p.set_kind(Kind::Sent, false);
    });
    s.sounds.prefs = None;
    load(&mut s);
    let prefs = s.sounds.prefs();
    assert_eq!(prefs.volume, 0.3);
    assert!(!prefs.kind_on(Kind::Sent));
    assert!(prefs.kind_on(Kind::Messages));
}

#[test]
fn a_burst_plays_once() {
    let mut s = Shell::default();
    for _ in 0..5 {
        play(&mut s, Sound::Message);
    }
    assert_eq!(s.sounds.player.played, vec![Sound::Message]);
}

#[test]
fn a_ring_loops_until_the_ask_is_answered_and_a_new_ask_rings_afresh() {
    let mut s = Shell::default();
    ring(&mut s, Some("ask-1".into()), false);
    assert!(s.sounds.player.playing(Sound::Ring));
    // The room says the same ask again: it keeps ringing, not starting over.
    ring(&mut s, Some("ask-1".into()), false);
    assert_eq!(s.sounds.player.played, vec![Sound::Ring]);
    answered(&mut s, "ask-1");
    assert!(!s.sounds.player.playing(Sound::Ring));
    ring(&mut s, Some("ask-1".into()), false);
    assert!(!s.sounds.player.playing(Sound::Ring));
    ring(&mut s, None, false);
    s.sounds.last.clear();
    ring(&mut s, Some("ask-2".into()), true);
    // In a call already, a new ask chimes once rather than ringing over it.
    assert!(!s.sounds.player.playing(Sound::Ring));
    assert_eq!(s.sounds.player.played.last(), Some(&Sound::Mention));
}

#[test]
fn turning_incoming_calls_off_stops_a_ring() {
    let mut s = Shell::default();
    ring(&mut s, Some("ask-1".into()), false);
    change(&mut s, |p| p.set_kind(Kind::Ring, false));
    assert!(!s.sounds.player.playing(Sound::Ring));
}

#[test]
fn every_sound_is_short_soft_and_ends_in_silence() {
    for sound in Sound::ALL {
        let pcm = synth::render(sound);
        let seconds = pcm.len() as f32 / synth::RATE as f32;
        assert!(
            seconds > 0.05 && seconds < 3.0,
            "{sound:?} lasts {seconds}s"
        );
        let peak = pcm.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(peak > 0.05 && peak < 0.6, "{sound:?} peaks at {peak}");
        assert_eq!(
            *pcm.last().unwrap_or(&1.0),
            0.0,
            "{sound:?} ends with a click"
        );
        assert!(pcm.iter().all(|s| s.is_finite()));
    }
}

#[test]
fn joining_another_call_stops_the_ring_of_an_ask_still_waiting() {
    let mut s = Shell::default();
    change(&mut s, |p| p.follow_system = false);
    ring(&mut s, Some("ask-1".into()), false);
    assert!(s.sounds.player.playing(Sound::Ring));
    // You joined another call: the ask still waits, and stops ringing over the call.
    ring(&mut s, Some("ask-1".into()), true);
    assert!(!s.sounds.player.playing(Sound::Ring));
    assert_eq!(s.sounds.player.played, vec![Sound::Ring]);
}

#[test]
fn a_ring_stops_while_quiet_is_asked_for_and_comes_back_after() {
    let mut s = Shell::default();
    change(&mut s, |p| p.follow_system = false);
    ring(&mut s, Some("ask-1".into()), false);
    let start = Instant::now();
    let mut prefs = s.sounds.prefs();
    prefs.paused = true;
    s.sounds.prefs = Some(prefs.clone());
    s.sounds.ring_now(start);
    assert!(!s.sounds.player.playing(Sound::Ring));
    prefs.paused = false;
    s.sounds.prefs = Some(prefs);
    s.sounds.ring_now(start);
    assert!(s.sounds.player.playing(Sound::Ring));
    s.sounds.ring_now(start + RING_FOR);
    assert!(!s.sounds.player.playing(Sound::Ring), "an unanswered ring ends");
}
