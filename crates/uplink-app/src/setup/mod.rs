//! Setup and onboarding (DESIGN.md, Onboarding): signing in, making or joining a team, and the
//! first-run setup each computer shows once: the macOS permissions calls use, linking this computer
//! so it's shared through its bridge, and the agent tools `uplink skills install` and `uplink mcp
//! install` add. Signing in, pairing and the agent tools run the `uplink` and `uplink-bridge`
//! programs the app ships with, so the app and the command line keep one sign-in (cli.json) and
//! one pairing (bridge.json).

mod permissions;
#[cfg(test)]
mod tests;
mod tools;
mod view;

use std::fs;

use rune::prefs::Prefs;
use rune::{AppHandle, TextEdit};
use serde_json::{Map, Value};

use crate::account;
use crate::room::{Answer, Watch};
use crate::shell::{Place, Shell};

pub use permissions::{Permission, Status};
pub use view::overlay;

/// Where the app keeps what it remembers on this computer (the Electron app's `appId`).
const APP_ID: &str = "com.nukonovadynamics.uplinkroom";
/// Set once this computer's first-run setup is done or skipped (the Electron app's
/// `uplink.onboarded`).
const ONBOARDED: &str = "onboarded";

#[derive(Default)]
pub struct Setup {
    /// The step shown, while the setup is open.
    step: Option<Step>,
    /// The app's store on this computer, once the app has started.
    prefs: Option<Prefs>,
    /// The app itself, for what finishes off the UI thread: signing in, and macOS's answers.
    handle: Option<AppHandle<Shell>>,
    /// Your name, as the room has it.
    me: String,
    busy: bool,
    /// Why the last thing tried didn't work.
    problem: Option<String>,
    team_name: TextEdit,
    invite: TextEdit,
    /// Each permission this computer asks for, with what macOS says of it now. Empty except on
    /// macOS, where the setup shows its Permissions step.
    permissions: Vec<(Permission, Status)>,
    /// The permissions whose System Settings pane was opened, which then say how to finish there.
    opened: Vec<Permission>,
    link: Link,
    machine: TextEdit,
    /// Each agent tool's install, by [`Tool`].
    tools: [Outcome; 4],
    /// The bridge the app runs (`uplink-bridge run`) while this computer is linked, which shares
    /// it with the team. Dropping it stops the bridge.
    bridge: Option<Watch>,
}

/// The setup's steps. Signing in and the team come first when they're needed; the rest is the
/// first-run setup, with its dots.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Step {
    SignIn,
    Team,
    Welcome,
    Permissions,
    Machine,
    Agents,
    Done,
}

/// This computer's link to the team, as the Machine step shows it (views/setupSpec.ts, `pairView`).
#[derive(Default, Clone, PartialEq)]
enum Link {
    /// Reading bridge.json and the team's machines.
    #[default]
    Checking,
    /// Not linked, or replacing the pairing was confirmed: the name to link it as.
    Form,
    /// Linked before the setup opened, as this machine.
    Paired(String),
    /// Asked to replace the pairing, which stops its terminals, deletes the profiles and threads
    /// kept here, and gives the computer a new identity in the room.
    ConfirmReplace(String),
    /// Linked during this setup, as this machine.
    Linked(String),
    /// bridge.json couldn't be read, which isn't the same as not linked.
    Unknown(String),
}

/// The agent tools the setup adds, as `uplink skills install` and `uplink mcp install` do.
#[derive(Clone, Copy, PartialEq)]
enum Tool {
    Skill,
    Claude,
    Codex,
    Hermes,
}

const TOOLS: [Tool; 4] = [Tool::Skill, Tool::Claude, Tool::Codex, Tool::Hermes];

impl Tool {
    fn args(self) -> Vec<String> {
        let words: &[&str] = match self {
            Tool::Skill => &["skills", "install"],
            Tool::Claude => &["mcp", "install", "claude"],
            Tool::Codex => &["mcp", "install", "codex"],
            Tool::Hermes => &["mcp", "install", "hermes"],
        };
        words.iter().map(|w| (*w).to_owned()).chain(["--json".to_owned()]).collect()
    }
}

#[derive(Default, Clone, PartialEq)]
enum Outcome {
    #[default]
    Not,
    Busy,
    Done,
    Failed(String),
}

