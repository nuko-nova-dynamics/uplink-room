//! Cua Spaces on this machine (spec #6, ADR 0009): which are shared, who drives each, and the
//! views open on them. The rules mirror the terminals' and hold whatever the room asks:
//!  - only Spaces Cua knows on this machine are shared, at most at the machine's own limit;
//!  - only the driver the bridge knows gets an interactive view or has a Space action run;
//!  - below Drive the wheel only goes back to whoever shared the Space;
//!  - when the wheel moves, every interactive view but the new driver's is cut.
//!
//! Taking access away never waits for Cua. Whatever needs Cua (listing Spaces, connecting one,
//! minting a viewer ticket, running an action) runs on its own task and comes back as an
//! [`Event`], so a slow Cua can't hold back a driver change, an unshare or a stop behind it. Each
//! answer is checked again when it comes back, against what the bridge knows by then.

mod cua;
mod gateway;

use std::collections::{HashMap, VecDeque};
use std::env;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedSender;
use tokio::task::{AbortHandle, JoinHandle};

use self::cua::{Cua, Endpoint, Found, Power, SpaceError, Ticket};
use self::gateway::Gateway;
use super::{Bridge, Outbox};
use crate::limits::{Access, js_number};

/// The room's messages about Spaces.
const MESSAGES: [&str; 7] = [
    "share_space",
    "unshare_space",
    "change_space_access",
    "space_driver_changed",
    "open_space_view",
    "close_space_view",
    "space_action",
];
/// The gateway's port unless `UPLINK_SPACE_GATEWAY_PORT` says otherwise (setup.ts).
const GATEWAY_PORT: u16 = 3219;
/// How often Cua is asked which Spaces it has (DISCOVERY_MS in sharing.ts).
const DISCOVERY: Duration = Duration::from_secs(30);
/// How long a viewer ticket may be used to attach, and how long before it ends it's renewed
/// (sharing.ts). A failed renewal is tried again shortly, while the old ticket still works.
const TICKET_TTL_SECONDS: u64 = 300;
const RENEW_BEFORE_MS: f64 = 60_000.0;
const RENEW_SOONEST_MS: f64 = 1000.0;
const RENEW_RETRY: Duration = Duration::from_secs(5);

pub fn is_space_message(kind: &str) -> bool {
    MESSAGES.contains(&kind)
}

/// Cua's answers and the timers, back on the bridge's loop. Each names the share it was for by
/// `serial`, so an answer for a share that ended, or was shared again since, changes nothing.
pub enum Event {
    Look,
    Listed(Result<Vec<Found>, SpaceError>),
    Connected {
        space: String,
        serial: u64,
        generation: u64,
        result: Result<Endpoint, SpaceError>,
    },
    Minted {
        space: String,
        serial: u64,
        view: String,
        viewer: (String, String),
        interactive: bool,
        result: Result<Ticket, SpaceError>,
    },
    Renew {
        space: String,
        view: String,
        serial: u64,
    },
    Renewed {
        space: String,
        view: String,
        serial: u64,
        result: Result<Ticket, SpaceError>,
    },
    Acted {
        space: String,
        serial: u64,
        message: Value,
        result: Result<Option<Value>, SpaceError>,
    },
}

struct View {
    key: String,
    member: String,
    name: String,
    interactive: bool,
    /// Unique to this view, so a renewal timer for a view that was replaced does nothing.
    serial: u64,
    renewal: Option<AbortHandle>,
}

struct Shared {
    serial: u64,
    space_ref: String,
    /// Set once reached; replaced when the Space runs again after a stop.
    endpoint: Option<Endpoint>,
    /// Whether `space_shared` went out.
    announced: bool,
    /// The level the room asked for in its share.
    asked: Access,
    access: Access,
    /// What the room was told: running only once the Space was reached at its latest start.
    power: Power,
    /// What Cua last said, which runs ahead of `power` while a reconnect is pending.
    observed: Power,
    /// Bumped on every stop or start Cua is seen to make; a reconnect counts only for the latest.
    generation: u64,
    resuming: bool,
    shared_by: String,
    driver: Option<String>,
    views: HashMap<String, View>,
    /// While a connect is pending, views and actions wait for it.
    settling: bool,
    held_views: Vec<Value>,
    /// Space actions run one after another, in the order the room sent them.
    actions: VecDeque<Value>,
    acting: bool,
}

