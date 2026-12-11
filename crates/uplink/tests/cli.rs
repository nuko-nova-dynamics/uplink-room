//! The `uplink` command line against a fixture room on this computer.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::{Value, json};

/// A room that answers the catalog and a few functions, and records every call.
struct Room {
    url: String,
    calls: Arc<Mutex<Vec<(String, Value)>>>,
}

fn catalog() -> Value {
    json!({ "version": "1", "functions": [
        { "name": "tasks.create", "kind": "mutation", "scope": "tasks.write", "description": "Create a task. It starts open.",
          "inputSchema": { "type": "object", "required": ["title", "teamId"], "properties": {
            "teamId": { "type": "string" },
            "title": { "type": "string", "description": "What to do." },
            "priority": { "enum": ["low", "high"] },
            "count": { "type": "number" },
            "done": { "type": "boolean" },
            "labels": { "type": "array" } } } },
        { "name": "tasks.list", "kind": "query", "scope": "tasks.read", "description": "List tasks.",
          "inputSchema": { "type": "object", "properties": {} } },
        { "name": "people.me", "kind": "query", "scope": "account", "realm": "account", "description": "Who you are.",
          "inputSchema": { "type": "object", "properties": {} } },
        { "name": "runs.say", "kind": "mutation", "scope": "runs", "realm": "run", "description": "A joined run's own.",
          "inputSchema": { "type": "object", "properties": {} } },
        { "name": "login.thing", "kind": "query", "scope": "x", "description": "Shadowed by the built-in login.",
          "inputSchema": { "type": "object", "properties": {} } }
    ] })
}

fn answer(function: &str, args: &Value, key: &str) -> (u16, Value) {
    let ok = |result: Value| (200, json!({ "ok": true, "result": result }));
    match function {
        "members.me" => ok(json!({
            "name": "Ada", "kind": "agent", "team": { "name": "Crew" }, "addedBy": { "name": "Grace" },
            "key": { "name": "laptop" }, "scopes": [{ "scope": "tasks.read" }], "lacksScopes": ["tasks.write"] })),
        "people.me" => ok(json!({
            "name": "Ada", "email": "ada@example.com", "signIn": { "name": "laptop", "expiresAt": 1_765_238_400_000_u64 },
            "teams": [{ "teamId": "t1", "name": "Crew", "role": "admin" }] })),
        "people.revokeSignIn" if key == "urs_gone" => (
            401,
            json!({ "error": { "code": "unauthenticated", "message": "Signed out." } }),
        ),
        "people.revokeSignIn" | "tasks.list" => ok(Value::Null),
        "tasks.create" => ok(args.clone()),
        _ => (
            404,
            json!({ "error": { "code": "not_found", "message": format!("No function {function}.") } }),
        ),
    }
}

impl Room {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let calls = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&calls);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                serve(stream, &recorded);
            }
        });
        Self { url, calls }
    }

    fn calls(&self) -> Vec<(String, Value)> {
        self.calls.lock().unwrap().clone()
    }
}

