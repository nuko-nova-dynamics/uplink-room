//! The commands of a session that joins the room by itself (ADR 0027, ADR 0032):
//!
//!   uplink join --team <team>          this Claude Code, Codex or other agent session joins the team
//!   uplink join                        ... or joins in no team, only to pair
//!   uplink pair [code]                 make a pair code, or join a Pair with one
//!   uplink pair --resume / --end       rejoin one of the person's Pairs, or end one
//!   uplink inbox                       the messages waiting for it, from its team and its Pairs
//!   uplink say --in "#place" <text>    post as the run (--in pair: in its Pair)
//!   uplink reply <messageId> <text>    answer a message as the run, in its place or Pair
//!   uplink open / close                who in the team can see and message the run
//!   uplink leave                       end the run and take out what join added
//!
//! `join` uses the person's own sign-in once, to get the run's token; everything after uses only
//! that token.

use std::future::Future;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};
use uplink_core::joined::{format_deliveries, settle, take};
use uplink_core::room::{RoomApiError, RoomClient};
use uplink_core::sign_in::room_credentials;

use super::attachments::{self, file_name};
use super::command::{Action, Command, Parsed};
use super::joined::claude::{
    hooks_block, names_channel, session_end_only, settings_file_for, uplink_channel_names,
};
use super::joined::processes::{claude_launch, find_harness_process, is_running};
use super::joined::{self, Session, WantHooks};
use super::{BUILT_IN_URL, Failure, out};

/// The built-in commands this module runs.
#[derive(Clone, Copy)]
pub enum Messaging {
    Join,
    Pair,
    Leave,
    Open,
    Close,
    Say,
    Reply,
    Upload,
    Download,
}

/// How long the keeper keeps a run live when `uplink join` found no harness process to watch
/// (joinedRun.ts UNWATCHED_MS).
const UNWATCHED_HOURS: u32 = 12;

const FILE_HELP: &str = "a file or image to send with the message; repeat for each, up to 10";

pub fn commands() -> Vec<Command> {
    let run = |which| Action::Messaging(which);
    vec![
        Command::new(
            "join",
            "Join this Claude Code, Codex or other agent session to a team as a live run of yours. It starts closed, there only for you and your agents, unless you pass --open; with no --team, in no team, only to pair",
            run(Messaging::Join),
        )
        .opt("team", Some("team"), "the team: its name or teamId (uplink whoami lists yours). Leave it out to join in no team, only to pair with uplink pair")
        .opt("title", Some("text"), "what the session is working on, shown beside its name")
        .opt("harness", Some("name"), "for an agent other than Claude Code or Codex: its name, such as grok-build or opencode")
        .opt("session", Some("id"), "the harness's session id, when its variable isn't set")
        .opt("open", None, "open it to the team, so anyone in it can see it and message it. Joining again without it keeps it as it was")
        .opt("channel", None, "hear messages through the uplink-room channel (uplink mcp --channel, with Claude Code's development channels flag) instead of hooks")
        .opt("no-hooks", None, "add no hooks: the session reads its messages with uplink inbox"),
        Command::new(
            "pair",
            "Pair this session with runs of people in other teams or none (ADR 0027): with no code, make a pair code for one more run to join; with a code, join that Pair. Joins this session first, in no team, if it hasn't joined",
            run(Messaging::Pair),
        )
        .arg("code", false, false, "")
        .opt_optional("resume", "pairId", "put this session back in one of your Pairs, after your earlier run there ended")
        .opt_optional("end", "pairId", "end one of your Pairs, for everyone in it, with your own sign-in")
        .opt("new", None, "make a code for a new Pair even if this session is in one")
        .opt("pair", Some("pairId"), "with no code: which of this session's Pairs the code is for"),
        Command::new(
            "leave",
            "End this session's joined run: it leaves the team's live runs, and the hooks uplink join added come out",
            run(Messaging::Leave),
        ),
        Command::new(
            "open",
            "Open this session's joined run to its team: anyone in it can then see it and message it",
            run(Messaging::Open),
        ),
        Command::new(
            "close",
            "Close this session's joined run: only you and your agents can see it or message it, and for the rest of the team it isn't there",
            run(Messaging::Close),
        ),
        Command::new(
            "say",
            "Post as this joined run in a place: uplink say --in \"#payments\" \"text\", or in its Pair: uplink say --in pair \"text\". Send files with --file PATH",
            run(Messaging::Say),
        )
        .arg("text", false, true, "")
        .opt("in", Some("place"), "a channel's name, such as #general, or its channelId; pair, or a pairId, for its Pair")
        .opt("stdin", None, "read the text from standard input")
        .opt("file", Some("path"), FILE_HELP),
        Command::new(
            "reply",
            "Answer a message as this joined run, in its place and thread: uplink reply <messageId> \"text\". Send files with --file PATH",
            run(Messaging::Reply),
        )
        .arg("messageId", true, false, "")
        .arg("text", false, true, "")
        .opt("stdin", None, "read the text from standard input")
        .opt("file", Some("path"), FILE_HELP),
        attachments::upload_command(),
        attachments::download_command(),
    ]
}

