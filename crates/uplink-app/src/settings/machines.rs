//! Settings, Machines: the team's linked machines with whether each is online, linking another
//! with a pairing code and the command to run there, and, for the one opened, who may use it and
//! how (its most open access, the most an agent may do on its own, its slots and how long it keeps
//! profiles), the profiles kept there, stopping and resuming sharing, and unlinking it. Admins add
//! cloud machines here when the room has them set up, and start, stop or delete them
//! (views/settings/Machines.tsx and CloudMachine.tsx).

use rune::{El, TextEdit, col, icon, row, text};
use serde::Deserialize;
use serde_json::{Map, Value};

use super::members::Named;
use super::{Asked, Settings, actions, arg, block, call_answer, field, hint, label, page, panel, secret, steady_button, tag, warn};
use crate::icons;
use crate::look::{BODY, FAINT, MUTED, SMALL, SPEAK, STRONG, TEXT, color};
use crate::people::button;
use crate::room::{Answer, Watch};
use crate::shell::Shell;

const MINUTE: f64 = 60_000.0;
pub(super) const DAY: f64 = 24.0 * 60.0 * MINUTE;

/// The access levels a terminal can have, least open first, with their names and what each
/// lets teammates do (`ACCESS_META`).
const ACCESS: [(&str, &str, &str); 4] = [
    ("watch", "View", "Teammates see terminals here without typing."),
    ("suggest", "Suggest", "Teammates propose commands, and whoever is in control decides whether to send them."),
    ("drive", "Ask for control", "One person is in control, and teammates ask them for it."),
    ("open", "Take control", "Anyone can take control, one at a time."),
];

/// The permission modes a run can have, least permissive first (`MODE_META`).
const MODES: [(&str, &str, &str); 4] = [
    ("approval-required", "Ask before acting", "Agents ask before running commands or editing files."),
    ("auto-accept-edits", "Edit files without asking", "Agents edit project files on their own and ask before running commands."),
    ("auto", "Approve safe steps itself", "A reviewer approves most requests and asks about risky ones."),
    ("full-access", "Full access", "Agents run commands and edit files anywhere on the machine without asking."),
];

/// How long a machine may keep profiles.
const KEEP: [(f64, &str); 4] = [(0.0, "No profiles"), (DAY, "1 day"), (7.0 * DAY, "7 days"), (30.0 * DAY, "30 days")];

/// A row of `machines.list`.
#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Machine {
    pub machine_id: String,
    pub name: String,
    pub belongs_to: BelongsTo,
    #[serde(default)]
    pub online: bool,
    pub last_seen_at: Option<f64>,
    pub hostname: Option<String>,
    pub os: Option<String>,
    #[serde(default)]
    pub tools: Vec<String>,
    pub most_open_access: String,
    pub most_permissive_mode: Option<String>,
    #[serde(default)]
    pub slots: f64,
    #[serde(default)]
    pub slots_in_use: f64,
    #[serde(default)]
    pub longest_profile_ms: f64,
    pub limits: Option<Limits>,
    #[serde(default)]
    pub sharing_stopped: bool,
    #[serde(default)]
    pub live_terminals: f64,
    pub cloud: Option<Cloud>,
}

#[derive(Deserialize, Clone)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum BelongsTo {
    Team,
    Person { member: Named },
}

/// The most its own bridge lets a machine's settings be.
#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Limits {
    most_open_access: String,
    slots: f64,
    longest_profile_ms: f64,
}

/// A cloud machine's state at its provider (`cloudView`).
#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Cloud {
    pub state: String,
    #[serde(default)]
    vcpus: f64,
    #[serde(default)]
    idle_minutes: f64,
    last_error: Option<String>,
    #[serde(default)]
    stop_failed: bool,
}

/// `cloudMachines.settings`: whether cloud machines can be made here, and how.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CloudSettings {
    configured: bool,
    #[serde(default)]
    region: String,
    #[serde(default)]
    vcpus: f64,
    #[serde(default)]
    vcpu_choices: Vec<f64>,
    #[serde(default)]
    idle_minutes: f64,
    /// Deletes the provider hasn't confirmed yet.
    #[serde(default)]
    deleting: Vec<Stuck>,
    /// Stops that ran out of tries: the box may still run.
    #[serde(default)]
    not_stopped: Vec<Stuck>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stuck {
    name: String,
    last_error: Option<String>,
}

/// A row of `profiles.onMachine`: a profile kept on the machine opened, and whose it is.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Kept {
    name: String,
    person: Named,
    expires_at: f64,
}

/// A row of `terminals.list` on the machine opened: who controls it, for what lowering its
/// access would hand over.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Terminal {
    terminal_id: String,
    title: Option<String>,
    tool: String,
    driver: Option<Driver>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Driver {
    member_id: String,
    name: String,
    /// For an agent: the person who added it.
    added_by: Option<Named>,
}

#[derive(Default)]
pub(crate) struct Page {
    pub list: Option<Vec<Machine>>,
    pub cloud: Option<CloudSettings>,
    /// The machine whose settings show.
    pub open: Option<String>,
    /// The profiles kept on the machine opened.
    pub kept: Option<Vec<Kept>>,
    /// The live terminals on the machine opened.
    pub terminals: Option<Vec<Terminal>>,
    /// Linking another machine, or the code just made for it.
    pub linking: Option<Linking>,
    pub adding_cloud: Option<AddingCloud>,
    /// What waits on once more, on which machine.
    pub asking: Option<(String, Act)>,
    /// What the room is doing for you now, on which machine.
    pub busy: Option<(String, Act)>,
    /// What the room refused last, to try again.
    pub failed: Option<Failed>,
    /// Counts the machines opened, so an answer about the one before is dropped.
    pick: u64,
    watch: Option<Watch>,
    terminals_watch: Option<Watch>,
}

/// Something done to one machine.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum Act {
    /// A setting (`machines.updateSettings`): its argument and value.
    Set(&'static str, Value),
    StopSharing,
    ResumeSharing,
    Unlink,
    Start,
    Stop,
    Delete,
}

impl Act {
    fn function(&self) -> &'static str {
        match self {
            Act::Set(..) => "machines.updateSettings",
            Act::StopSharing => "machines.stopSharing",
            Act::ResumeSharing => "machines.resumeSharing",
            Act::Unlink => "machines.unlink",
            Act::Start => "cloudMachines.start",
            Act::Stop => "cloudMachines.stop",
            Act::Delete => "cloudMachines.remove",
        }
    }

    /// What it was, after "Couldn't".
    fn what(&self, name: &str) -> String {
        match self {
            Act::Set(..) => format!("change {name}'s settings"),
            Act::StopSharing => format!("stop sharing on {name}"),
            Act::ResumeSharing => format!("resume sharing on {name}"),
            Act::Unlink => format!("unlink {name}"),
            Act::Start => format!("start {name}"),
            Act::Stop => format!("stop {name}"),
            Act::Delete => format!("delete {name}"),
        }
    }

    /// Its button's words, and while the room does it.
    fn said(&self) -> (&'static str, &'static str) {
        match self {
            Act::Set(..) => ("Save", "Saving"),
            Act::StopSharing => ("Stop sharing everything", "Stopping sharing"),
            Act::ResumeSharing => ("Resume sharing", "Resuming sharing"),
            Act::Unlink => ("Unlink this machine", "Unlinking"),
            Act::Start => ("Start it", "Starting"),
            Act::Stop => ("Stop it now", "Stopping"),
            Act::Delete => ("Delete this machine", "Deleting"),
        }
    }

    fn key(&self) -> &'static str {
        match self {
            Act::Set(..) => "set",
            Act::StopSharing => "stop-sharing",
            Act::ResumeSharing => "resume-sharing",
            Act::Unlink => "unlink",
            Act::Start => "start",
            Act::Stop => "stop",
            Act::Delete => "delete",
        }
    }
}