fn serve(mut stream: TcpStream, calls: &Mutex<Vec<(String, Value)>>) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let path = line.split_whitespace().nth(1).unwrap_or("").to_owned();
    let (mut length, mut key) = (0, String::new());
    loop {
        let mut header = String::new();
        reader.read_line(&mut header).unwrap();
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        let (name, value) = header.split_once(':').unwrap();
        match name.to_ascii_lowercase().as_str() {
            "content-length" => length = value.trim().parse().unwrap(),
            "authorization" => key = value.trim().trim_start_matches("Bearer ").to_owned(),
            _ => {}
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    let origin = format!("http://{}", stream.local_addr().unwrap());
    let (status, reply) = if path == "/api/v1/functions" {
        (200, catalog())
    } else if path == "/api/v1/cli-sign-in" {
        let start = json!({ "issuer": format!("{origin}/clerk"), "clientId": "c", "scopes": "openid", "nonce": "n" });
        (200, json!({ "ok": true, "result": start }))
    } else if path == "/clerk/.well-known/oauth-authorization-server" {
        // Endpoints a sign-in must refuse: a token sent there could be read on the network.
        let endpoints = json!({
            "issuer": format!("{origin}/clerk"),
            "authorization_endpoint": format!("{origin}/clerk/authorize"),
            "token_endpoint": format!("{origin}/clerk/token") });
        (200, endpoints)
    } else {
        let request: Value = serde_json::from_slice(&body).unwrap();
        let function = request["fn"].as_str().unwrap().to_owned();
        let mut args = request["args"].clone();
        calls
            .lock()
            .unwrap()
            .push((function.clone(), json!({ "key": key, "args": args.take() })));
        answer(&function, &request["args"], &key)
    };
    let body = reply.to_string();
    let head = format!(
        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body.as_bytes());
}

/// Runs `uplink` with a private home, the room's address, and `key` as UPLINK_AGENT_KEY.
fn uplink(home: &Path, room: &Room, key: Option<&str>, args: &[&str], stdin: &str) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_uplink"));
    for name in [
        "UPLINK_AGENT_KEY",
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
    ] {
        command.env_remove(name);
    }
    command
        .env("HOME", home)
        .env("UPLINK_HOME", home)
        .env("UPLINK_URL", &room.url)
        .env("NO_PROXY", "*");
    if let Some(key) = key {
        command.env("UPLINK_AGENT_KEY", key);
    }
    let mut child = command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn help_lists_each_module_and_what_the_key_lacks() {
    let (home, room) = (tempfile::tempdir().unwrap(), Room::start());
    let output = uplink(home.path(), &room, Some("urk_agent"), &["--help"], "");
    assert!(output.status.success());
    let help = text(&output.stdout);
    assert!(help.starts_with("Usage: uplink [options] [command]\n\nDo anything in Uplink Room"));
    assert!(help.contains("\n  tasks "), "{help}");
    assert!(help.contains("Room API: create, list"), "{help}");
    assert!(
        help.contains("Start here. You are a member of the team."),
        "the guide ends the help"
    );
    assert!(
        !help.contains("\n  runs "),
        "a joined run's functions get no command"
    );
    assert!(
        !help.contains("login.thing") && !help.contains("Shadowed"),
        "built-ins keep their names"
    );

    let output = uplink(
        home.path(),
        &room,
        Some("urk_agent"),
        &["tasks", "--help"],
        "",
    );
    let help = text(&output.stdout);
    assert!(
        help.contains("create title=… [priority=low|high] [+3 more]"),
        "{help}"
    );
    assert!(
        help.contains("[your key lacks tasks.write] Create a task."),
        "{help}"
    );

    let output = uplink(
        home.path(),
        &room,
        Some("urk_agent"),
        &["help", "tasks", "create"],
        "",
    );
    let help = text(&output.stdout);
    assert!(
        help.starts_with("Usage: uplink tasks create [options] [pairs...]"),
        "{help}"
    );
    assert!(help.contains("--title <value>"), "{help}");
    assert!(help.contains("--no-done"), "{help}");
    // The description wraps at 80 columns.
    let words = help.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        words.contains(
            "(scope: tasks.write; your key lacks it, and Grace, who added you, can add it)"
        ),
        "{help}"
    );
}

#[test]
fn a_function_command_reads_pairs_flags_and_stdin() {
    let (home, room) = (tempfile::tempdir().unwrap(), Room::start());
    let args = [
        "tasks",
        "create",
        "title=Hi",
        "labels=[\"a\"]",
        "--priority",
        "high",
        "--count=3",
        "--done",
        "--json",
    ];
    let output = uplink(home.path(), &room, Some("urk_agent"), &args, "");
    assert!(output.status.success(), "{}", text(&output.stderr));
    let expected =
        json!({ "title": "Hi", "labels": ["a"], "priority": "high", "count": 3, "done": true });
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout).unwrap(),
        expected
    );
    assert_eq!(
        room.calls(),
        [(
            "tasks.create".to_owned(),
            json!({ "key": "urk_agent", "args": expected })
        )]
    );

    let output = uplink(
        home.path(),
        &room,
        Some("urk_agent"),
        &["tasks", "create", "--stdin", "title", "--no-done"],
        "Line one\nline two\n",
    );
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_eq!(
        text(&output.stdout),
        "{\n  \"title\": \"Line one\\nline two\",\n  \"done\": false\n}\n"
    );

    let output = uplink(
        home.path(),
        &room,
        Some("urk_agent"),
        &["tasks", "list"],
        "",
    );
    assert_eq!(text(&output.stdout), "ok\n");
}

