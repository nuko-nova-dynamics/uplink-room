//! Uplink Room's desktop app on Rune.
//!
//! `cargo run -p uplink-app` opens the window; `-- --snap shell.png --scene two-teams` renders it
//! headless, and `--list-scenes` names the fixture states.

#![forbid(unsafe_code)]

mod account;
mod approve;
mod cat;
mod chat;
mod desktop;
mod icons;
mod inbox;
mod look;
mod notes;
mod pairs;
mod pop;
mod people;
mod private;
mod room;
mod runs;
mod sample;
mod search;
mod shell;
mod spaces;
mod work;

use rune::{App, AppSpec, Chrome};

use room::Room;
use shell::Shell;

/// The window Electron opened, and the smallest it could be resized to
/// (apps/desktop/src/main/index.ts, `createWindow`).
const SIZE: (f32, f32) = (1320.0, 840.0);
const MIN_SIZE: (f32, f32) = (960.0, 600.0);

type Scene = (&'static str, fn(&mut Shell));

/// Fixture states for headless renders, beside the mockup's "In one team" and "In two teams".
const SCENES: &[Scene] = &[
    ("one-team", |s| {
        s.teams = sample::teams(&["Nuko Nova"]);
        s.place = shell::Place::Threads;
        s.members_open = true;
    }),
    ("two-teams", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        s.place = shell::Place::Threads;
        s.members_open = true;
    }),
    ("members", |s| {
        s.teams = sample::teams(&["Nuko Nova"]);
        s.place = shell::Place::Threads;
        s.members_open = true;
        people::show_sample(s);
    }),
    ("members-status", |s| {
        s.teams = sample::teams(&["Nuko Nova"]);
        s.place = shell::Place::Threads;
        s.members_open = true;
        people::show_sample(s);
        people::edit_sample_status(s, "Reviewing PRs");
    }),
    ("inbox", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        inbox::show_sample(s);
    }),
    ("approvals-channel", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        people::show_sample(s);
        chat::show_sample(s, "ch-reef");
        inbox::show_sample(s);
    }),
    ("approvals-sent", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        people::show_sample(s);
        chat::show_sample(s, "ch-reef");
        approve::show_sample_answered(s);
    }),
    ("runs-panel", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        chat::show_sample(s, "ch-reef");
        runs::show_sample_run(s, "r-deploy");
    }),
    ("runs-terminal", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        runs::show_sample_terminal(s, sample::JULIO, "suggest");
    }),
    ("runs-terminal-watching", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        runs::show_sample_terminal(s, "mmaria0001", "drive");
    }),
    ("space", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        spaces::show_sample(s, sample::JULIO, "suggest");
    }),
    ("space-watching", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        spaces::show_sample(s, "mmaria0001", "drive");
    }),
    ("inbox-open", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        inbox::show_sample(s);
        s.inbox.working_open = true;
        s.inbox.done_open = true;
    }),
    ("inbox-settled", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        inbox::show_sample(s);
        inbox::settle(s, "t-tiles");
    }),
    ("tasks-board", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        work::show_sample(s, work::Scope::Project("p-reef".into()));
    }),
    ("tasks-history", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        work::show_sample(s, work::Scope::Project("p-reef".into()));
        work::show_sample_history(s);
    }),
    ("tasks-panel", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        work::show_sample(s, work::Scope::Project("p-reef".into()));
        work::open_task(s, "t-tiles");
    }),
    ("tasks-plan", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        work::show_sample(s, work::Scope::Project("p-reef".into()));
        work::open_task(s, "t-boss");
        work::show_sample_handoffs(s);
    }),
    ("tasks-unfiled", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        work::show_sample(s, work::Scope::Unfiled);
    }),
    ("channel", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        people::show_sample(s);
        chat::show_sample(s, "ch-reef");
    }),
    ("thread", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        people::show_sample(s);
        chat::show_sample(s, "ch-reef");
        chat::show_sample_thread(s);
    }),
    ("search", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        people::show_sample(s);
        search::show_sample(s, "test run");
    }),
    ("search-filters", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        people::show_sample(s);
        search::show_sample(s, "test run");
        search::show_sample_menu(s);
    }),
    ("search-opened", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        people::show_sample(s);
        search::show_sample(s, "test run");
        chat::open_at(s, "ch-general", "msg-notes");
        s.chat.apply_messages("ch-general", Ok(serde_json::json!([])));
        chat::apply_around(s, "msg-notes", Ok(sample::around("msg-notes")));
    }),
    ("direct", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        people::show_sample(s);
        chat::show_sample(s, "ch-maria");
        chat::write_sample(s, "Reading them now.");
    }),
    ("transcripts", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        people::show_sample(s);
        notes::sample::show(s);
    }),
    ("transcripts-panel", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        people::show_sample(s);
        notes::sample::show(s);
        notes::sample::show_transcript(s);
    }),
    ("transcripts-choose", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        people::show_sample(s);
        notes::sample::show(s);
        notes::sample::choose(s, "pr-loader");
    }),
    ("transcripts-inbox", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        notes::sample::show_inbox(s);
    }),
    ("private", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        people::show_sample(s);
        pairs::show_sample(s);
        chat::show_sample(s, "ch-design");
        private::show_sample_members(s);
    }),
    ("private-new", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        people::show_sample(s);
        pairs::show_sample(s);
        chat::show_sample(s, "ch-reef");
        private::show_sample_new(s);
    }),
    ("pairs", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        people::show_sample(s);
        chat::show_sample_channels(s);
        pairs::show_sample_pair(s);
    }),
    ("pairs-start", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        people::show_sample(s);
        chat::show_sample_channels(s);
        pairs::show_sample_pair(s);
        pairs::show_sample_start(s);
    }),
    ("pairs-code", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        people::show_sample(s);
        chat::show_sample_channels(s);
        pairs::show_sample_pair(s);
        pairs::show_sample_code(s);
    }),
    ("update-ready", |s| {
        s.teams = sample::teams(&["Nuko Nova"]);
        inbox::show_sample(s);
        desktop::show_sample_ready(s, "0.3.1");
    }),
];