impl Setup {
    /// The first-run setup's steps on this computer: Permissions only where there are any to ask.
    fn steps(&self) -> Vec<Step> {
        let mut steps = vec![Step::Welcome];
        if !self.permissions.is_empty() {
            steps.push(Step::Permissions);
        }
        steps.extend([Step::Machine, Step::Agents, Step::Done]);
        steps
    }

    /// Your first name, as the setup greets you.
    fn first_name(&self) -> &str {
        self.me.split_whitespace().next().unwrap_or("")
    }

    /// Whether the step has something left that "Skip for now" passes over.
    fn pending(&self, step: Step) -> bool {
        match step {
            Step::Permissions => self.permissions.iter().any(|(_, status)| *status != Status::Allowed),
            Step::Machine => matches!(self.link, Link::Form | Link::ConfirmReplace(_) | Link::Unknown(_)),
            Step::Agents => self.tools.iter().any(|tool| *tool != Outcome::Done),
            _ => false,
        }
    }
}

/// No sign-in this computer can use: the setup asks you to sign in, with `problem` saying what
/// was wrong with the one it has.
pub fn sign_in(s: &mut Shell, handle: AppHandle<Shell>, problem: Option<String>) {
    s.setup.handle = Some(handle);
    s.setup.step = Some(Step::SignIn);
    s.setup.busy = false;
    s.setup.problem = problem;
}

/// Signed in: the app opens its store, and runs this computer's bridge if it's linked.
pub fn connected(s: &mut Shell, handle: AppHandle<Shell>) {
    s.setup.handle = Some(handle);
    s.setup.prefs = Some(Prefs::open(APP_ID));
    if s.setup.step == Some(Step::SignIn) {
        s.setup.step = None;
        s.setup.busy = false;
        s.setup.problem = None;
    }
    if matches!(paired_machine(), Ok(Some(_))) {
        serve(s);
    }
}

/// Your teams have loaded (`people.me`): with none, the setup asks you to make or join one; with
/// some, a computer that hasn't had its first-run setup gets it.
pub fn teams_loaded(s: &mut Shell, me: &str) {
    s.setup.me = me.to_owned();
    if s.teams.is_empty() {
        s.setup.step = Some(Step::Team);
        s.setup.busy = false;
        return;
    }
    let done = s.setup.prefs.as_ref().and_then(|prefs| prefs.get::<bool>(ONBOARDED)).unwrap_or(false);
    if s.setup.step == Some(Step::Team) || (!done && s.setup.step.is_none()) {
        first_run(s);
    }
}

/// Opens the first-run setup at its welcome.
pub fn first_run(s: &mut Shell) {
    let setup = &mut s.setup;
    setup.step = Some(Step::Welcome);
    setup.busy = false;
    setup.problem = None;
    setup.permissions = permissions::read();
    setup.opened.clear();
    let device = if cfg!(target_os = "macos") { "Mac" } else { "computer" };
    let name = match setup.first_name() {
        "" => format!("My {device}"),
        first => format!("{first}'s {device}"),
    };
    setup.machine = TextEdit::new(name);
    check_link(s);
}

/// Runs `uplink login`, which signs you in in the browser and saves the sign-in for the app and
/// the command line, then connects again.
fn start_sign_in(s: &mut Shell) {
    let Some(handle) = s.setup.handle.clone() else { return };
    if s.setup.busy {
        return;
    }
    s.setup.busy = true;
    s.setup.problem = None;
    std::thread::spawn(move || {
        let signed_in = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())
            .and_then(|runtime| runtime.block_on(tools::run("uplink", vec!["login".into(), "--json".into()])));
        match signed_in {
            Ok(_) => account::connect(handle),
            Err(problem) => handle.update(move |s, _| {
                s.setup.busy = false;
                s.setup.problem = Some(problem);
            }),
        }
    });
}