#[test]
fn a_function_command_explains_what_is_wrong() {
    let (home, room) = (tempfile::tempdir().unwrap(), Room::start());
    let output = uplink(
        home.path(),
        &room,
        Some("urk_agent"),
        &["tasks", "create"],
        "",
    );
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        text(&output.stderr),
        "usage: Missing required: --title (or title=...). Run with --help for every flag.\n"
    );

    let output = uplink(
        home.path(),
        &room,
        Some("urk_agent"),
        &["tasks", "create", "title=x", "--count", "many"],
        "",
    );
    assert_eq!(
        text(&output.stderr),
        "usage: --count: expected a number, got \"many\"\n"
    );

    let output = uplink(
        home.path(),
        &room,
        Some("urk_agent"),
        &["tasks", "craete"],
        "",
    );
    let stderr = text(&output.stderr);
    assert!(
        stderr.starts_with(
            "error: unknown command 'craete'\n(Did you mean create?)\n\nUsage: uplink tasks"
        ),
        "{stderr}"
    );

    let output = uplink(
        home.path(),
        &room,
        Some("urk_agent"),
        &["tasks", "craete", "--json"],
        "",
    );
    let error: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(
        error,
        json!({ "ok": false, "error": { "code": "usage", "message": "unknown command 'craete'\n(Did you mean create?)" } })
    );

    let output = uplink(
        home.path(),
        &room,
        Some("urk_agent"),
        &["call", "nope.missing"],
        "",
    );
    assert_eq!(
        text(&output.stderr),
        "not_found: No function nope.missing.\n"
    );
    assert!(room.calls().iter().all(|(f, _)| f == "nope.missing"));
}

#[test]
fn call_uses_the_catalog_for_value_types() {
    let (home, room) = (tempfile::tempdir().unwrap(), Room::start());
    let output = uplink(
        home.path(),
        &room,
        Some("urk_agent"),
        &[
            "call",
            "tasks.create",
            "title=7",
            "count=7",
            "--args",
            "{\"done\":false}",
            "--json",
        ],
        "",
    );
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_eq!(
        text(&output.stdout),
        "{\"done\":false,\"title\":\"7\",\"count\":7}\n"
    );
}

#[test]
fn functions_prints_a_table() {
    let (home, room) = (tempfile::tempdir().unwrap(), Room::start());
    let output = uplink(home.path(), &room, Some("urk_agent"), &["functions"], "");
    let table = text(&output.stdout);
    assert!(
        table.starts_with("tasks.create  mutation  tasks.write  Create a task. It starts open.\n"),
        "{table}"
    );
    assert_eq!(table.lines().count(), 5);
}

#[test]
fn whoami_for_an_agent_and_for_a_person() {
    let (home, room) = (tempfile::tempdir().unwrap(), Room::start());
    let output = uplink(home.path(), &room, Some("urk_agent"), &["whoami"], "");
    assert_eq!(
        text(&output.stdout),
        "Ada, an agent in Crew, added by Grace. Agent key \"laptop\". Its scopes: tasks.read.\n"
    );
    let output = uplink(home.path(), &room, Some("urs_person"), &["whoami"], "");
    assert_eq!(
        text(&output.stdout),
        "Ada (ada@example.com), signed in on this computer as \"laptop\" until 2025-12-09.\nTeams:\n  Crew (admin), teamId t1\n"
    );
}

