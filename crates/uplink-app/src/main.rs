//! Uplink Room's desktop app on Rune.
//!
//! `cargo run -p uplink-app` opens the window; `-- --snap shell.png --scene two-teams` renders it
//! headless, and `--list-scenes` names the fixture states.

#![forbid(unsafe_code)]

mod account;
mod approve;
mod agents;
mod av;
mod calls;
mod browsers;
mod cat;
mod chat;
mod desktop;
mod empty;
mod files;
mod icons;
mod inbox;
mod lists;
mod look;
mod markdown;
mod notes;
mod notify;
mod pairs;
mod pop;
mod people;
mod private;
mod room;
mod runs;
mod sample;
mod search;
mod settings;
mod setup;
mod shell;
mod sounds;
mod spaces;
mod switcher;
mod work;
#[cfg(test)]
mod layout_check;

use rune::{App, AppSpec, Chrome};

use shell::Shell;

/// The window the app opens at, and the smallest it can be resized to, the same as the Electron
/// app's.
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
    ("voice", |s| {
        s.teams = sample::teams(&["Nuko Nova"]);
        calls::sample::show(s);
        in_call(s);
    }),
    ("voice-cameras", |s| {
        s.teams = sample::teams(&["Nuko Nova"]);
        calls::sample::show_cameras(s);
        in_call(s);
    }),
    ("voice-screen", |s| {
        s.teams = sample::teams(&["Nuko Nova"]);
        calls::sample::show_screen(s);
        in_call(s);
    }),
    ("voice-share-picker", |s| {
        s.teams = sample::teams(&["Nuko Nova"]);
        calls::sample::show_share_picker(s);
        in_call(s);
    }),
    ("voice-share-picker-sources", |s| {
        s.teams = sample::teams(&["Nuko Nova"]);
        calls::sample::show_share_picker_sources(s);
        in_call(s);
    }),
    ("voice-sharing-window", |s| {
        s.teams = sample::teams(&["Nuko Nova"]);
        calls::sample::show_sharing_window(s);
        in_call(s);
    }),
    ("voice-camera-picker", |s| {
        s.teams = sample::teams(&["Nuko Nova"]);
        calls::sample::show_camera_picker(s);
        in_call(s);
    }),
    ("voice-ring", |s| {
        s.teams = sample::teams(&["Nuko Nova"]);
        calls::sample::show_ring(s);
    }),
    ("first-run", |s| {
        s.teams = sample::teams(&["Nuko Nova"]);
    }),
    ("threads-empty", |s| {
        s.teams = sample::teams(&["Nuko Nova"]);
        people::show_sample(s);
        chat::show_sample_channels(s);
        s.place = shell::Place::Threads;
    }),
    ("mentions", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        people::show_sample(s);
        chat::show_sample_channels(s);
        chat::show_sample_mentions(s);
    }),
    ("threads", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        people::show_sample(s);
        chat::show_sample_channels(s);
        chat::show_sample_threads(s);
    }),
    ("mentions-empty", |s| {
        s.teams = sample::teams(&["Nuko Nova"]);
        s.place = shell::Place::Mentions;
    }),
    ("direct-messages", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        people::show_sample(s);
        chat::show_sample_channels(s);
        s.place = shell::Place::DirectMessages;
    }),
    ("direct-messages-empty", |s| {
        s.teams = sample::teams(&["Nuko Nova"]);
        s.place = shell::Place::DirectMessages;
    }),
    ("channel-empty", |s| {
        s.teams = sample::teams(&["Nuko Nova"]);
        people::show_sample(s);
        chat::show_sample_channels(s);
        chat::open(s, "ch-general");
        s.chat.apply_messages("ch-general", Ok(serde_json::json!([])));
    }),
    ("direct-empty", |s| {
        s.teams = sample::teams(&["Nuko Nova"]);
        people::show_sample(s);
        chat::show_sample_channels(s);
        chat::open(s, "ch-maria");
        s.chat.apply_messages("ch-maria", Ok(serde_json::json!([])));
    }),
    ("agent-opening", |s| {
        s.teams = sample::teams(&["Nuko Nova"]);
        people::show_sample(s);
        chat::show_sample_channels(s);
        chat::message(s, "mhermes001");
    }),
    ("switcher", |s| {
        s.teams = sample::teams(&["Nuko Nova"]);
        people::show_sample(s);
        chat::show_sample_channels(s);
        switcher::show_sample(s, "he");
    }),
    ("voice-elsewhere", |s| {
        s.teams = sample::teams(&["Nuko Nova"]);
        people::show_sample(s);
        calls::sample::show(s);
        chat::show_sample(s, "ch-reef");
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
    ("browser-start", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        browsers::show_sample(s, "", "");
    }),
    ("browser-live", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        browsers::show_sample(s, sample::JULIO, "drive");
    }),
    ("browser-watching", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        browsers::show_sample(s, "mmaria0001", "suggest");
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
    ("files-doc", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        files::show_sample(s, "f-plan");
    }),
    ("files-markdown", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        files::show_sample(s, "f-guide");
    }),
    ("files-markdown-source", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        files::show_sample(s, "f-guide");
        files::show_sample_source(s);
    }),
    ("files-html", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        files::show_sample(s, "f-page");
    }),
    ("chat-markdown", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        people::show_sample(s);
        chat::show_sample(s, "ch-website");
    }),
    ("files-canvas", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        files::show_sample(s, "f-sketch");
    }),
    ("channel", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        people::show_sample(s);
        chat::show_sample(s, "ch-reef");
    }),
    ("channel-notify", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        people::show_sample(s);
        chat::show_sample(s, "ch-reef");
        notify::show_sample(s);
    }),
    ("thread", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        people::show_sample(s);
        chat::show_sample(s, "ch-reef");
        chat::show_sample_thread(s);
    }),
    ("emoji-picker", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        people::show_sample(s);
        chat::show_sample(s, "ch-reef");
        chat::show_sample_picker(s);
    }),
    ("reaction-picker", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        people::show_sample(s);
        chat::show_sample(s, "ch-reef");
        chat::show_sample_reacting(s, "msg-codex");
    }),
    ("message-editing", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        people::show_sample(s);
        chat::show_sample(s, "ch-reef");
        chat::show_sample_editing(s, "msg-julio");
    }),
    ("message-deleting", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        people::show_sample(s);
        chat::show_sample(s, "ch-reef");
        chat::show_sample_deleting(s, "msg-julio");
    }),
    ("mention-picker", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        people::show_sample(s);
        chat::show_sample(s, "ch-reef");
        chat::type_sample(s, "Can you check the loader, @");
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
    ("agent", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        agents::show_sample(s);
    }),
    ("agent-working", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        agents::show_sample_typing(s);
    }),
    ("agent-computer", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        agents::show_sample_computer(s);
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
    ("settings-members", |s| settings_scene(s, settings::Section::Members)),
    ("settings-agents", |s| settings_scene(s, settings::Section::Agents)),
    ("settings-connectors", |s| settings_scene(s, settings::Section::Connectors)),
    ("settings-github", |s| settings_scene(s, settings::Section::GitHub)),
    ("settings-machines", |s| {
        settings_scene(s, settings::Section::Machines);
        s.settings.machines.open = None;
    }),
    ("settings-machines-open", |s| settings_scene(s, settings::Section::Machines)),
    ("settings-machines-cloud", |s| {
        settings_scene(s, settings::Section::Machines);
        settings::show_sample_cloud(s);
    }),
    ("settings-machines-pairing", |s| {
        settings_scene(s, settings::Section::Machines);
        settings::show_sample_pairing(s);
    }),
    ("settings-profiles", |s| settings_scene(s, settings::Section::Profiles)),
    ("settings-profiles-new", |s| {
        settings_scene(s, settings::Section::Profiles);
        settings::show_sample_new_profile(s);
    }),
    ("settings-sounds", |s| settings_scene(s, settings::Section::Sounds)),
    ("settings-audio-video", |s| settings_scene(s, settings::Section::AudioVideo)),
    ("settings-notifications", |s| settings_scene(s, settings::Section::Notifications)),
    ("settings-command-line", |s| settings_scene(s, settings::Section::CommandLine)),
    ("settings-audio-video-mute", |s| {
        settings_scene(s, settings::Section::AudioVideo);
        av::change(s, |p| p.mute_shortcut = true);
    }),
    ("settings-account", |s| settings_scene(s, settings::Section::Account)),
    ("settings-calls", |s| settings_scene(s, settings::Section::Calls)),
    ("settings-general", |s| settings_scene(s, settings::Section::General)),
    ("settings-shortcuts", |s| {
        settings_scene(s, settings::Section::Shortcuts);
        av::change(s, |p| p.push_to_talk = true);
        av::change(s, |p| p.mute_shortcut = true);
    }),
    ("setup-signed-out", |s| {
        setup::show_sample(s, setup::Step::SignIn);
        setup::signed_out(s, None);
    }),
    ("setup-sign-in", |s| setup::show_sample(s, setup::Step::SignIn)),
    ("setup-team", |s| setup::show_sample(s, setup::Step::Team)),
    ("setup-create-team", setup::show_sample_creating),
    ("setup-join-checking", |s| setup::show_sample_invite(s, None)),
    ("setup-join", |s| setup::show_sample_invite(s, Some(setup::sample_preview()))),
    ("setup-join-other-account", |s| {
        let mut preview = setup::sample_preview();
        preview["account"] = "other".into();
        preview["signedInAs"] = "j…@gmail.example".into();
        preview["email"] = serde_json::Value::Null;
        setup::show_sample_invite(s, Some(preview));
    }),
    ("setup-join-expired", |s| {
        let mut preview = setup::sample_preview();
        preview["state"] = "expired".into();
        setup::show_sample_invite(s, Some(preview));
    }),
    ("setup-join-already-in", |s| {
        s.teams = sample::teams(&["Nuko Nova"]);
        let mut preview = setup::sample_preview();
        preview["alreadyMember"] = true.into();
        setup::show_sample_invite(s, Some(preview));
    }),
    ("setup-welcome", |s| {
        s.teams = sample::teams(&["Nuko Nova"]);
        setup::show_sample(s, setup::Step::Welcome);
    }),
    ("setup-permissions", |s| setup::show_sample(s, setup::Step::Permissions)),
    ("setup-machine", |s| setup::show_sample(s, setup::Step::Machine)),
    ("setup-agents", |s| setup::show_sample(s, setup::Step::Agents)),
    ("setup-done", setup::show_sample_done),
    // Names, counts and emptiness that break layouts. Every change to a view snaps these.
    ("stress-names", |s| {
        s.teams = sample::teams(&[sample::LONG_TEAM, "Q"]);
        let now_ms = inbox::wall_ms();
        people::show_sample_with(s, sample::stress_members(), sample::stress_presence(now_ms), sample::stress_roster(), serde_json::json!([]));
        s.chat.apply_channels(Ok(sample::stress_channels(&[0, 0, 0, 0, 3, 1, 12])));
        s.place = shell::Place::Inbox;
        s.members_open = true;
    }),
    ("stress-counts", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        let now_ms = inbox::wall_ms();
        people::show_sample_with(s, sample::stress_members(), sample::stress_presence(now_ms), sample::stress_roster(), serde_json::json!([]));
        s.chat.apply_channels(Ok(sample::stress_channels(&[1, 9, 10, 99, 100, 1284])));
        s.inbox.apply(Ok(sample::stress_inbox(now_ms, 1284)));
    }),
    ("stress-counts-chat", |s| {
        s.teams = sample::teams(&["Nuko Nova", "Miami Web"]);
        let now_ms = inbox::wall_ms();
        people::show_sample_with(s, sample::stress_members(), sample::stress_presence(now_ms), sample::stress_roster(), serde_json::json!([]));
        s.chat.apply_channels(Ok(sample::stress_channels(&[1, 9, 10, 99, 100, 1284])));
        chat::open(s, "ch-general");
        s.chat.apply_messages("ch-general", Ok(sample::stress_messages()));
    }),
    ("stress-empty", |s| {
        s.teams = sample::teams(&["Nuko Nova"]);
        let me = serde_json::json!([{ "memberId": sample::JULIO, "name": "Julio", "kind": "person", "role": "member" }]);
        people::show_sample_with(s, me, serde_json::json!([]), serde_json::json!([]), serde_json::json!([]));
        s.chat.apply_channels(Ok(serde_json::json!([])));
        s.inbox.apply(Ok(sample::empty_inbox()));
    }),
];

