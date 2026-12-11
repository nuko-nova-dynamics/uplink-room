//! Spaces (spec #6): a Cua desktop on a machine, shared with the team through the bridge's Space
//! gateway. A Space follows the terminals' rules: one person in control at a time, an access level
//! that says what teammates may do, suggestions, and a log of who did what. Rune draws no web
//! pages, so the Space's own viewer opens in the browser, through a loopback forward that lasts as
//! long as the Space's screen is open here.

mod forward;
mod sample;
#[cfg(test)]
mod tests;
mod view;

use std::time::Duration;

use rune::TextEdit;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::room::{Answer, Watch};
use crate::runs::Access;
use crate::shell::{Place, Shell};

pub use sample::show_sample;
pub use view::{head, side, view};

/// How often an open view tells the room it's still open (views/SpaceView.tsx, `WATCH_EVERY_MS`).
const WATCH_EVERY: Duration = Duration::from_secs(15);

#[derive(Default)]
pub struct Spaces {
    /// The Space in the main view.
    open: Option<OpenSpace>,
    /// A field that's been taken away still gets the edit on its way to it.
    dropped: TextEdit,
}

struct OpenSpace {
    space_id: String,
    /// The team it's in, which every call about it names, even once another team is on screen.
    team_id: String,
    /// Where Back goes.
    from: Place,
    space: Option<Space>,
    /// Your latest view of it (`spaces.myView`).
    view: Option<MyView>,
    machines: Vec<Machine>,
    members: Vec<Member>,
    requests: Vec<WheelRequest>,
    suggestions: Vec<Suggestion>,
    /// Who did what, newest first.
    actions: Vec<ActionRow>,
    /// A view asked of the room and not answered yet.
    opening: bool,
    /// The room refused the last view asked for: none is asked again until you try again.
    view_refused: bool,
    /// The view the room opened last, until your view shows it.
    requested: Option<String>,
    forward: Option<Forwarding>,
    /// The side panel, as you last set it; until then it opens on its own while something waits.
    side: Option<bool>,
    hand_off: bool,
    suggest: TextEdit,
    problem: Option<String>,
    _watches: Vec<Watch>,
}

/// The loopback forward for your ready view's links.
struct Forwarding {
    urls: Vec<String>,
    reach: Reach,
    _task: Option<Watch>,
}

