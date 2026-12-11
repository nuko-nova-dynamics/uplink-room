//! Settings, GitHub (ADR 0020): the GitHub accounts connected to the team, grouped by whose they
//! are, each offering only what the room says you may do with it. Connect opens GitHub's install
//! page in the browser; once GitHub sends you back, your connect waits here under Finish
//! connecting, naming who signed in to GitHub, and nothing is connected until you choose an
//! account (views/settings/GitHub.tsx).

use rune::{El, col, row, text};
use serde::Deserialize;
use serde_json::{Map, Value};

use super::{Settings, actions, ago, arg, call, call_tx, hint, label, page, panel, steady_button, tag, warn};
use crate::chat::face;
use crate::look::{MUTED, SMALL, STRONG, TEXT, color};
use crate::people::button;
use crate::shell::Shell;

#[derive(Default)]
pub(crate) struct Page {
    pub accounts: Option<Accounts>,
    pub connects: Vec<Connect>,
    /// Connect has opened GitHub, and nothing has come back yet.
    pub waiting: bool,
    /// The account a Disconnect waits on once more.
    pub leaving: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Accounts {
    configured: bool,
    can_connect: bool,
    can_connect_organizations: bool,
    accounts: Vec<Account>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Account {
    account_id: String,
    login: String,
    #[serde(rename = "type")]
    kind: String,
    repository_selection: String,
    repo_count: u32,
    suspended: bool,
    sync_state: String,
    sync_stale_at: Option<f64>,
    sync_error: Option<String>,
    last_synced_at: Option<f64>,
    connected_by: String,
    connected_by_id: String,
    mine: bool,
    can_sync: bool,
    can_change_repos: bool,
    can_disconnect: bool,
    settings_url: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Connect {
    connect_id: String,
    team_name: String,
    github_login: String,
    expires_at: f64,
    status: String,
    cancelled: Option<String>,
    connected_login: Option<String>,
    check_stale_at: Option<f64>,
    accounts: Vec<Offered>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Offered {
    installation_id: f64,
    login: String,
    #[serde(rename = "type")]
    kind: String,
    repository_selection: String,
    suspended: bool,
    claimed: bool,
    connected: bool,
    can_connect: bool,
    why: Option<String>,
    refusal: Option<String>,
    checking: bool,
    refused: Option<String>,
}

impl Account {
    fn organization(&self) -> bool {
        self.kind == "Organization"
    }

    /// A sync that has said "syncing" past its stale time didn't finish: Sync now starts it again.
    fn stalled(&self, now: f64) -> bool {
        self.sync_state == "syncing" && self.sync_stale_at.is_some_and(|at| now >= at)
    }
}

fn kind_said(kind: &str) -> &'static str {
    if kind == "Organization" { "Organization" } else { "Personal account" }
}

pub(super) fn view(s: &Shell) -> El {
    let settings = &s.settings;
    let Some(data) = &settings.github.accounts else {
        return page("GitHub", None, vec![hint("Reading connected GitHub accounts\u{2026}").key("settings/github/loading")]);
    };
    let now = settings.now_ms;
    // An expired connect can't be confirmed; it stops showing without waiting for the room.
    let live: Vec<&Connect> = settings.github.connects.iter().filter(|c| c.expires_at > now).collect();
    let admin = data.can_connect_organizations;
    let mine: Vec<&Account> = data.accounts.iter().filter(|a| a.mine).collect();
    let connect = (data.can_connect && data.configured).then(|| {
        let said = if !admin && !mine.is_empty() { "Connect another account" } else { "Connect GitHub" };
        button("settings/github/connect", said, (admin || mine.is_empty()) && live.is_empty()).on_press(start_connect)
    });
    let mut children = vec![hint(if admin {
        "Connected organizations and personal accounts appear in everyone's repo pickers. The whole team sees their repo names."
    } else {
        "Repos from your connected account appear in everyone's repo pickers. The whole team sees their names."
    })];
    if !data.configured {
        children.push(warn("settings/github/unconfigured", "GitHub isn't configured for this room."));
        return page("GitHub", connect, children);
    }
    if settings.github.waiting && live.is_empty() {
        children.push(hint("Finish picking an account and repos on GitHub, then confirm here.").key("settings/github/waiting"));
    }
    children.extend(live.iter().map(|flow| finish(flow, now)));
    if data.accounts.is_empty() {
        if live.is_empty() {
            children.push(panel("settings/github/none", vec![super::block().child(hint(if admin {
                "No GitHub accounts connected."
            } else {
                "No GitHub accounts connected. Admins connect team organizations."
            }))]));
        }
        return page("GitHub", connect, children);
    }
    let leave = "Disconnected automatically if you leave the team. Uninstall the App on GitHub to revoke access.";
    let yours = if mine.is_empty() {
        vec![hint("Not connected.")]
    } else {
        mine.iter().map(|a| account_row(settings, a)).collect()
    };
    let yours_hint = if mine.is_empty() { leave.to_owned() } else { format!("Admins can also disconnect it. {leave}") };
    children.push(group("settings/github/yours", "Your account", yours, Some(&yours_hint)));
    let orgs: Vec<El> = data.accounts.iter().filter(|a| a.organization()).map(|a| account_row(settings, a)).collect();
    if !orgs.is_empty() {
        children.push(group("settings/github/orgs", "Organizations", orgs, Some("Managed by team admins.")));
    }
    if admin {
        let others: Vec<El> =
            data.accounts.iter().filter(|a| !a.organization() && !a.mine).map(|a| account_row(settings, a)).collect();
        if !others.is_empty() {
            children.push(group(
                "settings/github/others",
                "Other people's accounts",
                others,
                Some("Owned by each member. Admins can disconnect them from the team."),
            ));
        }
    }
    page("GitHub", connect, children)
}

fn group(key: &str, label_said: &str, rows: Vec<El>, hint_said: Option<&str>) -> El {
    col()
        .key(key.to_owned())
        .w_full()
        .gap(8.0)
        .child(label(label_said))
        .child(panel(&format!("{key}/list"), rows.into_iter().map(|r| super::block().child(r)).collect()))
        .children(hint_said.map(hint))
}

/// Asks the room for GitHub's install page (`github.connect`) and opens it in the browser.
fn start_connect(s: &mut Shell) {
    call_tx(s, "github.connect", Map::new(), |s, tx, answer| {
        if let Some(url) = answer["url"].as_str() {
            let _ = tx.open_url(url);
            s.settings.github.waiting = true;
        }
    });
}

fn account_row(settings: &Settings, account: &Account) -> El {
    let key = format!("settings/github/account/{}", account.account_id);
    let now = settings.now_ms;
    let stalled = account.stalled(now);
    let syncing = account.sync_state == "syncing" && !stalled;
    let selection = if account.repository_selection == "all" { "All repos" } else { "Selected repos" };
    let mut facts = vec![format!("{selection} ({})", account.repo_count)];
    if !account.suspended {
        facts.push(if syncing {
            "syncing now".to_owned()
        } else if account.sync_state == "failed" {
            match account.last_synced_at {
                Some(at) => format!("sync failed, last synced {}", ago(at, now)),
                None => "sync failed".to_owned(),
            }
        } else if let Some(at) = account.last_synced_at {
            format!("synced {}", ago(at, now))
        } else {
            "not synced yet".to_owned()
        });
    }
    if !account.mine {
        let by = if settings.me.as_deref() == Some(account.connected_by_id.as_str()) { "you" } else { &account.connected_by };
        facts.push(format!("connected by {by}"));
    }
    let trouble = if account.suspended {
        Some("Suspended on GitHub.".to_owned())
    } else if stalled {
        Some(if account.can_sync { "Sync stalled. Click Sync now to retry." } else { "Sync stalled." }.to_owned())
    } else if account.sync_state == "failed" {
        Some(format!("Last sync failed: {}", account.sync_error.as_deref().unwrap_or("unknown error")))
    } else {
        None
    };
    let mut who = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(
            row()
                .gap(8.0)
                .center_y()
                .child(text(account.login.as_str()).font(STRONG).color(color(TEXT)).truncate())
                .child(text(kind_said(&account.kind)).font(SMALL).color(color(MUTED))),
        )
        .child(hint(&facts.join(" \u{b7} ")).key(format!("{key}/facts")));
    if let Some(trouble) = trouble {
        who = who.child(hint(&trouble).key(format!("{key}/trouble")));
    }
    let mut line = col().key(key.clone()).w_full().gap(8.0).child(
        row().w_full().gap(12.0).items_start().child(face(&account.login, &account.login, 32.0)).child(who),
    );
    if settings.github.leaving.as_deref() == Some(account.account_id.as_str()) {
        let stays = if account.mine {
            "Uninstall the App on GitHub to remove it from your account.".to_owned()
        } else if account.organization() {
            format!("An owner must uninstall the App on GitHub to remove it from {}.", account.login)
        } else {
            format!("{} must uninstall the App on GitHub to remove it from {}.", account.connected_by, account.login)
        };
        let id = account.account_id.clone();
        return line
            .child(warn(&format!("{key}/ask"), &format!("Disconnect {}? Its repos leave the team's repo pickers. {stays}", account.login)))
            .child(actions(&format!("{key}/confirm"), vec![
                button(&format!("{key}/disconnect/confirm"), "Disconnect", true).on_press(move |s: &mut Shell| {
                    s.settings.github.leaving = None;
                    call(s, "github.disconnect", arg("accountId", id.as_str()), |_, _| {});
                }),
                button(&format!("{key}/disconnect/cancel"), "Cancel", false).on_press(|s: &mut Shell| s.settings.github.leaving = None),
            ]));
    }
    let mut buttons = Vec::new();
    if account.can_change_repos && let Some(url) = &account.settings_url {
        let url = url.clone();
        buttons.push(button(&format!("{key}/repos"), "Change repos", false).on_press_tx(move |_: &mut Shell, tx| {
            let _ = tx.open_url(&url);
        }));
    }
    if account.can_sync {
        let mut sync = steady_button(&format!("{key}/sync"), &["Sync now", "Syncing\u{2026}"], if syncing { "Syncing\u{2026}" } else { "Sync now" }, false);
        if syncing || account.suspended {
            sync = sync.disabled(true);
        } else {
            let id = account.account_id.clone();
            sync = sync.on_press(move |s: &mut Shell| call(s, "github.sync", arg("accountId", id.as_str()), |_, _| {}));
        }
        buttons.push(sync);
    }
    if account.can_disconnect {
        let id = account.account_id.clone();
        buttons.push(button(&format!("{key}/disconnect"), "Disconnect", false).on_press(move |s: &mut Shell| {
            s.settings.github.leaving = Some(id.clone());
        }));
    }
    if !buttons.is_empty() {
        line = line.child(actions(&format!("{key}/actions"), buttons));
    }
    line
}

/// "Expires in 9 minutes", as a connect GitHub sent back waits.
fn expires(at: f64, now: f64) -> String {
    let minutes = ((at - now) / 60_000.0).ceil();
    if minutes <= 1.0 { "Expires in under a minute".into() } else { format!("Expires in {minutes} minutes") }
}

/// A connect of yours that GitHub sent back: who signed in to GitHub, since a Connect link can be
/// finished by whoever it reaches, then each account GitHub listed, with Connect on those you may.
fn finish(flow: &Connect, now: f64) -> El {
    let key = format!("settings/github/finish/{}", flow.connect_id);
    let (id, end_key) = (flow.connect_id.clone(), format!("{key}/end"));
    let end = move |said: &str| {
        let id = id.clone();
        button(&end_key, said, false)
            .on_press(move |s: &mut Shell| call(s, "github.endConnect", arg("connectId", id.as_str()), |_, _| {}))
    };
    if flow.status == "connected" || flow.status == "cancelled" {
        let said = if flow.status == "connected" {
            format!(
                "Connected {} to {}. Its repos show in the repo pickers as they sync.",
                flow.connected_login.as_deref().unwrap_or("the account"),
                flow.team_name
            )
        } else {
            flow.cancelled.clone().unwrap_or_default()
        };
        let close = end(if flow.status == "connected" { "Done" } else { "Dismiss" });
        return group(&key, "Finish connecting", vec![row().w_full().gap(8.0).center_y().child(hint(&said).grow(1.0).min_w(0.0)).child(close)], None);
    }
    // A check that stopped answering has died; Connect can be chosen again.
    let checking = flow.status == "checking" && flow.check_stale_at.is_some_and(|at| now < at);
    let connectable = flow.accounts.iter().filter(|a| a.can_connect).count();
    let mut rows = vec![
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .child(text(format!("GitHub signed in as {}.", flow.github_login)).font(STRONG).color(color(TEXT)))
                    .child(hint(&expires(flow.expires_at, now))),
            )
            .child(end("Cancel")),
    ];
    for account in &flow.accounts {
        // The account the person installed the App on is the likely one, so it alone is primary.
        let primary = account.claimed || (connectable == 1 && account.can_connect);
        rows.push(offered(&key, &flow.connect_id, account, checking, primary));
    }
    let said = format!(
        "Everyone in {} will see the connected repo names. If {} isn't your GitHub account, someone else finished this on GitHub: choose Cancel.",
        flow.team_name, flow.github_login
    );
    group(&key, "Finish connecting", rows, Some(&said))
}

fn offered(key: &str, connect: &str, account: &Offered, checking: bool, primary: bool) -> El {
    let key = format!("{key}/{}", account.installation_id);
    let repos = if account.suspended {
        "Suspended on GitHub"
    } else if account.repository_selection == "all" {
        "All repos"
    } else {
        "Selected repos"
    };
    let why = account.refused.as_deref().or(if !account.can_connect && !account.connected { account.why.as_deref() } else { None });
    let state = if account.connected {
        tag("Connected")
    } else if account.can_connect {
        let mut press = steady_button(&format!("{key}/connect"), &["Connect", "Connecting\u{2026}"], if checking && account.checking { "Connecting\u{2026}" } else { "Connect" }, primary);
        if checking {
            press = press.disabled(true);
        } else {
            let (connect, installation) = (connect.to_owned(), account.installation_id);
            press = press.on_press(move |s: &mut Shell| {
                let mut args = arg("connectId", connect.as_str());
                args.insert("installationId".into(), Value::from(installation));
                call(s, "github.confirmConnect", args, |_, _| {});
            });
        }
        press
    } else {
        let refusal = account.refusal.as_deref().unwrap_or(if account.kind == "Organization" { "owner" } else { "self" });
        tag(match refusal {
            "owner" => "Owners only",
            "admin" => "Team admins only",
            "self" => "Not your account",
            _ => "Not checked",
        })
    };
    row()
        .key(key)
        .w_full()
        .gap(12.0)
        .center_y()
        .child(face(&account.login, &account.login, 32.0))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(text(account.login.as_str()).font(STRONG).color(color(TEXT)).truncate())
                        .child(text(kind_said(&account.kind)).font(SMALL).color(color(MUTED))),
                )
                .child(hint(repos))
                .children(why.map(hint)),
        )
        .child(state)
}

