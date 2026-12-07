//! The sign-in file shared with the TypeScript CLI and MCP server (ADR 0030).

use std::env;
use std::fmt;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

use serde::Serialize;
use serde_json::Value;
use url::Url;

#[derive(Debug)]
pub struct ConfigError {
    pub code: &'static str,
    message: String,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ConfigError {}

pub fn config_path() -> Result<PathBuf, ConfigError> {
    let dir = env::var_os("UPLINK_HOME")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::home_dir().map(|home| home.join(".uplink-room")))
        .ok_or_else(|| ConfigError {
            code: "config",
            message: "Could not locate the home directory for .uplink-room/cli.json".into(),
        })?;
    // Node's path.join normalizes before opening the file, even if a removed component
    // does not exist (or is a symlink). Canonicalizing would change that meaning.
    let mut path = PathBuf::new();
    for part in dir.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir if path.file_name().is_some() => {
                path.pop();
            }
            Component::ParentDir if path.has_root() => {}
            part => path.push(part),
        }
    }
    Ok(path.join("cli.json"))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnrevokedSignIn {
    pub url: String,
    pub sign_in: String,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sign_in: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unrevoked: Vec<UnrevokedSignIn>,
}

impl SavedConfig {
    pub fn read(path: &Path) -> Result<Self, ConfigError> {
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => {
                return Err(ConfigError {
                    code: "config",
                    message: format!("Could not read {}: {error}", path.display()),
                });
            }
        };
        let json: Value =
            serde_json::from_str(&String::from_utf8_lossy(&bytes)).map_err(|_| ConfigError {
                code: "config",
                message: format!(
                    "{} is not valid JSON. Run `uplink login` again.",
                    path.display()
                ),
            })?;
        if json.is_null() {
            return Err(ConfigError {
                code: "config",
                message: format!(
                    "{} contains null instead of a sign-in config.",
                    path.display()
                ),
            });
        }
        let string = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
        let unrevoked = json["unrevoked"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|entry| {
                Some(UnrevokedSignIn {
                    url: string(&entry["url"])?,
                    sign_in: string(&entry["signIn"])?,
                })
            })
            .collect();
        Ok(Self {
            url: string(&json["url"]),
            key: string(&json["key"]),
            sign_in: string(&json["signIn"]),
            unrevoked,
        })
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let mut dirs = DirBuilder::new();
        let mut file = OpenOptions::new();
        dirs.recursive(true);
        file.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
            dirs.mode(0o700);
            file.mode(0o600);
        }
        if let Some(parent) = path.parent() {
            dirs.create(parent)?;
        }
        let mut file = file.open(path)?;
        // The creation mode doesn't tighten an existing file. On Windows the profile ACL applies.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        let mut data = serde_json::to_vec_pretty(self)?;
        data.push(b'\n');
        file.write_all(&data)
    }
}

pub struct RoomCredentials {
    pub url: Option<String>,
    pub key: Option<String>,
}

/// Only the desktop-bundled CLI supplies a built-in room URL. Source builds pass `None`.
pub fn room_credentials(built_in_url: Option<&str>) -> Result<RoomCredentials, ConfigError> {
    let path = config_path()?;
    let saved = SavedConfig::read(&path)?;
    let env_value = |name| env::var(name).ok().filter(|v| !v.is_empty());
    let url = env_value("UPLINK_URL")
        .or_else(|| saved.url.clone())
        .or_else(|| built_in_url.filter(|s| !s.is_empty()).map(str::to_owned));
    if let Some(key) = env_value("UPLINK_AGENT_KEY") {
        return Ok(RoomCredentials {
            url,
            key: Some(key),
        });
    }
    let what = if saved.sign_in.is_some() {
        "sign-in"
    } else {
        "agent key"
    };
    let key = saved.sign_in.or(saved.key);
    if key.is_some()
        && let Some(destination) = &url
    {
        let same_origin = saved
            .url
            .as_deref()
            .and_then(|s| Url::parse(s).ok())
            .zip(Url::parse(destination).ok())
            .is_some_and(|(a, b)| a.origin() == b.origin());
        if !same_origin {
            let source = saved.url.as_deref().unwrap_or("an unknown address");
            return Err(ConfigError {
                code: "wrong_deployment",
                message: format!(
                    "The {what} in {} was saved for {source}, not {destination} (UPLINK_URL), so it isn't sent there. Sign in to {destination} with `uplink login --url {destination}` (it replaces the saved one), set UPLINK_AGENT_KEY to a key for it, or unset UPLINK_URL.",
                    path.display()
                ),
            });
        }
    }
    Ok(RoomCredentials { url, key })
}