pub(crate) struct Failed {
    pub machine: String,
    pub act: Act,
    pub problem: String,
}

/// The form for linking a machine, then the code the room gave for it.
#[derive(Default)]
pub(crate) struct Linking {
    pub name: TextEdit,
    /// Whether it belongs to the team rather than to you (admins only).
    pub team: bool,
    pub busy: bool,
    /// The code request it waits on.
    pub asked: Option<Asked>,
    pub failed: Option<String>,
    pub code: Option<Code>,
}

/// A pairing code from `machines.createPairingCode`.
pub(crate) struct Code {
    pub code: String,
    pub expires_at: f64,
    pub name: String,
}

#[derive(Default)]
pub(crate) struct AddingCloud {
    pub name: TextEdit,
    pub vcpus: f64,
    pub busy: bool,
    /// The request it waits on.
    pub asked: Option<Asked>,
    pub failed: Option<String>,
}

pub(super) fn view(s: &Shell) -> El {
    let settings = &s.settings;
    let page_state = &settings.machines;
    let admin = settings.admin();
    let cloud_ok = admin && page_state.cloud.as_ref().is_some_and(|c| c.configured);
    let mut buttons = row().gap(8.0);
    if cloud_ok {
        buttons = buttons.child(button("settings/machines/add-cloud", "Add a cloud machine", false).on_press(open_cloud));
    }
    buttons = buttons.child(button("settings/machines/link", "Link a machine", true).on_press(open_link));
    let mut children = Vec::new();
    if let Some(linking) = &page_state.linking {
        children.push(link_panel(s, linking));
    } else if let Some(adding) = &page_state.adding_cloud
        && let Some(cloud) = &page_state.cloud
    {
        children.push(cloud_form(adding, cloud));
    }
    if let Some(cloud) = &page_state.cloud {
        for stuck in &cloud.not_stopped {
            let why = stuck.last_error.as_deref().map(|e| format!(" Last error: {e}.")).unwrap_or_default();
            children.push(warn("settings/machines/not-stopped", &format!(
                "{} may still be running at the provider: its stop ran out of tries. The room keeps trying to stop it.{why}",
                stuck.name
            )));
        }
        for stuck in &cloud.deleting {
            let why = stuck.last_error.as_deref().map(|e| format!(" Last error: {e}.")).unwrap_or_default();
            children.push(warn("settings/machines/deleting", &format!(
                "{} is still being deleted at the provider.{why}",
                stuck.name
            )));
        }
    }
    match &page_state.list {
        None => children.push(hint("Reading the team's machines\u{2026}").key("settings/machines/loading")),
        Some(list) if list.is_empty() => {
            let mut said = "Link a computer to share its terminals with the team: press Link a machine, then run the command it gives you on that computer.".to_owned();
            if cloud_ok {
                said.push_str(" Or add a cloud machine that starts when work needs it.");
            }
            children.push(panel("settings/machines/empty", vec![
                block().child(label("No machines linked yet")).child(hint(&said)),
            ]));
        }
        Some(list) => {
            let rows = list.iter().map(|m| machine_block(settings, m)).collect();
            children.push(panel("settings/machines/list", rows));
        }
    }
    page("Machines", Some(buttons), children)
}

/// Whether you may change `m`'s settings: a team machine's admins, or the person it belongs to.
fn can_change(settings: &Settings, m: &Machine) -> bool {
    match &m.belongs_to {
        BelongsTo::Team => settings.admin(),
        BelongsTo::Person { member } => settings.me.as_deref() == Some(member.member_id.as_str()),
    }
}

fn whose(settings: &Settings, m: &Machine) -> String {
    match &m.belongs_to {
        BelongsTo::Team => "team machine".into(),
        BelongsTo::Person { member } if settings.me.as_deref() == Some(member.member_id.as_str()) => "yours".into(),
        BelongsTo::Person { member } => format!("{}'s", member.name),
    }
}

/// Whether it can take work now, and its line in the list: "Online", "Offline, seen 3h ago", or a
/// cloud machine's state.
fn status(settings: &Settings, m: &Machine) -> (bool, String) {
    if let Some(cloud) = &m.cloud {
        let state = match cloud.state.as_str() {
            "running" if m.online => "Running".to_owned(),
            "running" | "starting" => "Starting".to_owned(),
            "creating" => "Being made".to_owned(),
            "stopping" => "Stopping".to_owned(),
            "stopped" => "Stopped, starts when a terminal or run needs it".to_owned(),
            "failed" => match &cloud.last_error {
                Some(error) => format!("Failed: {}", error.trim_end_matches('.')),
                None => "Failed".to_owned(),
            },
            "deleting" | "deleted" => "Being deleted".to_owned(),
            other => other.to_owned(),
        };
        return (cloud.state == "running" && m.online, state);
    }
    if m.online {
        return (true, "Online".into());
    }
    let seen = m.last_seen_at.map_or_else(|| "Offline, never connected".to_owned(), |at| {
        format!("Offline, seen {}", super::ago(at, settings.now_ms))
    });
    (false, seen)
}

fn machine_block(settings: &Settings, m: &Machine) -> El {
    let key = format!("settings/machine/{}", m.machine_id);
    let (up, state) = status(settings, m);
    let mut line = vec![state, whose(settings, m)];
    match m.live_terminals as u32 {
        0 => {}
        1 => line.push("1 live terminal".into()),
        n => line.push(format!("{n} live terminals")),
    }
    let open = settings.machines.open.as_deref() == Some(m.machine_id.as_str());
    let id = m.machine_id.clone();
    let kind = if m.cloud.is_some() {
        "Cloud"
    } else if matches!(m.belongs_to, BelongsTo::Team) {
        "Team"
    } else {
        "Personal"
    };
    let mut head = row()
        .w_full()
        .gap(12.0)
        .center_y()
        .child(icon(&icons::COMPUTER, 20.0).color(color(if up { SPEAK } else { FAINT })))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .center_y()
                        .child(text(m.name.as_str()).key(format!("{key}/name")).font(STRONG.mono()).color(color(TEXT)).truncate().min_w(0.0))
                        .child(tag(kind))
                        .children(m.sharing_stopped.then(|| tag("Sharing stopped").key(format!("{key}/stopped")))),
                )
                .child(text(line.join(", ")).key(format!("{key}/status")).font(SMALL).color(color(MUTED)).truncate()),
        );
    head = head.child(
        steady_button(&format!("{key}/open"), &["Manage", "Close"], if open { "Close" } else { "Manage" }, false)
            .label(format!("{} {}", if open { "Close" } else { "Manage" }, m.name))
            .on_press(move |s: &mut Shell| toggle(s, &id)),
    );
    let mut content = block().key(key.clone()).child(head);
    if let Some(failed) = &settings.machines.failed
        && failed.machine == m.machine_id
    {
        let (machine, act) = (m.machine_id.clone(), failed.act.clone());
        content = content
            .child(warn(&format!("{key}/failed"), &format!("Couldn't {}: {}", failed.act.what(&m.name), failed.problem.trim_end_matches('.'))))
            .child(actions(&format!("{key}/failed/actions"), vec![
                button(&format!("{key}/again"), "Try again", true).on_press(move |s: &mut Shell| run(s, &machine, act.clone())),
                button(&format!("{key}/failed/dismiss"), "Dismiss", false).on_press(|s: &mut Shell| s.settings.machines.failed = None),
            ]));
    }
    if open {
        content = content.child(details(settings, m));
    }
    content
}

