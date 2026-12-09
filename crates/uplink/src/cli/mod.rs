//! `uplink`: do anything in Uplink Room from a shell, through the Room API.
//!
//! Built-in commands (sign-in, the function list, `call`) live here; every other command is a
//! Room API function, made from the deployment's catalog when the tool starts (catalog.rs).

mod account;
mod attachments;
mod catalog;
mod command;
mod joined;
mod messaging;
mod event_state;
mod remote_events;
mod room_events;
mod runs;
mod setup;
mod sign_in;
mod values;
mod webhooks;

use std::fmt;
use std::io::Write;

use serde_json::{Map, Value};
use uplink_core::room::{RoomApiError, RoomClient};
use uplink_core::sign_in::{ConfigError, room_credentials};

use catalog::{Lacks, RoomFunction, add_function_commands, function_args};
use command::{Action, Command, Parsed, parse, wants_json};
use values::{apply_pairs, args_object};

/// The room a packaged build talks to, set at build time. A source build has none.
pub const BUILT_IN_URL: Option<&str> = option_env!("UPLINK_BUILT_IN_URL");

const GUIDE: &str = include_str!("guide.txt");

const DESCRIPTION: &str = "Do anything in Uplink Room from a shell, through the Room API.";

/// Built-in command names. A Room API module with one of these names gets no commands, so a
/// built-in never changes meaning when the catalog grows.
const BUILTINS: &[&str] = &[
    "login",
    "logout",
    "whoami",
    "functions",
    "call",
    "guide",
    "help",
    "upload",
    "run-in-terminal",
    "wait-for-terminal",
    "wait-for-runs",
    "wait",
    "tail",
    "listen",
    "events",
    "bridge-board",
    "webhook-receiver",
    "wait-for-named-runs",
    "join",
    "pair",
    "leave",
    "open",
    "close",
    "say",
    "reply",
    "download",
    "hook",
    "joined-keeper",
    "skills",
    "mcp",
];

/// Built-in commands of the TypeScript tool that this one doesn't have yet.
const NOT_YET: &[&str] = &["bridge-board"];

/// Why a command failed: a code a script can test, and a message for a person.
#[derive(Debug)]
pub struct Failure {
    pub code: String,
    pub message: String,
}