#[test]
fn login_with_a_key_saves_it_and_revokes_the_sign_in_it_replaces() {
    let (home, room) = (tempfile::tempdir().unwrap(), Room::start());
    let config = home.path().join("cli.json");
    std::fs::write(
        &config,
        json!({ "url": room.url, "signIn": "urs_old" }).to_string(),
    )
    .unwrap();

    let output = uplink(home.path(), &room, None, &["login", "--key", "urk_new"], "");
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_eq!(
        text(&output.stdout),
        format!("Saved to {}\n", config.display())
    );
    let saved: Value = serde_json::from_slice(&std::fs::read(&config).unwrap()).unwrap();
    assert_eq!(saved, json!({ "url": room.url, "key": "urk_new" }));
    assert_eq!(
        room.calls(),
        [(
            "people.revokeSignIn".to_owned(),
            json!({ "key": "urs_old", "args": {} })
        )]
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&config).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    // Later commands use the saved key.
    let output = uplink(home.path(), &room, None, &["tasks", "list"], "");
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_eq!(room.calls().last().unwrap().1["key"], "urk_new");

    let output = uplink(
        home.path(),
        &room,
        None,
        &["login", "--key", "k", "--url", "http://example.com"],
        "",
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(text(&output.stderr).starts_with("insecure_url: http://example.com isn't HTTPS"));
}

#[test]
fn logout_revokes_or_forgets() {
    let (home, room) = (tempfile::tempdir().unwrap(), Room::start());
    let config = home.path().join("cli.json");
    let output = uplink(home.path(), &room, None, &["logout"], "");
    assert_eq!(text(&output.stdout), "Not signed in on this computer.\n");

    std::fs::write(
        &config,
        json!({ "url": room.url, "key": "urk_x" }).to_string(),
    )
    .unwrap();
    let output = uplink(home.path(), &room, None, &["logout"], "");
    assert_eq!(
        text(&output.stdout),
        format!(
            "Removed the agent key from {}. It still works wherever else it's used, until it's revoked in the app.\n",
            config.display()
        )
    );

    let saved = json!({ "url": room.url, "signIn": "urs_now", "unrevoked": [{ "url": room.url, "signIn": "urs_gone" }] });
    std::fs::write(&config, saved.to_string()).unwrap();
    let output = uplink(home.path(), &room, None, &["logout"], "");
    assert_eq!(
        text(&output.stdout),
        "Signed out: this computer's sign-in is revoked. Revoked 1 replaced sign-in.\n"
    );
    let saved: Value = serde_json::from_slice(&std::fs::read(&config).unwrap()).unwrap();
    assert_eq!(saved, json!({ "url": room.url }));

    let output = uplink(home.path(), &room, None, &["logout", "--pending"], "");
    assert_eq!(
        text(&output.stdout),
        "No replaced sign-ins are waiting to be revoked.\n"
    );
}

#[test]
fn says_what_is_missing() {
    let (home, room) = (tempfile::tempdir().unwrap(), Room::start());
    let output = uplink(home.path(), &room, None, &["whoami"], "");
    assert_eq!(output.status.code(), Some(1));
    assert!(
        text(&output.stderr)
            .starts_with("not_configured: Not signed in. Run `uplink login --url <site url>`")
    );

    let output = uplink(
        home.path(),
        &room,
        Some("urk_agent"),
        &["bridge-board", "--json"],
        "",
    );
    let error: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(error["error"]["code"], "usage");
    assert_eq!(
        error["error"]["message"],
        "required option '--board-url <url>' not specified"
    );

    let output = uplink(home.path(), &room, None, &["guide"], "");
    assert!(text(&output.stdout).starts_with("Start here."));
}

#[test]
fn a_person_s_sign_in_refuses_endpoints_that_are_not_https() {
    let (home, room) = (tempfile::tempdir().unwrap(), Room::start());
    let output = uplink(home.path(), &room, None, &["login", "--no-browser"], "");
    assert_eq!(output.status.code(), Some(1));
    let expected = format!(
        "bad_response: {}/clerk named an endpoint that isn't HTTPS: {}/clerk/authorize\n",
        room.url, room.url
    );
    assert_eq!(text(&output.stderr), expected);
    assert!(!home.path().join("cli.json").exists(), "nothing is saved");
}