/// The settings of the machine opened, and what can be done to it.
fn details(settings: &Settings, m: &Machine) -> El {
    let key = format!("settings/machine/{}", m.machine_id);
    let change = can_change(settings, m);
    let busy = settings.machines.busy.as_ref().filter(|(id, _)| *id == m.machine_id).map(|(_, act)| act);
    let mut facts = vec![match &m.belongs_to {
        BelongsTo::Team => "Belongs to the team".to_owned(),
        BelongsTo::Person { member } => format!("Belongs to {}", member.name),
    }];
    facts.extend(m.hostname.clone());
    facts.extend(m.os.clone());
    if let Some(cloud) = &m.cloud {
        facts.push(format!("{} vCPUs, stops after {} idle minutes", cloud.vcpus, cloud.idle_minutes));
    }
    if !m.tools.is_empty() {
        facts.push(format!("tools: {}", m.tools.join(", ")));
    }
    let mut body = col().w_full().gap(16.0).pt(8.0).child(hint(&facts.join(", ")).key(format!("{key}/facts")));
    if !change {
        let why = match &m.belongs_to {
            BelongsTo::Team => "Only admins can change team machines.".to_owned(),
            BelongsTo::Person { member } => format!("This machine belongs to {}, so only they can change it.", member.name),
        };
        body = body.child(hint(&why).key(format!("{key}/why")));
    }
    if matches!(busy, Some(Act::Set(..))) {
        body = body.child(hint("Saving\u{2026}").key(format!("{key}/saving")));
    }
    if m.cloud.as_ref().is_some_and(|c| c.stop_failed) {
        body = body.child(warn(&format!("{key}/stop-failed"), "Its last stop ran out of tries, so it may still be running at the provider. The room keeps trying to stop it."));
    }

    // Most open access: the levels above the machine's own limit can't be picked.
    let limit = m.limits.as_ref().map_or(ACCESS.len(), |l| rank(&ACCESS, &l.most_open_access) + 1);
    body = body.child(choices(
        &format!("{key}/access"),
        "Most open access allowed",
        ACCESS.iter().enumerate().map(|(i, (value, said, _))| (*value, *said, change && i < limit)).collect(),
        &m.most_open_access,
        &m.machine_id,
        "mostOpenAccess",
        &access_line(settings, m, &m.most_open_access),
    ));
    if let Some((id, Act::Set("mostOpenAccess", Value::String(level)))) = &settings.machines.asking
        && *id == m.machine_id
    {
        body = body.child(handover_ask(settings, m, &key, level));
    }
    let mode = m.most_permissive_mode.as_deref().unwrap_or("approval-required");
    body = body.child(choices(
        &format!("{key}/mode"),
        "Most an agent may do on its own here",
        MODES.iter().map(|(value, said, _)| (*value, *said, change)).collect(),
        mode,
        &m.machine_id,
        "mostPermissiveMode",
        MODES.iter().find(|(value, ..)| *value == mode).map_or("", |(_, _, line)| line),
    ));
    body = body.child(slots(settings, m, change));
    let longest = m.limits.as_ref().map_or(f64::INFINITY, |l| l.longest_profile_ms);
    let mut keep: Vec<(String, &str, bool)> = KEEP.iter().map(|(ms, said)| (ms.to_string(), *said, change && *ms <= longest)).collect();
    if !KEEP.iter().any(|(ms, _)| *ms == m.longest_profile_ms) {
        keep.push((m.longest_profile_ms.to_string(), "Set elsewhere", false));
    }
    body = body.child(choices(
        &format!("{key}/profiles"),
        "Longest a profile may be kept",
        keep.iter().map(|(v, said, ok)| (v.as_str(), *said, *ok)).collect(),
        &m.longest_profile_ms.to_string(),
        &m.machine_id,
        "longestProfileMs",
        "Teammates keep their own logins and settings here in a profile for at most this long.",
    ));
    body = body.child(kept(settings, &key));
    body.child(machine_actions(settings, m, &key, change, busy))
}

/// What an access level lets teammates do on `m`. On a personal machine, View and Suggest also
/// mean only its person starts runs there (ADR 0025), as `levelLines` says.
fn access_line(settings: &Settings, m: &Machine, level: &str) -> String {
    let BelongsTo::Person { member } = &m.belongs_to else {
        return ACCESS.iter().find(|(value, ..)| *value == level).map_or("", |(_, _, line)| line).to_owned();
    };
    let shares = if settings.me.as_deref() == Some(member.member_id.as_str()) {
        "you share".to_owned()
    } else {
        format!("{} shares", member.name.split(' ').next().unwrap_or(&member.name))
    };
    match level {
        "watch" => format!("Teammates can watch the terminals and threads {shares}. They can't start runs here."),
        "suggest" => format!("Teammates can suggest what to send in the terminals and threads {shares}. They can't start runs here."),
        "drive" => "Teammates can start runs here in a free slot, and ask for control.".into(),
        "open" => "Teammates can start runs here in a free slot, and take control without asking.".into(),
        _ => String::new(),
    }
}

/// The live terminals on a personal machine that someone other than its person, or an agent of
/// theirs, controls: lowering its access to View or Suggest hands them to its person
/// (`handWheelsToOwner`). None while they're being read.
fn handed<'a>(settings: &'a Settings, m: &Machine) -> Option<Vec<&'a Terminal>> {
    let BelongsTo::Person { member } = &m.belongs_to else { return Some(Vec::new()) };
    let person = member.member_id.as_str();
    let terminals = settings.machines.terminals.as_ref()?;
    Some(
        terminals
            .iter()
            .filter(|t| {
                t.driver.as_ref().is_some_and(|d| d.member_id != person && d.added_by.as_ref().is_none_or(|by| by.member_id != person))
            })
            .collect(),
    )
}

/// Whether setting `m`'s access to `level` hands a teammate's control to its person, so it asks
/// once more first.
fn hands_over(settings: &Settings, m: &Machine, level: &str) -> bool {
    if !matches!(m.belongs_to, BelongsTo::Person { .. }) || rank(&ACCESS, level) >= rank(&ACCESS, "drive") {
        return false;
    }
    match handed(settings, m) {
        Some(terminals) => !terminals.is_empty(),
        // Not read yet: ask when anything is live there, rather than hand it over unseen.
        None => m.live_terminals > 0.0,
    }
}

