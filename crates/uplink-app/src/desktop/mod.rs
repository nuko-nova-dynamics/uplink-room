//! What the app does as a desktop app rather than a view of the room: updating itself, links
//! into the app (`uplink-room://`), opening at login, putting its command-line tools on PATH, and
//! the menus that reach them.
//!
//! The rules live in plain modules (update, feed, signature, link, path, login) and the work
//! that touches the system runs here, off the UI thread, on a small runtime of its own: none of
//! it waits for a sign-in.

pub mod feed;
mod install;
pub mod link;
mod login;
pub mod path;
pub mod signature;
pub mod update;

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use rune::{AppHandle, El, LoginItemStatus, MenuItem, Tx, col, row, text};
use tokio::runtime::Runtime;

use crate::icons;
use crate::look::{BODY, LINE, MUTED, SMALL, TEXT, color};
use crate::shell::{Place as ShellPlace, Shell, icon_button};
use install::Staged;
use update::{Off, Os, Phase, Updates};

/// The running version, as the release build sets it.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The app's own site (menuSpec.ts, Help).
const WEBSITE: &str = "https://uplinkroom.com";

/// macOS asks before an app opens at login (views/settings/Updates.tsx).
const ALLOW_LOGIN: &str = "Allow Uplink Room in System Settings, General, Login Items.";

pub struct Desktop {
    pub updates: Updates,
    /// The update that passed every check, waiting to install.
    staged: Option<Staged>,
    /// The update is going in: quitting doesn't install it again.
    installing: bool,
    /// The person chose Check for Updates, so how the check ends is said.
    asked: bool,
    login: Option<LoginItemStatus>,
    /// Whether both commands run this app's copies; None until read, or where the app can't say.
    on_path: Option<bool>,
    /// Open at Login or Add to PATH is changing.
    busy: bool,
    /// One line about something the person did or opened, until they close it.
    pub notice: Option<String>,
    /// An open link waiting for the teams and channels it points into.
    pending: Option<(String, link::Place)>,
    worker: Option<Worker>,
}

impl Default for Desktop {
    fn default() -> Desktop {
        Desktop {
            updates: Updates::new(VERSION, Some(Off::Development)),
            staged: None,
            installing: false,
            asked: false,
            login: None,
            on_path: None,
            busy: false,
            notice: None,
            pending: None,
            worker: None,
        }
    }
}

/// The desktop's own runtime, and the way back to the UI thread.
#[derive(Clone)]
struct Worker {
    runtime: Arc<Runtime>,
    app: AppHandle<Shell>,
    client: reqwest::Client,
}

impl Worker {
    fn spawn<T: Send + 'static>(
        &self,
        work: impl Future<Output = T> + Send + 'static,
        done: impl FnOnce(&mut Shell, &mut Tx, T) + Send + 'static,
    ) {
        let app = self.app.clone();
        self.runtime.spawn(async move {
            let result = work.await;
            app.update(move |s, tx| done(s, tx, result));
        });
    }

    /// Work that waits on the system (a login item, a shell, PowerShell, a prompt).
    fn blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
        done: impl FnOnce(&mut Shell, &mut Tx, T) + Send + 'static,
    ) {
        self.spawn(async move { tokio::task::spawn_blocking(work).await.ok() }, move |s, tx, result| {
            if let Some(result) = result {
                done(s, tx, result);
            }
        });
    }
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// A release build, run as installed: on macOS from its app bundle.
fn installed() -> bool {
    !cfg!(debug_assertions)
        && (Os::CURRENT != Os::Mac || std::env::current_exe().is_ok_and(|exe| install::mac_bundle(&exe).is_some()))
}

/// The name the running app claims, so a second launch hands its link to this one. Test builds
/// run beside the released app, as their own data folder lets them (loginItemSpec.ts).
pub fn instance_id() -> &'static str {
    match update::channel_of(VERSION) {
        Some(update::Channel::Test) => "com.nukonovadynamics.uplinkroom.test",
        _ => "com.nukonovadynamics.uplinkroom",
    }
}

