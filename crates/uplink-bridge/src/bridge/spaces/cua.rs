//! What the bridge needs from Cua on its machine (spec #6, ADR 0009), through Cua's MIT `cua` CLI
//! as checked against `cua` 0.10.0 (packages/bridge/src/spaces/host.ts):
//!  - `cua spaces ls --json --no-size` lists the registered Spaces (`{"spaces": [...]}`);
//!  - `cua sb ls --local --json --no-size` gives each local Space's `state`, which `spaces ls`
//!    leaves empty for a stopped local container;
//!  - `cua sb info <id> --json` gives a local Space's `cua-spacesd` address (`endpoints.env`);
//!  - Cua's own credential store, `$CUA_HOME/spaces-credentials.json`, holds each Space's token;
//!  - `cua spacesd call <url> <Service/Method> <proto3 JSON>` calls `cua-spacesd`, with the token in
//!    `CUA_ENV_TOKEN`, never in the arguments, where other processes could read it.

use std::collections::HashMap;
use std::env;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::time::timeout;

use crate::limits::js_number;

/// How long one `cua` call may take, and how much it may print (host.ts).
const CALL_WAIT: Duration = Duration::from_secs(15);
const MOST_OUTPUT: u64 = 8 * 1024 * 1024;
/// Screenshots are at most this long as base64, so a result fits one room message (host.ts).
const SCREENSHOT_MOST: usize = 700_000;
/// The JPEG quality and largest side tried in turn until a screenshot fits.
const SCREENSHOT_TRIES: [(u32, u32); 3] = [(70, 1280), (50, 960), (40, 640)];

/// Whether a Space runs, or Cua stopped or suspended it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Power {
    Running,
    Stopped,
    Suspended,
}

impl Power {
    /// Cua records "stopped" or "suspended"; anything else, empty included, is a running Space
    /// (one added by address has no recorded state).
    fn of(recorded: &str) -> Self {
        match recorded {
            "stopped" => Self::Stopped,
            "suspended" => Self::Suspended,
            _ => Self::Running,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Stopped => "stopped",
            Self::Suspended => "suspended",
        }
    }
}

/// A Space Cua has on this machine.
#[derive(Clone, PartialEq)]
pub struct Found {
    /// Cua's id: `local:<name>` or `direct:<host:port>`.
    pub space_ref: String,
    pub name: String,
    pub os: Option<String>,
    pub kind: Option<String>,
    pub state: Power,
}

impl Found {
    /// As `spaces_found` lists it.
    pub fn json(&self) -> Value {
        let mut found = json!({ "spaceRef": self.space_ref, "name": self.name });
        if let Some(os) = &self.os {
            found["os"] = os.as_str().into();
        }
        if let Some(kind) = &self.kind {
            found["kind"] = kind.as_str().into();
        }
        found["state"] = self.state.name().into();
        found
    }
}

/// How to reach a Space's `cua-spacesd`: its base URL and its token, which grants full control.
#[derive(Clone)]
pub struct Endpoint {
    pub url: String,
    pub token: String,
}

pub struct Ticket {
    pub ticket: String,
    /// Milliseconds since the epoch.
    pub expires_at: f64,
    /// `/viewer/`, relative to the `cua-spacesd` base URL.
    pub viewer_path: String,
}

/// Why a Space couldn't be shared or used. `reason` is what the room hears: `unreachable`,
/// `invalid_action` or `cua_failed`.
#[derive(Debug)]
pub struct SpaceError {
    pub reason: &'static str,
    pub message: String,
}

fn failed(message: impl Into<String>) -> SpaceError {
    SpaceError {
        reason: "cua_failed",
        message: message.into(),
    }
}

fn unreachable(message: impl Into<String>) -> SpaceError {
    SpaceError {
        reason: "unreachable",
        message: message.into(),
    }
}

fn invalid(message: impl Into<String>) -> SpaceError {
    SpaceError {
        reason: "invalid_action",
        message: message.into(),
    }
}

/// Cua's CLI on this machine.
pub struct Cua {
    program: PathBuf,
}

impl Cua {
    /// `UPLINK_CUA`, else `cua` on PATH, else `~/.local/bin/cua`, where Cua's installer puts it and
    /// which an app's PATH often lacks. None when Cua isn't on this machine.
    pub fn find() -> Option<Self> {
        let program = match env::var_os("UPLINK_CUA").filter(|chosen| !chosen.is_empty()) {
            Some(chosen) => PathBuf::from(chosen),
            None => crate::shell::on_path("cua").map(PathBuf::from).or_else(|| {
                let name = if cfg!(windows) { "cua.exe" } else { "cua" };
                let installed = env::home_dir()?.join(".local").join("bin").join(name);
                installed.is_file().then_some(installed)
            })?,
        };
        Some(Self { program })
    }

