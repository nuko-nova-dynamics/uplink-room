//! Who is signed in, as far as the shell needs it: the teams they're in.

use serde_json::Value;

use crate::room::Room;
use crate::shell::{Shell, Team};

/// Loads the teams the signed-in person is in (`people.me`), then opens the first one.
pub fn load_teams(room: &Room) {
    room.call("people.me", Default::default(), |s: &mut Shell, tx, me| {
        tx.instant();
        match me {
            Ok(me) => {
                s.teams = teams(&me);
                s.open_team(0);
            }
            Err(problem) => s.problem = Some(problem),
        }
    });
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
