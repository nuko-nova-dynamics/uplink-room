//! Setup and onboarding (DESIGN.md, Onboarding): signing in, making a team or joining one with an
//! invite (a join link the app was opened with, or a link or code pasted in), and the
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
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::account;
use crate::desktop::link;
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
    /// How the step shown came: from another step, and whether back to an earlier one. A step
    /// comes in from the side you went; one the setup opened on just shows with the dialog.
    turn: Turn,
    /// The welcome's plan waits a frame after an invite you accepted brings you to it, so it can
    /// come in line by line (the room's answer itself lands still).
    held: bool,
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
    /// What the team step last tried, so its button offers Try again after a refusal.
    tried: Option<Tried>,
    /// The invite being looked at, from a join link or pasted in. Its token is a secret, held
    /// only here until the invite is accepted or put away.
    joining: Option<Joining>,
    /// The team just made or joined, opened once your teams load again.
    joined: Option<String>,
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
    /// You signed out of this computer, so the sign-in step says so.
    signed_out: bool,
    /// The team step opened from the rail's Add a team, beside the teams you have, so a reload of
    /// your teams leaves it open rather than starting the first-run setup.
    adding: bool,
}

impl Setup {
    /// What a sign-out keeps: the app's store and the app itself. The rest (the bridge too, which
    /// stops) starts again with the next sign-in.
    pub(crate) fn kept(&mut self) -> Setup {
        Setup { prefs: self.prefs.take(), handle: self.handle.take(), ..Setup::default() }
    }

    /// Whether this computer's bridge is running, sharing it with the team.
    pub(crate) fn sharing(&self) -> bool {
        self.bridge.is_some()
    }
}

/// Which way the setup last moved between steps.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
enum Turn {
    /// The setup opened on this step.
    #[default]
    Opened,
    Forward,
    Back,
}

/// The setup's steps. Signing in and the team come first when they're needed; the rest is the
/// first-run setup, with its dots. They're in the order you go through them.
#[derive(Clone, Copy, PartialEq, PartialOrd, Debug)]
pub enum Step {
    SignIn,
    Team,
    /// What an invite joins, before joining (`invites.preview`, the Electron app's Join dialog).
    Join,
    Welcome,
    Permissions,
    Machine,
    Agents,
    Done,
}

/// What the team step tried last.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Tried {
    Create,
    Join,
}

/// An invite and what the room says it joins, once it has said.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Joining {
    token: String,
    preview: Option<Preview>,
}

/// `invites.preview`'s answer. An invalid token says only its state.
#[derive(Deserialize, Clone, PartialEq, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Preview {
    /// valid, expired, used, revoked or invalid.
    state: String,
    /// match when this sign-in may accept it; other or unverified when it can't.
    #[serde(default)]
    account: String,
    /// The invited address, masked ("a…@example.com").
    #[serde(default)]
    invite_for: String,
    signed_in_as: Option<String>,
    #[serde(default)]
    team_id: String,
    #[serde(default)]
    team_name: String,
    inviter_name: Option<String>,
    /// The invited address in full, only when it's this sign-in's own.
    email: Option<String>,
    #[serde(default)]
    role: String,
    expires_at: Option<f64>,
    #[serde(default)]
    already_member: bool,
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
    /// Shows `step`, or closes the setup with none, noting which way that went.
    fn show(&mut self, step: Option<Step>) {
        self.turn = match (self.step, step) {
            (Some(from), Some(to)) if to < from => Turn::Back,
            (Some(from), Some(to)) if to != from => Turn::Forward,
            (Some(_), Some(_)) => self.turn,
            _ => Turn::Opened,
        };
        self.step = step;
        self.held = false;
        self.adding &= step == Some(Step::Team);
    }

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

/// This computer's preferences for the app, opened the first time they're needed. Tests and
/// headless renders keep theirs in memory, so they never read or write the real ones.
pub fn prefs(s: &mut Shell) -> &mut Prefs {
    s.setup.prefs.get_or_insert_with(|| if cfg!(test) || rune::is_headless() { Prefs::memory() } else { Prefs::open(APP_ID) })
}

/// The app itself, once it has started, for work that finishes off the UI thread.
pub fn handle(s: &Shell) -> Option<AppHandle<Shell>> {
    s.setup.handle.clone()
}