impl Shared {
    /// Whether a view or action can go ahead now, or why not.
    fn refusal(&self) -> Option<&'static str> {
        if self.power != Power::Running {
            Some("space_stopped")
        } else if self.endpoint.is_none() {
            Some("unreachable")
        } else {
            None
        }
    }
}

pub struct Spaces {
    cua: Arc<Cua>,
    gateway: Gateway,
    out: Outbox,
    tell: UnboundedSender<Event>,
    most_open: Access,
    shared: HashMap<String, Shared>,
    found: Vec<Found>,
    reported: Option<Vec<Value>>,
    listing: bool,
    /// Shares waiting for the listing in flight, which says whether Cua knows their Space.
    waiting: Vec<(String, u64)>,
    next_serial: u64,
    discovery: JoinHandle<()>,
}

impl Drop for Spaces {
    fn drop(&mut self) {
        self.discovery.abort();
    }
}

fn log(error: &SpaceError) {
    eprintln!("Spaces: {}", error.message);
}

fn spawn<F>(tell: &UnboundedSender<Event>, work: F) -> AbortHandle
where
    F: Future<Output = Event> + Send + 'static,
{
    let tell = tell.clone();
    tokio::spawn(async move {
        let _ = tell.send(work.await);
    })
    .abort_handle()
}