/// Starts the desktop side once the window is up: the update checks, the login item's launch
/// default, what's on PATH, and the menus.
pub fn start(app: AppHandle<Shell>) {
    if rune::is_headless() {
        return;
    }
    let runtime = match tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build() {
        Ok(runtime) => Arc::new(runtime),
        Err(e) => return eprintln!("uplink-app: no updates or menus: {e}"),
    };
    let worker = Worker { runtime, app: app.clone(), client: reqwest::Client::new() };
    let installed = installed();
    let channel = update::channel_of(VERSION);
    let kept = worker.clone();
    app.update(move |s, _| {
        s.desktop.worker = Some(kept);
        s.desktop.updates = Updates::new(VERSION, update::off(installed, Os::CURRENT, VERSION, env));
        refresh_menu(s);
        tick(s);
    });
    let ticks = app.clone();
    worker.runtime.spawn(async move {
        loop {
            tokio::time::sleep(update::TICK).await;
            ticks.update(|s, _| tick(s));
        }
    });
    worker.blocking(
        move || login::apply_at_launch(installed, channel),
        |s, _, status| {
            s.desktop.login = Some(status);
            refresh_menu(s);
        },
    );
    if Os::CURRENT != Os::Linux {
        worker.blocking(read_commands, |s, _, commands| {
            s.desktop.on_path = commands.ok().filter(|c| !c.is_empty()).map(|c| all_ours(&c));
            refresh_menu(s);
        });
    }
}

/// Starts a scheduled check when one is due.
fn tick(s: &mut Shell) {
    if s.desktop.updates.check_due(Instant::now()) {
        check(s, false);
    }
}

fn check_now(s: &mut Shell, _: &mut Tx) {
    check(s, true);
}

fn check(s: &mut Shell, asked: bool) {
    let d = &mut s.desktop;
    let (Some(worker), Some(channel)) = (d.worker.clone(), d.updates.channel) else { return };
    if matches!(d.updates.phase, Phase::Off(_)) || !d.updates.can_check_now() {
        return;
    }
    let Some(dir) = install::cache_dir(Os::CURRENT, env) else { return };
    d.asked = asked;
    let attempt = d.updates.check(Instant::now());
    let version = d.updates.version.clone();
    let (client, app) = (worker.client.clone(), worker.app.clone());
    let at = move |s: &mut Shell| s.desktop.updates.attempt == attempt;
    worker.spawn(
        async move {
            let Some((next, file)) = install::look(&client, &version, channel).await? else { return Ok(None) };
            let shown = next.clone();
            app.update(move |s, _| {
                if at(s) {
                    s.desktop.updates.available(&shown);
                }
            });
            let progress = |percent| {
                app.update(move |s, _| {
                    if at(s) {
                        s.desktop.updates.progress(percent);
                    }
                })
            };
            let path = install::download(&client, channel, &file, &dir, progress).await?;
            app.update(move |s, _| {
                if at(s) {
                    s.desktop.updates.downloaded();
                }
            });
            install::verify(&client, channel, &next, &file, &path).await.map(Some)
        },
        move |s, _, result| checked(s, attempt, result),
    );
    refresh_menu(s);
}

fn checked(s: &mut Shell, attempt: u64, result: Result<Option<Staged>, install::Problem>) {
    let d = &mut s.desktop;
    if d.updates.attempt != attempt {
        return;
    }
    match result {
        Ok(None) => {
            d.updates.not_available();
            if d.asked {
                d.notice = Some(format!("Uplink Room {VERSION} is up to date."));
            }
        }
        Ok(Some(staged)) => {
            d.staged = Some(staged);
            d.updates.prepared();
        }
        Err(problem) => {
            if let install::Problem::Failed(why) = &problem {
                eprintln!("uplink-app: update check failed: {why}");
            }
            d.staged = None;
            d.updates.failed(problem.refusal());
            if d.asked {
                d.notice = Some(d.updates.status());
            }
        }
    }
    refresh_menu(s);
}

/// "Restart to update": puts the update in place and starts the new version.
fn restart(s: &mut Shell, tx: &mut Tx) {
    let d = &mut s.desktop;
    let Some(staged) = d.staged.clone().filter(|_| d.updates.is_ready()) else { return };
    match install::install(&staged, true) {
        Ok(()) => {
            d.installing = true;
            // macOS opens the bundle again, now the new app; Windows' installer and the
            // AppImage's starter start it themselves.
            if Os::CURRENT == Os::Mac { tx.relaunch() } else { tx.quit() }
        }
        Err(problem) => {
            d.staged = None;
            d.updates.failed(None);
            d.notice = Some(format!("Couldn't install {}: {problem}", staged.version));
        }
    }
}

/// An update that's ready installs when the app quits, as electron-updater's
/// `autoInstallOnAppQuit` did, unless restarting already put it in.
pub fn on_quit(s: &mut Shell, _: &mut Tx) {
    let d = &mut s.desktop;
    if d.installing || !d.updates.is_ready() {
        return;
    }
    if let Some(staged) = &d.staged {
        d.installing = true;
        if let Err(problem) = install::install(staged, false) {
            eprintln!("uplink-app: update not installed on quit: {problem}");
        }
    }
}