/// Asks once more before lowering a personal machine's access hands teammates' terminals to its
/// person, naming each, as the Electron app's `MachinePanel` does.
fn handover_ask(settings: &Settings, m: &Machine, key: &str, level: &str) -> El {
    let said = ACCESS.iter().find(|(value, ..)| *value == level).map_or(level, |(_, said, _)| said);
    let can = |them: bool| match (level, them) {
        ("watch", false) => "watch it",
        ("watch", true) => "watch them",
        (_, false) => "suggest commands in it",
        (_, true) => "suggest commands in them",
    };
    let terminals = handed(settings, m);
    let what = match terminals.as_deref() {
        Some([one]) => format!(
            "You take control of this terminal. Its work keeps running, and {} can {} from now on.",
            one.driver.as_ref().map_or("whoever had control", |d| d.name.as_str()),
            can(false),
        ),
        Some(many) => format!(
            "You take control of these {} terminals. Their work keeps running, and whoever had control can {} from now on.",
            many.len(),
            can(true),
        ),
        None => format!(
            "You take control of any of its terminals a teammate controls. Their work keeps running, and whoever had control can {} from now on.",
            can(true),
        ),
    };
    let mut ask = col()
        .key(format!("{key}/handover"))
        .w_full()
        .gap(8.0)
        .child(warn(&format!("{key}/handover/said"), &format!("Set {} to {said}? {what}", m.name)));
    for t in terminals.iter().flatten() {
        let tool = crate::inbox::harness_label(&t.tool);
        let title = t.title.as_deref().filter(|t| !t.is_empty()).unwrap_or(tool);
        let by = t.driver.as_ref().map_or("", |d| d.name.as_str());
        ask = ask.child(
            text(format!("{title}: {tool}, controlled by {by}"))
                .key(format!("{key}/handover/{}", t.terminal_id))
                .font(BODY)
                .color(color(TEXT))
                .wrap()
                .w_full(),
        );
    }
    let (machine, act) = (m.machine_id.clone(), Act::Set("mostOpenAccess", Value::String(level.to_owned())));
    ask.child(hint("Teammates can't start new runs here, and approvals for their T3 Code threads come to you."))
        .child(actions(&format!("{key}/handover/actions"), vec![
            button(&format!("{key}/handover/confirm"), &format!("Set to {said}"), true).on_press(move |s: &mut Shell| run(s, &machine, act.clone())),
            button(&format!("{key}/handover/cancel"), "Cancel", false).on_press(|s: &mut Shell| s.settings.machines.asking = None),
        ]))
}

fn rank(levels: &[(&str, &str, &str)], value: &str) -> usize {
    levels.iter().position(|(v, ..)| *v == value).unwrap_or(0)
}

/// A setting picked from a few: its label, a button for each (`(value, words, can pick)`), and what
/// the one picked means.
fn choices(key: &str, said: &str, options: Vec<(&str, &str, bool)>, picked: &str, machine: &str, arg_name: &'static str, means: &str) -> El {
    let buttons = options
        .into_iter()
        .map(|(value, words, ok)| {
            let on = value == picked;
            let mut b = button(&format!("{key}/{value}"), words, on).role("radio").checked(on);
            if ok && !on {
                let (machine, value) = (machine.to_owned(), as_value(arg_name, value));
                b = b.on_press(move |s: &mut Shell| set(s, &machine, arg_name, value.clone()));
            } else if !ok && !on {
                b = b.disabled(true).opacity(0.5);
            }
            b
        })
        .collect::<Vec<_>>();
    col()
        .w_full()
        .gap(6.0)
        .child(label(said))
        .child(row().key(key.to_owned()).role("radiogroup").label(said).w_full().gap(8.0).flex_wrap().children(buttons))
        .child(hint(means).key(format!("{key}/means")))
}

/// Changes one setting, asking once more first when lowering the access hands a teammate's
/// control to the machine's person.
fn set(s: &mut Shell, machine: &str, arg_name: &'static str, value: Value) {
    let settings = &s.settings;
    let machine_row = settings.machines.list.iter().flatten().find(|m| m.machine_id == machine);
    let asks = arg_name == "mostOpenAccess" && machine_row.zip(value.as_str()).is_some_and(|(m, level)| hands_over(settings, m, level));
    if asks {
        s.settings.machines.asking = Some((machine.to_owned(), Act::Set(arg_name, value)));
    } else {
        run(s, machine, Act::Set(arg_name, value));
    }
}

fn as_value(arg_name: &str, value: &str) -> Value {
    if arg_name == "longestProfileMs" {
        value.parse::<f64>().ok().and_then(serde_json::Number::from_f64).map_or(Value::Null, Value::Number)
    } else {
        Value::String(value.into())
    }
}

/// Slots: how many terminals teammates and agents may start here without asking.
fn slots(settings: &Settings, m: &Machine, change: bool) -> El {
    let key = format!("settings/machine/{}/slots", m.machine_id);
    let most = m.limits.as_ref().map_or(16.0, |l| l.slots);
    let step = |label_said: &str, said: &str, to: f64, ok: bool| {
        let mut b = button(&format!("{key}/{label_said}"), said, false).label(format!("{label_said} slots"));
        if ok {
            let machine = m.machine_id.clone();
            b = b.on_press(move |s: &mut Shell| run(s, &machine, Act::Set("slots", Value::from(to as u32))));
        } else {
            b = b.disabled(true).opacity(0.5);
        }
        b
    };
    let mine = matches!(&m.belongs_to, BelongsTo::Person { member } if settings.me.as_deref() == Some(member.member_id.as_str()));
    let mut means = "Terminals teammates and agents can run here at once.".to_owned();
    if matches!(m.belongs_to, BelongsTo::Person { .. }) {
        means.push_str(if mine { " Your own terminals don't use slots." } else { " Its person's own terminals don't use slots." });
    }
    col()
        .w_full()
        .gap(6.0)
        .child(label("Slots"))
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(step("Fewer", "\u{2212}", m.slots - 1.0, change && m.slots >= 1.0))
                .child(text(format!("{}", m.slots as u32)).key(format!("{key}/count")).font(STRONG).color(color(TEXT)).px(8.0))
                .child(step("More", "+", m.slots + 1.0, change && m.slots + 1.0 <= most))
                .child(text(format!("{} of {} in use", m.slots_in_use as u32, m.slots as u32)).key(format!("{key}/used")).font(BODY).color(color(MUTED)).pl(8.0)),
        )
        .child(hint(&means))
}

/// The profiles kept on the machine opened, and whose they are.
fn kept(settings: &Settings, key: &str) -> El {
    let mut list = col().key(format!("{key}/kept")).w_full().gap(4.0).child(label("Profiles kept here"));
    match &settings.machines.kept {
        None => list = list.child(hint("Reading the profiles\u{2026}")),
        Some(kept) if kept.is_empty() => list = list.child(hint("None. Teammates make profiles in Settings, Profiles.")),
        Some(kept) => {
            for p in kept {
                list = list.child(
                    text(format!("{}: {}, expires {}", p.person.name, p.name, super::day(p.expires_at, settings.now_ms)))
                        .font(BODY)
                        .color(color(TEXT))
                        .wrap()
                        .w_full(),
                );
            }
        }
    }
    list
}

