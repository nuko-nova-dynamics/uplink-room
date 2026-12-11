//! A morning in Build: a standup call with the notetaker, its notes, transcript and proposed
//! tasks, then three short calls back to back, for headless renders and tests.

use serde_json::{Value, json};

use super::{press_accept, open_transcript};
use crate::sample::{JULIO, at, message, person};
use crate::shell::Shell;

const CHANNEL: &str = "ch-build";

const NOTES: &str = "We ship the level loader on Friday, behind a flag.\n\n## Decisions\n- Save slots get tests before the loader ships.\n- The old tile format stays readable until 1.5.\n\n## Open questions\n- Who owns the 1.4 release notes?";

fn notetaker() -> Value {
    json!({ "memberId": "mnote00001", "name": "Notetaker", "kind": "agent" })
}

/// A `messages.list` answer for Build: Sam joins by phone during the standup, then the notes.
pub fn messages() -> Value {
    let (maria, sam) = (person("mmaria0001", "Maria"), person("msam00001", "Sam"));
    json!([
        message("b-1", 1, &maria, at(0, 9, 12), "Can we go over the level loader at standup?"),
        message("b-2", 2, &sam, at(0, 9, 35), "Joining from my phone, no camera."),
        message("b-notes", 3, &notetaker(), at(0, 9, 49), NOTES),
        message("b-3", 4, &person(JULIO, "Julio"), at(0, 9, 52), "Thanks. I'll pick up the save slot tests."),
    ])
}

fn proposal(id: &str, title: &str, description: Option<&str>, owner: Option<(&str, &str)>) -> Value {
    json!({
        "proposalId": id, "title": title, "description": description,
        "owner": owner.map(|(id, name)| person(id, name)), "proposedBy": notetaker(), "status": "pending",
    })
}

/// A `calls.list` answer for Build, newest first.
pub fn calls() -> Value {
    let (julio, maria, sam) = (person(JULIO, "Julio"), person("mmaria0001", "Maria"), person("msam00001", "Sam"));
    let mut notes_done = proposal("pr-notes", "Write the 1.4 release notes", None, Some(("mmaria0001", "Maria")));
    notes_done["status"] = json!("accepted");
    notes_done["taskId"] = json!("t-notes");
    notes_done["answeredBy"] = maria.clone();
    let quick = |id: &str, minute: i8| {
        json!({
            "callId": id, "channelId": CHANNEL, "startedBy": maria, "startedAt": at(0, 11, minute),
            "endedAt": at(0, 11, minute + 1), "everyone": [maria, sam], "hasTranscript": false, "proposals": [],
        })
    };
    json!([
        quick("c-quick-3", 20),
        quick("c-quick-2", 10),
        quick("c-quick-1", 2),
        {
            "callId": "c-standup", "channelId": CHANNEL, "startedBy": julio, "startedAt": at(0, 9, 30),
            "endedAt": at(0, 9, 48), "everyone": [julio, maria, sam, notetaker()],
            "notesMessageId": "b-notes", "hasTranscript": true,
            "proposals": [
                proposal("pr-loader", "Ship the level loader behind a flag", Some("Turn it on for the Friday build once the save slot tests pass."), Some(("mmaria0001", "Maria"))),
                proposal("pr-slots", "Write tests for save slots", None, Some((JULIO, "Julio"))),
                notes_done,
            ],
        },
    ])
}

/// A `calls.transcript` answer for the standup.
pub fn transcript() -> Value {
    let line = |id: &str, name: &str, minute: i8, text: &str| {
        json!({ "speaker": person(id, name), "text": text, "at": at(0, 9, minute) })
    };
    json!({
        "lines": [
            line(JULIO, "Julio", 31, "Morning. The level loader is the only thing left for Friday."),
            line("mmaria0001", "Maria", 32, "I'd ship it behind a flag, so the old tiles keep working."),
            line("msam00001", "Sam", 35, "Agreed. Do the save slots have tests yet?"),
            line(JULIO, "Julio", 36, "Not yet. I'll write them before we turn the flag on."),
            line("mmaria0001", "Maria", 40, "Then the old tile format stays readable until 1.5."),
        ],
        "deleted": false,
        "keptUntil": at(-30, 9, 48),
    })
}

/// An `inbox.get` answer's proposals: two from the standup in Build, which has no project, and one
/// from #reef-runner, whose project takes the task.
pub fn inbox_proposals() -> Value {
    let from = |p: Value, call: &str, channel: &str, place: &str, project: Option<&str>| {
        let mut p = p;
        p["callId"] = json!(call);
        p["channelId"] = json!(channel);
        p["where"] = json!(place);
        p["channelProjectId"] = json!(project);
        p
    };
    json!([
        from(proposal("pr-loader", "Ship the level loader behind a flag", Some("Turn it on for the Friday build once the save slot tests pass."), Some(("mmaria0001", "Maria"))), "c-standup", CHANNEL, "#Build", None),
        from(proposal("pr-slots", "Write tests for save slots", None, Some((JULIO, "Julio"))), "c-standup", CHANNEL, "#Build", None),
        from(proposal("pr-tiles", "Port the tile editor to the new format", None, None), "c-reef", "ch-reef", "#reef-runner", Some("p-reef")),
    ])
}

/// Opens Build with its calls, for headless renders.
pub fn show(s: &mut Shell) {
    s.notes.show_team(s.team_id().map(str::to_owned));
    crate::chat::show_sample_channels(s);
    crate::chat::open(s, CHANNEL);
    s.chat.apply_messages(CHANNEL, Ok(messages()));
    s.notes.apply_calls(CHANNEL, Ok(calls()));
}

/// Opens the standup's transcript beside Build.
pub fn show_transcript(s: &mut Shell) {
    open_transcript(s, "c-standup");
    if let Some(open) = &mut s.notes.transcript {
        open.transcript = Some(super::parse(Ok(transcript())));
    }
}

/// Presses Accept on a proposal from Build, which asks which project.
pub fn choose(s: &mut Shell, proposal_id: &str) {
    let projects = crate::sample::projects();
    let projects = projects.as_array().into_iter().flatten();
    s.notes.choosing = None;
    press_accept(s, proposal_id, None);
    if let Some((_, choices)) = &mut s.notes.choosing {
        *choices = projects
            .filter_map(|p| Some((p["projectId"].as_str()?.to_owned(), p["name"].as_str()?.to_owned())))
            .collect();
    }
}

/// Fills the Inbox, with the proposals that wait on you.
pub fn show_inbox(s: &mut Shell) {
    s.notes.show_team(s.team_id().map(str::to_owned));
    crate::chat::show_sample_channels(s);
    let mut data = crate::sample::inbox(crate::inbox::wall_ms());
    data["proposals"] = inbox_proposals();
    crate::inbox::show_sample(s);
    s.inbox.apply(Ok(data));
}
