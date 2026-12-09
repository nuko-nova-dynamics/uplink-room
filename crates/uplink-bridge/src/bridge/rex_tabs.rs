//! The bridge's side of Rex tabs (ADR 0019): tabs whose program runs through
//! `uplink-bridge rex-host`, shared like any terminal.

use std::collections::HashMap;

use serde_json::{Value, json};

use super::{Bridge, Program, Terminal};
use crate::limits::Access;
use crate::local::Kept;
use crate::rex::{self, HostEvent, News};

/// A Rex tab to share as a terminal.
pub(super) struct TabShare {
    id: String,
    /// The room asked for it, so `terminal_started` names its room id.
    room_asked: bool,
    access: Access,
    started_by: String,
    uses_slot: bool,
    /// The room started its program, which ends with the terminal.
    room_started: bool,
}

impl Bridge {
    fn rex_feature(&self) -> bool {
        self.room_features.iter().any(|f| f == rex::FEATURE)
    }

    /// The terminal sharing each Rex tab that is shared, by the tab's connection.
    pub(super) fn rex_shared(&self) -> HashMap<u64, String> {
        self.terminals
            .values()
            .filter(|t| t.shared)
            .filter_map(|t| Some((t.program.tab()?.conn, t.id.clone())))
            .collect()
    }

    fn tab_terminal(&self, conn: u64) -> Option<u64> {
        self.terminals
            .iter()
            .find(|(_, t)| t.program.tab().is_some_and(|tab| tab.conn == conn))
            .map(|(&key, _)| key)
    }

    /// Tells the room what Rex has now, once it takes `rex_found` and when that changed.
    pub(super) fn report_rex(&mut self) {
        let shared = self.rex_shared();
        if let Some(found) = self.rex.report(&shared) {
            self.out.emit(found);
        }
    }

    /// A tab's host connected. A run the room started in Rex is shared as soon as its tab is here.
    pub(super) fn rex_connected(&mut self, host: Kept) {
        let Some((conn, room_run)) = self.rex.connect(host) else {
            return;
        };
        if let Some(message) = room_run {
            let id = message["terminalId"].as_str().unwrap_or_default();
            let Some(access) = Access::parse(&message["access"]) else {
                return;
            };
            if !self.sharing() {
                self.rex.kill(conn);
                return self.out.start_failed(id, "sharing_stopped");
            }
            let started_by = message["startedBy"]["memberId"]
                .as_str()
                .unwrap_or_default();
            let share = TabShare {
                id: id.into(),
                room_asked: true,
                access,
                started_by: started_by.into(),
                uses_slot: self.belongs_to.as_deref() != Some(started_by),
                room_started: true,
            };
            self.share_tab(conn, share);
        }
        self.report_rex();
    }

    pub(super) fn rex_news(&mut self, news: News) {
        match news {
            News::Host(conn, event) => self.host_event(conn, event),
            News::Looked(found) => {
                self.rex.looked(found);
                self.report_rex();
            }
            News::Opened(id, opened) => {
                if let Some(reason) = self.rex.opened(&id, opened) {
                    self.out.start_failed(&id, reason);
                }
            }
            News::OpenExpired(id) => {
                if self.rex.expired(&id) {
                    self.out.start_failed(&id, "rex_tab_failed");
                }
            }
        }
    }

    fn host_event(&mut self, conn: u64, event: HostEvent) {
        let key = self.tab_terminal(conn);
        match event {
            HostEvent::Output(data) => {
                if let Some(key) = key
                    && let Some(terminal) = self.terminals.get_mut(&key).filter(|t| t.shared)
                {
                    terminal.output.push_str(&data);
                    self.collected(key);
                }
            }
            HostEvent::Size(cols, rows) => {
                self.rex.set_size(conn, (cols, rows));
                if let Some(terminal) = key.and_then(|key| self.terminals.get(&key))
                    && terminal.shared
                    && self.rex_feature()
                {
                    self.out.emit(json!({ "v": 1, "type": "terminal_size", "terminalId": terminal.id, "cols": cols, "rows": rows }));
                }
            }
            HostEvent::Exit { code, closed } => {
                self.rex.gone(conn);
                if let Some(mut terminal) = key.and_then(|key| self.terminals.remove(&key)) {
                    terminal.flush(&self.out);
                    if terminal.shared {
                        // A tab closed in Rex, or Rex quitting, ended the program: someone
                        // stopped it.
                        let mut ended = json!({ "v": 1, "type": "terminal_ended", "terminalId": terminal.id, "reason": "stopped" });
                        if !closed {
                            ended["reason"] = "exited".into();
                            ended["exitCode"] = code.into();
                        }
                        self.out.emit(ended);
                    }
                    self.linked.retain(|_, local| *local != terminal.id);
                }
                self.report_rex();
            }
        }
    }