/// No sign-in this computer can use: the setup asks you to sign in, with `problem` saying what
/// was wrong with the one it has.
pub fn sign_in(s: &mut Shell, handle: AppHandle<Shell>, problem: Option<String>) {
    s.setup.handle = Some(handle);
    s.setup.show(Some(Step::SignIn));
    s.setup.busy = false;
    s.setup.problem = problem;
}

/// You signed out (Settings, Account): the setup's sign-in step, saying so, with `note` when
/// something about it needs saying (the sign-in couldn't be revoked in the room).
pub fn signed_out(s: &mut Shell, note: Option<String>) {
    s.setup.show(Some(Step::SignIn));
    s.setup.busy = false;
    s.setup.signed_out = true;
    s.setup.problem = note;
}

/// Why the last thing the setup tried didn't work, as it shows it.
#[cfg(test)]
pub fn problem(s: &Shell) -> Option<&str> {
    s.setup.problem.as_deref()
}

/// Runs the `uplink` command the app ships with to its end.
pub(crate) async fn run_uplink(args: Vec<String>) -> Result<String, String> {
    tools::run("uplink", args).await
}

/// Signed in: the app opens its store, and runs this computer's bridge if it's linked.
pub fn connected(s: &mut Shell, handle: AppHandle<Shell>) {
    s.setup.handle = Some(handle);
    prefs(s);
    crate::sounds::load(s);
    crate::av::load(s);
    crate::notify::prefs(s);
    if s.setup.step == Some(Step::SignIn) {
        s.setup.show(None);
        s.setup.busy = false;
        s.setup.problem = None;
    }
    s.setup.signed_out = false;
    // Signed in again for an invite: it's looked at again once your teams load.
    if s.setup.step == Some(Step::Join) {
        s.setup.busy = false;
    }
    if matches!(paired_machine(), Ok(Some(_))) {
        serve(s);
    }
}

/// Your teams have loaded (`people.me`): with none, the setup asks you to make or join one; with
/// some, a computer that hasn't had its first-run setup gets it.
pub fn teams_loaded(s: &mut Shell, me: &str) {
    s.setup.me = me.to_owned();
    let made_or_joined = s.setup.joined.is_some();
    // The team just made or joined opens, in place of the first.
    if let Some(team) = s.setup.joined.take() {
        if let Some(i) = s.teams.iter().position(|t| t.id == team) {
            s.open_team(i);
        }
        if matches!(s.setup.step, Some(Step::Team | Step::Join)) {
            s.setup.show(None);
        }
        s.setup.busy = false;
        s.setup.tried = None;
    }
    // A join link waits on the teams: it's what you see first.
    if s.setup.joining.is_some() {
        look_up(s);
        return;
    }
    if s.teams.is_empty() {
        s.setup.show(Some(Step::Team));
        s.setup.busy = false;
        return;
    }
    let done = s.setup.prefs.as_ref().and_then(|prefs| prefs.get::<bool>(ONBOARDED)).unwrap_or(false);
    if (s.setup.step == Some(Step::Team) && !s.setup.adding) || (!done && s.setup.step.is_none()) {
        first_run(s);
        if made_or_joined {
            hold_welcome(s);
        }
    }
}

/// Your own press made or joined the team that brought you to the welcome, but the room's answer
/// lands still: its plan comes a frame later, line by line, as the moment it is.
fn hold_welcome(s: &mut Shell) {
    let Some(room) = &s.room else { return };
    s.setup.held = true;
    room.after(std::time::Duration::ZERO, |s, tx| {
        if s.setup.held {
            s.setup.held = false;
            tx.animated();
        }
    });
}

/// Opens the first-run setup at its welcome.
/// What this computer is called in setup's words: a Mac, a PC or a computer.
pub(crate) fn device() -> &'static str {
    if cfg!(target_os = "macos") {
        "Mac"
    } else if cfg!(target_os = "windows") {
        "PC"
    } else {
        "computer"
    }
}