enum Reach {
    Trying,
    /// The view's link on loopback.
    Ready(String),
    Unreachable,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Space {
    space_ref: String,
    name: String,
    os: Option<String>,
    status: String,
    power: String,
    access: Access,
    lowered_from: Option<Access>,
    machine: Option<SpaceMachine>,
    shared_by: Member,
    driver: Option<Member>,
    #[serde(default)]
    watching: Vec<Member>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SpaceMachine {
    machine_id: String,
    name: String,
    most_open_access: Option<Access>,
}

#[derive(Clone, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Member {
    member_id: String,
    name: String,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MyView {
    view_id: String,
    status: String,
    interactive: bool,
    fail_reason: Option<String>,
    closed_reason: Option<String>,
    #[serde(default)]
    urls: Vec<String>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Machine {
    machine_id: String,
    online: bool,
    belongs_to: BelongsTo,
}

#[derive(Clone, Deserialize)]
struct BelongsTo {
    kind: String,
    member: Option<Member>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WheelRequest {
    request_id: String,
    from: Member,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Suggestion {
    suggestion_id: String,
    text: String,
    from: Member,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ActionRow {
    action_id: String,
    action: Action,
    status: String,
    error: Option<String>,
    by: Member,
    at: f64,
}

/// A Space action, as `spaces.act` takes it.
#[derive(Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Action {
    Screenshot,
    Click { x: f64, y: f64, button: Option<String>, count: Option<f64> },
    Move { x: f64, y: f64 },
    Scroll { dx: f64, dy: f64 },
    Key { keys: Vec<String> },
    Type { text: String },
}

fn parse<T: DeserializeOwned>(answer: Answer) -> Result<T, String> {
    answer.and_then(|value| serde_json::from_value(value).map_err(|e| e.to_string()))
}

fn args(team_id: &str, pairs: &[(&str, Value)]) -> Map<String, Value> {
    let mut args = Map::new();
    args.insert("teamId".into(), team_id.into());
    for (name, value) in pairs {
        args.insert((*name).into(), value.clone());
    }
    args
}

/// Opens a Space in the main view, in place of whatever the side panel held. Back returns to
/// where it was opened from.
pub fn open_space(s: &mut Shell, space_id: &str) {
    let Some(team_id) = s.team_id().map(str::to_owned) else { return };
    s.work.close_task();
    s.chat.close_thread();
    s.members_open = false;
    crate::runs::close_run(s);
    let from = if s.place == Place::Space { s.spaces.open.as_ref().map_or(Place::Inbox, |open| open.from) } else { s.place };
    close_view(s);
    s.place = Place::Space;
    let mut watches = Vec::new();
    if let Some(room) = s.room.clone() {
        let base = args(&team_id, &[("spaceId", space_id.into())]);
        let watch = |function: &'static str, args: Map<String, Value>, apply: fn(&mut Shell, Answer)| {
            let id = space_id.to_owned();
            room.watch(function, args, move |s, _, answer| {
                if s.spaces.open.as_ref().is_some_and(|open| open.space_id == id) {
                    apply(s, answer);
                }
            })
        };
        watches.push(watch("spaces.get", base.clone(), |s, answer| {
            if let Some(open) = &mut s.spaces.open {
                match parse(answer) {
                    Ok(space) => open.space = Some(space),
                    Err(problem) => open.problem = Some(problem),
                }
            }
            settle(s);
        }));
        watches.push(watch("spaces.myView", base.clone(), |s, answer| {
            if let Some(open) = &mut s.spaces.open
                && let Ok(view) = parse(answer)
            {
                open.view = view;
            }
            settle(s);
        }));
        watches.push(watch("spaces.wheelRequests", base.clone(), |s, answer| {
            if let (Some(open), Ok(requests)) = (&mut s.spaces.open, parse(answer)) {
                open.requests = requests;
            }
        }));
        watches.push(watch("spaces.suggestions", base.clone(), |s, answer| {
            if let (Some(open), Ok(suggestions)) = (&mut s.spaces.open, parse(answer)) {
                open.suggestions = suggestions;
            }
        }));
        watches.push(watch("spaces.actions", base, |s, answer| {
            if let (Some(open), Ok(actions)) = (&mut s.spaces.open, parse(answer)) {
                open.actions = actions;
            }
        }));
        let team = args(&team_id, &[]);
        watches.push(watch("machines.list", team.clone(), |s, answer| {
            if let (Some(open), Ok(machines)) = (&mut s.spaces.open, parse(answer)) {
                open.machines = machines;
            }
        }));
        watches.push(watch("teams.members", team, |s, answer| {
            if let (Some(open), Ok(members)) = (&mut s.spaces.open, parse(answer)) {
                open.members = members;
            }
        }));
    }
    s.spaces.open = Some(OpenSpace {
        space_id: space_id.into(),
        team_id,
        from,
        space: None,
        view: None,
        machines: Vec::new(),
        members: Vec::new(),
        requests: Vec::new(),
        suggestions: Vec::new(),
        actions: Vec::new(),
        opening: false,
        view_refused: false,
        requested: None,
        forward: None,
        side: None,
        hand_off: false,
        suggest: TextEdit::default(),
        problem: None,
        _watches: watches,
    });
    beat(s, space_id.to_owned());
}

/// Back to where the Space was opened from. Its view closes, here and in the browser.
fn close_space(s: &mut Shell) {
    close_view(s);
    if let Some(open) = s.spaces.open.take() {
        s.place = open.from;
    }
}

/// Runs at the start of every frame: once another place is shown, the Space's view closes, here
/// and in the browser, and its beats stop.
pub fn poll(s: &mut Shell) {
    if s.place != Place::Space && s.spaces.open.is_some() {
        close_view(s);
        s.spaces.open = None;
    }
}

/// Leaves the Space behind, for another team.
pub fn leave_team(s: &mut Shell) {
    close_view(s);
    s.spaces.open = None;
    if s.place == Place::Space {
        s.place = Place::Inbox;
    }
}

/// Tells the room you've closed your view of the open Space, so the bridge cuts it.
fn close_view(s: &mut Shell) {
    let (Some(room), Some(open)) = (s.room.clone(), &s.spaces.open) else { return };
    // Nothing to tell you either way: the room closes a view nobody beats for anyway.
    room.call("spaces.closeView", args(&open.team_id, &[("spaceId", open.space_id.as_str().into())]), |_, _, _| {});
}

/// Tells the room your view is still open, and again every so often while it's on screen.
fn beat(s: &mut Shell, id: String) {
    let Some(open) = s.spaces.open.as_ref().filter(|open| open.space_id == id) else { return };
    let Some(room) = s.room.clone() else { return };
    // A missed beat needs no message: the next one comes soon.
    room.call("spaces.watch", args(&open.team_id, &[("spaceId", id.as_str().into())]), |_, _, _| {});
    room.after(WATCH_EVERY, move |s, _| beat(s, id));
}

/// What you can do in the open Space, worked out once for its view.
struct Seat<'a> {
    open: &'a OpenSpace,
    space: &'a Space,
    me: Option<String>,
    live: bool,
    running: bool,
    driving: bool,
    offline: bool,
}

impl<'a> Seat<'a> {
    fn of(s: &'a Shell) -> Option<Seat<'a>> {
        let open = s.spaces.open.as_ref()?;
        let space = open.space.as_ref()?;
        let me = s.teams.get(s.team).and_then(|team| team.me.clone());
        Some(Seat {
            open,
            space,
            live: space.status == "live" || space.status == "starting",
            running: space.power == "running",
            driving: me.is_some() && space.driver.as_ref().map(|d| &d.member_id) == me.as_ref(),
            offline: open.machine().is_some_and(|m| !m.online),
            me,
        })
    }

    fn is(&self, member: &str) -> bool {
        self.me.as_deref() == Some(member)
    }

    fn sharer(&self) -> bool {
        self.is(&self.space.shared_by.member_id)
    }

    /// Whoever the machine belongs to can lower the access and stop sharing.
    fn owns_machine(&self) -> bool {
        self.open
            .machine()
            .filter(|m| m.belongs_to.kind == "person")
            .and_then(|m| m.belongs_to.member.as_ref())
            .is_some_and(|member| self.is(&member.member_id))
    }

    /// Below Ask for control, only whoever shared it can take the wheel (`spaces.takeWheel`).
    fn can_take(&self) -> bool {
        self.space.access == Access::Open || (self.sharer() && self.space.access != Access::Drive)
    }

    fn asked(&self) -> bool {
        self.open.requests.iter().any(|r| self.is(&r.from.member_id))
    }

    /// Who you can hand the wheel to: below Ask for control, only back to whoever shared it.
    fn heirs(&self) -> Vec<&'a Member> {
        self.open
            .members
            .iter()
            .filter(|m| !self.is(&m.member_id))
            .filter(|m| self.space.access >= Access::Drive || m.member_id == self.space.shared_by.member_id)
            .collect()
    }

    /// Requests for control and suggestions waiting in the side panel.
    fn waiting(&self) -> usize {
        if !self.live {
            return 0;
        }
        self.open.suggestions.len() + if self.driving { self.open.requests.len() } else { 0 }
    }
}

impl OpenSpace {
    fn machine(&self) -> Option<&Machine> {
        let id = &self.space.as_ref()?.machine.as_ref()?.machine_id;
        self.machines.iter().find(|m| &m.machine_id == id)
    }
}

/// After the Space or your view changes: asks for a view when you need one, and forwards a ready
/// view's links to loopback.
fn settle(s: &mut Shell) {
    if needs_view(s) {
        open_view(s);
    }
    let Some(open) = &mut s.spaces.open else { return };
    let urls = open.view.as_ref().filter(|v| v.status == "ready").map(|v| v.urls.clone()).unwrap_or_default();
    if urls.is_empty() {
        open.forward = None;
    } else if open.forward.as_ref().is_none_or(|f| f.urls != urls) {
        reach(s, urls);
    }
}

/// A view is needed while the Space is live and running and you have none, or yours closed, or
/// its input no longer matches whether you drive (the room closes such a view when the wheel moves).
fn needs_view(s: &Shell) -> bool {
    let Some(seat) = Seat::of(s) else { return false };
    let open = seat.open;
    if !seat.live || !seat.running || seat.space.status != "live" || open.opening || open.view_refused {
        return false;
    }
    let view = open.view.as_ref();
    if let Some(requested) = &open.requested
        && view.is_none_or(|v| &v.view_id != requested)
    {
        return false;
    }
    match view {
        None => true,
        Some(view) => view.status == "closed" || (view.status != "failed" && view.interactive != seat.driving),
    }
}

fn open_view(s: &mut Shell) {
    let Some(open) = &mut s.spaces.open else { return };
    open.opening = true;
    let (id, team) = (open.space_id.clone(), open.team_id.clone());
    let Some(room) = s.room.clone() else { return };
    room.call("spaces.openView", args(&team, &[("spaceId", id.as_str().into())]), move |s, _, answer| {
        let Some(open) = s.spaces.open.as_mut().filter(|open| open.space_id == id) else { return };
        open.opening = false;
        match parse::<String>(answer) {
            Ok(view) => open.requested = Some(view),
            Err(problem) => {
                open.problem = Some(problem);
                open.view_refused = true;
            }
        }
        settle(s);
    });
}

/// Finds which of the view's links this computer reaches, and forwards it to loopback.
fn reach(s: &mut Shell, urls: Vec<String>) {
    let Some(open) = &mut s.spaces.open else { return };
    let task = s.room.as_ref().map(|room| {
        let (id, key) = (open.space_id.clone(), urls.clone());
        room.spawn(forward::open(urls.clone()), move |s, _, forward| {
            let Some(open) = s.spaces.open.as_mut().filter(|open| open.space_id == id) else { return };
            let Some(forwarding) = open.forward.as_mut().filter(|f| f.urls == key) else { return };
            let Some(forward) = forward else {
                forwarding.reach = Reach::Unreachable;
                return;
            };
            forwarding.reach = Reach::Ready(forward.url.clone());
            if let Some(room) = &s.room {
                let serving = room.spawn(forward.serve(), |_, _, ()| {});
                if let Some(forwarding) = s.spaces.open.as_mut().and_then(|open| open.forward.as_mut()) {
                    forwarding._task = Some(serving);
                }
            }
        })
    });
    open.forward = Some(Forwarding { urls, reach: Reach::Trying, _task: task });
}

/// Try again: forwards the view's links afresh and asks the room for a view, which it reuses while
/// yours is still good.
fn retry(s: &mut Shell) {
    if let Some(open) = &mut s.spaces.open {
        open.forward = None;
        open.problem = None;
        open.view_refused = false;
    }
    open_view(s);
    settle(s);
}

/// Sends a call about the open Space; a refusal shows under its bar.
fn act(s: &mut Shell, function: &'static str, pairs: &[(&str, Value)]) {
    let Some(open) = &s.spaces.open else { return };
    let (id, team) = (open.space_id.clone(), open.team_id.clone());
    let mut pairs = pairs.to_vec();
    if !pairs.iter().any(|(name, _)| *name == "suggestionId" || *name == "requestId") {
        pairs.push(("spaceId", id.as_str().into()));
    }
    let Some(room) = s.room.clone() else { return };
    room.call(function, args(&team, &pairs), move |s, _, answer| {
        if let Some(open) = s.spaces.open.as_mut().filter(|open| open.space_id == id) {
            open.problem = answer.err();
        }
    });
}

fn set_access(s: &mut Shell, access: Access) {
    act(s, "spaces.setAccess", &[("access", access.word().into())]);
}

fn take_wheel(s: &mut Shell) {
    act(s, "spaces.takeWheel", &[]);
}

fn ask_for_wheel(s: &mut Shell) {
    act(s, "spaces.requestWheel", &[]);
}

fn pass_wheel(s: &mut Shell, to: &str) {
    if let Some(open) = &mut s.spaces.open {
        open.hand_off = false;
    }
    act(s, "spaces.passWheel", &[("to", to.into())]);
}

fn answer_request(s: &mut Shell, request_id: &str, grant: bool) {
    act(s, "spaces.answerWheelRequest", &[("requestId", request_id.into()), ("grant", grant.into())]);
}

fn suggest(s: &mut Shell) {
    let Some(open) = &mut s.spaces.open else { return };
    let said = open.suggest.text.trim().to_owned();
    if said.is_empty() {
        return;
    }
    open.suggest = TextEdit::default();
    act(s, "spaces.suggest", &[("text", said.into())]);
}

fn answer_suggestion(s: &mut Shell, suggestion_id: &str, done: bool) {
    act(s, "spaces.answerSuggestion", &[("suggestionId", suggestion_id.into()), ("done", done.into())]);
}

fn stop_sharing(s: &mut Shell) {
    act(s, "spaces.stopSharing", &[]);
}

/// Why a view didn't open, in words (views/SpaceView.tsx, `FAIL_TEXT`).
fn view_fail_text(reason: &str) -> &str {
    match reason {
        "space_not_shared" => "bridge stopped sharing this Space",
        "sharing_stopped" => "sharing is stopped on its machine",
        "unreachable" => "Cua can't reach this Space",
        "cua_failed" => "Cua didn't respond",
        "wheel_moved" => "control changed while opening",
        other => other,
    }
}

/// Why a Space action wasn't done, in words (views/SpaceView.tsx, `ACTION_FAIL_TEXT`).
fn action_fail_text(error: Option<&str>) -> &str {
    match error {
        Some("not_driver") => "it wasn't in control",
        Some("space_not_shared") => "the Space wasn't shared",
        Some("invalid_action") => "not a valid action",
        Some(other) => other,
        None => "it failed",
    }
}

/// One line for a Space action, as people read it (views/SpaceView.tsx, `describeAction`).
fn describe(action: &Action) -> String {
    match action {
        Action::Screenshot => "took a screenshot".into(),
        Action::Click { x, y, button, count } => {
            let how = if *count == Some(2.0) {
                "double-clicked"
            } else if button.as_deref() == Some("right") {
                "right-clicked"
            } else {
                "clicked"
            };
            format!("{how} at {}, {}", x.round(), y.round())
        }
        Action::Move { x, y } => format!("moved to {}, {}", x.round(), y.round()),
        Action::Scroll { dx, dy } => {
            let way = if *dy > 0.0 {
                "down"
            } else if *dy < 0.0 {
                "up"
            } else if *dx > 0.0 {
                "right"
            } else {
                "left"
            };
            format!("scrolled {way}")
        }
        Action::Key { keys } => {
            let keys: Vec<String> = keys
                .iter()
                .map(|key| match key.to_lowercase().as_str() {
                    "ctrl" | "control" => "Ctrl".into(),
                    "cmd" | "meta" => "Cmd".into(),
                    "alt" => "Alt".into(),
                    "shift" => "Shift".into(),
                    "enter" => "Enter".into(),
                    "escape" | "esc" => "Esc".into(),
                    "tab" => "Tab".into(),
                    _ if key.chars().count() == 1 => key.to_uppercase(),
                    _ => key.clone(),
                })
                .collect();
            format!("pressed {}", keys.join("+"))
        }
        Action::Type { text } => {
            let shown: String = text.chars().take(40).collect();
            if text.chars().count() > 40 { format!("typed “{shown}…”") } else { format!("typed “{shown}”") }
        }
    }
}

/// An operating system's name (views/SpaceView.tsx, `OS_LABEL`).
fn os_label(os: &str) -> &str {
    match os {
        "linux" => "Linux",
        "macos" => "macOS",
        "windows" => "Windows",
        other => other,
    }
}
