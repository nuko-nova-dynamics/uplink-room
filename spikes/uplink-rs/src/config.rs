//! The saved sign-in, read exactly as packages/room-client/src/config.ts reads it:
//! `$UPLINK_HOME/cli.json` (default `~/.uplink-room/cli.json`), with UPLINK_URL and
//! UPLINK_AGENT_KEY overriding it. Read-only: this spike never writes the file.

use std::path::PathBuf;

use anyhow::{Result, bail};
use reqwest::Url;
use serde_json::Value;

/// A usage or configuration mistake, printed as `code: message` like the TS CliError.
#[derive(Debug)]
pub struct CliError {
    pub code: &'static str,
    pub message: String,
}

impl std::fmt::Display for CliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for CliError {}

pub fn cli_error(code: &'static str, message: impl Into<String>) -> anyhow::Error {
    CliError { code, message: message.into() }.into()
}

pub fn config_path() -> PathBuf {
    let home = std::env::var("UPLINK_HOME").ok().filter(|h| !h.is_empty()).map(PathBuf::from).unwrap_or_else(|| {
        #[allow(deprecated)]
        std::env::home_dir().unwrap_or_default().join(".uplink-room")
    });
    home.join("cli.json")
}

#[derive(Default)]
pub struct SavedConfig {
    pub url: Option<String>,
    pub key: Option<String>,
    pub sign_in: Option<String>,
}

fn non_empty(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned)
}

pub fn read_saved_config() -> Result<SavedConfig> {
    let path = config_path();
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(SavedConfig::default()),
        Err(e) => bail!(cli_error("config", format!("Could not read {}: {e}", path.display()))),
    };
    let parsed: Value = serde_json::from_str(&text)
        .map_err(|_| cli_error("config", format!("{} is not valid JSON. Run `uplink login` again.", path.display())))?;
    Ok(SavedConfig {
        url: non_empty(parsed.get("url")),
        key: non_empty(parsed.get("key")),
        sign_in: non_empty(parsed.get("signIn")),
    })
}

fn same_origin(a: &str, b: &str) -> bool {
    match (Url::parse(a), Url::parse(b)) {
        (Ok(a), Ok(b)) => a.origin() == b.origin(),
        _ => false,
    }
}

/// The address and credential to call the Room API with (config.ts `roomCredentials`).
/// There is no BUILT_IN_URL here: that exists only in the app's bundled copy.
pub fn room_credentials() -> Result<(String, String)> {
    let saved = read_saved_config()?;
    let env_url = std::env::var("UPLINK_URL").ok().filter(|s| !s.is_empty());
    let url = env_url.or_else(|| saved.url.clone());
    let key = if let Some(agent_key) = std::env::var("UPLINK_AGENT_KEY").ok().filter(|s| !s.is_empty()) {
        Some(agent_key)
    } else {
        let key = saved.sign_in.clone().or_else(|| saved.key.clone());
        if let (Some(_), Some(url)) = (&key, &url) {
            if !saved.url.as_deref().is_some_and(|s| same_origin(s, url)) {
                let what = if saved.sign_in.is_some() { "sign-in" } else { "agent key" };
                bail!(cli_error(
                    "wrong_deployment",
                    format!(
                        "The {what} in {} was saved for {}, not {url} (UPLINK_URL), so it isn't sent there. \
                         Sign in to {url} with `uplink login --url {url}` (it replaces the saved one), set UPLINK_AGENT_KEY to a key for it, or unset UPLINK_URL.",
                        config_path().display(),
                        saved.url.as_deref().unwrap_or("an unknown address"),
                    ),
                ));
            }
        }
        key
    };
    match (url, key) {
        (Some(url), Some(key)) => Ok((url, key)),
        _ => Err(cli_error(
            "not_configured",
            "Not signed in. Run `uplink login --url <site url>` to sign in as yourself, or `uplink login --url <site url> --key <agent key>` for an agent, or set UPLINK_URL and UPLINK_AGENT_KEY.",
        )),
    }
}
