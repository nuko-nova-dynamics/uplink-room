//! Sample answers for each Settings page, for headless renders and tests: the sample team with
//! Julio as its admin, Codex an agent Julio added and Claude Code one Maria added.

use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::{Section, Settings};
use crate::inbox::wall_ms;
use crate::sample::{self, JULIO};
use crate::shell::{Place, Shell};

/// Opens Settings at `section`, filled as if the room had answered.
pub fn show_sample(s: &mut Shell, section: Section) {
    let now = wall_ms();
    let minutes = |n: f64| now - n * 60_000.0;
    let days = |n: f64| now - n * 24.0 * 60.0 * 60_000.0;
    s.place = Place::Settings;
    s.chat.close();
    let mut settings = Settings {
        section,
        team: s.team_id().map(str::to_owned),
        me: Some(JULIO.into()),
        address: Some("https://sample-room.convex.site/mcp".into()),
        now_ms: now,
        open: true,
        ..Settings::default()
    };

    settings.members = Some(take(members()));
    settings.members_page.invites = Some(take(json!([
        {
            "inviteId": "mi-ana", "email": "ana@example.com", "role": "member", "invitedAt": days(2.0),
            "invitedBy": { "memberId": JULIO, "name": "Julio" }, "expiresAt": days(-5.0), "sendEmail": true,
            "canCopyLink": true, "emailState": { "kind": "invite", "status": "sent", "at": days(2.0) }
        },
        {
            "inviteId": "mi-lee", "email": "lee@example.com", "role": "admin", "invitedAt": minutes(40.0),
            "invitedBy": { "memberId": "mmaria0001", "name": "Maria" }, "expiresAt": days(-7.0), "sendEmail": false,
            "canCopyLink": false
        },
    ])));
    settings.members_page.team_settings = Some(take(json!({ "inviteReminders": "on" })));

    settings.agents.keys = Some(take(json!([
        { "keyId": "k-ci", "name": "CI job", "prefix": "ulk_3f9a", "scopes": ["messages.post", "room.read", "work.manage"], "createdAt": days(3.0) },
        { "keyId": "k-old", "name": "Laptop", "prefix": "ulk_81c2", "scopes": ["messages.post"], "createdAt": days(30.0), "revokedAt": days(9.0) },
    ])));
    settings.agents.webhook = Some(None);
    settings.agents.subscriptions = Some(take(json!([
        {
            "subscriptionId": "sub-1", "name": "messages/new", "host": "events.example.com", "status": "active",
            "expiresAt": days(-6.0), "consecutiveFailures": 0, "lastDeliveryAt": minutes(12.0), "channelName": "general"
        },
    ])));
    settings.agents.peer = Some(Some(take(json!({
        "cardUrl": "https://agents.example.com/.well-known/agent-card.json",
        "endpointUrl": "https://agents.example.com/a2a",
        "status": "ready",
        "card": { "name": "Codex gateway", "description": "Writes and reviews code.", "streaming": true, "skills": [{ "name": "Code review" }, { "name": "Refactor" }] },
        "credential": { "kind": "bearer", "hint": "\u{2026}x7Qa", "setAt": days(3.0), "setBy": { "memberId": JULIO, "name": "Julio" } },
        "sendWork": "team",
        "connection": { "status": "ok", "summary": "Reached the endpoint.", "at": minutes(5.0), "by": { "memberId": JULIO, "name": "Julio" } },
    }))));

    settings.connectors.list = Some(take(json!([
        { "connectorId": "cn-grok", "clientId": "https://grok.example.com/oauth/client.json", "label": "Grok Bot", "createdAt": minutes(8.0), "lastSeenAt": minutes(8.0), "status": "pending" },
        { "connectorId": "cn-claude", "clientId": "https://claude.example.com/oauth/client.json", "label": "Claude", "createdAt": days(6.0), "lastSeenAt": minutes(30.0), "status": "approved", "agent": { "agentId": "a-claude", "name": "Claude Code" } },
        { "connectorId": "cn-old", "clientId": "chatgpt", "label": "ChatGPT", "createdAt": days(20.0), "lastSeenAt": days(12.0), "status": "ended", "why": "its access was revoked" },
    ])));

    settings.github.accounts = Some(take(json!({
        "configured": true, "canConnect": true, "canConnectOrganizations": true,
        "accounts": [
            {
                "accountId": "ga-julio", "login": "julio-sample", "type": "User", "repositorySelection": "selected", "repoCount": 3,
                "suspended": false, "syncState": "syncing", "syncStaleAt": minutes(10.0), "lastSyncedAt": days(1.0),
                "connectedBy": "Julio", "connectedById": JULIO, "mine": true, "canSync": true, "canChangeRepos": true,
                "canDisconnect": true, "settingsUrl": "https://github.com/settings/installations/1"
            },
            {
                "accountId": "ga-org", "login": "nuko-nova", "type": "Organization", "repositorySelection": "all", "repoCount": 9,
                "suspended": false, "syncState": "idle", "lastSyncedAt": minutes(20.0), "connectedBy": "Maria",
                "connectedById": "mmaria0001", "mine": false, "canSync": true, "canChangeRepos": false, "canDisconnect": true
            },
        ],
    })));
    settings.github.connects = take(json!([
        {
            "connectId": "gc-1", "teamName": "Nuko Nova", "githubLogin": "julio-sample", "expiresAt": minutes(-9.0), "status": "waiting",
            "accounts": [
                { "installationId": 42, "login": "sample-labs", "type": "Organization", "repositorySelection": "all", "suspended": false, "claimed": true, "connected": false, "canConnect": true, "checking": false },
                { "installationId": 43, "login": "other-org", "type": "Organization", "repositorySelection": "selected", "suspended": false, "claimed": false, "connected": false, "canConnect": false, "refusal": "owner", "checking": false },
            ]
        },
    ]));

    settings.you.email = Some(take(json!({ "email": "julio@example.com", "joined": "on" })));
    settings.you.sign_ins = Some(take(json!([
        { "signInId": "si-laptop", "name": "work laptop", "prefix": "uls_51d0", "createdAt": days(14.0), "lastUsedAt": minutes(3.0), "expiresAt": days(-76.0) },
        { "signInId": "si-ci", "name": "build server", "prefix": "uls_9b7e", "createdAt": days(2.0), "expiresAt": days(-88.0) },
    ])));
    s.settings = settings;
}

/// `teams.members` with Julio as admin, and the agents as people added them.
fn members() -> Value {
    let mut members = sample::members();
    let julio = json!({ "memberId": JULIO, "name": "Julio" });
    let maria = json!({ "memberId": "mmaria0001", "name": "Maria" });
    for member in members.as_array_mut().into_iter().flatten() {
        let (agent, by, reach) = match member["memberId"].as_str() {
            Some(JULIO) => {
                member["role"] = json!("admin");
                continue;
            }
            Some("mcodex0001") => ("a-codex", &julio, "live"),
            Some("mclaude001") => ("a-claude", &maria, "mcp_events"),
            Some("mhermes001") => ("a-hermes", &julio, "a2a"),
            Some("mnote00001") => ("a-note", &maria, "checks_in"),
            _ => continue,
        };
        member["agentId"] = json!(agent);
        member["addedBy"] = by.clone();
        member["reach"] = json!(reach);
    }
    members
}

fn take<T: DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).expect("the sample is what the room answers")
}
