//! `uplink login` and `uplink logout`: the sign-in this computer keeps in cli.json.
//!
//! A person's sign-in that this computer stops keeping is revoked in the room, so it can't
//! outlive the file. When the room can't be told, the sign-in stays in the file under
//! `unrevoked` until `uplink logout --pending` revokes it.

use serde_json::Map;
use uplink_core::room::RoomClient;
use uplink_core::sign_in::{SavedConfig, UnrevokedSignIn, config_path};

use super::command::{Action, Command, Parsed};
use super::sign_in::{Method, host_name, sign_in};
use super::{BUILT_IN_URL, Failure, err, out, values};

pub fn login_command() -> Command {
    let default_url = BUILT_IN_URL
        .map(|url| format!(", else {url}"))
        .unwrap_or_default();
    Command::new(
        "login",
        "Sign in as yourself in the browser (Clerk), and save this computer's sign-in for later commands and uplink-mcp. With --key, save an agent key instead",
        Action::Login,
    )
    .opt("url", Some("site url"), format!("the Convex deployment's site URL (default: UPLINK_URL, or the one saved{default_url})"))
    .opt("key", Some("agent key"), "save an agent key instead of signing in as yourself")
    .opt("device", None, "sign in on another device with a code, for a computer with no browser")
    .opt("no-browser", None, "print the sign-in link instead of opening the browser")
    .opt("name", Some("name"), "what to call this computer's sign-in (default: its host name)")
}

pub fn logout_command() -> Command {
    Command::new(
        "logout",
        "Sign this computer out: revoke its sign-in in the room and forget it (or forget a saved agent key). Also revokes sign-ins it replaced but couldn't revoke then",
        Action::Logout,
    )
    .opt("pending", None, "only revoke the sign-ins this computer replaced but couldn't revoke then, and stay signed in")
}

fn copy(entry: &UnrevokedSignIn) -> UnrevokedSignIn {
    UnrevokedSignIn {
        url: entry.url.clone(),
        sign_in: entry.sign_in.clone(),
    }
}

fn save(config: &SavedConfig) -> Result<String, Failure> {
    let path = config_path()?;
    config
        .save(&path)
        .map_err(|e| Failure::new("config", format!("Could not save {}: {e}", path.display())))?;
    Ok(path.display().to_string())
}