pub fn first_run(s: &mut Shell) {
    let setup = &mut s.setup;
    setup.show(Some(Step::Welcome));
    setup.busy = false;
    setup.problem = None;
    setup.permissions = permissions::read();
    setup.opened.clear();
    let device = device();
    let name = match setup.first_name() {
        "" => format!("My {device}"),
        first => format!("{first}'s {device}"),
    };
    setup.machine = TextEdit::new(name);
    check_link(s);
}

/// The rail's Add a team: the step for making or joining one, which Not now closes.
pub fn add_team(s: &mut Shell) {
    let setup = &mut s.setup;
    setup.problem = None;
    setup.tried = None;
    setup.show(Some(Step::Team));
    setup.adding = true;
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

/// Makes a team named in the form (`teams.create`), then loads your teams again, which opens it
/// and the first-run setup.
fn create_team(s: &mut Shell) {
    let setup = &mut s.setup;
    let name = setup.team_name.text.trim().to_owned();
    if name.is_empty() || setup.busy {
        return;
    }
    let Some(room) = &s.room else { return };
    setup.busy = true;
    setup.problem = None;
    setup.tried = Some(Tried::Create);
    let mut args = Map::new();
    args.insert("name".into(), Value::String(name));
    let invite = setup.joining.as_ref().map(|j| j.token.clone());
    room.call("teams.create", args, move |s, _, answer| made(s, invite.as_deref(), answer));
}

/// The room's answer to making a team, asked while `invite` (if any) was shown. Once another
/// invite was opened in its place, the answer leaves that invite alone: a refusal is dropped,
/// and a new team only loads your teams again, so it is listed.
fn made(s: &mut Shell, invite: Option<&str>, answer: Answer) {
    if s.setup.joining.as_ref().map(|j| j.token.as_str()) == invite {
        joined(s, answer);
    } else if let (Ok(_), Some(room)) = (answer, &s.room) {
        account::load_teams(room);
    }
}

/// A team was made or joined: your teams load again, and it opens.
fn joined(s: &mut Shell, answer: crate::room::Answer) {
    match answer {
        Ok(team) => {
            s.setup.joined = team.as_str().map(str::to_owned);
            s.setup.joining = None;
            s.setup.invite = TextEdit::default();
            if let Some(room) = &s.room {
                account::load_teams(room);
            }
        }
        Err(problem) => {
            s.setup.busy = false;
            s.setup.problem = Some(problem);
        }
    }
}

/// Looks up the invite link or code pasted in the team step.
fn paste_invite(s: &mut Shell) {
    if s.setup.busy || s.setup.invite.text.trim().is_empty() {
        return;
    }
    match link::invite_token(&s.setup.invite.text) {
        Some(token) => open_invite(s, token),
        None => {
            s.setup.tried = Some(Tried::Join);
            s.setup.problem = Some(
                "That isn't an invite link or code. Copy the whole link from your invite email, or the code whoever invited you sent.".into(),
            );
        }
    }
}

/// An invite to look at: from a join link the app was opened with, or pasted in. Before you're
/// signed in it waits, and shows once your teams have loaded.
pub fn open_invite(s: &mut Shell, token: String) {
    s.setup.joining = Some(Joining { token, preview: None });
    if s.room.is_some() && s.setup.step != Some(Step::SignIn) {
        look_up(s);
    }
}

/// Shows the invite and asks the room what it joins (`invites.preview`).
fn look_up(s: &mut Shell) {
    let Some(joining) = &mut s.setup.joining else { return };
    joining.preview = None;
    let token = joining.token.clone();
    s.setup.show(Some(Step::Join));
    s.setup.busy = false;
    s.setup.problem = None;
    let Some(room) = &s.room else { return };
    let mut args = Map::new();
    args.insert("token".into(), Value::String(token.clone()));
    room.call("invites.preview", args, move |s, _, answer| {
        // An answer about an invite put away, or replaced by another, is dropped.
        let Some(joining) = s.setup.joining.as_mut().filter(|j| j.token == token) else { return };
        match answer.and_then(|value| serde_json::from_value::<Preview>(value).map_err(|e| e.to_string())) {
            Ok(preview) => joining.preview = Some(preview),
            Err(problem) => s.setup.problem = Some(format!("Couldn't check the invite: {}", problem.trim_end_matches('.'))),
        }
    });
}

/// Joins the team the invite is for (`invites.accept`).
fn accept_invite(s: &mut Shell) {
    let setup = &mut s.setup;
    let Some(joining) = &setup.joining else { return };
    if setup.busy {
        return;
    }
    let Some(room) = &s.room else { return };
    setup.busy = true;
    setup.problem = None;
    let token = joining.token.clone();
    let mut args = Map::new();
    args.insert("token".into(), Value::String(token.clone()));
    room.call("invites.accept", args, move |s, _, answer| accepted(s, &token, answer));
}

/// The room's answer to joining with the invite `token`. Once that invite was put away, or
/// another opened in its place, the answer leaves the invite shown now alone: a refusal is
/// dropped, and a join only loads your teams again, so the team is listed.
fn accepted(s: &mut Shell, token: &str, answer: Answer) {
    if s.setup.joining.as_ref().is_some_and(|j| j.token == token) {
        joined(s, answer);
    } else if let (Ok(_), Some(room)) = (answer, &s.room) {
        account::load_teams(room);
    }
}

/// Opens the team an invite is for that you're already in, and puts the invite away.
fn open_invited_team(s: &mut Shell) {
    let Some(team) = s.setup.joining.as_ref().and_then(|j| j.preview.as_ref()).map(|p| p.team_id.clone()) else { return };
    s.setup.joining = None;
    s.setup.problem = None;
    match s.teams.iter().position(|t| t.id == team) {
        Some(i) => {
            s.open_team(i);
            s.setup.show(None);
            s.place = Place::Inbox;
        }
        None => {
            s.setup.joined = Some(team);
            if let Some(room) = &s.room {
                account::load_teams(room);
            }
        }
    }
}

/// Puts the invite away: back to making or joining a team when you have none, else closed.
fn put_invite_away(s: &mut Shell) {
    let setup = &mut s.setup;
    setup.joining = None;
    setup.busy = false;
    setup.problem = None;
    setup.show(s.teams.is_empty().then_some(Step::Team));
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
    s.setup.show(Some(step));
    s.setup.problem = None;
    if step == Step::Permissions {
        s.setup.permissions = permissions::read();
    }
}

/// Ends the first-run setup on this computer, done or skipped, and opens the Inbox.
fn finish(s: &mut Shell) {
    s.setup.show(None);
    s.setup.problem = None;
    if let Some(prefs) = &mut s.setup.prefs {
        // Unsaved, the setup only shows again the next time the app opens.
        prefs.set(ONBOARDED, &true).ok();
    }
    s.place = Place::Inbox;
    s.chat.close();
}

/// The team step with a team being made, as headless renders show it.
pub fn show_sample_creating(s: &mut Shell) {
    show_sample(s, Step::Team);
    s.setup.team_name = TextEdit::new("Reef Lab");
    s.setup.busy = true;
    s.setup.tried = Some(Tried::Create);
}

/// An invite looked up, with the room's answer `preview` (or still checking, with none).
pub fn show_sample_invite(s: &mut Shell, preview: Option<Value>) {
    show_sample(s, Step::Join);
    s.setup.joining = Some(Joining {
        token: "uri_0123456789abcdef".into(),
        preview: preview.map(|p| serde_json::from_value(p).expect("the sample is what invites.preview answers")),
    });
}

/// A valid invite to the sample team for its own verified address.
pub fn sample_preview() -> Value {
    serde_json::json!({
        "state": "valid", "account": "match", "inviteFor": "j…@example.com", "signedInAs": "j…@example.com",
        "teamId": "t-reef", "teamName": "Reef Lab", "inviterName": "Maria", "email": "julio@example.com",
        "role": "member", "expiresAt": crate::inbox::wall_ms() + 5.0 * 24.0 * 3_600_000.0, "alreadyMember": false,
    })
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
    s.setup.show(Some(step));
}

/// The sample with this computer linked and the agent tools added, as the Done step sums it up.
pub fn show_sample_done(s: &mut Shell) {
    show_sample(s, Step::Done);
    s.setup.link = Link::Linked("Julio's Mac".into());
    s.setup.tools = [Outcome::Done, Outcome::Done, Outcome::Failed("codex isn't installed here: it isn't on PATH.".into()), Outcome::Not];
}
