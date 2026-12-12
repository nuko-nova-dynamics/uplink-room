//! Settings, Sounds: whether the app plays sounds, how loud, which kinds, and quiet while the
//! system's Focus or Do Not Disturb is on (docs/sounds.md). Kept on this computer.

use rune::{El, row, text};

use super::{block, check, hint, label, on_off, page, panel};
use crate::icons;
use crate::look::{BODY, MUTED, color};
use crate::shell::{Shell, icon_button};
use crate::sounds::{self, Kind, Sound};

/// What the system's quiet is called where the app runs.
const SYSTEM_QUIET: &str = if cfg!(target_os = "macos") {
    "Quiet while Focus is on"
} else if cfg!(target_os = "windows") {
    "Quiet during full-screen apps and presentations"
} else {
    "Quiet while Do Not Disturb is on"
};

pub(super) fn view(s: &Shell) -> El {
    let prefs = s.sounds.prefs();
    let on = prefs.on;
    let volume = (prefs.volume * 100.0).round();
    let mut main = vec![
        block()
            .child(label("Play sounds"))
            .child(on_off("settings/sounds/on", "Play sounds", on, Some(|s: &mut Shell, on: bool| sounds::change(s, |p| p.on = on))))
            .child(hint("Chimes for new messages, calls and agents. The conversation you're looking at stays quiet.")),
    ];
    if on {
        main.push(
            block().child(label("Volume")).child(
                row()
                    .key("settings/sounds/volume/row")
                    .w_full()
                    .gap(12.0)
                    .center_y()
                    .child(crate::look::slider(
                        "settings/sounds/volume",
                        prefs.volume,
                        "Sound volume",
                        format!("{volume:.0}%"),
                        |s: &mut Shell, value, done| {
                            sounds::change(s, |p| p.volume = value);
                            if done {
                                sounds::preview(s, Sound::Message);
                            }
                        },
                    ))
                    .child(
                        text(format!("{volume:.0}%"))
                            .key("settings/sounds/volume/said")
                            .font(BODY)
                            .color(color(MUTED))
                            .w(44.0)
                            .a11y_hidden(),
                    )
                    .child(
                        icon_button(
                            "settings/sounds/volume/try",
                            "Play a sound at this volume",
                            &icons::PLAY,
                            32.0,
                        )
                        .on_press(|s: &mut Shell| sounds::preview(s, Sound::Message)),
                    ),
            ),
        );
        main.push(
            block()
                .child(label("Pause sounds"))
                .child(on_off(
                    "settings/sounds/paused",
                    "Pause sounds",
                    prefs.paused,
                    Some(|s: &mut Shell, on: bool| sounds::change(s, |p| p.paused = on)),
                ))
                .child(hint("Quiet for now, without changing which sounds are on.")),
        );
        main.push(
            block()
                .child(label(SYSTEM_QUIET))
                .child(on_off(
                    "settings/sounds/system",
                    SYSTEM_QUIET,
                    prefs.follow_system,
                    Some(|s: &mut Shell, on: bool| sounds::change(s, |p| p.follow_system = on)),
                ))
                .child(hint(system_hint())),
        );
    }
    let mut panels = vec![panel("settings/sounds/main", main)];
    if on {
        let mut kinds = block().child(label("Play a sound for"));
        for kind in Kind::ALL {
            kinds = kinds.child(kind_row(kind, prefs.kind_on(kind)));
        }
        panels.push(panel("settings/sounds/kinds", vec![kinds]));
    }
    page("Sounds", None, panels)
}

fn system_hint() -> &'static str {
    if cfg!(target_os = "macos") {
        "Follows the Focus set in Control Center, where the Mac lets the app see it."
    } else if cfg!(target_os = "windows") {
        "Windows tells apps when a full-screen app, game or presentation is up."
    } else {
        "Follows GNOME's Do Not Disturb."
    }
}

/// A kind of sound to tick on or off, with a button that plays it.
fn kind_row(kind: Kind, on: bool) -> El {
    let key = format!("settings/sounds/kind/{}", kind.key());
    row()
        .key(format!("{key}/row"))
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            check(key.clone(), kind.label(), None, on)
                .grow(1.0)
                .min_w(0.0)
                .on_press(move |s: &mut Shell| {
                    sounds::change(s, |p| p.set_kind(kind, !on));
                }),
        )
        .child(
            icon_button(
                &format!("{key}/try"),
                &format!("Play the sound for {}", kind.label().to_lowercase()),
                &icons::PLAY,
                32.0,
            )
            .on_press(move |s: &mut Shell| sounds::preview(s, kind.sample())),
        )
}

#[cfg(test)]
mod tests {
    use super::super::Section;
    use super::super::tests::{app, settle};
    use crate::sounds::{Kind, Sound};

    #[test]
    fn a_kind_ticks_off_and_on_and_plays_to_try() {
        let mut rt = app(Section::Sounds);
        rt.click("settings/sounds/kind/messages");
        settle(&mut rt);
        assert!(!rt.state.sounds.prefs().kind_on(Kind::Messages));
        rt.click("settings/sounds/kind/messages");
        settle(&mut rt);
        assert!(rt.state.sounds.prefs().kind_on(Kind::Messages));
        rt.click("settings/sounds/kind/needs-you/try");
        settle(&mut rt);
        assert_eq!(rt.state.sounds.player.played.last(), Some(&Sound::NeedsYou));
    }

    #[test]
    fn turning_sounds_off_hides_the_rest() {
        let mut rt = app(Section::Sounds);
        assert!(rt.presented("settings/sounds/kinds").is_some());
        rt.click("settings/sounds/on/off");
        settle(&mut rt);
        assert!(!rt.state.sounds.prefs().on);
        assert!(rt.presented("settings/sounds/kinds").is_none());
        assert!(rt.presented("settings/sounds/volume").is_none());
    }

    #[test]
    fn pausing_is_kept() {
        let mut rt = app(Section::Sounds);
        rt.click("settings/sounds/paused/on");
        settle(&mut rt);
        assert!(rt.state.sounds.prefs().paused);
    }
}
