//! Settings, Calls: the highest call quality the team allows (`teams.setCallQualityLimit`), since
//! LiveKit Cloud bills by bandwidth. Admins change it; everyone else sees it.

use rune::{El, col};
use serde::Deserialize;

use super::{Settings, arg, block, hint, label, page, panel};
use super::audio_video::option;
use crate::shell::Shell;

/// `teams.settings`, as this page reads it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CallSettings {
    call_quality_limit: String,
}

#[derive(Default)]
pub(crate) struct Page {
    pub settings: Option<CallSettings>,
}

/// The limits, highest first: the room's value, what it's called and what it allows.
const LIMITS: [(&str, &str, &str); 3] = [
    ("none", "No limit", "Music voice, and screen shares and cameras at their best."),
    ("high", "High", "High voice, screen shares up to Balanced and Smooth, and 1080p cameras."),
    ("standard", "Standard", "Standard voice, Sharp screen shares and 720p cameras. Uses the least bandwidth."),
];

pub(super) fn view(s: &Shell) -> El {
    let settings = &s.settings;
    let admin = settings.admin();
    let limit = settings.calls.settings.as_ref().map(|c| c.call_quality_limit.as_str());
    let mut choices = col().key("settings/calls/limit").role("radiogroup").label("Call quality limit").w_full().gap(2.0);
    for (value, said, detail) in LIMITS {
        let mut choice = option(&format!("settings/calls/limit/{value}"), said, None, limit == Some(value));
        if can_change(settings) {
            choice = choice.on_press(move |s: &mut Shell| set_limit(s, value));
        } else {
            choice = choice.disabled(true);
        }
        choices = choices.child(choice).child(hint(detail).pl(34.0));
    }
    let mut said = "The highest quality any call in the team uses. A channel set above it keeps its choice, and its calls use the best the limit allows.".to_owned();
    if !admin {
        said.push_str(" Only admins can change this.");
    }
    page("Calls", None, vec![panel("settings/calls", vec![
        block().child(label("Call quality limit")).child(choices).child(hint(&said).key("settings/calls/limit/hint")),
    ])])
}

/// Whether you can change the limit here: an admin, once the page knows what it is.
fn can_change(settings: &Settings) -> bool {
    settings.admin() && settings.calls.settings.is_some()
}

/// Sets the limit, showing it at once and going back if the room refuses.
fn set_limit(s: &mut Shell, limit: &'static str) {
    if !can_change(&s.settings) {
        return;
    }
    let Some(settings) = &mut s.settings.calls.settings else { return };
    let was = std::mem::replace(&mut settings.call_quality_limit, limit.to_owned());
    if was == limit {
        return;
    }
    s.settings.problem = None;
    super::call_answer(s, "teams.setCallQualityLimit", arg("limit", limit), move |s, answer| {
        if let Err(problem) = answer {
            if let Some(settings) = &mut s.settings.calls.settings {
                settings.call_quality_limit = was;
            }
            s.settings.refused(problem);
        }
    });
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use rune::Runtime;

    use super::super::Section;
    use super::super::tests::{app, settle, shown_text};
    use crate::shell::Shell;

    fn limit(rt: &Runtime<Shell>) -> Option<&str> {
        rt.state.settings.calls.settings.as_ref().map(|c| c.call_quality_limit.as_str())
    }

    #[test]
    fn an_admin_picks_the_limit_and_it_shows_at_once() {
        let mut rt = app(Section::Calls);
        assert_eq!(shown_text(&rt, "settings/title"), "Calls");
        assert!(rt.state.settings.admin());
        assert_eq!(limit(&rt), Some("standard"));
        rt.click("settings/calls/limit/high");
        settle(&mut rt);
        assert_eq!(limit(&rt), Some("high"));
        assert!(!shown_text(&rt, "settings/calls/limit/hint").contains("Only admins"));
    }

    #[test]
    fn a_member_who_isnt_an_admin_sees_the_limit_but_cant_change_it() {
        let mut rt = app(Section::Calls);
        rt.update(|s, _| {
            let mut members = crate::sample::members();
            members[0]["role"] = json!("member");
            s.settings.members = serde_json::from_value(members).ok();
        });
        settle(&mut rt);
        assert!(shown_text(&rt, "settings/calls/limit/hint").ends_with("Only admins can change this."));
        rt.click("settings/calls/limit/none");
        settle(&mut rt);
        assert_eq!(limit(&rt), Some("standard"), "nothing changed");
        super::set_limit(&mut rt.state, "none");
        assert_eq!(limit(&rt), Some("standard"));
    }
}
