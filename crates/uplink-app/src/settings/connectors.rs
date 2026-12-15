//! Settings, Connectors: the hosted assistants (Grok Bot, ChatGPT, Meta AI, Claude) that add the
//! room as an MCP connector and sign in as you. A new one has no access until you approve it into
//! the team as an agent you're accountable for, with the scopes you tick; an ended one is removed
//! to reconnect (views/settings/Connectors.tsx).

use rune::{El, TextEdit, col, row, text};
use serde::Deserialize;
use serde_json::Value;

use super::agents::{DEFAULT_SCOPES, scope_picker};
use super::{Settings, actions, ago, arg, block, call, call_account, field, hint, label, page, panel, secret, tag};
use crate::look::{STRONG, TEXT, color};
use crate::people::button;
use crate::shell::Shell;

/// An approved connector's name is at most this long (Connectors.tsx, the name field's
/// `maxLength`).
const NAME_LENGTH: usize = 24;

#[derive(Default)]
pub(crate) struct Page {
    /// Your connections (`connectors.list`), across teams.
    pub list: Option<Vec<Connector>>,
    pub reviewing: Option<Review>,
}

impl Page {
    /// The connection behind an agent that joined through the connector.
    pub(super) fn approved_for(&self, agent: Option<&str>) -> Option<&Connector> {
        let agent = agent?;
        self.list.iter().flatten().find(|c| c.status == "approved" && c.agent.as_ref().is_some_and(|a| a.agent_id == agent))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Connector {
    connector_id: String,
    client_id: String,
    label: String,
    created_at: f64,
    last_seen_at: f64,
    status: String,
    why: Option<String>,
    agent: Option<Agent>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Agent {
    agent_id: String,
    name: String,
}

pub(crate) struct Review {
    connector: String,
    name: TextEdit,
    scopes: Vec<String>,
    pub(super) busy: bool,
}

impl Connector {
    /// " from claude.ai": its client's host, when the client ID is a URL (a client metadata
    /// document) and so says where it came from.
    fn from(&self) -> String {
        url::Url::parse(&self.client_id)
            .ok()
            .and_then(|url| url.host_str().map(|host| format!(" from {host}")))
            .unwrap_or_default()
    }

    fn shown_name(&self) -> &str {
        self.agent.as_ref().map_or(&self.label, |a| &a.name)
    }
}

pub(super) fn view(s: &Shell) -> El {
    let settings = &s.settings;
    let list = settings.connectors.list.iter().flatten();
    let waiting: Vec<&Connector> = list.clone().filter(|c| c.status == "pending").collect();
    let ended: Vec<&Connector> = list.filter(|c| c.status == "ended").collect();
    let mut head = row().w_full().center_y().child(label("Hosted assistants").grow(1.0));
    if !waiting.is_empty() {
        head = head.child(tag(&format!("{} waiting for you", waiting.len())).key("settings/connectors/waiting"));
    }
    let with = if settings.address.is_some() { " with this MCP address" } else { " once configured" };
    let mut intro = block().child(head).child(hint(&format!(
        "Add Uplink Room in Grok Bot, ChatGPT, Meta AI or Claude{with}, then sign in. Approve new connections below."
    )));
    intro = intro.child(address(s, "settings/connectors/address"));
    let team = s.teams.get(s.team).map_or("the team", |t| t.name.as_str());
    let mut blocks = vec![intro];
    blocks.extend(waiting.into_iter().map(|c| waiting_block(settings, c, team)));
    blocks.extend(ended.into_iter().map(ended_block));
    page("Connectors", None, vec![panel("settings/connectors", blocks)])
}

/// The room's MCP address with its Copy button, or why there's none.
fn address(s: &Shell, key: &str) -> El {
    match &s.settings.address {
        Some(address) => secret(s, key, address, "Copy"),
        None => hint("The connector address isn't configured for this room."),
    }
}

fn waiting_block(settings: &Settings, connector: &Connector, team: &str) -> El {
    let key = format!("settings/connector/{}", connector.connector_id);
    let review = settings.connectors.reviewing.as_ref().filter(|r| r.connector == connector.connector_id);
    let id = connector.connector_id.clone();
    let decline = button(&format!("{key}/decline"), "Decline", false).on_press(move |s: &mut Shell| {
        s.settings.connectors.reviewing = None;
        call_account(s, "connectors.remove", arg("connectorId", id.as_str()));
    });
    let mut top = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .flex_wrap()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(text(connector.label.as_str()).font(STRONG).color(color(TEXT)))
                .child(hint(&format!(
                    "Signed in with your account{}, {}. Has no access until approved.",
                    connector.from(),
                    ago(connector.created_at, settings.now_ms)
                ))),
        );
    let Some(review) = review else {
        let (id, name) = (connector.connector_id.clone(), connector.label.chars().take(NAME_LENGTH).collect::<String>());
        top = top
            .child(button(&format!("{key}/review"), "Review", false).on_press(move |s: &mut Shell| {
                s.settings.connectors.reviewing = Some(Review {
                    connector: id.clone(),
                    name: TextEdit::new(name.clone()),
                    scopes: DEFAULT_SCOPES.iter().map(|s| (*s).to_owned()).collect(),
                    busy: false,
                });
            }))
            .child(decline);
        return block().key(key).child(top);
    };
    let mut add = button(&format!("{key}/add"), &format!("Add to {team}"), true);
    if !review.busy && !review.name.text.trim().is_empty() && !review.scopes.is_empty() {
        add = add.on_press(approve);
    } else {
        add = add.disabled(true).opacity(0.5);
    }
    block()
        .key(key.clone())
        .on_escape(|s: &mut Shell, _| s.settings.connectors.reviewing = None)
        .child(top)
        .child(field(&review.name, &format!("{key}/name"), "Name", "", |s| {
            &mut s.settings.connectors.reviewing.as_mut().expect("the connection is under review").name
        }, None))
        .child(label("Scopes"))
        .child(scope_picker(&format!("{key}/scopes"), &review.scopes, |s| {
            &mut s.settings.connectors.reviewing.as_mut().expect("the connection is under review").scopes
        }))
        .child(hint("Limited to your permissions. You are accountable for its actions."))
        .child(actions(&format!("{key}/actions"), vec![
            add,
            decline,
            button(&format!("{key}/cancel"), "Cancel", false).on_press(|s: &mut Shell| s.settings.connectors.reviewing = None),
        ]))
}

/// Approves the connection into the team shown (`connectors.approve`), as an agent named as
/// written with the scopes ticked.
fn approve(s: &mut Shell) {
    let Some(review) = &mut s.settings.connectors.reviewing else { return };
    let name: String = review.name.text.trim().chars().take(NAME_LENGTH).collect();
    if name.is_empty() || review.scopes.is_empty() || review.busy {
        return;
    }
    review.busy = true;
    let mut args = arg("connectorId", review.connector.as_str());
    args.insert("name".into(), Value::String(name));
    args.insert("scopes".into(), Value::Array(review.scopes.iter().cloned().map(Value::String).collect()));
    call(s, "connectors.approve", args, |s, _| s.settings.connectors.reviewing = None);
}

fn ended_block(connector: &Connector) -> El {
    let key = format!("settings/connector/{}", connector.connector_id);
    let id = connector.connector_id.clone();
    block().key(key.clone()).child(
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .child(text(connector.shown_name()).font(STRONG).color(color(TEXT)))
                    .child(hint(&format!(
                        "Connection ended: {}. Remove it to reconnect.",
                        connector.why.as_deref().unwrap_or("it was disconnected")
                    ))),
            )
            .child(button(&format!("{key}/remove"), "Remove", false).on_press(move |s: &mut Shell| {
                call_account(s, "connectors.remove", arg("connectorId", id.as_str()));
            })),
    )
}

/// In an agent's panel: the connection it joined through, to copy the address or disconnect.
pub(super) fn connector_block(s: &Shell, connector: &Connector) -> El {
    let key = "settings/agent/connector";
    let id = connector.connector_id.clone();
    block()
        .key(key)
        .child(label("Connector"))
        .child(address(s, &format!("{key}/address")))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    hint(&format!("Connected{}. Last active {}.", connector.from(), ago(connector.last_seen_at, s.settings.now_ms)))
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(button(&format!("{key}/disconnect"), "Disconnect", false).on_press(move |s: &mut Shell| {
                    call_account(s, "connectors.remove", arg("connectorId", id.as_str()));
                })),
        )
}

#[cfg(test)]
mod tests {
    use super::super::Section;
    use super::super::tests::{app, settle};

    #[test]
    fn reviewing_a_waiting_connection_starts_with_its_name_and_the_default_scopes() {
        let mut rt = app(Section::Connectors);
        rt.click("settings/connector/cn-grok/review");
        settle(&mut rt);
        let review = rt.state.settings.connectors.reviewing.as_ref().expect("the review is open");
        assert_eq!(review.name.text, "Grok Bot");
        assert_eq!(review.scopes, ["messages.post", "room.read"]);
        rt.click("settings/connector/cn-grok/scopes/runs.start");
        settle(&mut rt);
        assert!(rt.state.settings.connectors.reviewing.as_ref().is_some_and(|r| r.scopes.iter().any(|s| s == "runs.start")));
        rt.click("settings/connector/cn-grok/cancel");
        settle(&mut rt);
        assert!(rt.presented("settings/connector/cn-grok/review").is_some());
    }
}