// ---------- Links ----------

/// A link the system opened with the app (`App::on_open_url`): an open link goes where it points
/// once the person's teams and channels show it's somewhere they can see.
pub fn open_url(s: &mut Shell, url: &str, _: &mut Tx) {
    // Anything else on the scheme, such as the sign-in's own callback, isn't the app's to open.
    let Some(parsed) = link::parse(url) else { return };
    if let Some(worker) = &s.desktop.worker {
        worker.app.open();
    }
    match parsed {
        link::Link::Invite(token) => crate::setup::open_invite(s, token),
        link::Link::Open { team, path } => match link::place(&path) {
            Some(place) => {
                s.desktop.pending = Some((team, place));
                follow_link(s);
            }
            None => s.desktop.notice = Some(link::NOTHING_TO_OPEN.into()),
        },
    }
}

/// Goes to `place` in `team` as an open link would, once the teams and channels show it's
/// somewhere the person can see: a click on a banner (notify).
pub fn go(s: &mut Shell, team: String, place: link::Place) {
    s.desktop.pending = Some((team, place));
    follow_link(s);
}

/// Runs at the start of every frame: goes where a waiting link points once it can tell.
pub fn poll(s: &mut Shell) {
    if s.desktop.pending.is_some() {
        follow_link(s);
    }
}

fn follow_link(s: &mut Shell) {
    let Some((team, place)) = s.desktop.pending.take() else { return };
    // Not signed in yet, or the teams haven't come: wait for them.
    if s.teams.is_empty() {
        s.desktop.pending = Some((team, place));
        return;
    }
    let Some(index) = s.teams.iter().position(|t| t.id == team) else {
        s.desktop.notice = Some(link::NOTHING_TO_OPEN.into());
        return;
    };
    if s.team != index {
        s.open_team(index);
    }
    match &place {
        // Settings sections open the team's Inbox until the app has Settings.
        link::Place::Inbox | link::Place::Settings => s.place = ShellPlace::Inbox,
        link::Place::Channel { id, message } => match s.chat.lists(id) {
            None => s.desktop.pending = Some((team, place.clone())),
            Some(false) => s.desktop.notice = Some(link::NOTHING_TO_OPEN.into()),
            Some(true) => match message {
                Some(message) => crate::chat::open_at(s, id, message),
                None => crate::chat::open_conversation(s, id),
            },
        },
    }
}

// ---------- Open at login ----------

fn toggle_login(s: &mut Shell, _: &mut Tx) {
    change_login(s);
}

fn change_login(s: &mut Shell) {
    let d = &mut s.desktop;
    let Some(worker) = d.worker.clone() else { return };
    if d.busy {
        return;
    }
    let on = !d.login.is_some_and(LoginItemStatus::is_enabled);
    let channel = d.updates.channel;
    d.busy = true;
    worker.blocking(
        move || login::set(on, channel),
        |s, _, result| {
            let d = &mut s.desktop;
            d.busy = false;
            match result {
                Ok(status) => {
                    d.login = Some(status);
                    if status == LoginItemStatus::RequiresApproval {
                        d.notice = Some(ALLOW_LOGIN.into());
                        let _ = rune::login_item::open_settings();
                    }
                }
                Err(problem) => d.notice = Some(format!("Couldn't change Open at Login: {problem}")),
            }
            refresh_menu(s);
        },
    );
    refresh_menu(s);
}

// ---------- Command line ----------

/// What a new terminal runs for each command this app carries beside it.
fn read_commands() -> Result<Vec<path::Command>, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = exe.parent().ok_or("The app has no folder.")?;
    let names = path::COMMANDS.into_iter().filter(|name| path::launcher(dir, name, Os::CURRENT).exists());
    if Os::CURRENT == Os::Windows {
        let paths = path::read_windows_paths()?;
        return Ok(names.map(|name| path::read_windows(name, &path::launcher(dir, name, Os::Windows), &paths, env)).collect());
    }
    let dirs = path::login_shell_path().unwrap_or_else(|| path::default_path(Os::CURRENT));
    let appimage = env("APPIMAGE").is_some_and(|p| !p.is_empty());
    let link_dir = Path::new(if Os::CURRENT == Os::Mac { path::LINK_DIR } else { "/usr/bin" });
    Ok(names
        .map(|name| path::read_unix(Os::CURRENT, name, &path::launcher(dir, name, Os::CURRENT), &dirs, link_dir, appimage))
        .collect())
}

fn all_ours(commands: &[path::Command]) -> bool {
    commands.iter().all(|c| c.state == path::State::Ours)
}