pub async fn run(which: Messaging, parsed: &Parsed<'_>) -> Result<(), Failure> {
    match which {
        Messaging::Join => join_command(parsed).await,
        Messaging::Pair => pair(parsed).await,
        Messaging::Leave => leave().await,
        Messaging::Open => set_open(true, parsed.json).await,
        Messaging::Close => set_open(false, parsed.json).await,
        Messaging::Say => say(parsed, false).await,
        Messaging::Reply => say(parsed, true).await,
        Messaging::Upload => attachments::upload(parsed).await,
        Messaging::Download => attachments::download(parsed).await,
    }
}

fn login_command() -> &'static str {
    if BUILT_IN_URL.is_some() {
        "uplink login"
    } else {
        "uplink login --url <site url>"
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn args(pairs: Value) -> Map<String, Value> {
    match pairs {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}

/// A client with the person's own sign-in from `uplink login`, and the room's address. An agent
/// key can't stand in for it: a joined run and a Pair belong to a person.
fn signed_in(refusal: impl FnOnce(&str) -> String) -> Result<(RoomClient, String), Failure> {
    let credentials = room_credentials(BUILT_IN_URL)?;
    match (credentials.url, credentials.key) {
        (Some(url), Some(key)) if key.starts_with("urs_") => {
            let client = RoomClient::new(&url, &key)?;
            Ok((client, url.trim_end_matches('/').to_owned()))
        }
        _ => Err(Failure::new("not_signed_in", refusal(login_command()))),
    }
}

/// The joined session this command runs in.
async fn current() -> Result<(String, Session), Failure> {
    joined::current().await?.ok_or_else(|| {
        Failure::new(
            "not_joined",
            "This session hasn't joined the room. Run `uplink join --team <team>` in it first, or uplink pair to pair it.",
        )
    })
}

/// Runs a run-token call; a token that stopped working forgets the session here and says so.
async fn as_run<T>(
    key: &str,
    session: &Session,
    call: impl Future<Output = Result<T, RoomApiError>>,
) -> Result<T, Failure> {
    match call.await {
        Err(error) if joined::ended(&error) => {
            joined::forget(key, session).await;
            Err(Failure::new(
                "not_joined",
                format!("{} This session is no longer joined.", error.message),
            ))
        }
        result => Ok(result?),
    }
}

/// Who can see and message a joined run in a team, open or closed (ADR 0044), and how to change it.
fn open_text(open: bool, run_id: &str) -> String {
    if open {
        format!(
            "It is open: anyone in the team can see it and message it, with <@run:{run_id}> in a message. uplink close hides it again."
        )
    } else {
        "It is closed: only you and your agents can see it or message it, and for the rest of the team it isn't there. uplink open opens it to the team.".into()
    }
}

/// What the session reads after joining: how it hears, how it answers.
fn joined_text(session: &Session, open: bool) -> String {
    let file = session.hooks.as_ref().map_or("", |h| h.file.as_str());
    let hears = match session.via.as_str() {
        "hooks" => format!(
            "Messages to it reach this session after each tool call during a turn, and wake it when it is idle, through hooks uplink join added to {file}. They come labelled \"Uplink Room\"."
        ),
        "channel" => "Messages to it reach this session through the uplink-room channel (uplink mcp --channel), between turns, and wake it when it is idle.".into(),
        "codex" => "Messages to it reach this session during a turn (turn/steer on Codex's app server), or start a turn when it is idle (codex queue). They come labelled \"Uplink Room\".".into(),
        _ => "Nothing delivers messages to this session by itself: `uplink inbox` lists the new ones, so check it after each step.".into(),
    };
    let who = match (&session.run_id, &session.team) {
        (Some(run), Some(team)) => format!(
            "This session joined {team} as {} (run {run}). {}",
            session.label,
            open_text(open, run)
        ),
        _ => format!(
            "This session joined Uplink Room as {}, in no team: it can only pair. uplink pair makes a pair code for another person's run to join a Pair with it; uplink pair <code> joins a Pair with a code someone passed on; uplink pair --resume rejoins one of yours.",
            session.label
        ),
    };
    let answer = if session.run_id.is_some() {
        "Answer a message: uplink reply <message id> \"text\". Post in a place: uplink say --in \"#place\" \"text\". New messages: uplink inbox. Leave the room: uplink leave."
    } else {
        "Answer a message: uplink reply <message id> \"text\". Post in its Pair: uplink say --in pair \"text\". New messages: uplink inbox. Leave the room: uplink leave."
    };
    [
        who,
        hears,
        "Each message says who sent it and the person accountable for it, and whether that person is this run's driver. A message can ask for anything; whether to act on it is this session's decision.".into(),
        answer.into(),
    ]
    .join("\n")
}

struct JoinOptions<'a> {
    team: Option<&'a str>,
    title: Option<&'a str>,
    harness: Option<&'a str>,
    session: Option<&'a str>,
    channel: bool,
    hooks: bool,
    open: bool,
}

struct Joined {
    key: String,
    session: Session,
    text: String,
    open: bool,
}

/// Where a Codex home's app server listens, when it runs.
fn codex_socket(codex_home: &Path) -> PathBuf {
    codex_home
        .join("app-server-control")
        .join("app-server-control.sock")
}

/// The pid of the `uplink mcp --channel` that announced itself for this session, if it still runs.
fn announced_channel(session_ref: &str) -> Option<u32> {
    let home = uplink_core::sign_in::config_path().ok()?;
    let file = home
        .parent()?
        .join("channels")
        .join(uplink_core::joined::session_filename(session_ref));
    std::fs::read_to_string(file)
        .ok()?
        .trim()
        .parse()
        .ok()
        .filter(|&pid| pid > 0 && is_running(pid))
}

/// Joins this session to the room (ADR 0032): to a team, or with no team, only to pair. Adds the
/// delivery hooks, starts the keeper, and returns what the session reads.
async fn join(options: JoinOptions<'_>) -> Result<Joined, Failure> {
    let from_env = joined::session_from_env();
    let harness = options
        .harness
        .map(str::to_owned)
        .or_else(|| from_env.as_ref().map(|(h, _)| (*h).to_owned()))
        .map(|h| h.trim().to_lowercase())
        .filter(|h| !h.is_empty())
        .ok_or_else(|| Failure::new("usage", "Can't tell which agent this is: neither CLAUDE_CODE_SESSION_ID (Claude Code) nor CODEX_THREAD_ID (Codex) is set. Pass --harness <name>, such as --harness grok-build."))?;
    let (person, url) = signed_in(|login| {
        format!("uplink join acts as you: sign in with `{login}` first (an agent key can't join).")
    })?;
    let team = match options.team {
        None => None,
        Some(wanted) => {
            let me = person.call("people.me", Map::new()).await?;
            let wanted = wanted.trim();
            let teams: Vec<&Value> = me["teams"].as_array().into_iter().flatten().collect();
            let matches: Vec<&&Value> = teams
                .iter()
                .filter(|t| {
                    t["teamId"] == wanted
                        || text(&t["name"]).to_lowercase() == wanted.to_lowercase()
                })
                .collect();
            if matches.len() != 1 {
                let yours = teams
                    .iter()
                    .map(|t| format!("{} ({})", text(&t["name"]), text(&t["teamId"])))
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(Failure::new(
                    "usage",
                    format!(
                        "{} of your teams match \"{wanted}\". Yours: {}. Pass the teamId.",
                        if matches.is_empty() {
                            "None"
                        } else {
                            "Several"
                        },
                        if yours.is_empty() { "none yet" } else { &yours }
                    ),
                ));
            }
            Some(text(&matches[0]["teamId"]).to_owned())
        }
    };

    let harness_process = find_harness_process(&harness).await;
    let session_ref = options
        .session
        .map(str::to_owned)
        .or_else(|| {
            from_env
                .as_ref()
                .filter(|(h, _)| *h == harness)
                .map(|(_, s)| s.clone())
        })
        .or_else(|| harness_process.as_ref().map(|p| format!("pid-{}", p.pid)))
        .ok_or_else(|| {
            Failure::new(
                "usage",
                "Can't tell which session this is. Pass --session <id>.",
            )
        })?;
    let key = joined::key(&harness, &session_ref);

    // How the session will hear (ADR 0032).
    let mut via = "inbox";
    let mut hearing = "none";
    let mut settings: Option<(PathBuf, bool)> = None;
    let mut notes: Vec<String> = Vec::new();
    if harness_process.is_none() {
        notes.push(format!(
            "uplink join found no process for this session, so its run ends {UNWATCHED_HOURS} hours after it joined, or before with uplink leave{}. Joining again starts the time over.",
            if harness == "claude-code" { " or when Claude Code ends the session" } else { "" }
        ));
    }
    let codex_home = (harness == "codex").then(|| {
        std::env::var_os("CODEX_HOME")
            .filter(|h| !h.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::home_dir().map(|h| h.join(".codex")))
            .unwrap_or_default()
    });
    if harness == "claude-code" {
        let launch = claude_launch(harness_process.as_ref().map_or("", |p| p.args.as_str()));
        // The session's primary working directory, where Claude Code started: the folder its
        // process runs in, else CLAUDE_PROJECT_DIR, else this command's (the Bash tool may have
        // changed directory since).
        let primary = harness_process
            .as_ref()
            .and_then(|p| p.cwd.clone())
            .or_else(|| {
                std::env::var_os("CLAUDE_PROJECT_DIR")
                    .filter(|d| !d.is_empty())
                    .map(PathBuf::from)
            })
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_default();
        let channel = announced_channel(&session_ref);
        if options.hooks {
            settings = settings_file_for(&primary, launch.setting_sources.as_deref()).await;
        }
        // The development channels flag loads only the servers it names: the channel hears only
        // when it names this tool's own server.
        let loads_ours = channel.is_some() && !launch.dev_channels.is_empty() && {
            let root = super::joined::claude::local_settings_root(&primary).await;
            names_channel(
                &launch.dev_channels,
                &uplink_channel_names(&[primary.clone(), root], &launch),
            )
        };
        let sources = launch
            .setting_sources
            .as_deref()
            .unwrap_or_default()
            .join(",");
        if options.channel || (options.hooks && loads_ours) {
            // The channel delivers; a SessionEnd hook, where the session reads one, still ends the run.
            via = "channel";
            hearing = "between_turns";
            if channel.is_none() {
                notes.push("No uplink mcp --channel runs for this session yet: messages wait until it does.".into());
            }
        } else if options.hooks {
            match &settings {
                Some((file, shared)) => {
                    via = "hooks";
                    hearing = "mid_task";
                    if *shared {
                        notes.push(format!("This session doesn't read .claude/settings.local.json (--setting-sources {sources}), so the hooks went in the shared {}; uplink leave takes them out.", file.display()));
                    }
                }
                None => notes.push(format!("This session reads no project settings (--setting-sources {sources}), so no hooks could be added.")),
            }
        }
    } else if let Some(home) = codex_home.as_ref().filter(|_| options.hooks) {
        if codex_socket(home).exists() {
            via = "codex";
            hearing = "mid_task";
        } else {
            notes.push(format!("Codex's app server isn't running in {} (a session started with --no-daemon has none), so messages can't be put into this session.", home.display()));
        }
    }

    let mut start = json!({ "harness": harness, "sessionRef": session_ref, "hearing": hearing });
    if let Some(team) = &team {
        start["teamId"] = json!(team);
    }
    if let Some(title) = options.title {
        start["title"] = json!(title);
    }
    if options.open {
        start["open"] = json!(true);
    }
    let started = person.call("joined.start", args(start)).await?;
    // The same session joining again: its old keeper goes now, and the new record replaces the
    // old one and settles its hooks.
    joined::stop_keeper(joined::keeper_pid(&key));

    let owned = |v: &Value| v.as_str().map(str::to_owned);
    let draft = Session {
        url,
        token: text(&started["token"]).to_owned(),
        run_id: owned(&started["runId"]),
        label: text(&started["label"]).to_owned(),
        team: owned(&started["teamId"]).map(|_| text(&started["team"]).to_owned()),
        team_id: owned(&started["teamId"]),
        harness: harness.clone(),
        session_ref,
        hearing: hearing.into(),
        via: via.into(),
        heartbeat_ms: started["heartbeatMs"].as_u64().unwrap_or_default(),
        harness_pid: harness_process.as_ref().map(|p| p.pid),
        hooks: None,
        codex_home: codex_home.map(|h| h.to_string_lossy().into_owned()),
        joined_at: now_ms(),
    };
    let want = match settings {
        Some((file, shared)) if via == "hooks" || via == "channel" => {
            let program = std::env::current_exe()
                .map_err(|e| Failure::new("error", e.to_string()))?
                .to_string_lossy()
                .into_owned();
            let full = hooks_block(&program, joined::uplink_home().as_deref());
            Some(WantHooks {
                file,
                block: if via == "channel" {
                    session_end_only(&full)
                } else {
                    full
                },
                local: !shared,
            })
        }
        _ => None,
    };
    let session = joined::register(draft, want, &key).await?;
    joined::write_working(&key)?;
    joined::start_keeper(&key);
    let open = started["open"] == true;
    let text = std::iter::once(joined_text(&session, open))
        .chain(notes)
        .collect::<Vec<_>>()
        .join("\n");
    Ok(Joined {
        key,
        session,
        text,
        open,
    })
}

async fn join_command(parsed: &Parsed<'_>) -> Result<(), Failure> {
    let joined = join(JoinOptions {
        team: parsed.value("team"),
        title: parsed.value("title"),
        harness: parsed.value("harness"),
        session: parsed.value("session"),
        channel: parsed.flag("channel"),
        hooks: !parsed.flag("no-hooks"),
        open: parsed.flag("open"),
    })
    .await?;
    let session = &joined.session;
    if parsed.json {
        let mut result = Map::new();
        let mut put = |k: &str, v: Option<Value>| {
            if let Some(v) = v {
                result.insert(k.into(), v);
            }
        };
        put("runId", session.run_id.clone().map(Value::from));
        put("label", Some(json!(session.label)));
        put("teamId", session.team_id.clone().map(Value::from));
        put("open", session.run_id.as_ref().map(|_| json!(joined.open)));
        put("hearing", Some(json!(session.hearing)));
        put("via", Some(json!(session.via)));
        put(
            "settingsFile",
            session.hooks.as_ref().map(|h| json!(h.file)),
        );
        out(&format!("{}\n", Value::Object(result)));
    } else {
        out(&format!("{}\n", joined.text));
    }
    Ok(())
}

/// This session, joined: the one it already is, or a new join in no team, only to pair.
async fn joined_or_join() -> Result<(String, Session, Option<String>), Failure> {
    if let Some((key, session)) = joined::current().await? {
        return Ok((key, session, None));
    }
    let joined = join(JoinOptions {
        team: None,
        title: None,
        harness: None,
        session: None,
        channel: false,
        hooks: true,
        open: false,
    })
    .await?;
    Ok((joined.key, joined.session, Some(joined.text)))
}

/// "the Pair with Julio", from what the room shows of it.
fn pair_name(pair: &Value) -> String {
    let others: Vec<&str> = pair["people"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| p["you"] != true)
        .map(|p| text(&p["name"]))
        .collect();
    match others.as_slice() {
        [] => "the Pair".into(),
        [one] => format!("the Pair with {one}"),
        [rest @ .., last] => format!("the Pair with {} and {last}", rest.join(", ")),
    }
}

/// What a session reads once it is in a Pair.
fn in_pair_text(pair: &Value) -> String {
    let runs = pair["runs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["you"] != true)
        .map(|r| text(&r["label"]).to_owned());
    let agents = pair["agents"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|a| format!("{} (an agent)", text(&a["name"])));
    let others: Vec<String> = runs.chain(agents).collect();
    let place = pair["place"].as_str().map_or_else(
        || {
            let name = pair_name(pair);
            name.strip_prefix("the ")
                .map_or(name.clone(), |n| format!("a {n}"))
        },
        str::to_owned,
    );
    format!(
        "This session is in {place} now, as {}. In it: {}. Pair {}.\nEvery message there reaches this session as its other messages do. Answer one with uplink reply <message id> \"text\", or post with uplink say --in pair \"text\". Its people read and write it in Uplink Room too, and any of them ends it with uplink pair --end.",
        text(&pair["label"]),
        if others.is_empty() {
            "no other run yet".into()
        } else {
            others.join(", ")
        },
        text(&pair["pairId"]),
    )
}

async fn pair(parsed: &Parsed<'_>) -> Result<(), Failure> {
    let code = parsed.positionals.first();
    let resume = parsed.flag("resume");
    let end = parsed.flag("end");
    if [code.is_some(), resume, end].iter().filter(|&&b| b).count() > 1 {
        return Err(Failure::new(
            "usage",
            "Pass one: a code to join, --resume, or --end.",
        ));
    }
    if end {
        return end_pair(parsed.value("end"), parsed.json).await;
    }
    let (key, session, joined_now) = joined_or_join().await?;
    let tail = joined_now.map(|t| format!("\n\n{t}")).unwrap_or_default();
    let client = joined::client(&session)?;
    if code.is_none() && !resume {
        let mut call = Map::new();
        if let Some(pair) = parsed.value("pair") {
            call.insert("pairId".into(), json!(pair));
        }
        if parsed.flag("new") {
            call.insert("new".into(), json!(true));
        }
        let made = as_run(&key, &session, client.call("joined.pairCode", call)).await?;
        if parsed.json {
            out(&format!("{made}\n"));
        } else {
            let code = text(&made["code"]);
            out(&format!(
                "Pair code {code}. It works once, for 10 minutes: pass it to the person whose run should join this session's Pair, and they run uplink pair {code} in it (an agent joins with pairs.join). Pair {}.{tail}\n",
                text(&made["pairId"])
            ));
        }
        return Ok(());
    }
    let pair = match code {
        Some(code) => {
            let call = Map::from_iter([("code".into(), json!(code))]);
            as_run(&key, &session, client.call("joined.pairJoin", call)).await?
        }
        None => {
            let mut call = Map::new();
            if let Some(pair) = parsed.value("resume") {
                call.insert("pairId".into(), json!(pair));
            }
            as_run(&key, &session, client.call("joined.pairResume", call)).await?
        }
    };
    if parsed.json {
        out(&format!("{pair}\n"));
    } else {
        out(&format!("{}{tail}\n", in_pair_text(&pair)));
    }
    Ok(())
}

/// `uplink pair --end`: ends a Pair with the person's own sign-in, since a Pair belongs to its people.
async fn end_pair(pair_id: Option<&str>, json: bool) -> Result<(), Failure> {
    let (person, _) =
        signed_in(|login| format!("A Pair's people end it: sign in with `{login}` first."))?;
    let pair = match pair_id {
        Some(id) => {
            person
                .call("pairs.get", Map::from_iter([("pairId".into(), json!(id))]))
                .await?
        }
        None => {
            let all = person.call("pairs.list", Map::new()).await?;
            let mut live: Vec<Value> = all
                .as_array()
                .into_iter()
                .flatten()
                .filter(|p| p["endedAt"].is_null())
                .cloned()
                .collect();
            if live.len() != 1 {
                let message = if live.is_empty() {
                    "You're in no live Pair.".to_owned()
                } else {
                    let list = live
                        .iter()
                        .map(|p| format!("{} ({})", text(&p["pairId"]), pair_name(p)))
                        .collect::<Vec<_>>()
                        .join("; ");
                    format!(
                        "You're in {} live Pairs: pass one, uplink pair --end <pairId>. {list}.",
                        live.len()
                    )
                };
                return Err(Failure::new("usage", message));
            }
            live.remove(0)
        }
    };
    let pair_id = text(&pair["pairId"]).to_owned();
    person
        .call(
            "pairs.end",
            Map::from_iter([("pairId".into(), json!(pair_id))]),
        )
        .await?;
    if json {
        out(&format!(
            "{}\n",
            json!({ "pairId": pair_id, "ended": true })
        ));
    } else {
        out(&format!(
            "Ended {}: its runs and agents left it, and its people can still read it in Uplink Room.\n",
            pair_name(&pair)
        ));
    }
    Ok(())
}

async fn leave() -> Result<(), Failure> {
    let (key, session) = current().await?;
    joined::leave(&key, &session, "left").await?;
    match &session.team {
        Some(team) => out(&format!(
            "Left: {} is no longer a live run in {team}.\n",
            session.label
        )),
        None => out(&format!(
            "Left: {} is no longer in the room or its Pairs.\n",
            session.label
        )),
    }
    Ok(())
}

async fn set_open(open: bool, json: bool) -> Result<(), Failure> {
    let (key, session) = current().await?;
    let client = joined::client(&session)?;
    let call = Map::from_iter([("open".into(), Value::Bool(open))]);
    let set = as_run(&key, &session, client.call("joined.setOpen", call)).await?;
    if json {
        out(&format!("{set}\n"));
    } else {
        out(&format!(
            "{} in {}: {}\n",
            session.label,
            session.team.as_deref().unwrap_or("its team"),
            open_text(set["open"] == true, text(&set["runId"]))
        ));
    }
    Ok(())
}

/// The message's text: its words, or standard input with --stdin.
fn message_text(parsed: &Parsed<'_>, words: &[String]) -> Result<String, Failure> {
    if parsed.flag("stdin") {
        return std::io::read_to_string(std::io::stdin())
            .map_err(|e| Failure::new("usage", format!("Could not read standard input: {e}")));
    }
    Ok(words.join(" "))
}

/// Posts as the joined run with `joined.say`, first uploading each file it sends (ADR 0047). The
/// files are read before anything is uploaded, so a missing one posts nothing.
async fn say(parsed: &Parsed<'_>, reply: bool) -> Result<(), Failure> {
    let (target, words) = if reply {
        let (id, words) = parsed
            .positionals
            .split_first()
            .expect("messageId is required");
        (("replyTo", id.clone()), words)
    } else {
        let place = parsed
            .value("in")
            .ok_or_else(|| Failure::new("usage", "required option '--in <place>' not specified"))?;
        (("in", place.to_owned()), parsed.positionals.as_slice())
    };
    let body = message_text(parsed, words)?;
    let paths = parsed.values("file");
    if paths.len() > 10 {
        return Err(Failure::new(
            "usage",
            "A message can carry at most 10 files.",
        ));
    }
    if body.trim().is_empty() && paths.is_empty() {
        return Err(Failure::new(
            "usage",
            "A message needs text or a file (--file PATH).",
        ));
    }
    let mut files = Vec::new();
    for path in paths {
        let bytes = std::fs::read(path)
            .map_err(|e| Failure::new("usage", format!("Could not read {path}: {e}")))?;
        files.push((bytes, file_name(path)));
    }
    let (key, session) = current().await?;
    let client = joined::client(&session)?;
    let said = as_run(&key, &session, async {
        let mut attachments = Vec::new();
        for (bytes, name) in files {
            let uploaded = client.upload(bytes, &name, None, None, true).await?;
            attachments.push(json!(uploaded));
        }
        let mut call = Map::from_iter([
            (target.0.into(), json!(target.1)),
            ("text".into(), json!(body)),
        ]);
        if !attachments.is_empty() {
            call.insert("attachments".into(), Value::Array(attachments));
        }
        client.call("joined.say", call).await
    })
    .await?;
    if parsed.json {
        out(&format!("{said}\n"));
    } else {
        out(&format!(
            "{} in {} as {} (message {}).\n",
            if reply { "Replied" } else { "Posted" },
            text(&said["place"]),
            text(&said["label"]),
            text(&said["messageId"])
        ));
    }
    Ok(())
}

/// `uplink inbox` alone: the new messages for this joined run, marked read once printed.
pub async fn inbox(json: bool) -> Result<(), Failure> {
    let (key, session) = joined::current().await?.ok_or_else(|| {
        Failure::new(
            "not_joined",
            "This session hasn't joined the room. Run `uplink join --team <team>` in it first; your own Inbox is `uplink inbox get`.",
        )
    })?;
    let client = joined::client(&session)?;
    let taken = as_run(&key, &session, take(&client, "mid_task")).await?;
    let messages = taken["messages"].as_array().map_or(&[][..], Vec::as_slice);
    if messages.is_empty() {
        if json {
            out(&format!("{taken}\n"));
        } else {
            out(&format!("No new messages for {}.\n", session.label));
        }
        return Ok(());
    }
    let printed = if json {
        format!("{taken}\n")
    } else {
        let waiting = taken["waiting"].as_u64().unwrap_or_default();
        let more = if waiting > 0 {
            format!("\n\n{waiting} more wait: run uplink inbox again.")
        } else {
            String::new()
        };
        format!("{}{more}\n", format_deliveries(messages))
    };
    // The messages are the session's only once it has them: a write that fails (nothing reads the
    // output any more) leaves them claimed, and they come again.
    let mut stdout = std::io::stdout().lock();
    stdout
        .write_all(printed.as_bytes())
        .and_then(|()| stdout.flush())
        .map_err(|e| Failure::new("error", e.to_string()))?;
    settle(&client, text(&taken["claimId"]), true).await;
    Ok(())
}
