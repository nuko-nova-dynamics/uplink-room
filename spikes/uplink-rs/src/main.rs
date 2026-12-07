//! uplink-rs: a throwaway spike of the `uplink` command-line tool in Rust (spikes/uplink-rs/README.md).
//!
//!   uplink-rs whoami
//!   uplink-rs call <fn> [--args '<json>'] [key=value ...]
//!   uplink-rs inbox [--count N] [--team-id ID]     live `inbox.get`, one JSON document per update
//!   uplink-rs watch <fn> [key=value ...] [--count N]
//!   uplink-rs <module> <function> [flags]          built at run time from GET /api/v1/functions
//!
//! Read-only by intent: it can call any function, but the spike was only ever run with queries.

mod config;
mod room;

use std::io::{Read, Write};
use std::process::ExitCode;

use anyhow::{Result, bail};
use clap::{Arg, ArgAction, ArgMatches, Command};
use serde_json::{Map, Value as Json};

use config::{CliError, cli_error};
use room::{RoomApiError, RoomClient, is_cli_sign_in_token};

/// Commands the catalog can't take over (a subset of cli.ts BUILTIN_COMMANDS).
const BUILTIN_COMMANDS: &[&str] = &[
    "login", "logout", "whoami", "functions", "call", "upload", "run-in-terminal", "wait-for-terminal",
    "wait-for-runs", "wait", "tail", "listen", "events", "bridge-board", "webhook-receiver", "wait-for-named-runs",
    "guide", "help", "join", "pair", "leave", "open", "close", "say", "reply", "download", "hook", "joined-keeper",
    "skills", "mcp", "watch",
];
const RESERVED_FLAGS: &[&str] = &["json", "help", "args", "stdin"];

// --- Values (cli.ts coerceValue, guessValue, applyPairs) -------------------

fn coerce_value(schema: &Json, raw: &str) -> Result<Json, String> {
    match schema.get("type").and_then(Json::as_str) {
        Some("string") => Ok(Json::String(raw.into())),
        Some("number" | "integer") => match raw.trim().parse::<f64>() {
            Ok(n) if !raw.trim().is_empty() && n.is_finite() => Ok(number(n)),
            _ => Err(format!("expected a number, got \"{raw}\"")),
        },
        Some("boolean") => match raw {
            "true" => Ok(Json::Bool(true)),
            "false" => Ok(Json::Bool(false)),
            _ => Err(format!("expected true or false, got \"{raw}\"")),
        },
        ty => {
            if let Some(Json::Array(values)) = schema.get("enum") {
                if values.iter().all(Json::is_string) {
                    return Ok(Json::String(raw.into()));
                }
            }
            guess_value(raw, matches!(ty, Some("array" | "object")))
        },
    }
}

fn number(n: f64) -> Json {
    if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 { Json::from(n as i64) } else { Json::from(n) }
}

fn guess_value(raw: &str, json_required: bool) -> Result<Json, String> {
    match serde_json::from_str(raw) {
        Ok(v) => Ok(v),
        Err(_) if json_required => Err(format!("expected JSON, got \"{raw}\"")),
        Err(_) => Ok(Json::String(raw.into())),
    }
}

fn parse_args_json(raw: Option<&String>) -> Result<Map<String, Json>> {
    let Some(raw) = raw else { return Ok(Map::new()) };
    match serde_json::from_str(raw) {
        Ok(Json::Object(map)) => Ok(map),
        _ => Err(cli_error("usage", "--args must be a JSON object.")),
    }
}

fn apply_pairs(args: &mut Map<String, Json>, pairs: &[String], properties: &Map<String, Json>) -> Result<()> {
    for pair in pairs {
        let Some(at) = pair.find('=').filter(|&at| at > 0) else {
            bail!(cli_error(
                "usage",
                format!("Expected key=value or a --flag, got \"{pair}\". Run the command with --help for its flags.")
            ));
        };
        let (key, raw) = (&pair[..at], &pair[at + 1..]);
        let value = match properties.get(key) {
            Some(schema) => coerce_value(schema, raw),
            None => guess_value(raw, false),
        }
        .map_err(|e| cli_error("usage", format!("{key}: {e}")))?;
        args.insert(key.into(), value);
    }
    Ok(())
}