fn machine_actions(settings: &Settings, m: &Machine, key: &str, change: bool, busy: Option<&Act>) -> El {
    let admin = settings.admin();
    // Sharing on every machine, a cloud one too (its sharing can be stopped elsewhere, and no new
    // terminal starts there until it resumes); a cloud machine is deleted rather than unlinked.
    let mut sharing = vec![if m.sharing_stopped { (Act::ResumeSharing, change) } else { (Act::StopSharing, change) }];
    let mut lifecycle = Vec::new();
    if let Some(cloud) = &m.cloud {
        if matches!(cloud.state.as_str(), "stopped" | "failed") {
            lifecycle.push((Act::Start, true));
        }
        if matches!(cloud.state.as_str(), "running" | "starting" | "creating") {
            lifecycle.push((Act::Stop, admin));
        }
        if cloud.state != "deleted" {
            lifecycle.push((Act::Delete, admin));
        }
    } else {
        sharing.push((Act::Unlink, change));
    }
    let asking = settings.machines.asking.as_ref().filter(|(id, act)| *id == m.machine_id && !matches!(act, Act::Set(..))).map(|(_, act)| act);
    let buttons = |offered: Vec<(Act, bool)>| -> Vec<El> {
        offered
        .iter()
        .map(|(act, ok)| {
            let (said, doing) = act.said();
            let now = busy == Some(act);
            let mut b = steady_button(&format!("{key}/{}", act.key()), &[said, doing], if now { doing } else { said }, false);
            if *ok && busy.is_none() {
                let (machine, act) = (m.machine_id.clone(), act.clone());
                b = b.on_press(move |s: &mut Shell| {
                    if act == Act::Start || act == Act::ResumeSharing {
                        run(s, &machine, act.clone());
                    } else {
                        s.settings.machines.asking = Some((machine.clone(), act.clone()));
                    }
                });
            } else {
                b = b.disabled(true).opacity(0.5);
            }
            b
        })
        .collect()
    };
    let mut section = col().w_full().gap(8.0).child(label("Sharing")).child(actions(&format!("{key}/actions"), buttons(sharing)));
    if m.cloud.is_some() {
        section = section.child(label("Cloud machine")).child(actions(&format!("{key}/cloud-actions"), buttons(lifecycle)));
        if !admin {
            section = section.child(hint("Only admins can stop or delete cloud machines. It stops by itself when no work is live."));
        }
    }
    if let Some(act) = asking {
        let name = &m.name;
        let said = match act {
            Act::StopSharing => format!("Stop sharing everything on {name}? Its live terminals and Spaces end at once."),
            Act::Unlink => format!("Unlink {name}? The room loses all access to it at once, and its live terminals and runs stop. To link it again, run a new pairing code there."),
            Act::Stop => format!("Stop {name} now? Its live terminals end and its runs stop, and they don't come back when it starts again. Its disk, settings and profiles are kept."),
            Act::Delete => format!("Delete {name}? Its box, its disk and every profile on it are deleted. This can't be undone."),
            _ => String::new(),
        };
        let (machine, confirm) = (m.machine_id.clone(), act.clone());
        section = section.child(warn(&format!("{key}/ask"), &said)).child(actions(&format!("{key}/confirm"), vec![
            button(&format!("{key}/{}/confirm", act.key()), act.said().0, true).on_press(move |s: &mut Shell| run(s, &machine, confirm.clone())),
            button(&format!("{key}/{}/cancel", act.key()), "Cancel", false).on_press(|s: &mut Shell| s.settings.machines.asking = None),
        ]));
    }
    section
}

/// Opens a machine's settings, or closes them when they're open, and watches its profiles.
fn toggle(s: &mut Shell, machine: &str) {
    let page = &mut s.settings.machines;
    page.asking = None;
    page.open = if page.open.as_deref() == Some(machine) { None } else { Some(machine.to_owned()) };
    watch_open(s);
}

/// Watches the profiles kept on the machine opened (`profiles.onMachine`), dropping what was kept
/// for the one before.
pub(super) fn watch_open(s: &mut Shell) {
    let settings = &mut s.settings;
    settings.machines.pick += 1;
    settings.machines.kept = None;
    settings.machines.terminals = None;
    settings.machines.watch = None;
    settings.machines.terminals_watch = None;
    let (Some(room), Some(team), Some(machine)) = (s.room.clone(), settings.team.clone(), settings.machines.open.clone()) else { return };
    let (generation, pick) = (settings.generation, settings.machines.pick);
    let mut args = super::team_args(&team);
    args.insert("machineId".into(), Value::String(machine));
    settings.machines.watch = Some(room.watch("profiles.onMachine", args.clone(), move |s, _, answer| {
        if s.settings.generation == generation && s.settings.machines.pick == pick {
            s.settings.machines.kept = s.settings.take(answer);
        }
    }));
    // Who controls its terminals, for what lowering its access hands over.
    settings.machines.terminals_watch = Some(room.watch("terminals.list", args, move |s, _, answer| {
        if s.settings.generation == generation && s.settings.machines.pick == pick {
            s.settings.machines.terminals = s.settings.take(answer);
        }
    }));
}

/// Asks the room to do `act` to a machine; the list shows what changed as the room answers.
fn run(s: &mut Shell, machine: &str, act: Act) {
    if s.room.is_none() {
        return;
    }
    let page = &mut s.settings.machines;
    page.asking = None;
    page.failed = None;
    page.busy = Some((machine.to_owned(), act.clone()));
    let mut args = arg("machineId", machine);
    if let Act::Set(name, value) = &act {
        args.insert((*name).into(), value.clone());
    }
    let machine = machine.to_owned();
    call_answer(s, act.function(), args, move |s, answer| acted(s, machine, act, answer));
}

pub(super) fn acted(s: &mut Shell, machine: String, act: Act, answer: Answer) {
    let page = &mut s.settings.machines;
    if page.busy.as_ref().is_some_and(|(id, a)| *id == machine && *a == act) {
        page.busy = None;
    }
    match answer {
        Ok(_) => {
            if matches!(act, Act::Unlink | Act::Delete) && page.open.as_deref() == Some(machine.as_str()) {
                page.open = None;
                watch_open(s);
            }
        }
        Err(problem) => page.failed = Some(Failed { machine, act, problem }),
    }
}

fn open_link(s: &mut Shell) {
    let page = &mut s.settings.machines;
    page.adding_cloud = None;
    let mut name = TextEdit::new("");
    name.focused = true;
    page.linking = Some(Linking { name, ..Linking::default() });
}