/// The call's conversation open, as joining a call opens it.
fn in_call(s: &mut Shell) {
    chat::open(s, "ch-build");
    s.chat.apply_messages("ch-build", Ok(sample::messages("ch-build")));
}

/// Settings open at `section`, over the sample team.
fn settings_scene(s: &mut Shell, section: settings::Section) {
    s.teams = sample::teams(&["Nuko Nova"]);
    people::show_sample(s);
    settings::show_sample(s, section);
}

/// Runs at the start of every frame, for each view that keeps time.
fn poll(s: &mut Shell, t: f64, tx: &mut rune::Tx) -> bool {
    let inbox = inbox::poll(s, t, tx);
    let pairs = pairs::poll(s, tx);
    desktop::poll(s);
    spaces::poll(s);
    let agents = agents::poll(s, t, tx);
    let settings = settings::poll(s, tx);
    let confirm = shell::poll_confirm(s, t, tx);
    let chat = chat::poll(s, t, tx);
    let sounds = sounds::poll(s, tx);
    let av = av::poll(s, tx);
    let notify = notify::poll(s, tx);
    people::poll(s, t, tx) || inbox || pairs || agents || settings || confirm || chat || sounds || av || notify
}

fn main() {
    uplink_core::tls::install();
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
        // Before the window opens: on Windows it names the process the taskbar groups under.
        notify::register();
        // So the first sound already knows whether the system asks for quiet.
        sounds::start();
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
    // ⌘K or Ctrl+K opens the quick switcher, wherever focus is.
    .on_key_capture(switcher::key)
    .on_open_url(desktop::open_url)
    .on_quit(desktop::on_quit);
    let handle = app.handle();
    app.on_ready(move |window| {
        desktop::start(handle.clone());
        notify::start(handle.clone(), window);
        account::connect(handle.clone());
    })
    .run();
}