/// Adds both commands, or takes this app's copies off PATH when they're on already; then reads
/// again what a new terminal runs.
fn change_path(add: bool) -> Result<(bool, String), String> {
    let commands = read_commands()?;
    let dir = std::env::current_exe().ok().and_then(|exe| exe.parent().map(Path::to_owned)).ok_or("The app has no folder.")?;
    if Os::CURRENT == Os::Windows {
        let paths = path::read_windows_paths()?;
        let ours = dir.to_string_lossy();
        let after = if add {
            // Another copy's folder leaves the PATH only when its bridge is gone.
            let gone = |entry: &str| {
                let entry = Path::new(entry.trim().trim_matches('"'));
                !entry.join("uplink-bridge.exe").exists() && !entry.join("uplink-bridge.cmd").exists()
            };
            Some(path::with_dir_first(paths.user.as_deref(), &ours, gone))
        } else {
            path::user_path_has(paths.user.as_deref(), &ours).then(|| path::without_dir(paths.user.as_deref(), &ours))
        };
        if let Some(after) = after {
            path::write_user_path(&paths, &after)?;
        }
    } else {
        let link_dir = Path::new(path::LINK_DIR);
        let changes = if add { path::adds(&commands) } else { path::removes(&commands, link_dir) };
        if add && changes.is_empty() {
            let stuck: Vec<String> = commands.iter().filter(|c| c.state != path::State::Ours).map(path::Command::describe).collect();
            return Err(stuck.join(" "));
        }
        path::apply(&changes, link_dir)?;
    }
    let now = read_commands()?;
    let on = all_ours(&now);
    let said = if on {
        "uplink and uplink-bridge now run from Uplink Room in a new terminal.".to_owned()
    } else if !add && now.iter().all(|c| c.state != path::State::Ours) {
        "uplink and uplink-bridge are off PATH.".to_owned()
    } else {
        now.iter().filter(|c| c.state != path::State::Ours).map(path::Command::describe).collect::<Vec<_>>().join(" ")
    };
    Ok((on, said))
}

fn toggle_path(s: &mut Shell, _: &mut Tx) {
    change_path_now(s);
}

fn change_path_now(s: &mut Shell) {
    let d = &mut s.desktop;
    let (Some(worker), Some(on)) = (d.worker.clone(), d.on_path) else { return };
    if d.busy {
        return;
    }
    d.busy = true;
    worker.blocking(
        move || change_path(!on),
        |s, _, result| {
            let d = &mut s.desktop;
            d.busy = false;
            match result {
                Ok((on, said)) => {
                    d.on_path = Some(on);
                    d.notice = Some(said);
                }
                Err(problem) => d.notice = Some(problem),
            }
            refresh_menu(s);
        },
    );
    refresh_menu(s);
}

// ---------- Menus ----------

fn website(_: &mut Shell, tx: &mut Tx) {
    if let Err(e) = tx.open_url(WEBSITE) {
        eprintln!("uplink-app: couldn't open {WEBSITE}: {e}");
    }
}

/// The app's own menu items: in the app menu on macOS (after About), and under an Uplink Room
/// menu on Windows, whose window menus hold only named menus. Linux has no native menus in Rune.
fn menu(d: &Desktop) -> Vec<MenuItem<Shell>> {
    let here = |item: MenuItem<Shell>| if Os::CURRENT == Os::Windows { item.menu("Uplink Room") } else { item };
    let checking = matches!(d.updates.phase, Phase::Off(_)) || !d.updates.can_check_now();
    let mut items = vec![here(MenuItem::new("Check for Updates…", check_now).id("check-updates").enabled(!checking))];
    if let Some(status) = d.login.filter(|s| !matches!(s, LoginItemStatus::Unsupported | LoginItemStatus::NotFound)) {
        let item = MenuItem::new("Open at Login", toggle_login).id("open-at-login").checked(status.is_enabled());
        items.push(here(item.enabled(!d.busy)));
    }
    if let Some(on) = d.on_path {
        let title = if on { "Remove Command Line Tools from PATH" } else { "Add Command Line Tools to PATH" };
        items.push(here(MenuItem::new(title, toggle_path).id("command-line").enabled(!d.busy)));
    }
    items.push(MenuItem::new("Uplink Room website", website).id("website").menu("Help"));
    items
}

fn refresh_menu(s: &Shell) {
    let Some(worker) = &s.desktop.worker else { return };
    if Os::CURRENT == Os::Linux {
        return;
    }
    if let Err(e) = worker.app.set_menu(menu(&s.desktop)) {
        eprintln!("uplink-app: menu not set: {e}");
    }
}

// ---------- Settings, General ----------