/// Runs at the start of every frame, for each view that keeps time.
fn poll(s: &mut Shell, t: f64, tx: &mut rune::Tx) -> bool {
    let inbox = inbox::poll(s, t, tx);
    let pairs = pairs::poll(s, tx);
    desktop::poll(s);
    people::poll(s, t, tx) || inbox || pairs
}

fn main() {
    // Links on the app's scheme reach the running app: a second launch hands its link over and
    // ends (Windows and Linux; macOS hands links to the running app itself). The installers
    // register the scheme: CFBundleURLTypes in the bundle's Info.plist, HKCU\Software\Classes\
    // uplink-room on Windows, and MimeType=x-scheme-handler/uplink-room with Exec=... %u in the
    // Linux desktop entry.
    if !rune::is_headless() {
        rune::url_schemes([desktop::link::SCHEME]);
        if !rune::single_instance(desktop::instance_id()) {
            return;
        }
    }
    let app = App::new(AppSpec {
        min_size: Some(MIN_SIZE),
        scenes: SCENES,
        poll: Some(poll),
        ..AppSpec::new("Uplink Room", SIZE, Shell::default, shell::view)
    })
    // The mockup draws no title bar, so the window keeps the system's own rather than laying
    // macOS's window buttons over the team rail.
    .chrome(Chrome {
        full_size_content: false,
        ..Chrome::DEFAULT
    })
    .standard_menus()
    .on_open_url(desktop::open_url)
    .on_quit(desktop::on_quit);
    let handle = app.handle();
    app.on_ready(move |_| {
        desktop::start(handle.clone());
        match Room::connect(handle.clone()) {
            Ok(room) => {
                let kept = room.clone();
                handle.update(move |s, _| s.room = Some(kept));
                account::load_teams(&room);
            }
            Err(problem) => handle.update(move |s, _| s.problem = Some(problem)),
        }
    })
    .run();
}
