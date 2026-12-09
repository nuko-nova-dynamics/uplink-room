//! Uplink Room's desktop app on Rune.
//!
//! `cargo run -p uplink-app` opens the window; `-- --snap shell.png --scene two-teams` renders it
//! headless, and `--list-scenes` names the fixture states.

#![forbid(unsafe_code)]

mod account;
mod icons;
mod look;
mod shell;

use rune::{App, AppSpec, Chrome};

use shell::Shell;

/// The window Electron opened, and the smallest it could be resized to
/// (apps/desktop/src/main/index.ts, `createWindow`).
const SIZE: (f32, f32) = (1320.0, 840.0);
const MIN_SIZE: (f32, f32) = (960.0, 600.0);

type Scene = (&'static str, fn(&mut Shell));

/// Fixture states for headless renders, beside the mockup's "In one team" and "In two teams".
const SCENES: &[Scene] = &[
    ("one-team", |s| {
        s.teams = vec!["Nuko Nova".into()];
        s.members_open = true;
    }),
    ("two-teams", |s| {
        s.teams = vec!["Nuko Nova".into(), "Miami Web".into()];
        s.members_open = true;
    }),
];

fn main() {
    let app = App::new(AppSpec {
        min_size: Some(MIN_SIZE),
        scenes: SCENES,
        ..AppSpec::new("Uplink Room", SIZE, Shell::default, shell::view)
    })
    // The mockup draws no title bar, so the window keeps the system's own rather than laying
    // macOS's window buttons over the team rail.
    .chrome(Chrome {
        full_size_content: false,
        ..Chrome::DEFAULT
    });
    let handle = app.handle();
    app.on_ready(move |_| {
        let loader = handle.clone();
        let started = rune::task::spawn("uplink teams", move || {
            let teams = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| e.to_string())
                .and_then(|runtime| runtime.block_on(account::teams()));
            loader.update(move |s, tx| {
                tx.instant();
                match teams {
                    Ok(teams) => s.teams = teams,
                    Err(problem) => s.problem = Some(problem),
                }
            });
        });
        if let Err(e) = started {
            handle.update(move |s, _| s.problem = Some(e.to_string()));
        }
    })
    .run();
}