fn link_panel(s: &Shell, linking: &Linking) -> El {
    let settings = &s.settings;
    if let Some(code) = &linking.code {
        return code_panel(s, code);
    }
    let admin = settings.admin();
    let mut get = steady_button(
        "settings/link/get",
        &["Get a code", "Getting a code", "Try again"],
        if linking.busy {
            "Getting a code"
        } else if linking.failed.is_some() {
            "Try again"
        } else {
            "Get a code"
        },
        true,
    );
    if linking.busy || linking.name.text.trim().is_empty() {
        get = get.disabled(true).opacity(0.5);
    } else {
        get = get.on_press(get_code);
    }
    let whose = |team: bool| {
        let said = if team { "The team" } else { "Me" };
        let mut b = button(&format!("settings/link/{}", if team { "team" } else { "me" }), said, linking.team == team).role("radio").checked(linking.team == team);
        if (team && !admin) || (linking.busy && linking.team != team) {
            b = b.disabled(true).opacity(0.5);
        } else {
            b = b.on_press(move |s: &mut Shell| {
                if let Some(linking) = &mut s.settings.machines.linking {
                    linking.team = team;
                }
            });
        }
        b
    };
    let mut form = block()
        .child(label("Link a machine"))
        .child(hint("Get a code here, then run the command it comes with on the computer you're linking. It needs uplink-bridge installed there."))
        .child(field(&linking.name, "settings/link/name", "Name", "The name teammates see, like studio-mac", |s| {
            &mut s.settings.machines.linking.as_mut().expect("the link form is open").name
        }, Some(get_code)))
        .child(col().gap(6.0).child(label("Belongs to")).child(row().role("radiogroup").label("Belongs to").gap(8.0).child(whose(false)).child(whose(true))))
        .child(hint(if admin {
            "Yours: you decide who may use it. The team's: admins decide."
        } else {
            "It's yours: you decide who may use it. Only admins link team machines."
        }));
    if let Some(problem) = &linking.failed {
        form = form.child(warn("settings/link/failed", &format!("Couldn't get a code: {}", problem.trim_end_matches('.'))));
    }
    panel("settings/link", vec![form.child(actions("settings/link/actions", vec![
        get,
        button("settings/link/cancel", "Cancel", false).on_press(|s: &mut Shell| s.settings.machines.linking = None),
    ]))])
}

/// Asks the room for a pairing code for the machine named (`machines.createPairingCode`).
fn get_code(s: &mut Shell) {
    if s.room.is_none() {
        return;
    }
    let settings = &mut s.settings;
    let Some(linking) = &settings.machines.linking else { return };
    let name = linking.name.text.trim().to_owned();
    if name.is_empty() || linking.busy {
        return;
    }
    let asked = settings.ask();
    let Some(linking) = &mut settings.machines.linking else { return };
    linking.busy = true;
    linking.asked = Some(asked);
    linking.failed = None;
    let mut args = arg("name", name.as_str());
    if linking.team {
        args.insert("belongsToTeam".into(), Value::Bool(true));
    }
    call_answer(s, "machines.createPairingCode", args, move |s, answer| got_code(s, asked, name, answer));
}

/// The room's answer to the code request `asked`, for the link form that sent it. A form opened
/// after that one was cancelled waits on its own request, so it's left as it is.
pub(super) fn got_code(s: &mut Shell, asked: Asked, name: String, answer: Answer) {
    let Some(linking) = &mut s.settings.machines.linking else { return };
    if linking.asked != Some(asked) {
        return;
    }
    linking.busy = false;
    linking.asked = None;
    let code = answer.and_then(|made| {
        let code = made["code"].as_str().ok_or("the room made no code")?.to_owned();
        let expires_at = made["expiresAt"].as_f64().unwrap_or_default();
        Ok(Code { code, expires_at, name })
    });
    match code {
        Ok(code) => linking.code = Some(code),
        Err(problem) => linking.failed = Some(problem),
    }
}

/// `uplink-bridge pair <code> --url <the room's Convex URL>`, as the Electron app's
/// `pairCommand` writes it.
fn pair_command(code: &str, url: Option<&str>) -> String {
    format!("uplink-bridge pair {code} --url {}", url.unwrap_or("<your room's Convex URL>"))
}

fn code_panel(s: &Shell, code: &Code) -> El {
    let settings = &s.settings;
    let team = s.teams.get(s.team).map_or("the team", |t| t.name.as_str());
    let left = ((code.expires_at - settings.now_ms) / MINUTE).ceil();
    let mut said = col().w_full().gap(8.0).child(
        text(format!("Run this on {} to link it to {team}.", code.name)).key("settings/link/said").font(BODY).color(color(TEXT)).wrap().w_full(),
    );
    if left <= 0.0 {
        said = said.child(warn("settings/link/expired", "This code expired before the machine used it. Get a new one."));
    } else {
        said = said
            .child(secret(s, "settings/link/command", &pair_command(&code.code, settings.convex_url.as_deref()), "Copy command"))
            .child(secret(s, "settings/link/code", &code.code, "Copy code"))
            .child(hint(&format!(
                "The code works once, for the next {} {}. The machine shows up in the list once its bridge is online.",
                left as u32,
                if left as u32 == 1 { "minute" } else { "minutes" },
            )).key("settings/link/expires"));
    }
    let mut buttons = Vec::new();
    if left <= 0.0 {
        buttons.push(button("settings/link/again", "Get a new code", true).on_press(|s: &mut Shell| {
            if let Some(linking) = &mut s.settings.machines.linking {
                linking.code = None;
            }
            get_code(s);
        }));
    }
    buttons.push(button("settings/link/done", "Done", left > 0.0).on_press(|s: &mut Shell| s.settings.machines.linking = None));
    panel("settings/link", vec![block().child(label("Link a machine")).child(said).child(actions("settings/link/actions", buttons))])
}

fn open_cloud(s: &mut Shell) {
    let page = &mut s.settings.machines;
    page.linking = None;
    let mut name = TextEdit::new("");
    name.focused = true;
    let vcpus = page.cloud.as_ref().map_or(2.0, |c| c.vcpus);
    page.adding_cloud = Some(AddingCloud { name, vcpus, ..AddingCloud::default() });
}

fn cloud_form(adding: &AddingCloud, cloud: &CloudSettings) -> El {
    let mut add = steady_button(
        "settings/cloud/add",
        &["Add cloud machine", "Adding", "Try again"],
        if adding.busy {
            "Adding"
        } else if adding.failed.is_some() {
            "Try again"
        } else {
            "Add cloud machine"
        },
        true,
    );
    if adding.busy || adding.name.text.trim().is_empty() {
        add = add.disabled(true).opacity(0.5);
    } else {
        add = add.on_press(add_cloud);
    }
    let sizes = cloud
        .vcpu_choices
        .iter()
        .map(|&n| {
            let on = n == adding.vcpus;
            button(&format!("settings/cloud/vcpus/{n}"), &format!("{n} {}", if n == 1.0 { "vCPU" } else { "vCPUs" }), on).role("radio").checked(on).on_press(move |s: &mut Shell| {
                if let Some(adding) = &mut s.settings.machines.adding_cloud {
                    adding.vcpus = n;
                }
            })
        })
        .collect::<Vec<_>>();
    let mut form = block()
        .child(label("Add a cloud machine"))
        .child(field(&adding.name, "settings/cloud/name", "Name", "The name teammates see, like cloud-build", |s| {
            &mut s.settings.machines.adding_cloud.as_mut().expect("the cloud form is open").name
        }, Some(add_cloud)))
        .child(col().gap(6.0).child(label("Size")).child(row().role("radiogroup").label("Size").gap(8.0).flex_wrap().children(sizes)))
        .child(hint(&format!(
            "A Linux team machine in {} with {} GB of memory. It starts when a terminal or run needs it, stops after {} minutes with no live work, and keeps its disk, settings and profiles.",
            cloud.region,
            adding.vcpus * 2.0,
            cloud.idle_minutes,
        )).key("settings/cloud/means"));
    if let Some(problem) = &adding.failed {
        form = form.child(warn("settings/cloud/failed", &format!("Couldn't add the cloud machine: {}", problem.trim_end_matches('.'))));
    }
    panel("settings/cloud", vec![form.child(actions("settings/cloud/actions", vec![
        add,
        button("settings/cloud/cancel", "Cancel", false).on_press(|s: &mut Shell| s.settings.machines.adding_cloud = None),
    ]))])
}

