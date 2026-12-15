//! Settings, Agents: the team's agents, each with the person accountable for it and what it may
//! do: its keys and their scopes, the connector it joined through, its MCP Events
//! subscriptions, its A2A endpoint or its routine webhook (views/settings/Agents.tsx,
//! Connectors.tsx, A2AEndpoint.tsx and Webhook.tsx). A new key's secret shows once, with a Copy
//! button, and is gone once you say you saved it or leave the page.

use rune::{El, TextEdit, col, row, text};
use serde::Deserialize;
use serde_json::{Map, Value};

use super::{
    Settings, actions, ago, arg, block, call, check, field, hint, input, label, page, panel, secret, tag,
    team_args, warn,
};
use crate::chat::face;
use crate::look::{CURRENT, HOVER, MUTED, SMALL, STRONG, TEXT, color};
use crate::people::button;
use crate::room::Watch;
use crate::shell::Shell;

use super::members::{Member, Named};

/// The Room API's scopes as people read them (views/settings/scopes.tsx, from
/// packages/backend/convex/lib/scopes.ts).
pub(super) const SCOPES: [(&str, &str, &str); 12] = [
    ("messages.post", "Post messages", "Post and reply in visible channels"),
    ("room.read", "Read projects", "Read tasks, runs, files, channels and machines"),
    ("work.manage", "Manage work", "Create projects, channels and tasks, and file runs"),
    ("runs.start", "Start runs", "Start and stop runs, and make profiles"),
    ("terminals.drive", "Control terminals", "Type, suggest, and control terminals"),
    ("browsers.use", "Use shared browsers", "Start, join and control them, which uses Hyperbeam minutes"),
    ("spaces.drive", "Control Spaces", "Click, type and take screenshots on a Space it controls"),
    ("approvals.answer", "Answer approvals", "Allow or deny commands for others"),
    ("people.invite", "Invite people", "Send invites and add agents"),
    ("pairs.join", "Join Pairs", "Join cross-team Pairs with a pair code"),
    ("machines.manage", "Manage machines", "Slots, access, profiles, link and unlink"),
    ("team.admin", "Team settings", "Manage roles and members"),
];
/// What a new key may do until more is ticked (scopes.tsx, `DEFAULT_SCOPES`).
pub(super) const DEFAULT_SCOPES: [&str; 2] = ["messages.post", "room.read"];

/// How an agent connects, as Add agent offers it (Agents.tsx, `CONNECTIONS`).
const CONNECTIONS: [(&str, &str); 4] = [("a2a", "A2A"), ("mcp", "MCP"), ("http", "HTTP"), ("cli", "Command line")];

/// `lib/chat.ts`: what an agent that only reads when it runs, or wakes on MCP Events, is doing.
const CHECKS_IN: &str = "Checks in on its own schedule";
const MCP_EVENTS_REACH: &str = "Reached through MCP Events";