#[cfg(test)]
mod tests {
    use super::super::Section;
    use super::super::tests::{app, settle, shown_text};

    #[test]
    fn disconnecting_an_account_says_what_stays_on_github_first() {
        let mut rt = app(Section::GitHub);
        rt.click("settings/github/account/ga-org/disconnect");
        settle(&mut rt);
        assert_eq!(
            shown_text(&rt, "settings/github/account/ga-org/ask"),
            "Disconnect nuko-nova? Its repos leave the team's repo pickers. An owner must uninstall the App on GitHub to remove it from nuko-nova."
        );
        rt.click("settings/github/account/ga-org/disconnect/cancel");
        settle(&mut rt);
        assert!(rt.presented("settings/github/account/ga-org/ask").is_none());
    }

    #[test]
    fn a_sync_that_outlived_its_stale_time_offers_sync_now_again() {
        let mut rt = app(Section::GitHub);
        assert_eq!(shown_text(&rt, "settings/github/account/ga-julio/trouble"), "Sync stalled. Click Sync now to retry.");
        assert_eq!(shown_text(&rt, "settings/github/account/ga-julio/sync"), "Sync now");
        rt.update(|s, _| s.settings.now_ms -= 60.0 * 60_000.0);
        settle(&mut rt);
        assert_eq!(shown_text(&rt, "settings/github/account/ga-julio/sync"), "Syncing\u{2026}");

        // Settings' clock catches up on its own while the page stays open.
        rt.update(|s, _| assert!(s.settings.tick(super::super::wall_ms())));
        settle(&mut rt);
        assert_eq!(shown_text(&rt, "settings/github/account/ga-julio/sync"), "Sync now");
    }
}