/// Where the app stands, for Settings, General: the same actions the app menu offers on macOS
/// and Windows, which Linux has no menus for.
pub(crate) struct About {
    pub version: &'static str,
    /// Where updates stand, in a sentence.
    pub status: String,
    /// Whether Check for updates can run now.
    pub can_check: bool,
    /// Whether the app opens at login, where this system and build can say and change it.
    pub login: Option<bool>,
    /// Whether `uplink` and `uplink-bridge` run this app's copies, where the app can put them on
    /// PATH (macOS and Windows).
    pub on_path: Option<bool>,
    /// Open at Login or Add to PATH is changing.
    pub busy: bool,
}

/// Whether the app can put `uplink` and `uplink-bridge` on PATH here: macOS and Windows. On
/// Linux the .deb links them into /usr/bin when it installs, and the AppImage can't.
pub(crate) const CAN_ADD_TO_PATH: bool = !matches!(Os::CURRENT, Os::Linux);

pub(crate) fn about(s: &Shell) -> About {
    let d = &s.desktop;
    About {
        version: VERSION,
        status: d.updates.status(),
        can_check: !matches!(d.updates.phase, Phase::Off(_)) && d.updates.can_check_now(),
        login: d.login.filter(|s| !matches!(s, LoginItemStatus::Unsupported | LoginItemStatus::NotFound)).map(LoginItemStatus::is_enabled),
        on_path: d.on_path,
        busy: d.busy,
    }
}

/// Check for updates, from Settings: how it ends is said, as from the menu.
pub(crate) fn check_for_updates(s: &mut Shell) {
    check(s, true);
}

/// Open at Login, from Settings: turns it to `on`, unless it already is.
pub(crate) fn set_open_at_login(s: &mut Shell, on: bool) {
    if about(s).login.is_some_and(|now| now != on) {
        change_login(s);
    }
}

/// Add to PATH, from Settings: puts the commands on PATH or takes them off, unless they already are.
pub(crate) fn set_on_path(s: &mut Shell, on: bool) {
    if s.desktop.on_path.is_some_and(|now| now != on) {
        change_path_now(s);
    }
}

/// Settings, General as an installed build shows it: up to date and opening at login, with the
/// commands on PATH where the app can put them there.
pub fn show_sample_about(s: &mut Shell) {
    let d = &mut s.desktop;
    d.updates = Updates::new(VERSION, None);
    d.updates.check(Instant::now());
    d.updates.not_available();
    d.login = Some(LoginItemStatus::Enabled);
    d.on_path = (Os::CURRENT != Os::Linux).then_some(true);
}

// ---------- The sidebar ----------

fn close_notice(s: &mut Shell) {
    s.desktop.notice = None;
}

/// The bottom of the sidebar: a notice, and "Restart to update" once an update is ready
/// (components/UpdateReady.tsx).
pub fn foot(s: &Shell) -> Option<El> {
    let d = &s.desktop;
    let ready = d.updates.next.as_deref().filter(|_| d.updates.is_ready());
    if d.notice.is_none() && ready.is_none() {
        return None;
    }
    let mut foot = col().key("sidebar/foot").w_full().padding(12.0).gap(10.0).border_sides([1.0, 0.0, 0.0, 0.0], color(LINE));
    if let Some(notice) = &d.notice {
        foot = foot.child(
            row()
                .key("desktop/notice")
                .w_full()
                .gap(6.0)
                .child(text(notice.as_str()).key("desktop/notice/text").font(SMALL).color(color(MUTED)).wrap().grow(1.0).min_w(0.0))
                .child(icon_button("desktop/notice/close", "Close", &icons::X, 22.0).on_press(close_notice)),
        );
    }
    if let Some(next) = ready {
        foot = foot.child(
            row()
                .key("update-ready")
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    text(format!("Version {next} is ready"))
                        .key("update-ready/text")
                        .font(BODY)
                        .color(color(TEXT))
                        .grow(1.0)
                        .min_w(0.0)
                        // Beside Restart to update it had room for "Version 0.3.1 is r…": it wraps.
                        .wrap(),
                )
                .child(crate::people::button("update-ready/restart", "Restart to update", false).on_press_tx(restart)),
        );
    }
    Some(foot)
}

/// An update downloaded, checked and waiting, as the sidebar shows it.
pub fn show_sample_ready(s: &mut Shell, next: &str) {
    let d = &mut s.desktop;
    d.updates = Updates::new("0.3.0", None);
    d.updates.check(Instant::now());
    d.updates.available(next);
    d.updates.downloaded();
    d.updates.prepared();
}

#[cfg(test)]
mod tests;