/// Makes a cloud machine (`cloudMachines.create`), which opens once the room has it.
fn add_cloud(s: &mut Shell) {
    if s.room.is_none() {
        return;
    }
    let settings = &mut s.settings;
    let Some(adding) = &settings.machines.adding_cloud else { return };
    let name = adding.name.text.trim().to_owned();
    if name.is_empty() || adding.busy {
        return;
    }
    let asked = settings.ask();
    let Some(adding) = &mut settings.machines.adding_cloud else { return };
    adding.busy = true;
    adding.asked = Some(asked);
    adding.failed = None;
    let mut args = Map::new();
    args.insert("name".into(), Value::String(name));
    args.insert("vcpus".into(), Value::from(adding.vcpus as u32));
    call_answer(s, "cloudMachines.create", args, move |s, answer| added_cloud(s, asked, answer));
}

/// The room's answer to `asked`, for the cloud form that sent it, and only that one.
pub(super) fn added_cloud(s: &mut Shell, asked: Asked, answer: Answer) {
    let page = &mut s.settings.machines;
    let Some(adding) = &mut page.adding_cloud else { return };
    if adding.asked != Some(asked) {
        return;
    }
    adding.busy = false;
    adding.asked = None;
    match answer {
        Ok(machine) => {
            page.adding_cloud = None;
            page.open = machine.as_str().map(str::to_owned);
            watch_open(s);
        }
        Err(problem) => adding.failed = Some(problem),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use serde_json::Value;

    use super::Act;
    use super::super::{Asked, Section};
    use super::super::tests::{app, settle, shown_text};
    use crate::shell::Shell;

    /// As `get_code` does once the room is asked: the open link form waits on a new request.
    fn sent(s: &mut Shell) -> Asked {
        let asked = s.settings.ask();
        let linking = s.settings.machines.linking.as_mut().expect("the link form is open");
        linking.busy = true;
        linking.asked = Some(asked);
        asked
    }

    #[test]
    fn each_machine_says_whether_it_is_online_and_whose_it_is() {
        let rt = app(Section::Machines);
        assert_eq!(shown_text(&rt, "settings/machine/mc-linux/status"), "Online, yours, 2 live terminals");
        assert!(shown_text(&rt, "settings/machine/mc-studio/status").starts_with("Offline, seen 3h ago, Maria's"));
        assert_eq!(shown_text(&rt, "settings/machine/mc-cloud/status"), "Stopped, starts when a terminal or run needs it, team machine");
    }

    #[test]
    fn no_machines_says_how_to_link_one() {
        let mut rt = app(Section::Machines);
        rt.update(|s, _| s.settings.machines.list = Some(Vec::new()));
        settle(&mut rt);
        assert!(rt.presented("settings/machines/empty").is_some());
        assert!(rt.presented("settings/machines/link").is_some());
    }

    #[test]
    fn your_open_machine_changes_its_access_and_someone_elses_doesnt() {
        let mut rt = app(Section::Machines);
        assert!(rt.presented("settings/machine/mc-linux/access/watch").is_some(), "the sample opens build-linux");
        assert!(rt.presented("settings/machine/mc-linux/why").is_none());
        assert_eq!(shown_text(&rt, "settings/machine/mc-linux/slots/used"), "1 of 2 in use");
        rt.click("settings/machine/mc-studio/open");
        settle(&mut rt);
        assert!(rt.presented("settings/machine/mc-linux/access/watch").is_none(), "one machine shows its settings at a time");
        assert_eq!(shown_text(&rt, "settings/machine/mc-studio/why"), "This machine belongs to Maria, so only they can change it.");
    }

    #[test]
    fn unlinking_asks_once_more_and_a_refusal_offers_try_again() {
        let mut rt = app(Section::Machines);
        rt.click("settings/machine/mc-linux/unlink");
        settle(&mut rt);
        assert!(shown_text(&rt, "settings/machine/mc-linux/ask").starts_with("Unlink build-linux? The room loses all access"));
        rt.click("settings/machine/mc-linux/unlink/cancel");
        settle(&mut rt);
        assert!(rt.presented("settings/machine/mc-linux/ask").is_none());
        rt.update(|s, _| {
            s.settings.machines.busy = Some(("mc-linux".into(), Act::Unlink));
        });
        settle(&mut rt);
        assert_eq!(shown_text(&rt, "settings/machine/mc-linux/unlink"), "Unlinking");
        rt.update(|s, _| super::acted(s, "mc-linux".into(), Act::Unlink, Err("The room is offline.".into())));
        settle(&mut rt);
        assert_eq!(shown_text(&rt, "settings/machine/mc-linux/failed"), "Couldn't unlink build-linux: The room is offline");
        assert!(rt.presented("settings/machine/mc-linux/again").is_some());
        assert_eq!(shown_text(&rt, "settings/machine/mc-linux/unlink"), "Unlink this machine");
    }

    #[test]
    fn a_pairing_code_shows_with_the_command_to_run_and_runs_out() {
        let mut rt = app(Section::Machines);
        rt.click("settings/machines/link");
        settle(&mut rt);
        assert!(rt.presented("settings/link/name").is_some());
        assert!(rt.presented("settings/link/get").is_some());
        let now = rt.state.settings.now_ms;
        rt.update(move |s, _| {
            let asked = sent(s);
            super::got_code(s, asked, "studio-mac".into(), Ok(json!({ "code": "K7Q2-PX9D", "expiresAt": now + 10.0 * 60_000.0 })));
        });
        settle(&mut rt);
        assert_eq!(
            shown_text(&rt, "settings/link/command/text"),
            "uplink-bridge pair K7Q2-PX9D --url https://sample-room.convex.cloud"
        );
        assert!(rt.presented("settings/link/command/copy").is_some());
        rt.update(move |s, _| s.settings.now_ms = now + 11.0 * 60_000.0);
        settle(&mut rt);
        assert!(rt.presented("settings/link/expired").is_some());
        assert!(rt.presented("settings/link/command").is_none(), "an expired code isn't offered");
        assert!(rt.presented("settings/link/again").is_some());
    }

    #[test]
    fn a_code_the_room_refused_says_why_and_offers_try_again() {
        let mut rt = app(Section::Machines);
        rt.click("settings/machines/link");
        settle(&mut rt);
        rt.update(|s, _| {
            let asked = sent(s);
            super::got_code(s, asked, "studio-mac".into(), Err("Only admins can link team machines.".into()));
        });
        settle(&mut rt);
        assert_eq!(shown_text(&rt, "settings/link/failed"), "Couldn't get a code: Only admins can link team machines");
        assert_eq!(shown_text(&rt, "settings/link/get"), "Try again");
    }

    #[test]
    fn admins_add_cloud_machines_once_the_room_has_them_set_up() {
        let mut rt = app(Section::Machines);
        rt.click("settings/machines/add-cloud");
        settle(&mut rt);
        assert!(shown_text(&rt, "settings/cloud/means").starts_with("A Linux team machine in iad1 with 4 GB of memory."));
        rt.click("settings/cloud/vcpus/4");
        settle(&mut rt);
        assert!(shown_text(&rt, "settings/cloud/means").contains("with 8 GB of memory"));
        rt.update(|s, _| {
            if let Some(cloud) = &mut s.settings.machines.cloud {
                cloud.configured = false;
            }
            s.settings.machines.adding_cloud = None;
        });
        settle(&mut rt);
        assert!(rt.presented("settings/machines/add-cloud").is_none());
    }

    #[test]
    fn a_cloud_machine_starts_and_only_admins_stop_or_delete_it() {
        let mut rt = app(Section::Machines);
        rt.click("settings/machine/mc-cloud/open");
        settle(&mut rt);
        assert_eq!(shown_text(&rt, "settings/machine/mc-cloud/start"), "Start it");
        assert!(rt.presented("settings/machine/mc-cloud/unlink").is_none(), "a cloud machine is deleted, not unlinked");
        rt.click("settings/machine/mc-cloud/delete");
        settle(&mut rt);
        assert!(shown_text(&rt, "settings/machine/mc-cloud/ask").ends_with("This can't be undone."));
    }

    #[test]
    fn a_code_for_a_cancelled_link_form_doesnt_reach_the_next_one() {
        let mut rt = app(Section::Machines);
        rt.click("settings/machines/link");
        settle(&mut rt);
        let now = rt.state.settings.now_ms;
        let first = std::cell::Cell::new(None);
        rt.update(|s, _| first.set(Some(sent(s))));
        rt.click("settings/link/cancel");
        settle(&mut rt);
        rt.click("settings/machines/link");
        settle(&mut rt);
        rt.click("settings/link/team");
        settle(&mut rt);
        let second = std::cell::Cell::new(None);
        rt.update(|s, _| second.set(Some(sent(s))));
        let code = |code: &str| Ok(json!({ "code": code, "expiresAt": now + 10.0 * 60_000.0 }));
        rt.update(|s, _| super::got_code(s, first.get().unwrap(), "my-laptop".into(), code("OLD1-CODE")));
        settle(&mut rt);
        assert!(rt.presented("settings/link/command").is_none(), "the cancelled form's code isn't shown");
        assert_eq!(shown_text(&rt, "settings/link/get"), "Getting a code", "the open form still waits on its own");
        rt.update(|s, _| super::got_code(s, second.get().unwrap(), "team-box".into(), code("NEW2-CODE")));
        settle(&mut rt);
        assert_eq!(shown_text(&rt, "settings/link/code/text"), "NEW2-CODE");
    }

    #[test]
    fn a_cloud_machine_made_for_a_cancelled_form_leaves_the_next_one_open() {
        let mut rt = app(Section::Machines);
        rt.click("settings/machines/add-cloud");
        settle(&mut rt);
        let asked = |s: &mut Shell| {
            let asked = s.settings.ask();
            let adding = s.settings.machines.adding_cloud.as_mut().expect("the cloud form is open");
            adding.busy = true;
            adding.asked = Some(asked);
            asked
        };
        let first = std::cell::Cell::new(None);
        rt.update(|s, _| first.set(Some(asked(s))));
        rt.click("settings/cloud/cancel");
        rt.click("settings/machines/add-cloud");
        settle(&mut rt);
        rt.update(|s, _| super::added_cloud(s, first.get().unwrap(), Ok(json!("mc-old-form"))));
        settle(&mut rt);
        assert!(rt.presented("settings/cloud").is_some(), "the form opened since stays open");
        assert_ne!(rt.state.settings.machines.open.as_deref(), Some("mc-old-form"));
    }

    #[test]
    fn lowering_your_machine_asks_before_handing_a_teammates_terminal_to_you() {
        let mut rt = app(Section::Machines);
        assert_eq!(
            shown_text(&rt, "settings/machine/mc-linux/access/means"),
            "Teammates can start runs here in a free slot, and ask for control."
        );
        rt.click("settings/machine/mc-linux/access/watch");
        settle(&mut rt);
        assert_eq!(
            shown_text(&rt, "settings/machine/mc-linux/handover/said"),
            "Set build-linux to View? You take control of this terminal. Its work keeps running, and Maria can watch it from now on."
        );
        assert_eq!(shown_text(&rt, "settings/machine/mc-linux/handover/tm-flaky"), "fix flaky login test: Codex, controlled by Maria");
        assert!(rt.presented("settings/machine/mc-linux/handover/tm-deploy").is_none(), "your own terminal stays yours");
        assert_eq!(shown_text(&rt, "settings/machine/mc-linux/handover/confirm"), "Set to View");
        assert!(rt.state.settings.machines.busy.is_none(), "nothing is sent before you confirm");
        rt.click("settings/machine/mc-linux/handover/cancel");
        settle(&mut rt);
        assert!(rt.presented("settings/machine/mc-linux/handover").is_none());

        // Raising it hands nothing over, so it doesn't ask.
        rt.click("settings/machine/mc-linux/access/open");
        settle(&mut rt);
        assert!(rt.state.settings.machines.asking.is_none());

        // While its terminals are still being read, a machine with live work asks all the same.
        rt.update(|s, _| s.settings.machines.terminals = None);
        settle(&mut rt);
        rt.click("settings/machine/mc-linux/access/suggest");
        settle(&mut rt);
        assert!(shown_text(&rt, "settings/machine/mc-linux/handover/said").starts_with("Set build-linux to Suggest? You take control of any of its terminals"));
        assert_eq!(
            rt.state.settings.machines.asking,
            Some(("mc-linux".into(), Act::Set("mostOpenAccess", Value::String("suggest".into()))))
        );

        // With no teammate in control, it doesn't ask.
        rt.update(|s, _| {
            s.settings.machines.asking = None;
            s.settings.machines.terminals = Some(Vec::new());
        });
        settle(&mut rt);
        rt.click("settings/machine/mc-linux/access/watch");
        settle(&mut rt);
        assert!(rt.state.settings.machines.asking.is_none());
    }

    #[test]
    fn a_cloud_machine_whose_sharing_stopped_offers_resume_sharing() {
        let mut rt = app(Section::Machines);
        rt.click("settings/machine/mc-cloud/open");
        settle(&mut rt);
        assert_eq!(shown_text(&rt, "settings/machine/mc-cloud/stop-sharing"), "Stop sharing everything");
        rt.update(|s, _| {
            let cloud = s.settings.machines.list.iter_mut().flatten().find(|m| m.machine_id == "mc-cloud").unwrap();
            cloud.sharing_stopped = true;
        });
        settle(&mut rt);
        assert_eq!(shown_text(&rt, "settings/machine/mc-cloud/resume-sharing"), "Resume sharing");
        assert_eq!(shown_text(&rt, "settings/machine/mc-cloud/start"), "Start it", "its start and delete stay beside it");
        assert!(rt.presented("settings/machine/mc-cloud/delete").is_some());
    }
}
