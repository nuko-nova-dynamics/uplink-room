//! Who is signed in, as far as the shell needs it: the teams they're in.

use rune::AppHandle;
use serde_json::Value;

use crate::room::Room;
use crate::shell::{Shell, Team};
use crate::{pairs, setup};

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