fn input_properties(f: &Json) -> Map<String, Json> {
    f.pointer("/inputSchema/properties").and_then(Json::as_object).cloned().unwrap_or_default()
}

fn required_properties(f: &Json) -> Vec<String> {
    f.pointer("/inputSchema/required")
        .and_then(Json::as_array)
        .map(|r| r.iter().filter_map(Json::as_str).filter(|p| *p != "teamId").map(str::to_owned).collect())
        .unwrap_or_default()
}

fn kebab(name: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = name.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        if c.is_ascii_uppercase() && i > 0 && (chars[i - 1].is_ascii_lowercase() || chars[i - 1].is_ascii_digit()) {
            out.push('-');
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

/// cli.ts firstSentence: the first sentence, at most 140 characters.
fn first_sentence(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut end = chars.len();
    for i in 0..chars.len() {
        if matches!(chars[i], '.' | '!' | '?') && (i + 1 == chars.len() || chars[i + 1].is_whitespace()) {
            end = i + 1;
            break;
        }
    }
    let sentence = chars[..end].iter().collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ");
    if sentence.chars().count() <= 140 {
        return sentence;
    }
    let cut: String = sentence.chars().take(139).collect();
    let cut = match cut.rfind(char::is_whitespace) {
        Some(i) => cut[..i].to_owned(),
        None => cut,
    };
    format!("{cut}…")
}

/// cli.ts argumentsHint: `get [view=mine|person|team]`.
fn arguments_hint(f: &Json) -> String {
    let required = required_properties(f);
    let mut parts = Vec::new();
    let mut more = 0;
    for (name, schema) in input_properties(f) {
        if name == "teamId" {
            continue;
        }
        let values: Option<Vec<String>> = schema
            .get("enum")
            .and_then(Json::as_array)
            .map(|v| v.iter().map(|x| x.as_str().map(str::to_owned).unwrap_or_else(|| x.to_string())).collect());
        let small = values.as_ref().filter(|v| v.len() <= 6);
        let desc_a = schema.get("description").and_then(Json::as_str).is_some_and(|d| d.starts_with('A'));
        let value = match small {
            Some(v) => v.join("|"),
            None if desc_a && name.ends_with("Id") => "ID".into(),
            None => "…".into(),
        };
        if required.contains(&name) {
            parts.push(format!("{name}={value}"));
        } else if small.is_some() {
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

// --- Output ------------------------------------------------------------------

fn render_result(result: &Json, json: bool) -> String {
    if json {
        return format!("{}\n", serde_json::to_string(result).unwrap());
    }
    match result {
        Json::String(s) => format!("{s}\n"),
        Json::Null => "ok\n".into(),
        other => format!("{}\n", serde_json::to_string_pretty(other).unwrap()),
    }
}

/// cli.ts day(): the UTC date of a millisecond timestamp, YYYY-MM-DD.
fn day(ms: f64) -> String {
    let days = (ms / 86_400_000.0).floor() as i64;
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

fn out(text: &str) {
    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(text.as_bytes());
    let _ = stdout.flush();
}

// --- Commands ----------------------------------------------------------------

async fn make_client() -> Result<RoomClient> {
    let (url, key) = config::room_credentials()?;
    RoomClient::new(&url, &key)
}

fn s(v: &Json, k: &str) -> String {
    v.get(k).and_then(Json::as_str).unwrap_or("").to_owned()
}

async fn whoami(json: bool) -> Result<()> {
    let client = make_client().await?;
    if is_cli_sign_in_token(&client.key) {
        let me = client.call("people.me", Map::new()).await?;
        if json {
            out(&format!("{}\n", serde_json::to_string(&me)?));
            return Ok(());
        }
        let email = me.get("email").and_then(Json::as_str).map(|e| format!(" ({e})")).unwrap_or_default();
        let where_ = match me.get("signIn") {
            Some(si) if si.is_object() => format!(
                ", signed in on this computer as \"{}\" until {}",
                s(si, "name"),
                day(si.get("expiresAt").and_then(Json::as_f64).unwrap_or(0.0))
            ),
            _ => String::new(),
        };
        let teams = me.get("teams").and_then(Json::as_array).cloned().unwrap_or_default();
        let teams = if teams.is_empty() {
            "No team yet. Account functions (uplink people ...) work; team functions need an invite to a team.".into()
        } else {
            let lines: Vec<String> =
                teams.iter().map(|t| format!("  {} ({}), teamId {}", s(t, "name"), s(t, "role"), s(t, "teamId"))).collect();
            format!("Teams:\n{}", lines.join("\n"))
        };
        out(&format!("{}{email}{where_}.\n{teams}\n", s(&me, "name")));
        return Ok(());
    }
    let me = client.call("members.me", Map::new()).await?;
    if json {
        out(&format!("{}\n", serde_json::to_string(&me)?));
        return Ok(());
    }
    let scopes = me
        .get("scopes")
        .and_then(Json::as_array)
        .map(|sc| format!(" Its scopes: {}.", sc.iter().map(|x| s(x, "scope")).collect::<Vec<_>>().join(", ")))
        .unwrap_or_default();
    let added = me.get("addedBy").map(|a| format!(", added by {}", s(a, "name"))).unwrap_or_default();
    let key = me.get("key").map(|k| format!(" Agent key \"{}\".", s(k, "name"))).unwrap_or_default();
    let kind = if s(&me, "kind") == "agent" { "an agent" } else { "a member" };
    let team = me.get("team").map(|t| s(t, "name")).unwrap_or_default();
    out(&format!("{}, {kind} in {team}{added}.{key}{scopes}\n", s(&me, "name")));
    Ok(())
}

async fn call(function: &str, pairs: &[String], args_json: Option<&String>, json: bool) -> Result<()> {
    let client = make_client().await?;
    let mut args = parse_args_json(args_json)?;
    if !pairs.is_empty() {
        // As cli.ts: the catalog says which values are strings and which numbers; ignore its failure.
        let properties = client
            .functions()
            .await
            .ok()
            .and_then(|fns| fns.into_iter().find(|f| f.get("name").and_then(Json::as_str) == Some(function)))
            .map(|f| input_properties(&f))
            .unwrap_or_default();
        apply_pairs(&mut args, pairs, &properties)?;
    }
    let result = client.call(function, args).await?;
    out(&render_result(&result, json));
    Ok(())
}

/// Holds a live subscription and prints every result as it arrives, until `count` results,
/// `for_secs` seconds, or Ctrl-C.
async fn watch(function: &str, args: Map<String, Json>, count: Option<u64>, for_secs: Option<u64>, json: bool) -> Result<()> {
    let client = make_client().await?;
    let started = std::time::Instant::now();
    let mut live = client.watch(function, args).await?;
    let deadline = async {
        match for_secs {
            Some(secs) => tokio::time::sleep(std::time::Duration::from_secs(secs)).await,
            None => std::future::pending().await,
        }
    };
    tokio::pin!(deadline);
    let mut seen = 0u64;
    loop {
        tokio::select! {
            next = live.next() => {
                let Some(result) = next else { bail!(cli_error("watch_failed", "The live connection closed.")) };
                let value = result?;
                seen += 1;
                eprintln!("-- update {seen} after {} ms", started.elapsed().as_millis());
                out(&render_result(&value, json));
                if count.is_some_and(|c| seen >= c) { return Ok(()); }
            }
            _ = &mut deadline => return Ok(()),
            _ = tokio::signal::ctrl_c() => return Ok(()),
        }
    }
}

// --- Generated subcommands (cli.ts addFunctionCommands) ----------------------

/// commander 15 Help.boxWrap: wrap at whitespace, keeping line breaks; no wrap under 40 columns.
fn box_wrap(text: &str, width: usize) -> String {
    if width < 40 {
        return text.to_owned();
    }
    let mut lines = Vec::new();
    for raw in text.split('\n') {
        let mut chunks = Vec::new();
        let mut current = String::new();
        let mut in_word = false;
        for c in raw.chars() {
            if c.is_whitespace() && in_word {
                chunks.push(std::mem::take(&mut current));
                in_word = false;
            }
            if !c.is_whitespace() {
                in_word = true;
            }
            current.push(c);
        }
        if in_word {
            chunks.push(current);
        }
        if chunks.is_empty() {
            lines.push(String::new());
            continue;
        }
        let mut line = chunks.remove(0);
        let mut line_width = line.chars().count();
        for chunk in chunks {
            let w = chunk.chars().count();
            if line_width + w <= width {
                line.push_str(&chunk);
                line_width += w;
            } else {
                lines.push(std::mem::take(&mut line));
                line = chunk.trim_start().to_owned();
                line_width = line.chars().count();
            }
        }
        lines.push(line);
    }
    lines.join("\n")
}

/// commander 15 Help.formatItem.
fn format_item(term: &str, term_width: usize, description: &str, help_width: usize) -> String {
    if description.is_empty() {
        return format!("  {term}");
    }
    let pad = term_width.saturating_sub(term.chars().count());
    let remaining = help_width as isize - term_width as isize - 4;
    let desc = if remaining < 40 {
        description.to_owned()
    } else {
        box_wrap(description, remaining as usize).replace('\n', &format!("\n{}", " ".repeat(term_width + 2)))
    };
    format!("  {term}{}  {}", " ".repeat(pad), desc.replace('\n', "\n  "))
}

/// A help page laid out as commander 15 lays one out: usage, description, then sections whose
/// terms share one column width.
fn commander_help(usage: &str, about: &str, sections: &[(&str, &[(String, String)])]) -> String {
    let help_width = help_width();
    let term_width = sections.iter().flat_map(|(_, items)| items.iter()).map(|(t, _)| t.chars().count()).max().unwrap_or(0);
    let mut out = format!("Usage: {usage}\n\n{}\n", box_wrap(about, help_width));
    for (heading, items) in sections {
        out.push_str(&format!("\n{heading}\n"));
        for (t, d) in *items {
            out.push_str(&format_item(t, term_width, d, help_width));
            out.push('\n');
        }
    }
    out
}

/// A module's help page, laid out as commander lays out `uplink tasks --help`.
fn commander_group_help(usage_name: &str, about: &str, commands: &[(String, String)]) -> String {
    let options = [("-h, --help".to_owned(), "display help for command".to_owned())];
    commander_help(&format!("{usage_name} [options] [command]"), about, &[("Options:", &options[..]), ("Commands:", commands)])
}

/// commander: the terminal's columns, else 80 when output isn't a terminal.
fn help_width() -> usize {
    use std::io::IsTerminal;
    if std::io::stdout().is_terminal() {
        std::env::var("COLUMNS").ok().and_then(|c| c.parse().ok()).unwrap_or(80)
    } else {
        80
    }
}


fn function_command(f: &Json, leaf: &str, lacks: &[String], full_name: &str) -> (Command, String) {
    let description = s(f, "description");
    let scope = s(f, "scope");
    let lacks_scope = lacks.contains(&scope);
    let long = match f.get("realm").and_then(Json::as_str) {
        Some("account") => format!("{description} (account: for a person signed in with uplink login, in no team)"),
        Some("pair") => format!(
            "{description} (Pairs: for a person signed in with uplink login, or an agent key with the pairs.join scope)"
        ),
        _ => format!("{description} (scope: {scope}{})", if lacks_scope { "; your key lacks it" } else { "" }),
    };
    let summary = format!("{}{}", if lacks_scope { format!("[your key lacks {scope}] ") } else { String::new() }, first_sentence(&description));
    let usage = format!("uplink {} [options] [pairs...]", full_name.replace('.', " "));
    // Help items in commander's order, rendered by commander_help at the end.
    let mut items: Vec<(String, String)> = vec![
        ("--args <json>".into(), "arguments as a JSON object; key=value pairs and flags override it".into()),
        ("--stdin <argument>".into(), "read this argument's value from standard input, such as a message body: --stdin body <<'EOF'".into()),
    ];
    let mut cmd = Command::new(leaf.to_owned())
        .about(long.clone())
        .disable_help_flag(true)
        .arg(
            Arg::new("pairs")
                .num_args(0..)
                .value_name("pairs...")
                .help("arguments as key=value pairs, as with `uplink call`; flags override them"),
        )
        .arg(Arg::new("args").long("args").value_name("json").help("arguments as a JSON object; key=value pairs and flags override it"))
        .arg(
            Arg::new("stdin")
                .long("stdin")
                .value_name("argument")
                .help("read this argument's value from standard input, such as a message body: --stdin body <<'EOF'"),
        );
    let required = required_properties(f);
    for (property, schema) in input_properties(f) {
        let flag = kebab(&property);
        if RESERVED_FLAGS.contains(&flag.as_str()) {
            continue;
        }
        let choices: Option<Vec<String>> = schema
            .get("enum")
            .and_then(Json::as_array)
            .filter(|v| v.iter().all(Json::is_string))
            .map(|v| v.iter().filter_map(Json::as_str).map(str::to_owned).collect());
        let help = [
            if required.contains(&property) { "(required)".to_owned() } else { String::new() },
            schema.get("description").and_then(Json::as_str).unwrap_or("").to_owned(),
            choices.map(|c| format!("One of: {}.", c.join(", "))).unwrap_or_default(),
        ]
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
        if schema.get("type").and_then(Json::as_str) == Some("boolean") {
            items.push((format!("--no-{flag}"), format!("Set {property} to false")));
            items.push((format!("--{flag}"), help.clone()));
            // cli.ts adds --no-x before --x, so commander lists it first.
            cmd = cmd
                .arg(
                    Arg::new(format!("noprop:{property}"))
                        .long(format!("no-{flag}"))
                        .action(ArgAction::SetTrue)
                        .help(format!("Set {property} to false")),
                )
                .arg(Arg::new(format!("prop:{property}")).long(flag.clone()).action(ArgAction::SetTrue).help(help));
        } else {
            items.push((format!("--{flag} <value>"), help.clone()));
            cmd = cmd.arg(Arg::new(format!("prop:{property}")).long(flag).value_name("value").help(help));
        }
    }
    items.push(("-h, --help".into(), "display help for command".into()));
    let arguments = [("pairs".to_owned(), "arguments as key=value pairs, as with `uplink call`; flags override them".to_owned())];
    let help = commander_help(&usage, &long, &[("Arguments:", &arguments[..]), ("Options:", &items[..])]);
    (
        cmd.override_help(help)
            .arg(Arg::new("help").short('h').long("help").action(ArgAction::Help).help("display help for command")),
        summary,
    )
}

fn build_program(functions: &[Json], lacks: &[String]) -> Command {
    let mut program = base_program(false);
    // Group path -> (Command, leaves). Built bottom-up at the end so clap owns each once.
    let mut groups: Vec<(String, Vec<String>, Vec<Command>, Vec<(String, String)>)> = Vec::new();
    for f in functions {
        let name = s(f, "name");
        let mut segments: Vec<&str> = name.split('.').collect();
        let leaf = segments.pop().unwrap_or_default().to_owned();
        if segments.is_empty() || BUILTIN_COMMANDS.contains(&segments[0]) || f.get("realm").and_then(Json::as_str) == Some("run") {
            continue;
        }
        let path = segments.join(".");
        let (cmd, summary) = function_command(f, &leaf, lacks, &name);
        let term = format!("{leaf} {}", arguments_hint(f)).trim().to_owned();
        match groups.iter_mut().find(|(p, ..)| *p == path) {
            Some((_, leaves, cmds, items)) => {
                leaves.push(leaf);
                cmds.push(cmd);
                items.push((term, summary));
            },
            None => groups.push((path, vec![leaf], vec![cmd], vec![(term, summary)])),
        }
    }
    // Every Room API name today is module.function, one level deep; nested groups are a TODO.
    for (path, leaves, cmds, mut items) in groups {
        let about = format!("Room API: {}", leaves.join(", "));
        // clap lists a subcommand by its name only; commander's list shows `name args-hint`
        // (cli.ts SUBCOMMAND_TERMS), so this help page is rendered by hand, as commander lays it out.
        items.push(("help [command]".into(), "display help for command".into()));
        let help = commander_group_help(&format!("uplink {}", path.replace('.', " ")), &about, &items);
        let mut group = Command::new(path.clone())
            .about(about)
            .override_help(help)
            .subcommand_required(true)
            .disable_help_subcommand(true);
        for c in cmds {
            group = group.subcommand(c);
        }
        program = program.subcommand(group);
    }
    program
}

fn base_program(live_inbox: bool) -> Command {
    let program = Command::new("uplink")
        .about("Do anything in Uplink Room from a shell, through the Room API.")
        // --json works anywhere (run() takes it out of argv first); listed here for the top-level help only.
        .arg(Arg::new("json").long("json").action(ArgAction::SetTrue).help("print raw JSON"))
        .subcommand(Command::new("whoami").about("Who the saved sign-in or agent key acts as, and in which teams"))
        .subcommand(
            Command::new("call")
                .about("Call any Room API function: uplink call tasks.create title='Fix login'")
                .arg(Arg::new("fn").required(true))
                .arg(Arg::new("pairs").num_args(0..))
                .arg(Arg::new("args").long("args").value_name("json").help("arguments as a JSON object; key=value pairs override it")),
        )
        .subcommand(
            live_command("watch", "Watch any Room API query live over Convex's WebSocket")
                .arg(Arg::new("fn").required(true))
                .arg(Arg::new("pairs").num_args(0..)),
        );
    if !live_inbox {
        return program;
    }
    program.subcommand(live_command("inbox", "Your Inbox (inbox.get), live: prints it now and again on every change").arg(team_arg()))
}

fn team_arg() -> Arg {
    Arg::new("team-id").long("team-id").value_name("teamId").help("the team, when you're in several")
}

fn live_command(name: &'static str, about: &'static str) -> Command {
    Command::new(name)
        .about(about)
        .arg(Arg::new("count").long("count").value_parser(clap::value_parser!(u64)).help("stop after this many results"))
        .arg(Arg::new("for").long("for").value_parser(clap::value_parser!(u64)).help("stop after this many seconds"))
}

async fn run_generated(functions: &[Json], matches: &ArgMatches, group: &str, json: bool) -> Result<()> {
    let (leaf, sub) = matches.subcommand().expect("subcommand_required");
    let name = format!("{group}.{leaf}");
    let f = functions.iter().find(|f| s(f, "name") == name).expect("built from the catalog");
    let properties = input_properties(f);
    let mut args = parse_args_json(sub.get_one::<String>("args"))?;
    let pairs: Vec<String> = sub.get_many::<String>("pairs").map(|v| v.cloned().collect()).unwrap_or_default();
    apply_pairs(&mut args, &pairs, &properties)?;
    if let Some(arg) = sub.get_one::<String>("stdin") {
        let Some(schema) = properties.get(arg) else {
            let names: Vec<&String> = properties.keys().filter(|p| *p != "teamId").collect();
            bail!(cli_error("usage", format!("--stdin names an argument {name} takes, such as {}.", names.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", "))));
        };
        let mut raw = String::new();
        std::io::stdin().read_to_string(&mut raw)?;
        let raw = raw.strip_suffix('\n').map(|r| r.strip_suffix('\r').unwrap_or(r)).unwrap_or(&raw);
        args.insert(arg.clone(), coerce_value(schema, raw).map_err(|e| cli_error("usage", format!("{arg}: {e}")))?);
    }
    for (property, schema) in &properties {
        if RESERVED_FLAGS.contains(&kebab(property).as_str()) {
            continue;
        }
        if schema.get("type").and_then(Json::as_str) == Some("boolean") {
            if sub.get_flag(&format!("prop:{property}")) {
                args.insert(property.clone(), Json::Bool(true));
            }
            if sub.get_flag(&format!("noprop:{property}")) {
                args.insert(property.clone(), Json::Bool(false));
            }
        } else if let Some(raw) = sub.get_one::<String>(&format!("prop:{property}")) {
            let flag = kebab(property);
            let value = coerce_value(schema, raw)
                .map_err(|e| cli_error("usage", format!("option '--{flag} <value>' argument '{raw}' is invalid. {e}")))?;
            args.insert(property.clone(), value);
        }
    }
    let missing: Vec<String> =
        required_properties(f).into_iter().filter(|p| !args.contains_key(p)).map(|p| format!("--{} (or {p}=...)", kebab(&p))).collect();
    if !missing.is_empty() {
        bail!(cli_error("usage", format!("Missing required: {}. Run with --help for every flag.", missing.join(", "))));
    }
    let client = make_client().await?;
    let result = client.call(&name, args).await?;
    out(&render_result(&result, json));
    Ok(())
}

async fn run(argv: Vec<String>) -> Result<()> {
    let json = argv.iter().any(|a| a == "--json");
    let argv: Vec<String> = argv.into_iter().filter(|a| a != "--json").collect();
    let first = argv.iter().skip(1).find(|a| !a.starts_with('-')).cloned();
    let wants_help = argv.iter().any(|a| a == "--help" || a == "-h");
    // `uplink inbox` alone is the live command; `uplink inbox get` is the Inbox module's function.
    let live_inbox = first.as_deref() == Some("inbox") && {
        let i = argv.iter().position(|a| a == "inbox").unwrap();
        // Skip the values of --count/--for/--team-id.
        let mut rest = argv[i + 1..].iter();
        let mut positional = false;
        while let Some(a) = rest.next() {
            if matches!(a.as_str(), "--count" | "--for" | "--team-id") {
                rest.next();
            } else if !a.starts_with('-') {
                positional = true;
            }
        }
        !positional && !wants_help
    };
    let wants_catalog = !live_inbox && first.as_deref().is_none_or(|f| !BUILTIN_COMMANDS.contains(&f));

    let mut functions = Vec::new();
    let mut lacks = Vec::new();
    if wants_catalog {
        let client = make_client().await?;
        if wants_help {
            let (fns, me) = tokio::join!(client.functions(), client.call("members.me", Map::new()));
            functions = fns?;
            lacks = me
                .ok()
                .and_then(|m| m.get("lacksScopes").cloned())
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default();
        } else {
            functions = client.functions().await?;
        }
    }
    // With the catalog, `inbox` is the Inbox module's group; without it, the live command.
    let mut program = if wants_catalog { build_program(&functions, &lacks) } else { base_program(true) };
    program = program.term_width(help_width());
    let matches = match program.try_get_matches_from_mut(&argv) {
        Ok(m) => m,
        Err(e) => {
            e.print()?;
            std::process::exit(if e.use_stderr() { 1 } else { 0 });
        },
    };
    match matches.subcommand() {
        Some(("whoami", _)) => whoami(json).await,
        Some(("call", sub)) => {
            let pairs: Vec<String> = sub.get_many::<String>("pairs").map(|v| v.cloned().collect()).unwrap_or_default();
            call(sub.get_one::<String>("fn").unwrap(), &pairs, sub.get_one::<String>("args"), json).await
        },
        Some(("inbox", sub)) if live_inbox => {
            let mut args = Map::new();
            if let Some(team) = sub.get_one::<String>("team-id") {
                args.insert("teamId".into(), Json::String(team.clone()));
            }
            watch("inbox.get", args, sub.get_one::<u64>("count").copied(), sub.get_one::<u64>("for").copied(), json).await
        },
        Some(("watch", sub)) => {
            let mut args = Map::new();
            let pairs: Vec<String> = sub.get_many::<String>("pairs").map(|v| v.cloned().collect()).unwrap_or_default();
            apply_pairs(&mut args, &pairs, &Map::new())?;
            let f = sub.get_one::<String>("fn").unwrap();
            watch(f, args, sub.get_one::<u64>("count").copied(), sub.get_one::<u64>("for").copied(), json).await
        },
        Some((group, sub)) => run_generated(&functions, sub, group, json).await,
        None => {
            program.print_help()?;
            Ok(())
        },
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().collect();
    let json = argv.iter().any(|a| a == "--json");
    match run(argv).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let (code, message) = if let Some(e) = error.downcast_ref::<RoomApiError>() {
                (e.code.clone(), e.message.clone())
            } else if let Some(e) = error.downcast_ref::<CliError>() {
                (e.code.to_owned(), e.message.clone())
            } else {
                ("error".to_owned(), format!("{error:#}"))
            };
            if json {
                eprintln!("{}", serde_json::json!({ "ok": false, "error": { "code": code, "message": message } }));
            } else {
                eprintln!("{code}: {message}");
            }
            ExitCode::FAILURE
        },
    }
}
