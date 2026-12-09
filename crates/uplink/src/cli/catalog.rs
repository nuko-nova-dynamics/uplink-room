//! One command per Room API function, made from the deployment's catalog.

use std::collections::HashSet;

use serde_json::{Map, Value};

use super::Failure;
use super::command::{Action, Command};
use super::values::{apply_pairs, args_object, coerce, first_sentence, kebab};

/// Flags every function command has, so no property's flag may take their names.
const RESERVED_FLAGS: [&str; 4] = ["json", "help", "args", "stdin"];

pub struct RoomFunction {
    pub name: String,
    pub scope: String,
    pub description: String,
    pub realm: Option<String>,
    pub properties: Map<String, Value>,
    pub required: Vec<String>,
}

impl RoomFunction {
    pub fn from_catalog(value: &Value) -> Option<Self> {
        let text = |key: &str| value[key].as_str().map(str::to_owned);
        let schema = &value["inputSchema"];
        Some(Self {
            name: text("name")?,
            scope: text("scope").unwrap_or_default(),
            description: text("description").unwrap_or_default(),
            realm: text("realm"),
            properties: schema["properties"]
                .as_object()
                .cloned()
                .unwrap_or_default(),
            required: schema["required"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
        })
    }

    /// Required properties, less the team, which a key or a single team supplies.
    fn required_here(&self) -> impl Iterator<Item = &str> {
        self.required
            .iter()
            .map(String::as_str)
            .filter(|p| *p != "teamId")
    }

    /// How it reads in its module's list: `get [view=mine|person|team] [+2 more]`.
    fn arguments_hint(&self) -> String {
        let required: HashSet<&str> = self.required_here().collect();
        let mut parts = Vec::new();
        let mut more = 0;
        for (name, schema) in &self.properties {
            if name == "teamId" {
                continue;
            }
            let values: Option<Vec<String>> = schema["enum"].as_array().map(|values| {
                values
                    .iter()
                    .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned))
                    .collect()
            });
            let few = values
                .as_ref()
                .filter(|v| v.len() <= 6)
                .map(|v| v.join("|"));
            let id_like = name.ends_with("Id")
                && schema["description"]
                    .as_str()
                    .is_some_and(|d| d.starts_with('A'));
            let value = few
                .clone()
                .unwrap_or_else(|| if id_like { "ID".into() } else { "…".into() });
            if required.contains(name.as_str()) {
                parts.push(format!("{name}={value}"));
            } else if few.is_some() {
                parts.push(format!("[{name}={value}]"));
            } else {
                more += 1;
            }
        }
        if more > 0 {
            parts.push(format!("[+{more} more]"));
        }
        parts.join(" ")
    }
}

/// Scopes the caller's key lacks, and who can add them, so help can say so.
#[derive(Default)]
pub struct Lacks {
    pub scopes: HashSet<String>,
    pub added_by: Option<String>,
}

/// Adds a command for each function, grouped by module: `tasks.create` is `uplink tasks create`.
/// Functions under a built-in command's name, and those a joined run calls with its own token,
/// are left out.
pub fn add_function_commands(
    program: &mut Command,
    functions: Vec<RoomFunction>,
    builtins: &[&str],
    lacks: &Lacks,
) {
    for function in functions {
        let mut segments: Vec<&str> = function.name.split('.').collect();
        let Some(leaf) = segments.pop().map(str::to_owned) else {
            continue;
        };
        if segments.is_empty()
            || builtins.contains(&segments[0])
            || function.realm.as_deref() == Some("run")
        {
            continue;
        }
        let mut parent = &mut *program;
        for (depth, segment) in segments.iter().enumerate() {
            if parent.subcommand(segment).is_none() {
                let path = segments[..=depth].join(".");
                let mut group = Command::new(*segment, format!("Room API: {path}"), Action::Group);
                if path == "inbox" {
                    group.after = Some(
                        "uplink inbox, with no function: the new messages for a session that joined the room with uplink join."
                            .into(),
                    );
                }
                parent.commands.push(group);
            }
            parent = parent.subcommand(segment).expect("just added");
        }
        let listed = parent
            .commands
            .iter()
            .filter(|c| matches!(c.action, Action::Function(_)))
            .map(|c| c.name.as_str());
        let leaves: Vec<&str> = listed.chain([leaf.as_str()]).collect();
        parent.description = format!("Room API: {}", leaves.join(", "));
        let command = function_command(function, &leaf, lacks);
        parent.commands.push(command);
    }
}

