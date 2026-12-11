//! Links into the app (apps/desktop/src/main/deepLink.ts): `uplink-room://invite/<token>`, which
//! the join link's page opens (apps/site/app/invite), and `uplink-room://open/team/<teamId>/...`,
//! from the welcome email's steps and Copy link on a message (apps/site/app/open). The system
//! hands them to the running app (`App::on_open_url`), at launch or from a later launch.
//!
//! An open link is only ever a request: the app checks the place against the teams and channels
//! this person can see before it goes there, and otherwise stays put.

use url::Url;

pub const SCHEME: &str = "uplink-room";

/// What an open link points at that the person can't see (lib/deepLinks.ts, `NOTHING_TO_OPEN`).
pub const NOTHING_TO_OPEN: &str = "This link doesn't open anything you can see.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Link {
    /// A join link, with its invite token: the setup shows what it joins and asks first.
    Invite(String),
    Open { team: String, path: Vec<String> },
}

pub fn parse(value: &str) -> Option<Link> {
    if value.len() > 2048 {
        return None;
    }
    let url = Url::parse(value).ok()?;
    if url.scheme() != SCHEME {
        return None;
    }
    let segments: Vec<&str> = url.path().split('/').filter(|s| !s.is_empty()).collect();
    match url.host_str()? {
        "invite" => {
            let [token] = segments[..] else { return None };
            token_ok(token).then(|| Link::Invite(token.to_owned()))
        }
        "open" => {
            let ["team", team, rest @ ..] = &segments[..] else { return None };
            let ok = rest.len() <= 4 && segments.iter().all(|s| (1..=64).contains(&s.len()) && s.chars().all(id_char));
            ok.then(|| Link::Open { team: (*team).to_owned(), path: rest.iter().map(|s| (*s).to_owned()).collect() })
        }
        _ => None,
    }
}

/// The invite token in what someone pasted: the join link from the invite email
/// (`https://<site>/invite#<token>`), the app's own link (`uplink-room://invite/<token>`), or the
/// token alone. None when it isn't any of these.
pub fn invite_token(pasted: &str) -> Option<String> {
    let pasted = pasted.trim();
    if pasted.len() > 2048 {
        return None;
    }
    if token_ok(pasted) {
        return Some(pasted.to_owned());
    }
    let url = Url::parse(pasted).ok()?;
    match url.scheme() {
        SCHEME => match parse(pasted)? {
            Link::Invite(token) => Some(token),
            Link::Open { .. } => None,
        },
        "https" | "http" => {
            let token = url.fragment()?;
            let last = url.path_segments()?.rev().find(|s| !s.is_empty())?;
            (last == "invite" && token_ok(token)).then(|| token.to_owned())
        }
        _ => None,
    }
}

/// An invite token's shape: what the room makes (`uri_` and hex) and no more than it could.
fn token_ok(token: &str) -> bool {
    (8..=128).contains(&token.len()) && token.chars().all(id_char)
}

fn id_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

/// Where an open link points inside its team.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    /// The team's Inbox.
    Inbox,
    /// A channel, opened at a message when the link names one (Copy link on a message).
    Channel { id: String, message: Option<String> },
    /// A Settings section (`settings/<section>`).
    Settings,
}

/// The place an open link's path names, or None when it names none (lib/deepLinks.ts,
/// `resolveOpen`); whether the person can see it is checked when the team's channels are known.
pub fn place(path: &[String]) -> Option<Place> {
    match path {
        [] => Some(Place::Inbox),
        [kind, id] if kind == "channel" => Some(Place::Channel { id: id.clone(), message: None }),
        [kind, id, m, message] if kind == "channel" && m == "message" => {
            Some(Place::Channel { id: id.clone(), message: Some(message.clone()) })
        }
        [kind, section] if kind == "settings" && SETTINGS.contains(&section.as_str()) => Some(Place::Settings),
        _ => None,
    }
}

/// The Settings sections an open link may name (lib/deepLinks.ts, `SECTIONS`).
const SETTINGS: &[&str] = &[
    "machines",
    "profiles",
    "agents",
    "members",
    "github",
    "browsers",
    "chat",
    "calls",
    "appearance",
    "notifications",
    "privacy",
    "updates",
    "activity",
];