fn plural(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// The site URL to sign in to: --url, else UPLINK_URL, else the saved one, else the built-in one.
fn site_url(given: Option<&str>, saved: Option<&str>) -> Result<String, Failure> {
    let from_env = std::env::var("UPLINK_URL").ok().filter(|u| !u.is_empty());
    let Some(raw) = given
        .map(str::to_owned)
        .or(from_env)
        .or_else(|| saved.map(str::to_owned))
        .or_else(|| BUILT_IN_URL.map(str::to_owned))
    else {
        return Err(Failure::new(
            "usage",
            "Pass --url <site url>, the Convex deployment's site URL, such as https://<deployment>.convex.site.",
        ));
    };
    let Ok(url) = url::Url::parse(&raw) else {
        return Err(Failure::new(
            "usage",
            format!("--url must be a URL such as http://127.0.0.1:3211, got \"{raw}\"."),
        ));
    };
    if !matches!(url.scheme(), "http" | "https") {
        return Err(Failure::new(
            "usage",
            "--url must start with http:// or https://.",
        ));
    }
    // A sign-in or key is about to go there, and be saved for it, so only over HTTPS or loopback.
    RoomClient::new(&raw, "")?;
    Ok(raw.trim_end_matches('/').to_owned())
}

/// Revokes a sign-in this computer no longer keeps. False when the room couldn't be told.
async fn revoke(entry: &UnrevokedSignIn) -> bool {
    let Ok(client) = RoomClient::new(&entry.url, &entry.sign_in) else {
        return false;
    };
    match client.call("people.revokeSignIn", Map::new()).await {
        Ok(_) => true,
        // Already revoked or expired: nothing is left to end.
        Err(error) => error.code == "unauthenticated",
    }
}

/// Revokes each sign-in and returns the ones the room couldn't be told about.
async fn revoke_all(entries: &[UnrevokedSignIn]) -> Vec<UnrevokedSignIn> {
    let mut left = Vec::new();
    for entry in entries {
        if !revoke(entry).await {
            left.push(copy(entry));
        }
    }
    left
}

/// Saves `next` in place of `saved` and revokes the sign-in it replaces. That sign-in stays in
/// the file until the room confirms it's revoked, so a failure never loses it.
async fn save_replacing(saved: &SavedConfig, mut next: SavedConfig) -> Result<String, Failure> {
    let earlier: Vec<_> = saved.unrevoked.iter().map(copy).collect();
    let replaced = saved.sign_in.as_ref().map(|sign_in| UnrevokedSignIn {
        url: saved
            .url
            .clone()
            .or_else(|| next.url.clone())
            .unwrap_or_default(),
        sign_in: sign_in.clone(),
    });
    next.unrevoked = earlier
        .iter()
        .map(copy)
        .chain(replaced.as_ref().map(copy))
        .collect();
    let path = save(&next)?;
    if let Some(replaced) = replaced {
        if revoke(&replaced).await {
            next.unrevoked = earlier;
            save(&next)?;
        } else {
            err(&format!(
                "Warning: couldn't revoke the sign-in this one replaces, because {} didn't answer. It still works until it expires (at most 30 days). Run `uplink logout --pending` to revoke it.\n",
                replaced.url
            ));
        }
    }
    Ok(path)
}

pub async fn login(parsed: &Parsed<'_>) -> Result<(), Failure> {
    let saved = SavedConfig::read(&config_path()?)?;
    let url = site_url(parsed.value("url"), saved.url.as_deref())?;
    if let Some(key) = parsed.value("key") {
        let next = SavedConfig {
            url: Some(url),
            key: Some(key.into()),
            ..SavedConfig::default()
        };
        let path = save_replacing(&saved, next).await?;
        out(&format!("Saved to {path}\n"));
        return Ok(());
    }
    let name = parsed
        .value("name")
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map_or_else(host_name, str::to_owned);
    let method = if parsed.flag("device") {
        Method::Device
    } else {
        Method::Browser {
            open: !parsed.flag("no-browser"),
        }
    };
    let result = sign_in(&url, &name, method, err).await?;
    let Some(token) = result["token"].as_str() else {
        return Err(Failure::new(
            "bad_response",
            format!("{url} signed you in without a sign-in to save."),
        ));
    };
    let next = SavedConfig {
        url: Some(url.clone()),
        sign_in: Some(token.into()),
        ..SavedConfig::default()
    };
    let path = save_replacing(&saved, next).await?;
    if parsed.json {
        let answer = serde_json::json!({ "signInId": result["signInId"], "expiresAt": result["expiresAt"], "person": result["person"] });
        out(&format!("{answer}\n"));
        return Ok(());
    }
    let person = &result["person"];
    let email = person["email"]
        .as_str()
        .map(|e| format!(" ({e})"))
        .unwrap_or_default();
    let until = result["expiresAt"]
        .as_f64()
        .map_or_else(|| "it expires".into(), values::day);
    out(&format!(
        "Signed in as {}{email}. This computer's sign-in lasts until {until}; `uplink logout` ends it.\nSaved to {path}\n",
        person["name"].as_str().unwrap_or_default()
    ));
    Ok(())
}

pub async fn logout(parsed: &Parsed<'_>) -> Result<(), Failure> {
    let path = config_path()?;
    let saved = SavedConfig::read(&path)?;
    let note = if std::env::var("UPLINK_AGENT_KEY").is_ok_and(|k| !k.is_empty()) {
        "\nUPLINK_AGENT_KEY is still set in this shell, and commands still use it."
    } else {
        ""
    };
    let earlier = &saved.unrevoked;
    let still_work = |n: usize| {
        format!(
            "{} couldn't be revoked because the room didn't answer, and still work until they expire (at most 30 days). Run `uplink logout --pending` to try again.",
            plural(n, "sign-in")
        )
    };

    if parsed.flag("pending") {
        if earlier.is_empty() {
            out("No replaced sign-ins are waiting to be revoked.\n");
            return Ok(());
        }
        let left = revoke_all(earlier).await;
        let next = SavedConfig {
            url: saved.url.clone(),
            key: saved.key.clone(),
            sign_in: saved.sign_in.clone(),
            unrevoked: left.iter().map(copy).collect(),
        };
        save(&next)?;
        if !left.is_empty() {
            return Err(Failure::new(
                "revoke_failed",
                format!(
                    "{} of {}: {}",
                    left.len(),
                    plural(earlier.len(), "replaced sign-in"),
                    still_work(left.len())
                ),
            ));
        }
        out(&format!(
            "Revoked {}.\n",
            plural(earlier.len(), "replaced sign-in")
        ));
        return Ok(());
    }

    if saved.sign_in.is_none() && saved.key.is_none() && earlier.is_empty() {
        out(&format!("Not signed in on this computer.{note}\n"));
        return Ok(());
    }
    let mut left = revoke_all(earlier).await;
    let revoked_earlier = earlier.len() - left.len();
    let mut said = Vec::new();
    if let Some(sign_in) = &saved.sign_in {
        let current = saved.url.as_ref().map(|url| UnrevokedSignIn {
            url: url.clone(),
            sign_in: sign_in.clone(),
        });
        let told = match &current {
            Some(entry) => revoke(entry).await,
            None => false,
        };
        if !told && let Some(entry) = current {
            left.push(entry);
        }
        said.push(if told {
            "Signed out: this computer's sign-in is revoked.".to_owned()
        } else {
            "Forgot this computer's sign-in.".to_owned()
        });
    } else if saved.key.is_some() {
        said.push(format!(
            "Removed the agent key from {}. It still works wherever else it's used, until it's revoked in the app.",
            path.display()
        ));
    }
    if revoked_earlier > 0 {
        said.push(format!(
            "Revoked {}.",
            plural(revoked_earlier, "replaced sign-in")
        ));
    }
    let still = left.len();
    save(&SavedConfig {
        url: saved.url.clone(),
        unrevoked: left,
        ..SavedConfig::default()
    })?;
    if still > 0 {
        return Err(Failure::new(
            "revoke_failed",
            format!("{} But {}{note}", said.join(" "), still_work(still)),
        ));
    }
    out(&format!("{}{note}\n", said.join(" ")));
    Ok(())
}