/// Makes a team (`teams.create`) or joins one with an invite (`invites.accept`), then loads your
/// teams again, which opens the first-run setup.
fn join_team(s: &mut Shell, create: bool) {
    let setup = &mut s.setup;
    let (function, field, value) = if create {
        ("teams.create", "name", setup.team_name.text.trim().to_owned())
    } else {
        ("invites.accept", "token", setup.invite.text.trim().to_owned())
    };
    if value.is_empty() || setup.busy {
        return;
    }
    let Some(room) = &s.room else { return };
    setup.busy = true;
    setup.problem = None;
    let mut args = Map::new();
    args.insert(field.into(), Value::String(value));
    room.call(function, args, |s, _, answer| match answer {
        Ok(_) => {
            if let Some(room) = &s.room {
                account::load_teams(room);
            }
        }
        Err(problem) => {
            s.setup.busy = false;
            s.setup.problem = Some(problem);
        }
    });
}

/// The machine id in bridge.json, when this computer is linked.
fn paired_machine() -> Result<Option<String>, String> {
    let path = uplink_core::bridge::home()?.join("bridge.json");
    let saved = match fs::read_to_string(&path) {
        Ok(saved) => saved,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("Could not read {}: {e}", path.display())),
    };
    let saved: Value =
        serde_json::from_str(&saved).map_err(|_| format!("{} isn't a bridge config", path.display()))?;
    if saved["token"].as_str().is_none_or(str::is_empty) {
        return Ok(None);
    }
    Ok(saved["machineId"].as_str().map(str::to_owned))
}

/// Reads this computer's link: from bridge.json, and its machine's name from the team's machines.
fn check_link(s: &mut Shell) {
    s.setup.link = match paired_machine() {
        Ok(None) => Link::Form,
        Err(problem) => Link::Unknown(problem),
        Ok(Some(machine)) => {
            let (Some(room), Some(team)) = (&s.room, s.team_id()) else {
                s.setup.link = Link::Paired("this computer".into());
                return;
            };
            room.call("machines.list", team_args(team), move |s, _, answer| {
                let name = answer
                    .ok()
                    .and_then(|machines| {
                        machines.as_array()?.iter().find(|m| m["machineId"] == machine.as_str())?["name"]
                            .as_str()
                            .map(str::to_owned)
                    })
                    .unwrap_or_else(|| "this computer's machine".into());
                if s.setup.link == Link::Checking {
                    s.setup.link = Link::Paired(name);
                }
            });
            Link::Checking
        }
    };
}

fn team_args(team: &str) -> Map<String, Value> {
    let mut args = Map::new();
    args.insert("teamId".into(), Value::String(team.to_owned()));
    args
}

/// Links this computer as the machine named in the form: a pairing code from the room
/// (`machines.createPairingCode`), `uplink-bridge pair` with it, then the bridge, which shares it.
fn link(s: &mut Shell) {
    let name = s.setup.machine.text.trim().to_owned();
    if name.is_empty() || s.setup.busy {
        return;
    }
    let (Some(room), Some(team)) = (&s.room, s.team_id()) else { return };
    let mut args = team_args(team);
    args.insert("name".into(), Value::String(name.clone()));
    s.setup.busy = true;
    s.setup.problem = None;
    room.call("machines.createPairingCode", args, move |s, _, answer| pair(s, name, answer));
}

fn pair(s: &mut Shell, name: String, answer: Answer) {
    let Some(room) = s.room.clone() else { return };
    let code = answer.and_then(|made| made["code"].as_str().map(str::to_owned).ok_or_else(|| "The room made no code.".to_owned()));
    let (code, url) = match code.and_then(|code| Ok((code, room.deployment_url()?))) {
        Ok(found) => found,
        Err(problem) => return link_failed(s, problem),
    };
    // A bridge keeps its pairing in memory, and `pair` refuses while one runs: the app's own
    // stops first.
    s.setup.bridge = None;
    let work = tools::run("uplink-bridge", vec!["pair".into(), code, "--url".into(), url]);
    room.run(work, move |s, _, paired| match paired {
        Ok(_) => {
            s.setup.busy = false;
            s.setup.link = Link::Linked(name);
            serve(s);
        }
        Err(problem) => link_failed(s, problem),
    });
}

fn link_failed(s: &mut Shell, problem: String) {
    s.setup.busy = false;
    let problem = problem.trim_end_matches('.');
    s.setup.problem = Some(format!(
        "Couldn't link this computer: {problem}. Try again, or link it later in Settings, Machines."
    ));
}