impl Failure {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl From<RoomApiError> for Failure {
    fn from(error: RoomApiError) -> Self {
        Self {
            code: error.code,
            message: error.message,
        }
    }
}

impl From<ConfigError> for Failure {
    fn from(error: ConfigError) -> Self {
        Self {
            code: error.code.into(),
            message: error.to_string(),
        }
    }
}

fn out(text: &str) {
    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(text.as_bytes());
    let _ = stdout.flush();
}

fn err(text: &str) {
    let _ = std::io::stderr().lock().write_all(text.as_bytes());
}

/// Runs the tool with `args` (without the program's own path) and returns the exit code.
pub async fn run(args: Vec<String>) -> i32 {
    let json = wants_json(&args);
    match run_inner(&args).await {
        Ok(()) => 0,
        Err(Exit::Code(code)) => code,
        Err(Exit::Failed(failure)) => {
            if json {
                let error = serde_json::json!({ "ok": false, "error": { "code": failure.code, "message": failure.message } });
                err(&format!("{error}\n"));
            } else {
                err(&format!("{failure}\n"));
            }
            1
        }
    }
}

enum Exit {
    /// Already explained on standard error.
    Code(i32),
    Failed(Failure),
}

impl From<Failure> for Exit {
    fn from(failure: Failure) -> Self {
        Self::Failed(failure)
    }
}

fn program() -> Command {
    let mut program =
        Command::new("uplink", DESCRIPTION, Action::Group).opt("json", None, "print raw JSON");
    // A blank line after the guide, as the TypeScript tool prints it.
    program.after = Some(format!("{}\n", GUIDE.trim_end()));
    program.commands = vec![
        Command::new(
            "guide",
            "Where an agent starts: the functions most work needs, and how they fit together",
            Action::Guide,
        ),
        account::login_command(),
        account::logout_command(),
        Command::new(
            "whoami",
            "Who the saved sign-in or agent key acts as, and in which teams",
            Action::Whoami,
        ),
        Command::new(
            "functions",
            "List the Room API functions: name, kind, scope and description",
            Action::Functions,
        ),
        Command::new(
            "call",
            "Call any Room API function: uplink call tasks.create title='Fix login'",
            Action::Call,
        )
        .arg("fn", true, false, "")
        .arg("pairs", false, true, "")
        .opt(
            "args",
            Some("json"),
            "arguments as a JSON object; key=value pairs override it",
        ),
    ];
    program.commands.extend(messaging::commands());
    program.commands.extend(runs::commands());
    program.commands.extend(room_events::commands());
    program.commands.extend(remote_events::commands());
    program.commands.extend(webhooks::commands());
    program.commands.extend(setup::commands());
    program.commands.push(joined::hook::command());
    program.commands.push(joined::keeper::command());
    program
}

async fn run_inner(args: &[String]) -> Result<(), Exit> {
    let json = wants_json(args);
    let first = args
        .iter()
        .find(|a| !a.starts_with('-'))
        .map(String::as_str);
    if let Some(name) = first.filter(|f| NOT_YET.contains(f)) {
        return Err(Failure::new(
            "not_yet",
            format!(
                "`uplink {name}` isn't in the Rust uplink yet. The TypeScript uplink still has it."
            ),
        )
        .into());
    }
    // `uplink inbox` alone is a joined session's own inbox; `uplink inbox get` is a function.
    let words = args.iter().filter(|a| !a.starts_with('-')).count();
    let help = args.iter().any(|a| a == "-h" || a == "--help");
    if first == Some("inbox") && words == 1 && !help {
        return Ok(messaging::inbox(json).await?);
    }
    let mut program = program();

    // One command per Room API function. It needs the catalog, so skip it for built-ins, and
    // for help, ignore a catalog that can't be reached.
    let wants_catalog = first.is_none_or(|f| f == "help" || !BUILTINS.contains(&f));
    let catalog_required = first.is_some_and(|f| f != "help");
    let wants_help =
        first.is_none_or(|f| f == "help") || args.iter().any(|a| a == "-h" || a == "--help");
    if wants_catalog {
        match load_catalog(wants_help).await {
            Ok((functions, lacks)) => {
                add_function_commands(&mut program, functions, BUILTINS, &lacks)
            }
            Err(failure) if catalog_required => return Err(failure.into()),
            Err(_) => {}
        }
    }

    let parsed = match parse(&program, args) {
        Ok(parsed) => parsed,
        Err(error) if json => {
            return Err(Failure::new("usage", error.message.trim_start_matches("error: ")).into());
        }
        Err(error) => {
            err(&format!("{}\n\n{}", error.message, error.help));
            return Err(Exit::Code(1));
        }
    };
    if parsed.help {
        out(&parsed.command().help(&parsed.path()));
        return Ok(());
    }
    match &parsed.command().action {
        Action::Group => {
            err(&parsed.command().help(&parsed.path()));
            Err(Exit::Code(1))
        }
        Action::Guide => {
            out(&format!("{}\n", GUIDE.trim_end()));
            Ok(())
        }
        Action::Login => Ok(account::login(&parsed).await?),
        Action::Logout => Ok(account::logout(&parsed).await?),
        Action::Whoami => Ok(whoami(json).await?),
        Action::Functions => Ok(functions(json).await?),
        Action::Call => Ok(call(&parsed).await?),
        Action::Function(function) => Ok(call_function(function, &parsed).await?),
        Action::Messaging(which) => Ok(messaging::run(*which, &parsed).await?),
        Action::Native(run) => Ok(run(&parsed).await?),
        Action::Hook => match joined::hook::run(&parsed).await? {
            0 => Ok(()),
            code => Err(Exit::Code(code)),
        },
    }
}

/// The catalog's functions, and for help, the scopes the caller's key lacks.
async fn load_catalog(wants_help: bool) -> Result<(Vec<RoomFunction>, Lacks), Failure> {
    let client = make_client()?;
    let me = async {
        if wants_help {
            client.call("members.me", Map::new()).await.ok()
        } else {
            None
        }
    };
    let (catalog, me) = tokio::join!(client.functions(), me);
    let functions = catalog?["functions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(RoomFunction::from_catalog)
        .collect();
    let lacks = me.map_or_else(Lacks::default, |me| Lacks {
        scopes: me["lacksScopes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        added_by: me["addedBy"]["name"].as_str().map(str::to_owned),
    });
    Ok((functions, lacks))
}

fn make_client() -> Result<RoomClient, Failure> {
    let (url, key) = credentials()?;
    Ok(RoomClient::new(&url, &key)?)
}

/// The room's address and the key to call it with: the environment's, else the saved ones.
fn credentials() -> Result<(String, String), Failure> {
    let credentials = room_credentials(BUILT_IN_URL)?;
    let (Some(url), Some(key)) = (credentials.url, credentials.key) else {
        let message = if BUILT_IN_URL.is_some() {
            "Not signed in. Run `uplink login` to sign in as yourself, or `uplink login --key <agent key>` for an agent, or set UPLINK_AGENT_KEY."
        } else {
            "Not signed in. Run `uplink login --url <site url>` to sign in as yourself, or `uplink login --url <site url> --key <agent key>` for an agent, or set UPLINK_URL and UPLINK_AGENT_KEY."
        };
        return Err(Failure::new("not_configured", message));
    };
    Ok((url, key))
}

/// A result as the tool prints it: JSON with --json, else text as itself, nothing as "ok", and
/// anything else as indented JSON.
fn render(result: &Value, json: bool) -> String {
    match result {
        _ if json => format!("{result}\n"),
        Value::String(text) => format!("{text}\n"),
        Value::Null => "ok\n".into(),
        other => format!(
            "{}\n",
            serde_json::to_string_pretty(other).unwrap_or_default()
        ),
    }
}

async fn call(parsed: &Parsed<'_>) -> Result<(), Failure> {
    let (name, pairs) = parsed.positionals.split_first().expect("fn is required");
    let mut args = args_object(parsed.value("args"))?;
    let client = make_client()?;
    if !pairs.is_empty() {
        // The catalog says which values are strings and which are numbers; without it, guess.
        let properties = client
            .functions()
            .await
            .ok()
            .and_then(|catalog| {
                catalog["functions"]
                    .as_array()?
                    .iter()
                    .find(|f| f["name"] == name.as_str())
                    .cloned()
            })
            .and_then(|f| f["inputSchema"]["properties"].as_object().cloned())
            .unwrap_or_default();
        apply_pairs(&mut args, pairs, &properties)?;
    }
    let result = client.call(name, args).await?;
    out(&render(&result, parsed.json));
    Ok(())
}

async fn call_function(function: &RoomFunction, parsed: &Parsed<'_>) -> Result<(), Failure> {
    let args = function_args(function, parsed, || {
        std::io::read_to_string(std::io::stdin())
            .map_err(|e| Failure::new("usage", format!("Could not read standard input: {e}")))
    })?;
    let result = make_client()?.call(&function.name, args).await?;
    out(&render(&result, parsed.json));
    Ok(())
}

async fn functions(json: bool) -> Result<(), Failure> {
    let catalog = make_client()?.functions().await?;
    let functions = &catalog["functions"];
    if json {
        out(&format!("{functions}\n"));
        return Ok(());
    }
    let text = |f: &Value, key: &str| f[key].as_str().unwrap_or_default().to_owned();
    let rows: Vec<[String; 4]> = functions
        .as_array()
        .into_iter()
        .flatten()
        .map(|f| {
            [
                text(f, "name"),
                text(f, "kind"),
                text(f, "scope"),
                text(f, "description"),
            ]
        })
        .collect();
    let width = |i: usize| rows.iter().map(|r| r[i].chars().count()).max().unwrap_or(0);
    let widths = [width(0), width(1), width(2)];
    let mut table = String::new();
    for [name, kind, scope, description] in &rows {
        table.push_str(&format!(
            "{name:<w0$}  {kind:<w1$}  {scope:<w2$}  {description}\n",
            w0 = widths[0],
            w1 = widths[1],
            w2 = widths[2]
        ));
    }
    out(&table);
    Ok(())
}

async fn whoami(json: bool) -> Result<(), Failure> {
    let (url, key) = credentials()?;
    let client = RoomClient::new(&url, &key)?;
    // A person's sign-in from `uplink login` acts in their account; an agent key in its team.
    let personal = key.starts_with("urs_");
    let me = client
        .call(
            if personal { "people.me" } else { "members.me" },
            Map::new(),
        )
        .await?;
    if json {
        out(&format!("{me}\n"));
        return Ok(());
    }
    let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    if personal {
        let email = me["email"]
            .as_str()
            .map(|e| format!(" ({e})"))
            .unwrap_or_default();
        let here = match (
            me["signIn"]["name"].as_str(),
            me["signIn"]["expiresAt"].as_f64(),
        ) {
            (Some(name), Some(expires)) => format!(
                ", signed in on this computer as \"{name}\" until {}",
                values::day(expires)
            ),
            _ => String::new(),
        };
        let teams: Vec<String> = me["teams"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|t| {
                format!(
                    "  {} ({}), teamId {}",
                    text(&t["name"]),
                    text(&t["role"]),
                    text(&t["teamId"])
                )
            })
            .collect();
        let teams = if teams.is_empty() {
            "No team yet. Account functions (uplink people ...) work; team functions need an invite to a team.".to_owned()
        } else {
            format!("Teams:\n{}", teams.join("\n"))
        };
        out(&format!("{}{email}{here}.\n{teams}\n", text(&me["name"])));
        return Ok(());
    }
    let what = if me["kind"] == "agent" {
        "an agent"
    } else {
        "a member"
    };
    let added = me["addedBy"]["name"]
        .as_str()
        .map(|n| format!(", added by {n}"))
        .unwrap_or_default();
    let key = me["key"]["name"]
        .as_str()
        .map(|n| format!(" Agent key \"{n}\"."))
        .unwrap_or_default();
    let scopes = me["scopes"]
        .as_array()
        .map(|s| {
            format!(
                " Its scopes: {}.",
                s.iter()
                    .map(|s| text(&s["scope"]))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })
        .unwrap_or_default();
    out(&format!(
        "{}, {what} in {}{added}.{key}{scopes}\n",
        text(&me["name"]),
        text(&me["team"]["name"])
    ));
    Ok(())
}
