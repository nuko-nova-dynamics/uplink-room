//! Who is signed in, as far as the shell needs it: their name and email, the teams they're in,
//! signing out of this computer, and what's left once they leave a team.

use rune::AppHandle;
use serde_json::Value;

use crate::room::Room;
use crate::shell::{Place, Shell, Team};
use crate::{calls, pairs, setup};

/// You, as `people.me` says.
#[derive(Default)]
pub struct Account {
    pub name: String,
    pub email: Option<String>,
    /// Signing out has started: `uplink logout` is revoking this computer's sign-in.
    pub signing_out: bool,
}

/// Connects to the room with this computer's sign-in and loads your teams; with no sign-in it
/// can use, the setup asks you to sign in.
pub fn connect(handle: AppHandle<Shell>) {
    match Room::connect(handle.clone()) {
        Ok(room) => {
            let kept = room.clone();
            let app = handle.clone();
            handle.update(move |s, _| {
                s.room = Some(kept);
                s.problem = None;
                // Your Pairs are watched once for the account, not per team: a new sign-in
                // watches them afresh.
                pairs::forget(s);
                setup::connected(s, app);
            });
            load_teams(&room);
        }
        Err(problem) => {
            let app = handle.clone();
            handle.update(move |s, _| setup::sign_in(s, app, problem));
        }
    }
}

/// Loads the teams the signed-in person is in (`people.me`), then opens the first one.
pub fn load_teams(room: &Room) {
    room.call("people.me", Default::default(), |s: &mut Shell, tx, me| {
        tx.instant();
        match me {
            Ok(me) => apply_me(s, &me),
            Err(problem) => s.problem = Some(problem),
        }
    });
}

/// What `people.me` said: your teams, the first of them opened, and the setup where it's due.
pub(crate) fn apply_me(s: &mut Shell, me: &Value) {
    s.account.name = me["name"].as_str().unwrap_or("").to_owned();
    s.account.email = me["email"].as_str().filter(|e| !e.is_empty()).map(str::to_owned);
    s.teams = teams(me);
    s.open_team(0);
    setup::teams_loaded(s, me["name"].as_str().unwrap_or(""));
}

fn teams(me: &Value) -> Vec<Team> {
    me["teams"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|team| {
            Some(Team {
                id: team["teamId"].as_str()?.to_owned(),
                name: team["name"].as_str()?.to_owned(),
                me: team["memberId"].as_str().map(str::to_owned),
            })
        })
        .collect()
}

/// Signs this computer out, as `uplink logout` does, since the app and the command line keep one
/// sign-in (cli.json): it's revoked in the room and forgotten here. You leave any call first.
/// Nothing in your teams changes. Once it's done the app forgets the account and shows the setup's
/// sign-in step.
pub fn sign_out(s: &mut Shell) {
    let Some(handle) = setup::handle(s) else { return };
    if s.account.signing_out {
        return;
    }
    s.account.signing_out = true;
    calls::leave_now(s);
    std::thread::spawn(move || {
        let done = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())
            .and_then(|runtime| runtime.block_on(setup::run_uplink(vec!["logout".into(), "--json".into()])));
        // `uplink logout` forgets the sign-in even when the room can't revoke it; one still saved
        // means it didn't run (it isn't installed, say), and you're still signed in.
        let kept = uplink_core::sign_in::config_path()
            .and_then(|path| uplink_core::sign_in::SavedConfig::read(&path))
            .is_ok_and(|saved| saved.sign_in.is_some() || saved.key.is_some());
        handle.update(move |s, _| match done {
            Err(problem) if kept => not_signed_out(s, &problem),
            done => signed_out(s, done.err()),
        });
    });
}

/// Signing out didn't happen: you're still signed in, and Settings says why.
pub(crate) fn not_signed_out(s: &mut Shell, problem: &str) {
    s.account.signing_out = false;
    crate::settings::show_problem(s, format!("Couldn't sign out: {problem}"));
}

/// Signing out finished; `problem` is what `uplink logout` said when it couldn't revoke the
/// sign-in in the room (it still forgot it here, and says how to revoke it later).
pub(crate) fn signed_out(s: &mut Shell, problem: Option<String>) {
    s.forget_account();
    let mut note = problem;
    if std::env::var("UPLINK_AGENT_KEY").is_ok_and(|key| !key.is_empty()) {
        let key = "UPLINK_AGENT_KEY is set for this app, so it signs in with that agent key until it's unset.";
        note = Some(note.map_or_else(|| key.to_owned(), |n| format!("{n} {key}")));
    }
    setup::signed_out(s, note);
}

/// You left `team` (`members.leave`): it goes from your teams, the next one opens (or the setup
/// asks you to make or join one when it was your last), and your teams load again from the room.
pub(crate) fn left_team(s: &mut Shell, team: &str, name: &str) {
    let shown = s.team_id().map(str::to_owned);
    s.teams.retain(|t| t.id != team);
    // Another team on screen stays there; only the team you left gives way to the first one.
    match shown.and_then(|id| s.teams.iter().position(|t| t.id == id)) {
        Some(i) => s.team = i,
        None => {
            s.place = Place::Inbox;
            s.open_team(0);
        }
    }
    s.desktop.notice = Some(format!("You left {name}."));
    if s.teams.is_empty() {
        let me = s.account.name.clone();
        setup::teams_loaded(s, &me);
    }
    if let Some(room) = &s.room {
        load_teams(room);
    }
}