#[derive(Default)]
pub(crate) struct Page {
    /// The agent shown, by member id; the first when none was picked.
    pub selected: Option<String>,
    pub keys: Option<Vec<Key>>,
    /// The agent's routine webhook: not yet read, none, or the one it has.
    pub webhook: Option<Option<Webhook>>,
    pub subscriptions: Option<Vec<Subscription>>,
    pub peer: Option<Option<Peer>>,
    pub new_key: Option<NewKey>,
    /// A key's scopes while they're changed.
    pub editing: Option<(String, Vec<String>)>,
    /// The key a Revoke waits on once more.
    pub revoking: Option<String>,
    /// The subscription a Revoke waits on once more.
    pub unsubscribing: Option<String>,
    pub webhook_form: Option<WebhookForm>,
    /// The A2A address being written, to connect it.
    pub a2a_form: Option<TextEdit>,
    pub adding: Option<Adding>,
    /// The agent the watches read, by agent id.
    watching: Option<String>,
    watches: Vec<Watch>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Key {
    key_id: String,
    name: String,
    prefix: String,
    scopes: Vec<String>,
    created_at: f64,
    revoked_at: Option<f64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Webhook {
    url: String,
    hint: String,
    set_at: f64,
    set_by: Named,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Subscription {
    subscription_id: String,
    name: String,
    host: Option<String>,
    status: String,
    expires_at: f64,
    consecutive_failures: u32,
    last_delivery_at: Option<f64>,
    last_error: Option<String>,
    channel_name: Option<String>,
    #[serde(default)]
    is_direct: bool,
    #[serde(default)]
    private_channel: bool,
    run_id: Option<String>,
    #[serde(default)]
    private_run: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Peer {
    card_url: String,
    endpoint_url: Option<String>,
    status: String,
    error: Option<String>,
    card: Option<Card>,
    credential: Option<Credential>,
    send_work: String,
    connection: Option<Connection>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Card {
    name: String,
    description: Option<String>,
    #[serde(default)]
    streaming: bool,
    #[serde(default)]
    skills: Vec<Skill>,
}

#[derive(Deserialize)]
struct Skill {
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Credential {
    kind: String,
    header_name: Option<String>,
    hint: String,
    set_at: f64,
    set_by: Named,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Connection {
    status: String,
    summary: Option<String>,
    by: Named,
    at: f64,
}

pub(crate) struct NewKey {
    pub name: TextEdit,
    pub scopes: Vec<String>,
    pub(super) busy: bool,
    /// The key's secret, as the room returned it once.
    pub secret: Option<String>,
}

pub(crate) struct WebhookForm {
    url: TextEdit,
    key: TextEdit,
}

pub(crate) struct Adding {
    name: TextEdit,
    connection: &'static str,
}

pub(super) fn view(s: &Shell) -> El {
    let settings = &s.settings;
    let add = button("settings/agents/add", "Add agent", true).on_press(|s: &mut Shell| {
        let mut name = TextEdit::new("");
        name.focused = true;
        s.settings.agents.adding = Some(Adding { name, connection: "mcp" });
    });
    let mut children = vec![hint("Each agent is added by a person who is accountable for it, and inherits at most their permissions.")];
    if let Some(adding) = &settings.agents.adding {
        children.push(add_form(adding));
    }
    let agents: Vec<&Member> = settings.agents().collect();
    if agents.is_empty() {
        if settings.members.is_some() {
            children.push(panel("settings/agents/none", vec![block().child(hint("No agents yet. Add one to give it a key."))]));
        } else {
            children.push(hint("Reading the team's agents\u{2026}").key("settings/agents/loading"));
        }
        return page("Agents", Some(add), children);
    }
    let shown = selected(settings).unwrap_or(agents[0]);
    let list = col().key("settings/agents/list").w(220.0).gap(2.0).children(agents.iter().map(|a| agent_row(a, a.member_id == shown.member_id)));
    // Beside the list while the details keep a readable width; under it in a narrow window,
    // where beside it they wrapped one word to a line under a checkbox drawn over the name.
    children.push(row().w_full().gap(16.0).flex_wrap().items_start().child(list).child(agent_panel(s, shown).grow(1.0).min_w(360.0)));
    page("Agents", Some(add), children)
}

/// The agent shown: the one picked, or the first when none was picked or the one picked has left.
fn selected(settings: &Settings) -> Option<&Member> {
    let picked = settings.agents.selected.as_ref().and_then(|id| settings.agents().find(|a| &a.member_id == id));
    picked.or_else(|| settings.agents().next())
}

fn agent_row(agent: &Member, on: bool) -> El {
    let id = agent.member_id.clone();
    let mut line = row()
        .key(format!("settings/agent/{}", agent.member_id))
        .role("button")
        .label(agent.name.as_str())
        .focusable(true)
        .w_full()
        .padding(8.0)
        .gap(10.0)
        .center_y()
        .radius(8.0)
        .hover_fill(color(HOVER))
        .on_press(move |s: &mut Shell| select(s, &id))
        .child(face(&agent.member_id, &agent.name, 30.0))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(text(agent.name.as_str()).font(STRONG).color(color(TEXT)).truncate().a11y_hidden())
                .child(
                    text(agent.added_by.as_ref().map_or_else(|| "Agent".to_owned(), |by| format!("Added by {}", by.name)))
                        .font(SMALL)
                        .color(color(MUTED))
                        .truncate()
                        .a11y_hidden(),
                ),
        );
    if agent.role == "admin" {
        line = line.child(tag("Admin"));
    }
    if on {
        line = line.current(rune::Current::Page).fill(color(CURRENT));
    }
    line
}

/// Shows another agent, and drops what was open for the one before, a new key's secret with it.
fn select(s: &mut Shell, member: &str) {
    s.settings.agents = Page { selected: Some(member.to_owned()), adding: s.settings.agents.adding.take(), ..Page::default() };
    watch_selected(s);
}

/// Watches what the page shows of the agent picked: its keys, webhook, MCP Events and endpoint.
pub(super) fn watch_selected(s: &mut Shell) {
    let settings = &mut s.settings;
    settings.pick += 1;
    let shown = selected(settings).and_then(|a| a.agent_id.clone());
    settings.agents.watching = shown.clone();
    settings.agents.watches.clear();
    let (Some(room), Some(team), Some(agent)) = (s.room.clone(), settings.team.clone(), shown) else { return };
    let (generation, pick) = (settings.generation, settings.pick);
    let mut args = team_args(&team);
    args.insert("agentId".into(), Value::String(agent));
    let queries: [(&'static str, super::Apply); 4] = [
        ("agents.keys", |s, a| s.agents.keys = s.take(a)),
        ("webhooks.get", |s, a| s.agents.webhook = s.take(a)),
        ("connectors.subscriptions", |s, a| s.agents.subscriptions = s.take(a)),
        ("a2a.get", |s, a| s.agents.peer = s.take(a)),
    ];
    let watch = |function: &'static str, apply: super::Apply| {
        room.watch(function, args.clone(), move |s, _, answer| {
            if s.settings.generation == generation && s.settings.pick == pick {
                apply(&mut s.settings, answer);
            }
        })
    };
    settings.agents.watches = queries.into_iter().map(|(f, apply)| watch(f, apply)).collect();
}

/// Once the members are read, the agent shown is watched: the first, once there is one, and
/// another when the one shown leaves the team, with nothing kept of the one before.
pub(super) fn members_read(s: &mut Shell) {
    let settings = &mut s.settings;
    if settings.section != super::Section::Agents {
        return;
    }
    let shown = selected(settings).and_then(|a| a.agent_id.clone());
    if shown == settings.agents.watching {
        return;
    }
    let picked = settings.agents.selected.take().filter(|id| settings.agents().any(|a| &a.member_id == id));
    settings.agents = Page { selected: picked, adding: settings.agents.adding.take(), ..Page::default() };
    watch_selected(s);
}

fn agent_panel(s: &Shell, agent: &Member) -> El {
    let settings = &s.settings;
    let page = &settings.agents;
    let mine = agent.added_by.as_ref().map(|by| &by.member_id) == settings.me.as_ref();
    let manage = mine || settings.admin();
    let mut blocks = vec![identity(settings, agent)];
    if let Some(connector) = settings.connectors.approved_for(agent.agent_id.as_deref()) {
        blocks.push(super::connectors::connector_block(s, connector));
    }
    if let Some(subscriptions) = &page.subscriptions
        && (!subscriptions.is_empty() || agent.reach.as_deref() == Some("mcp_events"))
    {
        blocks.push(mcp_events(settings, agent, subscriptions, manage));
    }
    if agent.reach.as_deref() != Some("webhook") && let Some(peer) = &page.peer {
        blocks.push(endpoint(settings, peer.as_ref(), manage));
    }
    if agent.reach.as_deref() != Some("a2a") && let Some(webhook) = &page.webhook {
        blocks.push(webhook_block(settings, agent, webhook.as_ref(), manage));
    }
    blocks.push(keys(s, agent, mine));
    col().grow(1.0).min_w(0.0).child(panel("settings/agent", blocks))
}

fn identity(settings: &Settings, agent: &Member) -> El {
    let accountable = agent.added_by.as_ref().map_or_else(
        || "It can do at most what the person who added it can.".to_owned(),
        |by| format!("Added by {0}. Inherits at most {0}'s permissions.", by.name),
    );
    let mut words = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(text(agent.name.as_str()).key("settings/agent/name").font(STRONG).color(color(TEXT)))
        .child(hint(&accountable));
    match agent.reach.as_deref() {
        Some("checks_in") => words = words.child(hint(&format!("{CHECKS_IN}. Messages wait until it next checks in."))),
        Some("mcp_events") => words = words.child(hint(&format!("{MCP_EVENTS_REACH}. Wakes automatically on new messages or tasks."))),
        _ => {}
    }
    let admin_role = agent.role == "admin";
    let mut top = row().w_full().gap(12.0).items_start().child(face(&agent.member_id, &agent.name, 44.0)).child(words);
    if settings.admin() {
        let id = agent.member_id.clone();
        top = top.child(check("settings/agent/admin".into(), "Admin", None, admin_role).w(90.0).on_press(move |s: &mut Shell| {
            let mut args = arg("memberId", id.as_str());
            args.insert("role".into(), Value::String(if admin_role { "member" } else { "admin" }.into()));
            call(s, "members.setRole", args, |_, _| {});
        }));
    } else if admin_role {
        top = top.child(tag("Admin"));
    }
    let mut content = block().child(top);
    if admin_role {
        content = content.child(warn(
            "settings/agent/admin-warning",
            "Admin agents have full admin access, including team machine terminals. Limit access with scopes, or revoke keys immediately.",
        ));
    }
    content
}

fn keys(s: &Shell, agent: &Member, mine: bool) -> El {
    let settings = &s.settings;
    let page = &settings.agents;
    let mut new = button("settings/agent/keys/new", "New key", false);
    if mine && agent.agent_id.is_some() && page.new_key.is_none() {
        new = new.on_press(open_new_key);
    } else {
        new = new.disabled(true);
    }
    let mut content = block()
        .key("settings/agent/keys")
        .child(row().w_full().center_y().child(label("Agent keys").grow(1.0)).child(new));
    if !mine {
        let who = agent.added_by.as_ref().map_or("the person who added it", |by| by.name.as_str());
        content = content.child(hint(&format!("Only {who} can manage keys.")));
    }
    if let Some(new_key) = &page.new_key {
        content = content.child(new_key_form(s, new_key));
    }
    match &page.keys {
        Some(keys) if keys.is_empty() => content = content.child(hint("No keys yet.")),
        Some(keys) => {
            for key in keys {
                content = content.child(key_row(settings, key, mine));
            }
        }
        None => {}
    }
    content
}

fn key_row(settings: &Settings, key: &Key, mine: bool) -> El {
    let page = &settings.agents;
    let base = format!("settings/key/{}", key.key_id);
    let when = match key.revoked_at {
        Some(at) => format!("Revoked {}", ago(at, settings.now_ms)),
        None => format!("made {}", ago(key.created_at, settings.now_ms)),
    };
    let mut content = col()
        .key(base.clone())
        .w_full()
        .padding(12.0)
        .gap(8.0)
        .radius(10.0)
        .fill(color(crate::look::GROUND))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(text(key.name.as_str()).font(STRONG).color(color(TEXT)).truncate().grow(1.0).min_w(0.0))
                .child(text(format!("{}\u{2026}", key.prefix)).font(SMALL.mono()).color(color(MUTED)))
                .child(text(when).key(format!("{base}/when")).font(SMALL).color(color(MUTED))),
        );
    let editing = page.editing.as_ref().filter(|(id, _)| id == &key.key_id);
    if let Some((_, draft)) = editing {
        content = content.child(scope_picker(&format!("{base}/scopes"), draft, |s| {
            &mut s.settings.agents.editing.as_mut().expect("the scopes are open").1
        }));
        let id = key.key_id.clone();
        let mut save = button(&format!("{base}/scopes/save"), "Save scopes", true);
        if !draft.is_empty() {
            save = save.on_press(move |s: &mut Shell| save_scopes(s, &id));
        }
        content = content.child(actions(&format!("{base}/scopes/actions"), vec![
            save,
            button(&format!("{base}/scopes/cancel"), "Cancel", false).on_press(|s: &mut Shell| s.settings.agents.editing = None),
        ]));
        return content;
    }
    content = content.child(
        row()
            .key(format!("{base}/tags"))
            .w_full()
            .gap(6.0)
            .flex_wrap()
            .children(key.scopes.iter().map(|scope| tag(scope_label(scope)))),
    );
    if key.revoked_at.is_some() || !mine {
        return content;
    }
    if page.revoking.as_deref() == Some(key.key_id.as_str()) {
        let id = key.key_id.clone();
        return content.child(warn(&format!("{base}/ask"), "Revoke this key? It stops working immediately.")).child(actions(
            &format!("{base}/confirm"),
            vec![
                button(&format!("{base}/revoke/confirm"), "Revoke key", true).on_press(move |s: &mut Shell| {
                    s.settings.agents.revoking = None;
                    call(s, "agents.revokeKey", arg("keyId", id.as_str()), |_, _| {});
                }),
                button(&format!("{base}/revoke/cancel"), "Cancel", false).on_press(|s: &mut Shell| s.settings.agents.revoking = None),
            ],
        ));
    }
    let (id, scopes) = (key.key_id.clone(), key.scopes.clone());
    let revoke = key.key_id.clone();
    content.child(actions(&format!("{base}/actions"), vec![
        button(&format!("{base}/change"), "Change scopes", false).on_press(move |s: &mut Shell| {
            s.settings.agents.editing = Some((id.clone(), scopes.clone()));
        }),
        button(&format!("{base}/revoke"), "Revoke", false).on_press(move |s: &mut Shell| {
            s.settings.agents.revoking = Some(revoke.clone());
        }),
    ]))
}

fn scope_label(scope: &str) -> &str {
    SCOPES.iter().find(|(id, ..)| *id == scope).map_or(scope, |(_, label, _)| label)
}

/// The scopes to tick, each with what it allows (scopes.tsx, `ScopePicker`).
pub(super) fn scope_picker(key: &str, picked: &[String], access: fn(&mut Shell) -> &mut Vec<String>) -> El {
    let boxes = SCOPES.iter().map(|(id, label, detail)| {
        let on = picked.iter().any(|p| p == id);
        let id = *id;
        check(format!("{key}/{id}"), label, Some(detail), on).w_frac(0.5).on_press(move |s: &mut Shell| {
            let picked = access(s);
            match picked.iter().position(|p| p == id) {
                Some(at) => {
                    picked.remove(at);
                }
                None => picked.push(id.to_owned()),
            }
        })
    });
    row().key(key.to_owned()).w_full().flex_wrap().children(boxes)
}

fn save_scopes(s: &mut Shell, key: &str) {
    let Some((_, scopes)) = s.settings.agents.editing.take() else { return };
    let mut args = arg("keyId", key);
    args.insert("scopes".into(), Value::Array(scopes.into_iter().map(Value::String).collect()));
    call(s, "agents.setKeyScopes", args, |_, _| {});
}

fn open_new_key(s: &mut Shell) {
    let mut name = TextEdit::new("");
    name.focused = true;
    s.settings.agents.new_key = Some(NewKey {
        name,
        scopes: DEFAULT_SCOPES.iter().map(|s| (*s).to_owned()).collect(),
        busy: false,
        secret: None,
    });
}

fn new_key_form(s: &Shell, new_key: &NewKey) -> El {
    let key = "settings/agent/new-key";
    if let Some(secret_said) = &new_key.secret {
        return col()
            .key(key)
            .w_full()
            .gap(8.0)
            .child(warn(
                &format!("{key}/once"),
                "Shown only once. Copy it now and store it where the agent runs. If you lose it, create a new key.",
            ))
            .child(secret(s, &format!("{key}/secret"), secret_said, "Copy secret"))
            .child(actions(&format!("{key}/saved"), vec![
                button(&format!("{key}/done"), "I saved it", true).on_press(|s: &mut Shell| s.settings.agents.new_key = None),
            ]));
    }
    let mut create = button(&format!("{key}/create"), "Create key", true);
    if !new_key.name.text.trim().is_empty() && !new_key.scopes.is_empty() && !new_key.busy {
        create = create.on_press(create_key);
    }
    col()
        .key(key)
        .w_full()
        .gap(10.0)
        .child(field(&new_key.name, &format!("{key}/name"), "Key name", "CI job", |s| {
            &mut s.settings.agents.new_key.as_mut().expect("the new key is open").name
        }, Some(create_key)))
        .child(label("Scopes"))
        .child(scope_picker(&format!("{key}/scopes"), &new_key.scopes, |s| {
            &mut s.settings.agents.new_key.as_mut().expect("the new key is open").scopes
        }))
        .child(actions(&format!("{key}/actions"), vec![
            create,
            button(&format!("{key}/cancel"), "Cancel", false).on_press(|s: &mut Shell| s.settings.agents.new_key = None),
        ]))
}

/// Makes the key (`agents.createKey`). Its secret comes back once, to show and copy.
fn create_key(s: &mut Shell) {
    let Some(agent) = selected(&s.settings).and_then(|a| a.agent_id.clone()) else { return };
    let Some(new_key) = &mut s.settings.agents.new_key else { return };
    let name = new_key.name.text.trim().to_owned();
    if name.is_empty() || new_key.scopes.is_empty() || new_key.busy {
        return;
    }
    new_key.busy = true;
    let mut args = arg("agentId", agent.as_str());
    args.insert("name".into(), Value::String(name));
    args.insert("scopes".into(), Value::Array(new_key.scopes.iter().cloned().map(Value::String).collect()));
    // The secret is for the agent it was made for, so it isn't shown once another one is.
    let pick = s.settings.pick;
    call(s, "agents.createKey", args, move |s, made| {
        if s.settings.pick == pick {
            key_made(s, &made);
        }
    });
}

pub(super) fn key_made(s: &mut Shell, made: &Value) {
    let Some(new_key) = &mut s.settings.agents.new_key else { return };
    new_key.busy = false;
    new_key.secret = made["secret"].as_str().map(str::to_owned);
}

fn mcp_events(settings: &Settings, agent: &Member, subscriptions: &[Subscription], manage: bool) -> El {
    let now = settings.now_ms;
    fn status(sub: &Subscription, now: f64) -> &str {
        if sub.expires_at <= now { "expired" } else { &sub.status }
    }
    let active = subscriptions.iter().filter(|s| status(s, now) == "active").count();
    let mut head = row().w_full().center_y().child(label("MCP Events").grow(1.0));
    if active > 0 {
        head = head.child(tag(&format!("{active} active")));
    }
    let mut content = block().key("settings/agent/mcp-events").child(head);
    if subscriptions.is_empty() {
        return content.child(hint("No active subscriptions."));
    }
    for sub in subscriptions {
        let key = format!("settings/subscription/{}", sub.subscription_id);
        let state = status(sub, now);
        let chip = match state {
            "expired" => "Expired".to_owned(),
            "suspended" => sub.last_error.as_ref().map_or_else(|| "Suspended".to_owned(), |e| format!("Suspended \u{b7} {e}")),
            _ if sub.consecutive_failures > 0 => {
                let suffix = sub.last_error.as_ref().map(|e| format!(" \u{b7} {e}")).unwrap_or_default();
                format!("{} failed{suffix}", sub.consecutive_failures)
            }
            _ => format!("Active \u{b7} {}", time_left(sub.expires_at, now)),
        };
        let scope = if let Some(name) = &sub.channel_name {
            Some(if sub.is_direct { name.clone() } else { format!("#{name}") })
        } else if sub.private_channel {
            Some("Private channel".to_owned())
        } else if sub.run_id.is_some() {
            Some("Scoped to 1 run".to_owned())
        } else if sub.private_run {
            Some("Private run".to_owned())
        } else {
            None
        };
        let mut facts = String::new();
        if let Some(host) = &sub.host {
            facts.push_str(&format!("Host {host} \u{b7} "));
        }
        facts.push_str(&match sub.last_delivery_at {
            Some(at) => format!("Last delivered {}", ago(at, now)),
            None => "No deliveries yet".to_owned(),
        });
        let mut line = col()
            .key(key.clone())
            .w_full()
            .gap(6.0)
            .child(
                row()
                    .w_full()
                    .gap(6.0)
                    .center_y()
                    .child(tag(&sub.name))
                    .children(scope.map(|s| tag(&s)))
                    .child(row().grow(1.0))
                    .child(tag(&chip).key(format!("{key}/state"))),
            )
            .child(hint(&facts));
        if manage {
            let id = sub.subscription_id.clone();
            if settings.agents.unsubscribing.as_deref() == Some(sub.subscription_id.as_str()) {
                let agent_id = agent.agent_id.clone().unwrap_or_default();
                line = line.child(warn(&format!("{key}/ask"), &format!("Revoke this subscription? Stops pushing {} events to this connector.", sub.name))).child(
                    actions(&format!("{key}/confirm"), vec![
                        button(&format!("{key}/revoke/confirm"), "Revoke subscription", true).on_press(move |s: &mut Shell| {
                            s.settings.agents.unsubscribing = None;
                            let mut args = arg("agentId", agent_id.as_str());
                            args.insert("subscriptionId".into(), Value::String(id.clone()));
                            call(s, "connectors.revokeSubscription", args, |_, _| {});
                        }),
                        button(&format!("{key}/revoke/cancel"), "Cancel", false).on_press(|s: &mut Shell| s.settings.agents.unsubscribing = None),
                    ]),
                );
            } else {
                line = line.child(actions(&format!("{key}/actions"), vec![
                    button(&format!("{key}/revoke"), "Revoke", false).on_press(move |s: &mut Shell| {
                        s.settings.agents.unsubscribing = Some(id.clone());
                    }),
                ]));
            }
        }
        content = content.child(line);
    }
    content
}

/// "6 days left", "3 hours left", "12 min left" (lib/format.ts, `timeLeft`).
fn time_left(until: f64, now: f64) -> String {
    const MINUTE: f64 = 60_000.0;
    const HOUR: f64 = 60.0 * MINUTE;
    const DAY: f64 = 24.0 * HOUR;
    let diff = until - now;
    let plural = |n: f64, unit: &str| format!("{n} {unit}{} left", if n == 1.0 { "" } else { "s" });
    if diff <= 0.0 {
        "expired".into()
    } else if diff >= DAY {
        plural((diff / DAY).round(), "day")
    } else if diff >= HOUR {
        plural((diff / HOUR).round(), "hour")
    } else {
        format!("{} min left", (diff / MINUTE).round().max(1.0))
    }
}

/// The agent's A2A endpoint: what its card offers and how the room reaches it, or a way to
/// connect one.
fn endpoint(settings: &Settings, peer: Option<&Peer>, manage: bool) -> El {
    let key = "settings/agent/a2a";
    let mut head = row().w_full().center_y().child(label(if peer.is_some() { "A2A endpoint: Agent Card" } else { "A2A endpoint" }).grow(1.0));
    let mut content = block().key(key);
    let Some(peer) = peer else {
        if manage && settings.agents.a2a_form.is_none() {
            head = head.child(button(&format!("{key}/connect"), "Connect", false).on_press(|s: &mut Shell| {
                let mut address = TextEdit::new("");
                address.focused = true;
                s.settings.agents.a2a_form = Some(address);
            }));
        }
        content = content.child(head).child(hint(
            "Connect an A2A gateway (Hermes, OpenClaw, or any A2A 1.0/0.3 agent) to send work from tasks and mentions.",
        ));
        if let Some(address) = &settings.agents.a2a_form {
            content = content.child(a2a_form(address));
        }
        return content;
    };
    head = head.child(tag(match peer.status.as_str() {
        "ready" => "Ready",
        "checking" => "Reading its card\u{2026}",
        _ => "Card not read",
    }));
    content = content.child(head).child(hint(&peer.card_url).key(format!("{key}/address")));
    if let Some(error) = &peer.error {
        content = content.child(warn(&format!("{key}/error"), error));
    }
    if let Some(card) = &peer.card {
        if let Some(description) = &card.description {
            content = content.child(hint(description));
        }
        let mut tags = vec![tag(if card.streaming { "Streaming" } else { "Polled" })];
        tags.extend(card.skills.iter().map(|skill| tag(&skill.name)));
        content = content.child(row().w_full().gap(6.0).flex_wrap().children(tags)).child(hint(&card.name));
    }
    let token = match &peer.credential {
        Some(credential) => {
            let place = if credential.kind == "bearer" {
                "bearer".to_owned()
            } else {
                format!("in {}", credential.header_name.as_deref().unwrap_or("a header"))
            };
            format!("Token: {place} {}, set by {} {}.", credential.hint, credential.set_by.name, ago(credential.set_at, settings.now_ms))
        }
        None => "No token.".to_owned(),
    };
    let who = if peer.send_work == "team" { "Anyone in the team can send it work." } else { "Only its person can send it work." };
    content = content.child(hint(&format!("{token} {who}")));
    if let Some(connection) = &peer.connection {
        let said = if connection.status == "checking" {
            "Checking the connection\u{2026}".to_owned()
        } else {
            format!("{} Checked by {} {}.", connection.summary.as_deref().unwrap_or(""), connection.by.name, ago(connection.at, settings.now_ms))
        };
        content = content.child(hint(said.trim()));
    }
    if manage {
        let mut check = button(&format!("{key}/check"), "Check connection", false);
        if peer.endpoint_url.is_some() && peer.connection.as_ref().is_none_or(|c| c.status != "checking") {
            check = check.on_press(|s: &mut Shell| agent_call(s, "a2a.checkConnection", Map::new()));
        }
        content = content.child(actions(&format!("{key}/actions"), vec![
            check,
            button(&format!("{key}/refresh"), "Refresh card", false).on_press(|s: &mut Shell| agent_call(s, "a2a.recheck", Map::new())),
            button(&format!("{key}/disconnect"), "Disconnect", false).on_press(|s: &mut Shell| agent_call(s, "a2a.disconnect", Map::new())),
        ]));
    }
    content
}

fn a2a_form(address: &TextEdit) -> El {
    let key = "settings/agent/a2a/form";
    let mut connect = button(&format!("{key}/save"), "Connect", true);
    if !address.text.trim().is_empty() {
        connect = connect.on_press(connect_a2a);
    }
    col()
        .key(key)
        .w_full()
        .gap(8.0)
        .child(field(address, &format!("{key}/address"), "Address", "https://hermes.example.com", |s| {
            s.settings.agents.a2a_form.as_mut().expect("the address is open")
        }, Some(connect_a2a)))
        .child(hint("Sends work over A2A. Room actions still use an agent key."))
        .child(actions(&format!("{key}/actions"), vec![
            connect,
            button(&format!("{key}/cancel"), "Cancel", false).on_press(|s: &mut Shell| s.settings.agents.a2a_form = None),
        ]))
}

/// Connects the address written as the agent's A2A endpoint (`a2a.connect`); the room reads its
/// card.
fn connect_a2a(s: &mut Shell) {
    let Some(address) = s.settings.agents.a2a_form.take() else { return };
    let address = address.text.trim().to_owned();
    if !address.is_empty() {
        agent_call(s, "a2a.connect", arg("cardUrl", address));
    }
}

/// Calls a function about the agent shown, with its `agentId` and `extra`.
fn agent_call(s: &mut Shell, function: &'static str, extra: Map<String, Value>) {
    let Some(agent) = selected(&s.settings).and_then(|a| a.agent_id.clone()) else { return };
    let mut args = arg("agentId", agent);
    args.extend(extra);
    call(s, function, args, |_, _| {});
}

/// The routine webhook that reaches the agent (as Grok Bot's routines take one), or a way to add
/// one. Its key is written once and never shown again.
fn webhook_block(settings: &Settings, agent: &Member, webhook: Option<&Webhook>, manage: bool) -> El {
    let key = "settings/agent/webhook";
    let form = &settings.agents.webhook_form;
    let mut head = row().w_full().center_y().child(label("Routine webhook").grow(1.0));
    if manage && webhook.is_none() && form.is_none() {
        head = head.child(button(&format!("{key}/add"), "Add", false).on_press(|s: &mut Shell| open_webhook(s, String::new())));
    }
    let mut content = block().key(key).child(head);
    match webhook {
        Some(webhook) => {
            content = content.child(hint(&webhook.url).key(format!("{key}/url"))).child(hint(&format!(
                "Key {}, set by {} {}.",
                webhook.hint,
                webhook.set_by.name,
                ago(webhook.set_at, settings.now_ms)
            )));
        }
        None if form.is_none() => {
            content = content.child(hint(&format!(
                "For Grok Bot: paste a routine's webhook URL and key. Messages for {} trigger that routine.",
                agent.name
            )));
        }
        None => {}
    }
    if let Some(form) = form {
        let mut save = button(&format!("{key}/save"), "Save webhook", true);
        if !form.url.text.trim().is_empty() && !form.key.text.trim().is_empty() {
            save = save.on_press(save_webhook);
        }
        let key_field = input(&form.key, &format!("{key}/key"), "Key", "", |s| {
            &mut s.settings.agents.webhook_form.as_mut().expect("the webhook is open").key
        }, None, true);
        content = content
            .child(field(&form.url, &format!("{key}/url-field"), "POST to", "https://", |s| {
                &mut s.settings.agents.webhook_form.as_mut().expect("the webhook is open").url
            }, None))
            .child(label("Key"))
            .child(key_field)
            .child(hint("Sent as a bearer token. Stored encrypted and never shown again."))
            .child(actions(&format!("{key}/actions"), vec![
                save,
                button(&format!("{key}/cancel"), "Cancel", false).on_press(|s: &mut Shell| s.settings.agents.webhook_form = None),
            ]));
    } else if manage && let Some(webhook) = webhook {
        let url = webhook.url.clone();
        content = content.child(actions(&format!("{key}/actions"), vec![
            button(&format!("{key}/replace"), "Replace", false).on_press(move |s: &mut Shell| open_webhook(s, url.clone())),
            button(&format!("{key}/remove"), "Remove", false).on_press(|s: &mut Shell| agent_call(s, "webhooks.remove", Map::new())),
        ]));
    }
    content
}

fn open_webhook(s: &mut Shell, url: String) {
    let mut url = TextEdit::new(url);
    url.focused = true;
    s.settings.agents.webhook_form = Some(WebhookForm { url, key: TextEdit::new("") });
}

/// Sets the webhook (`webhooks.set`). The key written goes to the room and nowhere else.
fn save_webhook(s: &mut Shell) {
    let Some(form) = s.settings.agents.webhook_form.take() else { return };
    let mut args = arg("url", form.url.text.trim());
    args.insert("key".into(), Value::String(form.key.text.trim().to_owned()));
    agent_call(s, "webhooks.set", args);
}

fn add_form(adding: &Adding) -> El {
    let key = "settings/agents/new";
    let mut add = button(&format!("{key}/add"), "Add agent", true);
    if !adding.name.text.trim().is_empty() {
        add = add.on_press(add_agent);
    } else {
        add = add.disabled(true).opacity(0.5);
    }
    let connections = CONNECTIONS.iter().map(|(id, said)| {
        let id = *id;
        button(&format!("{key}/over/{id}"), said, adding.connection == id).role("radio").checked(adding.connection == id).on_press(move |s: &mut Shell| {
            if let Some(adding) = &mut s.settings.agents.adding {
                adding.connection = id;
            }
        })
    });
    panel(key, vec![
        block()
            .on_escape(|s: &mut Shell, _| s.settings.agents.adding = None)
            .child(label("Add agent"))
            .child(field(&adding.name, &format!("{key}/name"), "Name", "Lookout", |s| {
                &mut s.settings.agents.adding.as_mut().expect("the agent is being added").name
            }, Some(add_agent)))
            .child(label("Connects over"))
            .child(row().role("radiogroup").label("Connects over").gap(8.0).flex_wrap().children(connections))
            .child(hint("Default scopes: post messages and read projects. Grant more per key. You're accountable for it, and it can do at most what you can."))
            .child(actions(&format!("{key}/actions"), vec![
                add,
                button(&format!("{key}/cancel"), "Cancel", false).on_press(|s: &mut Shell| s.settings.agents.adding = None),
            ])),
    ])
}

/// Adds the agent (`agents.add`); it shows once the members list it.
fn add_agent(s: &mut Shell) {
    let Some(adding) = s.settings.agents.adding.take() else { return };
    let name = adding.name.text.trim().to_owned();
    if name.is_empty() {
        return;
    }
    let mut args = arg("name", name);
    args.insert("connection".into(), Value::String(adding.connection.into()));
    call(s, "agents.add", args, |_, _| {});
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::Section;
    use super::super::tests::{app, settle, shown_text};

    #[test]
    fn a_new_keys_secret_shows_once_and_is_gone_once_saved() {
        let mut rt = app(Section::Agents);
        rt.click("settings/agent/keys/new");
        settle(&mut rt);
        assert!(rt.presented("settings/agent/new-key/scopes/messages.post").is_some());
        rt.update(|s, _| super::key_made(s, &json!({ "keyId": "k-new", "secret": "ulk_sample_secret", "scopes": ["room.read"] })));
        settle(&mut rt);
        assert_eq!(shown_text(&rt, "settings/agent/new-key/secret/text"), "ulk_sample_secret");
        assert!(rt.presented("settings/agent/new-key/secret/copy").is_some());
        rt.click("settings/agent/new-key/done");
        settle(&mut rt);
        assert!(rt.presented("settings/agent/new-key/secret").is_none());
        assert!(rt.state.settings.agents.new_key.is_none());
    }

    #[test]
    fn when_the_agent_shown_leaves_the_team_the_first_one_left_shows_with_nothing_of_it() {
        let mut rt = app(Section::Agents);
        rt.update(|s, _| super::members_read(s));
        rt.click("settings/agent/keys/new");
        settle(&mut rt);
        assert!(rt.state.settings.agents.new_key.is_some());
        let pick = rt.state.settings.pick;
        // The members are read again without Codex.
        rt.update(|s, _| {
            s.settings.members.as_mut().expect("the members are read").retain(|m| m.member_id != "mcodex0001");
            super::members_read(s);
        });
        settle(&mut rt);
        let shown = super::selected(&rt.state.settings).map(|a| a.member_id.clone());
        assert_ne!(shown.as_deref(), Some("mcodex0001"));
        assert_eq!(rt.state.settings.agents.watching, super::selected(&rt.state.settings).and_then(|a| a.agent_id.clone()));
        assert!(rt.state.settings.agents.new_key.is_none(), "the form was for Codex");
        assert!(rt.state.settings.pick > pick, "answers about Codex are dropped");
        // The same members read again change nothing.
        let pick = rt.state.settings.pick;
        rt.update(|s, _| super::members_read(s));
        assert_eq!(rt.state.settings.pick, pick);
    }

    #[test]
    fn leaving_the_agent_drops_a_secret_still_showing() {
        let mut rt = app(Section::Agents);
        rt.click("settings/agent/keys/new");
        settle(&mut rt);
        rt.update(|s, _| super::key_made(s, &json!({ "secret": "ulk_sample_secret" })));
        settle(&mut rt);
        rt.click("settings/agent/mhermes001");
        settle(&mut rt);
        assert!(rt.state.settings.agents.new_key.is_none());
        rt.click("settings/agent/mcodex0001");
        settle(&mut rt);
        assert!(rt.presented("settings/agent/new-key/secret").is_none());
    }

    #[test]
    fn changing_a_keys_scopes_starts_from_what_it_has() {
        let mut rt = app(Section::Agents);
        assert_eq!(shown_text(&rt, "settings/key/k-ci/when"), "made 3d ago");
        rt.click("settings/key/k-ci/change");
        settle(&mut rt);
        let picked = |rt: &rune::Runtime<crate::shell::Shell>| rt.state.settings.agents.editing.as_ref().expect("the scopes are open").1.clone();
        assert_eq!(picked(&rt), ["messages.post", "room.read", "work.manage"]);
        rt.click("settings/key/k-ci/scopes/work.manage");
        rt.click("settings/key/k-ci/scopes/runs.start");
        settle(&mut rt);
        assert_eq!(picked(&rt), ["messages.post", "room.read", "runs.start"]);
        rt.click("settings/key/k-ci/scopes/cancel");
        settle(&mut rt);
        assert!(rt.state.settings.agents.editing.is_none());
        assert!(rt.presented("settings/key/k-old/change").is_none(), "a revoked key can't change");
    }

    #[test]
    fn keys_of_an_agent_someone_else_added_are_theirs_to_manage() {
        let mut rt = app(Section::Agents);
        rt.click("settings/agent/mclaude001");
        settle(&mut rt);
        assert!(rt.presented("settings/agent/keys/new").is_some());
        rt.click("settings/agent/keys/new");
        settle(&mut rt);
        assert!(rt.state.settings.agents.new_key.is_none(), "only Maria makes its keys");
    }
}