/// Runs this computer's bridge while the app is open, as the Electron app did (main/bridge.ts,
/// `startBridge`), unless `UPLINK_NO_BRIDGE` is set. One the person runs themselves holds the
/// bridge's socket, and this one then exits.
fn serve(s: &mut Shell) {
    if s.setup.bridge.is_some() || std::env::var_os("UPLINK_NO_BRIDGE").is_some() {
        return;
    }
    let Some(room) = &s.room else { return };
    s.setup.bridge = Some(room.spawn(tools::serve(), |s, _, _| s.setup.bridge = None));
}

/// Adds one agent tool with the `uplink` the app ships with.
fn install(s: &mut Shell, tool: Tool) {
    let i = TOOLS.iter().position(|t| *t == tool).expect("every tool is listed");
    let Some(room) = &s.room else { return };
    if s.setup.tools[i] == Outcome::Busy {
        return;
    }
    s.setup.tools[i] = Outcome::Busy;
    room.run(tools::run("uplink", tool.args()), move |s, _, done| {
        s.setup.tools[i] = match done {
            Ok(_) => Outcome::Done,
            Err(problem) => Outcome::Failed(problem),
        };
    });
}

/// Asks for a permission: macOS's own prompt where it has one, else its System Settings pane.
fn ask(s: &mut Shell, permission: Permission) {
    let status = s.setup.permissions.iter().find(|(p, _)| *p == permission).map(|(_, status)| *status);
    if status == Some(Status::NotAsked) && permission == Permission::Microphone {
        let Some(handle) = s.setup.handle.clone() else { return };
        permissions::prompt_microphone(move || handle.update(|s, _| refresh_permissions(s)));
        return;
    }
    if let Err(problem) = permissions::open(permission) {
        s.setup.problem = Some(problem);
        return;
    }
    if !s.setup.opened.contains(&permission) {
        s.setup.opened.push(permission);
    }
}

/// Reads the permissions again, when the app comes back to the front from System Settings.
pub fn refresh_permissions(s: &mut Shell) {
    if s.setup.step == Some(Step::Permissions) {
        s.setup.permissions = permissions::read();
    }
}

/// The step after this one, or the end of the setup after the last.
fn forward(s: &mut Shell) {
    let Some(step) = s.setup.step else { return };
    let steps = s.setup.steps();
    match steps.iter().position(|each| *each == step).and_then(|i| steps.get(i + 1)) {
        Some(next) => go(s, *next),
        None => finish(s),
    }
}

fn back(s: &mut Shell) {
    let Some(step) = s.setup.step else { return };
    let steps = s.setup.steps();
    if let Some(i) = steps.iter().position(|each| *each == step).filter(|i| *i > 0) {
        go(s, steps[i - 1]);
    }
}

fn go(s: &mut Shell, step: Step) {
    s.setup.step = Some(step);
    s.setup.problem = None;
    if step == Step::Permissions {
        s.setup.permissions = permissions::read();
    }
}

/// Ends the first-run setup on this computer, done or skipped, and opens the Inbox.
fn finish(s: &mut Shell) {
    s.setup.step = None;
    s.setup.problem = None;
    if let Some(prefs) = &mut s.setup.prefs {
        // Unsaved, the setup only shows again the next time the app opens.
        prefs.set(ONBOARDED, &true).ok();
    }
    s.place = Place::Inbox;
    s.chat.close();
}

/// Sample states for headless renders and tests, as if signed in as the sample's Julio.
pub fn show_sample(s: &mut Shell, step: Step) {
    s.setup.me = "Julio Rivera".into();
    s.setup.machine = TextEdit::new("Julio's Mac");
    s.setup.link = Link::Form;
    s.setup.permissions = vec![
        (Permission::Microphone, Status::Allowed),
        (Permission::ScreenRecording, Status::Off),
    ];
    s.setup.step = Some(step);
}

/// The sample with this computer linked and the agent tools added, as the Done step sums it up.
pub fn show_sample_done(s: &mut Shell) {
    show_sample(s, Step::Done);
    s.setup.link = Link::Linked("Julio's Mac".into());
    s.setup.tools = [Outcome::Done, Outcome::Done, Outcome::Failed("codex isn't installed here: it isn't on PATH.".into()), Outcome::Not];
}