fn function_command(function: RoomFunction, leaf: &str, lacks: &Lacks) -> Command {
    let lacked = lacks.scopes.contains(&function.scope);
    let summary = format!(
        "{}{}",
        if lacked {
            format!("[your key lacks {}] ", function.scope)
        } else {
            String::new()
        },
        first_sentence(&function.description)
    );
    let description = match function.realm.as_deref() {
        Some("account") => format!(
            "{} (account: for a person signed in with uplink login, in no team)",
            function.description
        ),
        Some("pair") => format!(
            "{} (Pairs: for a person signed in with uplink login, or an agent key with the pairs.join scope)",
            function.description
        ),
        _ => {
            let who = match (&lacks.added_by, lacked) {
                (Some(name), true) => format!(", and {name}, who added you, can add it"),
                _ => String::new(),
            };
            let lack = if lacked {
                format!("; your key lacks it{who}")
            } else {
                String::new()
            };
            format!("{} (scope: {}{lack})", function.description, function.scope)
        }
    };
    let required: HashSet<&str> = function.required_here().collect();
    let mut command = Command::new(leaf, description, Action::Group)
        .arg("pairs", false, true, "arguments as key=value pairs, as with `uplink call`; flags override them")
        .opt("args", Some("json"), "arguments as a JSON object; key=value pairs and flags override it")
        .opt(
            "stdin",
            Some("argument"),
            "read this argument's value from standard input, such as a message body: --stdin body <<'EOF'",
        );
    for (property, schema) in &function.properties {
        let flag = kebab(property);
        if RESERVED_FLAGS.contains(&flag.as_str()) {
            continue;
        }
        let choices: Option<Vec<&str>> = schema["enum"]
            .as_array()
            .and_then(|v| v.iter().map(Value::as_str).collect());
        let help = [
            if required.contains(property.as_str()) {
                "(required)".to_owned()
            } else {
                String::new()
            },
            schema["description"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            choices
                .map(|c| format!("One of: {}.", c.join(", ")))
                .unwrap_or_default(),
        ]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
        if schema["type"] == "boolean" {
            // The negation comes first, as the TypeScript tool lists it.
            let negation = format!("Set {property} to false");
            command = command
                .opt(&format!("no-{flag}"), None, negation)
                .opt(&flag, None, help);
        } else {
            command = command.opt(&flag, Some("value"), help);
        }
    }
    command.term = Some(
        format!("{leaf} {}", function.arguments_hint())
            .trim_end()
            .to_owned(),
    );
    command.summary = Some(summary);
    command.action = Action::Function(Box::new(function));
    command
}

/// The arguments a function command was given: `--args`, then pairs, then `--stdin`, then flags.
pub fn function_args(
    function: &RoomFunction,
    parsed: &super::command::Parsed<'_>,
    read_stdin: impl FnOnce() -> Result<String, Failure>,
) -> Result<Map<String, Value>, Failure> {
    let mut args = args_object(parsed.value("args"))?;
    apply_pairs(&mut args, &parsed.positionals, &function.properties)?;
    if let Some(name) = parsed.value("stdin") {
        let Some(schema) = function.properties.get(name) else {
            let names: Vec<&str> = function
                .properties
                .keys()
                .map(String::as_str)
                .filter(|p| *p != "teamId")
                .collect();
            return Err(Failure::new(
                "usage",
                format!(
                    "--stdin names an argument {} takes, such as {}.",
                    function.name,
                    names.join(", ")
                ),
            ));
        };
        let text = read_stdin()?;
        let text = text
            .strip_suffix('\n')
            .map_or(text.as_str(), |t| t.strip_suffix('\r').unwrap_or(t));
        let value = coerce(schema, text)
            .map_err(|message| Failure::new("usage", format!("{name}: {message}")))?;
        args.insert(name.into(), value);
    }
    for (property, schema) in &function.properties {
        let flag = kebab(property);
        if RESERVED_FLAGS.contains(&flag.as_str()) {
            continue;
        }
        if schema["type"] == "boolean" {
            if parsed.flag(&flag) {
                args.insert(property.clone(), Value::Bool(true));
            }
            if parsed.flag(&format!("no-{flag}")) {
                args.insert(property.clone(), Value::Bool(false));
            }
        } else if let Some(raw) = parsed.value(&flag) {
            let value = coerce(schema, raw)
                .map_err(|message| Failure::new("usage", format!("--{flag}: {message}")))?;
            args.insert(property.clone(), value);
        }
    }
    let missing: Vec<String> = function
        .required_here()
        .filter(|p| !args.contains_key(*p))
        .map(|p| format!("--{} (or {p}=...)", kebab(p)))
        .collect();
    if !missing.is_empty() {
        return Err(Failure::new(
            "usage",
            format!(
                "Missing required: {}. Run with --help for every flag.",
                missing.join(", ")
            ),
        ));
    }
    Ok(args)
}