    /// Shares a connected tab as a terminal: its output, the driver's input, its size and its exit,
    /// with the tab's program status in Rex as the run's state.
    fn share_tab(&mut self, conn: u64, share: TabShare) {
        let Some(tab) = self.rex.share(conn, share.room_started) else {
            return;
        };
        let key = self.next_key;
        self.next_key += 1;
        let access = share.access.min(self.limits.most_open);
        // A tab the room started is linked by its own id, any other by the tab's.
        let local_ref = if share.room_started {
            &share.id
        } else {
            &tab.block
        };
        let mut started = json!({ "v": 1, "type": "terminal_started", "localRef": local_ref,
            "title": tab.command, "tool": "rex", "access": access.name() });
        if share.room_asked {
            started["terminalId"] = share.id.clone().into();
        }
        if !tab.cwd.is_empty() {
            started["cwd"] = tab.cwd.clone().into();
        }
        // A room from before Rex tabs refuses what names them.
        let rex_feature = self.rex_feature();
        if rex_feature {
            started["rex"] = json!({ "sessionRef": tab.session, "tabRef": tab.block });
        }
        self.out.emit(started);
        self.out.emit(json!({ "v": 1, "type": "run_state_changed", "source": { "kind": "terminal", "terminalId": share.id }, "state": "unknown" }));
        if share.room_asked && access != share.access {
            self.out.emit(json!({ "v": 1, "type": "terminal_access", "terminalId": share.id, "access": access.name() }));
        }
        if rex_feature {
            let (cols, rows) = tab.size;
            self.out.emit(json!({ "v": 1, "type": "terminal_size", "terminalId": share.id, "cols": cols, "rows": rows }));
        }
        let follower = tab.follow(key, self.runs.clone());
        self.terminals.insert(
            key,
            Terminal {
                id: share.id,
                program: Program::Rex(tab),
                access,
                driver: Some(share.started_by.clone()),
                started_by: share.started_by,
                uses_slot: share.uses_slot,
                room_started: share.room_started,
                shared: true,
                seq: 0,
                output: String::new(),
                partial: Vec::new(),
                flush_due: false,
                _follower: Some(follower),
                // No hooks reach a Rex tab, so its secret is never handed out.
                secret: uuid::Uuid::new_v4().to_string(),
                approval: None,
                #[cfg(unix)]
                codex: None,
            },
        );
        self.report_rex();
    }

    /// Shares a tab the bridge found, for the room. Its program stays the person's.
    pub(super) fn share_rex_tab(&mut self, message: &Value) {
        let Some(id) = message["terminalId"].as_str() else {
            return;
        };
        if !self.sharing() {
            return self.out.start_failed(id, "sharing_stopped");
        }
        if self.terminals.values().any(|t| t.id == id) {
            return;
        }
        if !self.rex.available() {
            return self.out.start_failed(id, "rex_unavailable");
        }
        let Some(conn) = message["tabRef"]
            .as_str()
            .and_then(|tab| self.rex.find_block(tab))
        else {
            return self.out.start_failed(id, "rex_tab_not_found");
        };
        if self.tab_terminal(conn).is_some() {
            return self.out.start_failed(id, "rex_tab_shared");
        }
        let Some(access) = Access::parse(&message["access"]) else {
            return self.out.start_failed(id, "start_failed");
        };
        let share = TabShare {
            id: id.into(),
            room_asked: true,
            access,
            started_by: message["sharedBy"]["memberId"]
                .as_str()
                .unwrap_or_default()
                .into(),
            uses_slot: false,
            room_started: false,
        };
        self.share_tab(conn, share);
    }

    /// Shares a tab from the machine itself (`uplink-bridge share-rex`). As with `share`, whoever
    /// linked the machine starts and drives it.
    pub(super) fn share_rex_locally(&mut self, request: &Value) -> Result<Value, String> {
        if !self.sharing() {
            return Err("Sharing has stopped. Restart the bridge, or resume sharing from the room if it was stopped there.".into());
        }
        if !self.rex.available() {
            return Err("Rex tabs aren't available here: no Rex CLI, or this is Windows.".into());
        }
        let target = request["target"].as_str().unwrap_or_default();
        let (conn, tab) = self.rex.find(target).ok_or_else(|| {
            format!("No shareable Rex tab matches {target}. List them with uplink-bridge rex-tabs.")
        })?;
        if self.tab_terminal(conn).is_some() {
            return Err("That Rex tab is already shared.".into());
        }
        let access = match &request["access"] {
            Value::Null => self.limits.most_open,
            asked => Access::parse(asked).ok_or("Unknown access level")?,
        };
        let share = TabShare {
            id: tab.clone(),
            room_asked: false,
            access,
            started_by: self.linked_by.clone().unwrap_or_else(|| "local".into()),
            uses_slot: false,
            room_started: false,
        };
        self.share_tab(conn, share);
        Ok(json!({ "localRef": tab }))
    }

    /// Stops sharing a tab from the machine (`uplink-bridge unshare-rex`). Its program keeps running.
    pub(super) fn unshare_rex_locally(&mut self, request: &Value) -> Result<Value, String> {
        let target = request["target"].as_str().unwrap_or_default();
        let found = self
            .rex
            .find(target)
            .and_then(|(conn, _)| self.tab_terminal(conn));
        let Some(key) = found else {
            return Err(format!("No shared Rex tab matches {target}."));
        };
        if self.terminals[&key].room_started {
            return Err("That Rex tab is a run the room started, and unsharing it would end it. Stop the run in the room instead.".into());
        }
        self.end(key);
        Ok(json!({}))
    }
}