    fn home() -> PathBuf {
        match env::var_os("CUA_HOME").filter(|home| !home.is_empty()) {
            Some(home) => home.into(),
            None => env::home_dir().unwrap_or_default().join(".cua"),
        }
    }

    /// Runs `cua` and reads its JSON answer. `token` goes in `CUA_ENV_TOKEN`.
    async fn run(&self, args: &[&str], token: Option<&str>) -> Result<Value, SpaceError> {
        let mut command = Command::new(&self.program);
        command
            .args(args)
            .env("DO_NOT_TRACK", "1")
            .env("CUA_TELEMETRY", "0")
            .env_remove("CUA_ENV_TOKEN")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(token) = token {
            command.env("CUA_ENV_TOKEN", token);
        }
        let mut child = command
            .spawn()
            .map_err(|e| failed(format!("cua could not run: {e}")))?;
        let mut out = child.stdout.take().expect("piped");
        let mut err = child.stderr.take().expect("piped");
        let answered = async move {
            let (mut output, mut errors) = (Vec::new(), Vec::new());
            let mut limited = (&mut out).take(MOST_OUTPUT + 1);
            let (read, _) = tokio::join!(
                limited.read_to_end(&mut output),
                err.read_to_end(&mut errors)
            );
            read.map_err(|e| failed(format!("Could not read cua's answer: {e}")))?;
            if output.len() as u64 > MOST_OUTPUT {
                return Err(failed("cua printed too much."));
            }
            let status = child
                .wait()
                .await
                .map_err(|e| failed(format!("cua failed: {e}")))?;
            if !status.success() {
                let said = String::from_utf8_lossy(&errors);
                let last = said.trim().lines().last().unwrap_or_default().to_owned();
                return Err(failed(match last.is_empty() {
                    true => format!("cua exited with {}", status.code().unwrap_or(-1)),
                    false => last,
                }));
            }
            serde_json::from_slice(&output)
                .map_err(|_| failed("cua printed something that isn't JSON."))
        };
        timeout(CALL_WAIT, answered)
            .await
            .unwrap_or_else(|_| Err(failed("cua took too long to answer.")))
    }

    /// The local and direct Spaces Cua has registered here; others (a relay to someone else's
    /// machine) aren't this machine's to share.
    pub async fn list(&self) -> Result<Vec<Found>, SpaceError> {
        let listed = self
            .run(&["spaces", "ls", "--json", "--no-size"], None)
            .await?;
        let text = |space: &Value, field: &str| {
            space[field]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        let spaces: Vec<&Value> = listed["spaces"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|s| {
                s["id"]
                    .as_str()
                    .is_some_and(|id| id.starts_with("local:") || id.starts_with("direct:"))
            })
            .collect();
        let local = if spaces.iter().any(|s| s["id"].as_str().is_some_and(|id| id.starts_with("local:"))) {
            self.local_states().await.unwrap_or_default()
        } else {
            HashMap::new()
        };
        Ok(spaces
            .into_iter()
            .map(|s| {
                let id = s["id"].as_str().expect("filtered above").to_owned();
                let recorded = text(s, "power_state")
                    .or_else(|| text(s, "powerState"))
                    .or_else(|| local.get(&id).cloned());
                Found {
                    name: text(s, "display_name")
                        .or_else(|| text(s, "name"))
                        .unwrap_or_else(|| id.clone()),
                    os: text(s, "os"),
                    kind: text(s, "kind"),
                    state: Power::of(recorded.as_deref().unwrap_or_default()),
                    space_ref: id,
                }
            })
            .collect())
    }

    /// Each local Space's state, which `spaces ls` leaves empty for a stopped container.
    async fn local_states(&self) -> Result<HashMap<String, String>, SpaceError> {
        let sandboxes = self
            .run(&["sb", "ls", "--local", "--json", "--no-size"], None)
            .await?;
        Ok(sandboxes
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| Some((s["id"].as_str()?.into(), s["state"].as_str()?.into())))
            .collect())
    }