impl Spaces {
    /// Spaces for this bridge, when Cua's CLI is on this machine and the gateway can listen: on
    /// `UPLINK_SPACE_GATEWAY_HOSTS` (comma-separated), by default loopback and the machine's
    /// Tailscale addresses.
    pub async fn start(out: Outbox, most_open: Access, tell: UnboundedSender<Event>) -> Option<Self> {
        let cua = Cua::find()?;
        let hosts: Vec<String> = env::var("UPLINK_SPACE_GATEWAY_HOSTS")
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|h| !h.is_empty())
            .map(str::to_owned)
            .collect();
        let hosts = if hosts.is_empty() {
            gateway::default_hosts()
        } else {
            hosts
        };
        let port = env::var("UPLINK_SPACE_GATEWAY_PORT")
            .ok()
            .and_then(|p| p.parse().ok())
            .unwrap_or(GATEWAY_PORT);
        // A gateway that can't listen never stops terminal sharing: the bridge shares no Spaces.
        let gateway = match Gateway::start(&hosts, port).await {
            Ok(gateway) => gateway,
            Err(reason) => {
                eprintln!("Spaces: {reason}");
                return None;
            }
        };
        let looks = tell.clone();
        let discovery = tokio::spawn(async move {
            let mut every = tokio::time::interval(DISCOVERY);
            loop {
                every.tick().await;
                if looks.send(Event::Look).is_err() {
                    return;
                }
            }
        });
        Some(Self {
            cua: Arc::new(cua),
            gateway,
            out,
            tell,
            most_open,
            shared: HashMap::new(),
            found: Vec::new(),
            reported: None,
            listing: false,
            waiting: Vec::new(),
            next_serial: 0,
            discovery,
        })
    }

    fn serial(&mut self) -> u64 {
        self.next_serial += 1;
        self.next_serial
    }

    /// The share `space` names, if it is still the one `serial` was for.
    fn current(&mut self, space: &str, serial: u64) -> Option<&mut Shared> {
        self.shared.get_mut(space).filter(|s| s.serial == serial)
    }

    /// One listing at a time: a share and the timer asking together see the same answer.
    fn look(&mut self) {
        if std::mem::replace(&mut self.listing, true) {
            return;
        }
        let cua = Arc::clone(&self.cua);
        spawn(&self.tell, async move { Event::Listed(cua.list().await) });
    }

    pub fn event(&mut self, event: Event) {
        match event {
            Event::Look => self.look(),
            Event::Listed(listed) => self.listed(listed),
            Event::Connected {
                space,
                serial,
                generation,
                result,
            } => self.connected(&space, serial, generation, result),
            Event::Minted {
                space,
                serial,
                view,
                viewer,
                interactive,
                result,
            } => self.minted(&space, serial, view, viewer, interactive, result),
            Event::Renew {
                space,
                view,
                serial,
            } => self.renew(&space, &view, serial),
            Event::Renewed {
                space,
                view,
                serial,
                result,
            } => self.renewed(&space, &view, serial, result),
            Event::Acted {
                space,
                serial,
                message,
                result,
            } => self.acted(&space, serial, &message, result),
        }
    }

    /// Reports Cua's Spaces when they changed, and follows shared ones that stopped, started or
    /// went away. A Cua that isn't there or didn't answer keeps the last list rather than end
    /// every Space.
    fn listed(&mut self, listed: Result<Vec<Found>, SpaceError>) {
        self.listing = false;
        if let Ok(found) = listed {
            let report: Vec<Value> = found.iter().map(Found::json).collect();
            if self.reported.as_ref() != Some(&report) {
                self.out
                    .emit(json!({ "v": 1, "type": "spaces_found", "spaces": report }));
                self.reported = Some(report);
            }
            self.found = found;
            let announced: Vec<String> = self
                .shared
                .iter()
                .filter(|(_, s)| s.announced)
                .map(|(id, _)| id.clone())
                .collect();
            for id in announced {
                let space = &self.shared[&id];
                let Some(now) = self.found.iter().find(|f| f.space_ref == space.space_ref) else {
                    self.end(&id, "gone");
                    continue;
                };
                if now.state != space.observed {
                    self.observe(&id, now.state);
                } else if now.state == Power::Running && space.power != Power::Running {
                    // Running in Cua but not reached yet (an earlier reconnect failed): try again.
                    self.reconnect(&id);
                }
            }
        }
        for (id, serial) in std::mem::take(&mut self.waiting) {
            let Some(space) = self.current(&id, serial) else {
                continue;
            };
            let space_ref = space.space_ref.clone();
            if !self.found.iter().any(|f| f.space_ref == space_ref) {
                self.drop_share(&id);
                self.out.emit(json!({ "v": 1, "type": "space_share_failed", "spaceId": id, "reason": "unknown_space" }));
                continue;
            }
            self.connect(&id, serial, 0, space_ref);
        }
    }

    fn connect(&self, id: &str, serial: u64, generation: u64, space_ref: String) {
        let (cua, space) = (Arc::clone(&self.cua), id.to_owned());
        spawn(&self.tell, async move {
            let result = cua.connect(&space_ref).await;
            Event::Connected {
                space,
                serial,
                generation,
                result,
            }
        });
    }

    /// Cua stopped, suspended or started a shared Space.
    fn observe(&mut self, id: &str, state: Power) {
        let space = self.shared.get_mut(id).expect("shared");
        space.observed = state;
        space.generation += 1;
        if state == Power::Running {
            return self.reconnect(id);
        }
        // A reconnect in flight sees the new generation and gives up: a stop wins. The room
        // hears of a stop only when its state changes.
        if space.power == state {
            return;
        }
        space.power = state;
        // Its cua-spacesd is gone; nobody stays attached to it.
        self.close_views(id, |_| true);
        self.out.emit(json!({ "v": 1, "type": "space_power", "spaceId": id, "state": state.name() }));
    }

    /// Reaches a Space that runs again (it can come back on another address), and only then says
    /// it runs. One reconnect at a time: a start seen while one is in flight is picked up when
    /// that one comes back for an older generation.
    fn reconnect(&mut self, id: &str) {
        let space = self.shared.get_mut(id).expect("shared");
        if space.resuming || space.observed != Power::Running || space.power == Power::Running {
            return;
        }
        space.resuming = true;
        space.settling = true;
        let (serial, generation, space_ref) =
            (space.serial, space.generation, space.space_ref.clone());
        self.connect(id, serial, generation, space_ref);
    }

    fn connected(
        &mut self,
        id: &str,
        serial: u64,
        generation: u64,
        result: Result<Endpoint, SpaceError>,
    ) {
        let most_open = self.most_open;
        let Some(space) = self.current(id, serial) else {
            return;
        };
        if !space.announced {
            let endpoint = match result {
                Ok(endpoint) => endpoint,
                Err(error) => {
                    self.drop_share(id);
                    self.out.emit(json!({ "v": 1, "type": "space_share_failed", "spaceId": id, "reason": error.reason }));
                    return;
                }
            };
            space.endpoint = Some(endpoint);
            space.announced = true;
            let (access, asked, space_ref) = (space.access, space.asked, space.space_ref.clone());
            self.out.emit(json!({ "v": 1, "type": "space_shared", "spaceId": id,
                "access": access.name(), "gateway": self.gateway.urls() }));
            // The room keeps its own level on the acknowledgement, so the clamp is said apart.
            let clamped = asked.min(most_open);
            if clamped != asked {
                self.out.emit(json!({ "v": 1, "type": "space_access", "spaceId": id, "access": clamped.name() }));
            }
            let state = self
                .found
                .iter()
                .find(|f| f.space_ref == space_ref)
                .map_or(Power::Running, |f| f.state);
            if state != Power::Running {
                let space = self.shared.get_mut(id).expect("shared");
                space.power = state;
                space.observed = state;
                self.out.emit(json!({ "v": 1, "type": "space_power", "spaceId": id, "state": state.name() }));
            }
            return self.settle(id);
        }
        space.resuming = false;
        if space.generation != generation {
            // Cua stopped or started it again meanwhile: reach the latest start, if it runs.
            self.reconnect(id);
            if self.shared[id].resuming {
                return;
            }
        } else {
            match result {
                Ok(endpoint) => {
                    space.endpoint = Some(endpoint);
                    space.power = Power::Running;
                    self.out.emit(json!({ "v": 1, "type": "space_power", "spaceId": id, "state": "running" }));
                }
                // Tried again on the next look.
                Err(error) => log(&error),
            }
        }
        self.settle(id);
    }

    /// The latest connect came back: the views and actions that waited for it go ahead.
    fn settle(&mut self, id: &str) {
        let space = self.shared.get_mut(id).expect("shared");
        space.settling = false;
        for message in std::mem::take(&mut space.held_views) {
            self.open_view(id, &message);
        }
        self.next_action(id);
    }

    fn close_views(&mut self, id: &str, which: impl Fn(&View) -> bool) {
        let Some(space) = self.shared.get_mut(id) else {
            return;
        };
        let closing: Vec<String> = space
            .views
            .iter()
            .filter(|(_, view)| which(view))
            .map(|(view_id, _)| view_id.clone())
            .collect();
        for view_id in closing {
            let view = space.views.remove(&view_id).expect("listed above");
            if let Some(renewal) = view.renewal {
                renewal.abort();
            }
            self.gateway.close(&view.key);
        }
    }

    /// Forgets a share, cutting its views. What waited on it is refused as the Space no longer
    /// shared.
    fn drop_share(&mut self, id: &str) {
        self.close_views(id, |_| true);
        let Some(space) = self.shared.remove(id) else {
            return;
        };
        for message in space.held_views {
            self.view_failed(&message, "space_not_shared");
        }
        for message in space.actions {
            self.action_result(&message, Err("space_not_shared".into()));
        }
    }

    fn end(&mut self, id: &str, reason: &str) {
        self.drop_share(id);
        self.out
            .emit(json!({ "v": 1, "type": "space_ended", "spaceId": id, "reason": reason }));
    }

    /// Ends every shared Space and cuts every view.
    pub fn stop_all(&mut self, reason: &str) {
        let ids: Vec<String> = self.shared.keys().cloned().collect();
        for id in ids {
            self.end(&id, reason);
        }
    }

    /// The machine's own limit changed: every shared Space above it comes down to it.
    pub fn set_limits(&mut self, most_open: Access) {
        self.most_open = most_open;
        for (id, space) in &mut self.shared {
            let access = space.access.min(most_open);
            if access != space.access {
                space.access = access;
                self.out.emit(json!({ "v": 1, "type": "space_access", "spaceId": id, "access": access.name() }));
            }
        }
    }

    fn view_failed(&self, message: &Value, reason: &str) {
        self.out.emit(json!({ "v": 1, "type": "space_view_failed", "spaceId": message["spaceId"],
            "viewId": message["viewId"], "reason": reason }));
    }

    fn action_result(&self, message: &Value, result: Result<Option<Value>, String>) {
        let mut answer = json!({ "v": 1, "type": "space_action_result", "spaceId": message["spaceId"],
            "actionId": message["actionId"], "ok": result.is_ok() });
        match result {
            Ok(Some(screenshot)) => answer["screenshot"] = screenshot,
            Ok(None) => {}
            Err(error) => answer["error"] = error.into(),
        }
        self.out.emit(answer);
    }

    /// One message from the room. Whatever takes access away is done before this returns;
    /// whatever needs Cua is started and comes back later.
    pub fn receive(&mut self, message: &Value, sharing: bool) {
        let kind = message["type"].as_str().unwrap_or_default();
        let Some(id) = message["spaceId"].as_str().map(str::to_owned) else {
            return;
        };
        if kind == "share_space" {
            if !sharing {
                self.out.emit(json!({ "v": 1, "type": "space_share_failed", "spaceId": id, "reason": "sharing_stopped" }));
                return;
            }
            return self.share(id, message);
        }
        let known = self.shared.contains_key(&id);
        match kind {
            "open_space_view" if known && sharing => {
                let space = self.shared.get_mut(&id).expect("known");
                if space.settling {
                    space.held_views.push(message.clone());
                } else {
                    self.open_view(&id, message);
                }
            }
            "open_space_view" => {
                let reason = if sharing { "space_not_shared" } else { "sharing_stopped" };
                self.view_failed(message, reason);
            }
            "space_action" if known && sharing => {
                let space = self.shared.get_mut(&id).expect("known");
                space.actions.push_back(message.clone());
                self.next_action(&id);
            }
            "space_action" => self.action_result(message, Err("space_not_shared".into())),
            _ if !known => {}
            "unshare_space" => self.end(&id, "stopped"),
            "change_space_access" => {
                let Some(asked) = Access::parse(&message["access"]) else {
                    return;
                };
                let access = asked.min(self.most_open);
                self.shared.get_mut(&id).expect("known").access = access;
                if access != asked {
                    self.out.emit(json!({ "v": 1, "type": "space_access", "spaceId": id, "access": access.name() }));
                }
            }
            "space_driver_changed" => {
                let next = message["driver"]["memberId"].as_str();
                let space = self.shared.get_mut(&id).expect("known");
                // Below Drive the wheel only goes back to whoever shared the Space.
                if let Some(member) = next
                    && space.access < Access::Drive
                    && member != space.shared_by
                {
                    self.out.emit(json!({ "v": 1, "type": "space_rejected", "spaceId": id,
                        "memberId": member, "reason": "driver_change_rejected" }));
                    return;
                }
                space.driver = next.map(str::to_owned);
                // Input goes only to the driver: every interactive view that isn't theirs is cut now.
                self.close_views(&id, |view| view.interactive && Some(view.member.as_str()) != next);
            }
            "close_space_view" => {
                let view = message["viewId"].as_str().unwrap_or_default().to_owned();
                if let Some(space) = self.shared.get(&id)
                    && let Some(serial) = space.views.get(&view).map(|v| v.serial)
                {
                    self.close_views(&id, |v| v.serial == serial);
                }
            }
            _ => {}
        }
    }

    /// Registered at once, so a view, action or unshare that follows finds it; Cua is asked
    /// whether it knows the Space, which is then connected on its own.
    fn share(&mut self, id: String, message: &Value) {
        if self.shared.contains_key(&id) {
            return;
        }
        let (Some(asked), Some(space_ref)) =
            (Access::parse(&message["access"]), message["spaceRef"].as_str())
        else {
            return;
        };
        let shared_by = message["sharedBy"]["memberId"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let serial = self.serial();
        self.shared.insert(
            id.clone(),
            Shared {
                serial,
                space_ref: space_ref.into(),
                endpoint: None,
                announced: false,
                asked,
                access: asked.min(self.most_open),
                power: Power::Running,
                observed: Power::Running,
                generation: 0,
                resuming: false,
                driver: Some(shared_by.clone()),
                shared_by,
                views: HashMap::new(),
                settling: true,
                held_views: Vec::new(),
                actions: VecDeque::new(),
                acting: false,
            },
        );
        // Only a Space Cua knows on this machine, whatever id the room sends.
        self.waiting.push((id, serial));
        self.look();
    }

    fn open_view(&mut self, id: &str, message: &Value) {
        let space = &self.shared[id];
        if let Some(reason) = space.refusal() {
            return self.view_failed(message, reason);
        }
        let member = message["viewer"]["memberId"].as_str().unwrap_or_default();
        let name = message["viewer"]["name"].as_str().unwrap_or_default();
        let interactive =
            message["interactive"] == true && space.driver.as_deref() == Some(member);
        let (Some(view), Some(endpoint)) = (message["viewId"].as_str(), space.endpoint.clone())
        else {
            return;
        };
        let (cua, space_id, serial) = (Arc::clone(&self.cua), id.to_owned(), space.serial);
        let (view, viewer) = (view.to_owned(), (member.to_owned(), name.to_owned()));
        spawn(&self.tell, async move {
            let result = cua
                .viewer_ticket(&endpoint, interactive, (&viewer.0, &viewer.1), TICKET_TTL_SECONDS)
                .await;
            Event::Minted {
                space: space_id,
                serial,
                view,
                viewer,
                interactive,
                result,
            }
        });
    }

    fn minted(
        &mut self,
        id: &str,
        serial: u64,
        view_id: String,
        (member, name): (String, String),
        interactive: bool,
        result: Result<Ticket, SpaceError>,
    ) {
        let message = json!({ "spaceId": id, "viewId": view_id });
        let ticket = match result {
            Ok(ticket) => ticket,
            Err(error) => return self.view_failed(&message, error.reason),
        };
        // The Space may have ended or stopped, or the wheel moved, while the ticket was minted.
        let Some(space) = self.current(id, serial) else {
            return self.view_failed(&message, "space_not_shared");
        };
        if let Some(reason) = space.refusal() {
            return self.view_failed(&message, reason);
        }
        if interactive && space.driver.as_deref() != Some(&member) {
            return self.view_failed(&message, "wheel_moved");
        }
        let url = space.endpoint.as_ref().expect("not refused").url.clone();
        if let Some(serial) = space.views.get(&view_id).map(|v| v.serial) {
            self.close_views(id, |v| v.serial == serial);
        }
        // The route works only with this ticket, so no older ticket gets more than this view.
        let Some(key) = self.gateway.open(&url, &ticket.ticket) else {
            return self.view_failed(&message, "unreachable");
        };
        let view_serial = self.serial();
        let slash = if ticket.viewer_path.starts_with('/') { "" } else { "/" };
        self.out.emit(json!({ "v": 1, "type": "space_view_ready", "spaceId": id, "viewId": view_id,
            "path": format!("/v/{key}{slash}{}", ticket.viewer_path), "ticket": ticket.ticket,
            "expiresAt": js_number(ticket.expires_at), "interactive": interactive }));
        let renewal = self.renew_at(id, &view_id, view_serial, ticket.expires_at);
        self.shared.get_mut(id).expect("current").views.insert(
            view_id,
            View {
                key,
                member,
                name,
                interactive,
                serial: view_serial,
                renewal: Some(renewal),
            },
        );
    }

    /// Renews a view's ticket a while before it expires, for as long as the view is open: a ticket
    /// only has to be valid when the video socket attaches, but a viewer whose socket drops must
    /// be able to attach again without leaving the Space.
    fn renew_at(&self, id: &str, view: &str, serial: u64, expires_at: f64) -> AbortHandle {
        let wait = (expires_at - RENEW_BEFORE_MS - cua::now_ms()).max(RENEW_SOONEST_MS);
        self.renew_after(id, view, serial, Duration::from_millis(wait as u64))
    }

    fn renew_after(&self, id: &str, view: &str, serial: u64, wait: Duration) -> AbortHandle {
        let (space, view) = (id.to_owned(), view.to_owned());
        spawn(&self.tell, async move {
            tokio::time::sleep(wait).await;
            Event::Renew {
                space,
                view,
                serial,
            }
        })
    }

    /// The open view `serial` names on a shared Space that can take it, unless it is an
    /// interactive view of someone who no longer drives, which is never renewed.
    fn renewable(&self, id: &str, view: &str, serial: u64) -> Option<(&Shared, &View)> {
        let space = self.shared.get(id)?;
        let open = space.views.get(view).filter(|v| v.serial == serial)?;
        let driving = space.driver.as_deref() == Some(&open.member);
        (space.refusal().is_none() && (!open.interactive || driving)).then_some((space, open))
    }

    fn renew(&mut self, id: &str, view_id: &str, serial: u64) {
        let Some((space, view)) = self.renewable(id, view_id, serial) else {
            return;
        };
        let endpoint = space.endpoint.clone().expect("not refused");
        let (interactive, viewer) = (view.interactive, (view.member.clone(), view.name.clone()));
        let (cua, space, view) = (Arc::clone(&self.cua), id.to_owned(), view_id.to_owned());
        spawn(&self.tell, async move {
            let result = cua
                .viewer_ticket(&endpoint, interactive, (&viewer.0, &viewer.1), TICKET_TTL_SECONDS)
                .await;
            Event::Renewed {
                space,
                view,
                serial,
                result,
            }
        });
    }

    fn renewed(&mut self, id: &str, view_id: &str, serial: u64, result: Result<Ticket, SpaceError>) {
        let Some((_, view)) = self.renewable(id, view_id, serial) else {
            return;
        };
        let key = view.key.clone();
        let renewal = match result {
            Ok(ticket) => {
                self.gateway.renew(&key, &ticket.ticket);
                self.out.emit(json!({ "v": 1, "type": "space_view_renewed", "spaceId": id,
                    "viewId": view_id, "expiresAt": js_number(ticket.expires_at) }));
                self.renew_at(id, view_id, serial, ticket.expires_at)
            }
            Err(error) => {
                log(&error);
                self.renew_after(id, view_id, serial, RENEW_RETRY)
            }
        };
        let view = self.shared.get_mut(id).and_then(|s| s.views.get_mut(view_id));
        if let Some(view) = view {
            view.renewal = Some(renewal);
        }
    }

    /// Starts the next action, once the one before it and any connect it waits on are done. It is
    /// checked when its turn comes, not when it arrived: the wheel may have moved since.
    fn next_action(&mut self, id: &str) {
        loop {
            let Some(space) = self.shared.get_mut(id) else {
                return;
            };
            if space.settling || space.acting {
                return;
            }
            let Some(message) = space.actions.pop_front() else {
                return;
            };
            let from = message["from"]["memberId"].as_str();
            let refused = space.refusal().or_else(|| {
                (space.driver.as_deref() != from || from.is_none()).then_some("not_driver")
            });
            if let Some(reason) = refused {
                self.action_result(&message, Err(reason.into()));
                continue;
            }
            space.acting = true;
            let endpoint = space.endpoint.clone().expect("not refused");
            let (cua, space_id, serial) = (Arc::clone(&self.cua), id.to_owned(), space.serial);
            spawn(&self.tell, async move {
                let result = cua.act(&endpoint, &message["action"]).await;
                Event::Acted {
                    space: space_id,
                    serial,
                    message,
                    result,
                }
            });
            return;
        }
    }

    fn acted(&mut self, id: &str, serial: u64, message: &Value, result: Result<Option<Value>, SpaceError>) {
        let result = result.map_err(|error| match error.reason {
            "invalid_action" => "invalid_action".to_owned(),
            _ => error.message.chars().take(500).collect(),
        });
        self.action_result(message, result);
        if let Some(space) = self.current(id, serial) {
            space.acting = false;
            self.next_action(id);
        }
    }
}

impl Bridge {
    /// A message from the room about Spaces. A bridge without Cua shares none.
    pub(super) fn space_message(&mut self, message: &Value) {
        let sharing = self.sharing();
        match &mut self.spaces {
            Some(spaces) => spaces.receive(message, sharing),
            None if message["type"] == "share_space" => {
                self.out.emit(json!({ "v": 1, "type": "space_share_failed",
                    "spaceId": message["spaceId"], "reason": "spaces_unavailable" }));
            }
            None => {}
        }
    }

    pub(super) fn space_event(&mut self, event: Event) {
        if let Some(spaces) = &mut self.spaces {
            spaces.event(event);
        }
    }
}