    pub async fn connect(&self, space_ref: &str) -> Result<Endpoint, SpaceError> {
        let file = Self::home().join("spaces-credentials.json");
        let credentials: Value = std::fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .ok_or_else(|| unreachable("Cua keeps no credentials for Spaces on this machine."))?;
        let credential = &credentials[space_ref];
        let Some(token) = credential["token"].as_str().filter(|t| !t.is_empty()) else {
            return Err(unreachable(format!("Cua keeps no token for {space_ref}.")));
        };
        let url = match credential["url"].as_str().filter(|u| !u.is_empty()) {
            Some(url) => Some(url.to_owned()),
            None => {
                let info = self.run(&["sb", "info", space_ref, "--json"], None).await?;
                info["endpoints"]["env"].as_str().map(str::to_owned)
            }
        };
        let url = url
            .filter(|u| !u.is_empty())
            .ok_or_else(|| unreachable(format!("Cua has no address for {space_ref}.")))?;
        Ok(Endpoint {
            url: url.strip_suffix('/').unwrap_or(&url).to_owned(),
            token: token.into(),
        })
    }

    async fn call(&self, at: &Endpoint, method: &str, body: &Value) -> Result<Value, SpaceError> {
        let body = body.to_string();
        self.run(&["spacesd", "call", &at.url, method, &body], Some(&at.token))
            .await
    }

    /// A Cua viewer ticket for a person: view-only unless `interactive`.
    pub async fn viewer_ticket(
        &self,
        at: &Endpoint,
        interactive: bool,
        (id, name): (&str, &str),
        ttl_seconds: u64,
    ) -> Result<Ticket, SpaceError> {
        let policy = if interactive {
            "SESSION_POLICY_ALLOW_ACTIVATION"
        } else {
            "SESSION_POLICY_VIEW_ONLY"
        };
        let body = json!({
            "ttl": format!("{ttl_seconds}s"),
            "policy": policy,
            "clipboard": interactive,
            "principal": { "id": id, "displayName": name, "kind": "PRINCIPAL_KIND_HUMAN" },
        });
        let answer = self
            .call(at, "SystemService/CreateViewerTicket", &body)
            .await?;
        let ticket = answer["ticket"]
            .as_str()
            .filter(|t| !t.is_empty())
            .ok_or_else(|| failed("cua-spacesd returned no viewer ticket."))?;
        let expires_at = answer["expiresAt"]
            .as_str()
            .and_then(|at| at.parse::<jiff::Timestamp>().ok())
            .map_or_else(
                || now_ms() + ttl_seconds as f64 * 1000.0,
                |at| at.as_millisecond() as f64,
            );
        let viewer = answer["viewerPath"].as_str().unwrap_or("/viewer/");
        Ok(Ticket {
            ticket: ticket.into(),
            expires_at,
            viewer_path: viewer.split('#').next().unwrap_or_default().into(),
        })
    }

    /// Runs a Space action with the Space's own token. A screenshot answers what it shows.
    pub async fn act(&self, at: &Endpoint, action: &Value) -> Result<Option<Value>, SpaceError> {
        if action["kind"] != "screenshot" {
            let (method, body) = action_call(action)?;
            self.call(at, method, &body).await?;
            return Ok(None);
        }
        for (quality, largest) in SCREENSHOT_TRIES {
            let body =
                json!({ "format": "IMAGE_FORMAT_JPEG", "quality": quality, "maxDimension": largest });
            let shot = self.call(at, "ComputerService/Screenshot", &body).await?;
            let Some(image) = shot["image"].as_str().filter(|i| !i.is_empty()) else {
                return Err(failed("cua-spacesd returned no image."));
            };
            if image.len() > SCREENSHOT_MOST {
                continue;
            }
            let side = |field: &str| js_number(shot["imageSize"][field].as_f64().unwrap_or(0.0));
            let mut screenshot = json!({ "image": image, "format": "jpeg",
                "width": side("width"), "height": side("height") });
            if let Some(id) = shot["screenshotId"].as_str().filter(|id| !id.is_empty()) {
                screenshot["screenshotId"] = id.into();
            }
            return Ok(Some(screenshot));
        }
        Err(failed("The screenshot is too large to send."))
    }
}

pub fn now_ms() -> f64 {
    jiff::Timestamp::now().as_millisecond() as f64
}

/// The names a key may be given by, and Cua's name for it.
fn named_key(key: &str) -> Option<&'static str> {
    Some(match key.to_lowercase().as_str() {
        "enter" | "return" => "KEY_ENTER",
        "tab" => "KEY_TAB",
        "space" => "KEY_SPACE",
        "backspace" => "KEY_BACKSPACE",
        "delete" => "KEY_DELETE",
        "escape" | "esc" => "KEY_ESCAPE",
        "home" => "KEY_HOME",
        "end" => "KEY_END",
        "pageup" => "KEY_PAGE_UP",
        "pagedown" => "KEY_PAGE_DOWN",
        "up" => "KEY_ARROW_UP",
        "down" => "KEY_ARROW_DOWN",
        "left" => "KEY_ARROW_LEFT",
        "right" => "KEY_ARROW_RIGHT",
        "shift" => "KEY_SHIFT",
        "ctrl" | "control" => "KEY_CONTROL",
        "alt" | "option" => "KEY_ALT",
        "meta" | "cmd" | "command" | "super" | "win" => "KEY_META",
        _ => return None,
    })
}

const MODIFIERS: [&str; 4] = ["KEY_SHIFT", "KEY_CONTROL", "KEY_ALT", "KEY_META"];

fn key_input(key: &str) -> Result<Value, SpaceError> {
    if let Some(named) = named_key(key) {
        return Ok(json!({ "named": named }));
    }
    let mut chars = key.chars();
    match (chars.next(), chars.next()) {
        (Some(_), None) => Ok(json!({ "character": key })),
        _ => Err(invalid(format!("Unknown key {key}."))),
    }
}

/// Where a point is measured: in the screenshot it names, or on the screen.
fn target(action: &Value) -> Value {
    match action["screenshotId"].as_str() {
        Some(id) if !id.is_empty() => {
            json!({ "space": "COORDINATE_SPACE_SCREENSHOT", "screenshotId": id })
        }
        _ => json!({ "space": "COORDINATE_SPACE_SCREEN" }),
    }
}

fn number(action: &Value, field: &str) -> Result<Value, SpaceError> {
    action[field]
        .as_f64()
        .map(js_number)
        .ok_or_else(|| invalid(format!("The action has no {field}.")))
}

/// The `cua.env.v1` call for a Space action that isn't a screenshot.
fn action_call(action: &Value) -> Result<(&'static str, Value), SpaceError> {
    let point = || -> Result<Value, SpaceError> {
        Ok(json!({ "x": number(action, "x")?, "y": number(action, "y")? }))
    };
    Ok(match action["kind"].as_str().unwrap_or_default() {
        "click" => {
            let button = match action["button"].as_str().unwrap_or("left") {
                "left" => "MOUSE_BUTTON_LEFT",
                "right" => "MOUSE_BUTTON_RIGHT",
                "middle" => "MOUSE_BUTTON_MIDDLE",
                other => return Err(invalid(format!("Unknown button {other}."))),
            };
            let mut click = json!({ "position": point()?, "button": button });
            if let Some(count) = action["count"].as_f64().filter(|&n| n != 0.0) {
                click["count"] = js_number(count);
            }
            ("ComputerService/Pointer", json!({ "target": target(action), "click": click }))
        }
        "move" => (
            "ComputerService/Pointer",
            json!({ "target": target(action), "move": { "position": point()? } }),
        ),
        "scroll" => {
            let mut scroll = Map::new();
            if action["x"].is_number() && action["y"].is_number() {
                scroll.insert("position".into(), point()?);
            }
            scroll.insert("deltaX".into(), number(action, "dx")?);
            scroll.insert("deltaY".into(), number(action, "dy")?);
            scroll.insert("unit".into(), "SCROLL_UNIT_LINE".into());
            ("ComputerService/Pointer", json!({ "target": target(action), "scroll": scroll }))
        }
        "type" => {
            let text = action["text"]
                .as_str()
                .ok_or_else(|| invalid("The action has no text."))?;
            ("ComputerService/Keyboard", json!({ "type": { "text": text } }))
        }
        "key" => {
            let names = action["keys"]
                .as_array()
                .filter(|keys| !keys.is_empty())
                .ok_or_else(|| invalid("The action has no keys."))?;
            let keys = names
                .iter()
                .map(|key| key_input(key.as_str().unwrap_or_default()))
                .collect::<Result<Vec<_>, _>>()?;
            let (last, held) = keys.split_last().expect("not empty");
            fn modifier(key: &Value) -> Option<&str> {
                key["named"].as_str().filter(|k| MODIFIERS.contains(k))
            }
            let body = if held.is_empty() {
                json!({ "press": { "key": last } })
            } else if held.iter().all(|key| modifier(key).is_some()) {
                // Modifiers held around one key is a press; anything else is a chord in press order.
                let modifiers: Vec<&str> = held.iter().filter_map(modifier).collect();
                json!({ "press": { "key": last, "modifiers": modifiers } })
            } else {
                json!({ "hotkey": { "keys": keys } })
            };
            ("ComputerService/Keyboard", body)
        }
        other => return Err(invalid(format!("Unknown Space action {other}."))),
    })
}
