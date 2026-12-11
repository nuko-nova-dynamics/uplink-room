//! Codex in a terminal the bridge starts with `codex` (ADR 0038).
//!
//! Interactive `codex` runs its session on a background app server that every client of the
//! person's Codex home shares, and its hooks run in that server, with the server's environment,
//! not the terminal's. So `uplink-bridge codex -- codex ARGS`, which such a terminal runs instead,
//! starts `codex app-server --listen unix://SOCK` itself, inside the terminal and with the bridge's
//! hooks, and runs the terminal UI on it with `--remote unix://SOCK`
//! (learn.chatgpt.com/docs/app-server.md, "Connect the CLI terminal UI"). The hooks then run with
//! this terminal's `UPLINK_TERMINAL_REF` and secret, and the person's Codex home stays as it is.
//!
//! The hooks go to the server as `-c` overrides, Codex's "session flags" layer, so they apply to
//! that session only. Codex runs a hook only once it is trusted, by a hash of its definition kept
//! under `hooks.state."<key>".trusted_hash`; the bridge passes that trust in the same layer, for
//! its own hooks only. Its first guess is Codex's hash (`hook_hash` in openai/codex at
//! rust-v0.166.0, codex-rs/hooks/src/engine/discovery.rs); when the server says it would trust
//! them by another (`hooks/list`, `currentHash`), the server starts again with that one.
//!
//! The hooks run `uplink-bridge codex-hook EVENT`, which reports the run's state and sends an
//! approval (`PermissionRequest`) to the room. Codex fires no hook when a turn fails, so the bridge
//! follows the session's thread on its server and hears `turn/completed` instead.
//!
//! Commands that open no session (`codex exec`, `codex login`) or pick their own server
//! (`--remote`, `--no-daemon`) run unchanged, as does any command on Windows.

use serde_json::{Value, json};

use crate::shell::quote_command;

/// The command a terminal runs instead of `command`, a command line that starts `codex`.
pub fn session_command(command: &str, bridge: &str) -> String {
    let wrapper = [bridge, "codex", "--"].map(str::to_owned);
    format!("{} {command}", quote_command(&wrapper))
}

/// The run state a Codex hook says. A turn runs from `UserPromptSubmit` to `Stop`, or to
/// `Interrupt` when the person stops it; `PermissionRequest` waits for an approval.
pub fn update(event: &str, payload: &Value) -> Option<Value> {
    Some(match event {
        "PermissionRequest" => {
            let input = &payload["tool_input"];
            let tool = payload["tool_name"].as_str().unwrap_or("this action");
            let text = match input["description"].as_str() {
                Some(description) if !description.is_empty() => description.to_owned(),
                _ => format!("Allow {tool}?"),
            };
            let mut prompt = json!({ "kind": "approval", "text": text });
            if let Some(command) = input["command"].as_str() {
                prompt["action"] = command.into();
            }
            json!({ "state": "waiting", "prompt": prompt })
        }
        "Stop" | "Interrupt" => json!({ "state": "done" }),
        "UserPromptSubmit" | "PreToolUse" | "PostToolUse" => json!({ "state": "working" }),
        _ => return None,
    })
}

#[cfg(unix)]
pub use unix::{Link, run_session};

#[cfg(windows)]
pub use windows::run_session;

#[cfg(windows)]
mod windows {
    /// Codex runs unchanged on Windows.
    pub async fn run_session(words: Vec<String>, _bridge_socket: String) -> i32 {
        let Some((program, args)) = words.split_first() else {
            eprintln!("Usage: uplink-bridge codex -- codex [ARGS]");
            return 2;
        };
        match tokio::process::Command::new(program)
            .args(args)
            .status()
            .await
        {
            Ok(status) => status.code().unwrap_or(1),
            Err(e) => {
                eprintln!("Couldn't start {program}: {e}");
                127
            }
        }
    }
}

#[cfg(unix)]
mod unix {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::os::unix::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::Stdio;
    use std::time::Duration;

    use futures_util::{SinkExt, StreamExt};
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};
    use tokio::net::UnixStream;
    use tokio::process::{Child, Command};
    use tokio::signal::unix::{SignalKind, signal};
    use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
    use tokio::task::JoinHandle;
    use tokio::time::{Instant, sleep, timeout};
    use tokio_tungstenite::WebSocketStream;
    use tokio_tungstenite::tungstenite::Message;

    use crate::local;
    use crate::shell::quote_command;

    /// The events the bridge hooks, in the order it passes them, and each one's timeout in seconds.
    const HOOKS: [(&str, u64); 7] = [
        ("SessionStart", 30),
        ("UserPromptSubmit", 30),
        ("PreToolUse", 30),
        ("PostToolUse", 30),
        ("PermissionRequest", 600),
        ("Stop", 30),
        // Codex allows an Interrupt hook at most 3 seconds.
        ("Interrupt", 3),
    ];

    /// `PreToolUse` → `pre_tool_use`: how Codex names an event in a hook's key and hash.
    fn label(event: &str) -> String {
        let mut label = String::new();
        for (at, c) in event.char_indices() {
            if c.is_ascii_uppercase() && at > 0 {
                label.push('_');
            }
            label.push(c.to_ascii_lowercase());
        }
        label
    }

    /// The hash Codex trusts a command hook by, for one hook alone in its matcher group: SHA-256 of
    /// the normalized hook as JSON with sorted keys. Codex 0.166.0 normalizes the timeout first:
    /// SessionEnd and Interrupt allow 1 to 3 seconds, every other event at least 1
    /// (`normalize_command_hook`). The bridge's hooks have no matcher.
    fn hook_hash(event: &str, command: &str, timeout: u64) -> String {
        let timeout = match event {
            "SessionEnd" | "Interrupt" => timeout.clamp(1, 3),
            _ => timeout.max(1),
        };
        let text = |text: &str| Value::from(text).to_string();
        let identity = format!(
            r#"{{"event_name":{},"hooks":[{{"async":false,"command":{},"timeout":{timeout},"type":"command"}}]}}"#,
            text(&label(event)),
            text(command),
        );
        let digest: String = Sha256::digest(identity.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        format!("sha256:{digest}")
    }

    /// A TOML basic string.
    fn toml(text: &str) -> String {
        let mut quoted = String::from("\"");
        for c in text.chars() {
            match c {
                '\\' | '"' => {
                    quoted.push('\\');
                    quoted.push(c);
                }
                '\u{0}'..='\u{1f}' | '\u{7f}' => quoted.push_str(&format!("\\u{:04x}", c as u32)),
                c => quoted.push(c),
            }
        }
        quoted.push('"');
        quoted
    }

    /// The `-c` values for a Codex terminal's app server, one per hooked event, each running `bridge`
    /// as `codex-hook EVENT`, then the trust for exactly those, by the hashes the server reported
    /// where it did. With each event, the key its hook has in the server's `hooks/list`.
    fn server_config(
        bridge: &str,
        hashes: &[(&str, String)],
    ) -> (Vec<String>, Vec<(&'static str, String)>) {
        let mut values = Vec::new();
        let mut keys = Vec::new();
        let mut state = Vec::new();
        for (event, timeout) in HOOKS {
            let command = quote_command(&[bridge, "codex-hook", event].map(str::to_owned));
            values.push(format!(
                "hooks.{event}=[{{hooks=[{{type=\"command\",command={},timeout={timeout}}}]}}]",
                toml(&command)
            ));
            // A hook's key names its layer, its event, its matcher group and its place in that group.
            let key = format!("/<session-flags>/config.toml:{}:0:0", label(event));
            let hash = hashes
                .iter()
                .find(|(named, _)| *named == event)
                .map_or_else(
                    || hook_hash(event, &command, timeout),
                    |(_, hash)| hash.clone(),
                );
            state.push(format!("{}={{trusted_hash={}}}", toml(&key), toml(&hash)));
            keys.push((event, key));
        }
        values.push(format!("hooks.state={{{}}}", state.join(",")));
        (values, keys)
    }

    /// Codex 0.166.0's subcommands (`codex --help`). Only `resume` and `fork` open a session in the
    /// terminal UI.
    const SUBCOMMANDS: &[&str] = &[
        "agents",
        "exec",
        "e",
        "review",
        "login",
        "logout",
        "mcp",
        "plugin",
        "app-server",
        "remote-control",
        "app",
        "completion",
        "update",
        "doctor",
        "sandbox",
        "debug",
        "apply",
        "a",
        "resume",
        "queue",
        "archive",
        "delete",
        "migrate-rollouts",
        "migrate-nfs-db",
        "unarchive",
        "fork",
        "cloud",
        "exec-server",
        "features",
        "help",
    ];
    const SESSION_SUBCOMMANDS: &[&str] = &["resume", "fork"];
    /// Codex's global options that take a value (`codex --help`), so their value isn't read as a
    /// subcommand.
    const VALUED: &[&str] = &[
        "-c",
        "--config",
        "--enable",
        "--disable",
        "--remote",
        "--remote-auth-token-env",
        "-i",
        "--image",
        "-m",
        "--model",
        "--local-provider",
        "-p",
        "--profile",
        "-s",
        "--sandbox",
        "-C",
        "--cd",
        "--add-dir",
        "-a",
        "--ask-for-approval",
    ];
    /// Options that change the server's config, so the wrapper gives them to its server too.
    const SERVER_OPTIONS: &[&str] = &["-c", "--config", "--enable", "--disable"];

    /// Whether `codex ARGS` opens a session the wrapper runs on a server of its own.
    fn runs_own_server(args: &[String]) -> bool {
        if args
            .iter()
            .any(|arg| arg == "--no-daemon" || arg == "--remote" || arg.starts_with("--remote="))
        {
            return false;
        }
        let mut words = args.iter();
        while let Some(arg) = words.next() {
            match arg.as_str() {
                "--" => return true,
                "-h" | "--help" | "-V" | "--version" => return false,
                valued if VALUED.contains(&valued) => {
                    words.next();
                }
                option if option.starts_with('-') => {}
                // The first word that isn't an option: a subcommand, or the session's first prompt.
                word => return !SUBCOMMANDS.contains(&word) || SESSION_SUBCOMMANDS.contains(&word),
            }
        }
        true
    }

    /// The person's options that change config, to give the server as well as the terminal UI.
    fn server_options(args: &[String]) -> Vec<String> {
        let mut kept = Vec::new();
        let mut words = args.iter();
        while let Some(arg) = words.next() {
            match arg.as_str() {
                "--" => break,
                option if SERVER_OPTIONS.contains(&option) => {
                    kept.push(arg.clone());
                    kept.extend(words.next().cloned());
                }
                "--strict-config" => kept.push(arg.clone()),
                option
                    if ["--config=", "--enable=", "--disable="]
                        .iter()
                        .any(|prefix| option.starts_with(prefix)) =>
                {
                    kept.push(arg.clone());
                }
                valued if VALUED.contains(&valued) => {
                    words.next();
                }
                _ => {}
            }
        }
        kept
    }

    /// How long the app server has to open its socket (codexSession.ts, startMs).
    const START_WAIT: Duration = Duration::from_secs(15);
    /// How long the handshake and `initialize` may take (codexAppServer.ts, `open`).
    const OPEN_TIMEOUT: Duration = Duration::from_secs(5);
    /// How long the server has to list its hooks (codexSession.ts, hookTrust).
    const LIST_TIMEOUT: Duration = Duration::from_secs(15);
    /// How long the server has to stop before it is killed (codexSession.ts, stopServer).
    const STOP_WAIT: Duration = Duration::from_secs(3);
    /// How long the bridge has to hear where the server is (codexSession.ts, register).
    const REGISTER_TIMEOUT: Duration = Duration::from_secs(5);

    /// A connection to a Codex app server: WebSocket over its Unix socket, JSON-RPC 2.0 without
    /// the `jsonrpc` header.
    struct AppServer {
        socket: WebSocketStream<UnixStream>,
        next: u64,
        /// The server's name and version, as `initialize` answered (`codex_cli_rs/0.166.0 …`).
        user_agent: Option<String>,
    }

    impl AppServer {
        async fn open(path: &Path) -> Result<Self, String> {
            let opening = async {
                let path = std::fs::canonicalize(path).map_err(|e| e.to_string())?;
                let stream = UnixStream::connect(path).await.map_err(|e| e.to_string())?;
                let (socket, _) = tokio_tungstenite::client_async("ws://localhost/", stream)
                    .await
                    .map_err(|e| e.to_string())?;
                let mut server = Self {
                    socket,
                    next: 1,
                    user_agent: None,
                };
                let client = json!({ "clientInfo": { "name": "uplink_room", "title": "Uplink Room", "version": "1" } });
                let init = server.call("initialize", client).await?;
                server.user_agent = init["userAgent"].as_str().map(str::to_owned);
                server
                    .send(json!({ "method": "initialized", "params": {} }))
                    .await?;
                Ok(server)
            };
            timeout(OPEN_TIMEOUT, opening)
                .await
                .unwrap_or_else(|_| Err("Codex's app server didn't answer.".into()))
        }

        async fn send(&mut self, message: Value) -> Result<(), String> {
            self.socket
                .send(Message::text(message.to_string()))
                .await
                .map_err(|e| e.to_string())
        }

        /// Sends a call and gives its id, for an answer read elsewhere.
        async fn ask(&mut self, method: &str, params: Value) -> Result<u64, String> {
            let id = self.next;
            self.next += 1;
            self.send(json!({ "method": method, "id": id, "params": params }))
                .await?;
            Ok(id)
        }

        async fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
            let id = self.ask(method, params).await?;
            while let Some(message) = self.socket.next().await {
                let Ok(Message::Text(text)) = message else {
                    continue;
                };
                let Ok(mut reply) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };
                // Notifications, and requests the person's terminal answers, aren't this call's.
                if reply.get("method").is_some() || reply["id"] != id {
                    continue;
                }
                return match reply.get("error") {
                    Some(error) => Err(error["message"]
                        .as_str()
                        .map_or_else(|| error.to_string(), str::to_owned)),
                    None => Ok(reply["result"].take()),
                };
            }
            Err("Codex's app server closed the connection before it answered.".into())
        }
    }

    /// Runs `codex ARGS` (`words`) in this terminal as the module comment says, and gives the exit
    /// code a shell would report for it.
    pub async fn run_session(words: Vec<String>, bridge_socket: String) -> i32 {
        let Some((program, args)) = words.split_first() else {
            eprintln!("Usage: uplink-bridge codex -- codex [ARGS]");
            return 2;
        };
        let terminal = std::env::var("UPLINK_TERMINAL_REF").unwrap_or_default();
        let secret = std::env::var("UPLINK_TERMINAL_SECRET").unwrap_or_default();
        if terminal.is_empty() || secret.is_empty() || !runs_own_server(args) {
            return exec(program, args);
        }
        let socket = match socket_folder() {
            Ok(folder) => {
                let digest = Sha256::digest(terminal.as_bytes());
                let name: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
                folder.join(format!("{name}.sock"))
            }
            Err(reason) => {
                eprintln!("Uplink Room: {reason} So this Codex session won't report to the room.");
                return exec(program, args);
            }
        };
        let _ = std::fs::remove_file(&socket);
        let mut server = Server {
            program: program.clone(),
            socket,
            given: server_options(args),
            child: None,
        };
        // Until the terminal UI runs, a closing terminal, a kill or Ctrl+C stops the server first.
        let started = tokio::select! {
            started = server.start() => Ok(started),
            number = ended_by_signal() => Err(number),
        };
        let pid = match started {
            Ok(Ok(pid)) => pid,
            Ok(Err(problem)) => {
                server.stop().await;
                eprintln!("Uplink Room: {problem}");
                return exec(program, args);
            }
            Err(number) => {
                server.stop().await;
                return 128 + number;
            }
        };
        let register = |extra: Value| {
            let mut request =
                json!({ "type": "codex-server", "terminalId": terminal, "secret": secret });
            if let (Some(request), Value::Object(extra)) = (request.as_object_mut(), extra) {
                request.extend(extra);
            }
            let bridge_socket = bridge_socket.clone();
            async move {
                let _ = timeout(REGISTER_TIMEOUT, local::request(&bridge_socket, request)).await;
            }
        };
        let address = format!("unix://{}", server.socket.display());
        register(json!({ "socket": server.socket, "pid": pid })).await;
        let mut tui = vec!["--remote".to_owned(), address];
        tui.extend(args.iter().cloned());
        let code = run_tui(program, &tui).await;
        server.stop().await;
        register(json!({ "ended": true })).await;
        code
    }

    /// The terminal's Codex app server, which the wrapper starts and stops.
    struct Server {
        program: String,
        socket: PathBuf,
        given: Vec<String>,
        child: Option<Child>,
    }

    impl Server {
        /// Starts the server and gives its process id once it will run the bridge's hooks, or
        /// says why it won't. A Codex that hashes hooks differently from the bridge starts again
        /// with the hashes it trusts them by.
        async fn start(&mut self) -> Result<u32, String> {
            let bridge = std::env::current_exe()
                .map_err(|e| format!("Couldn't find the bridge's own program: {e}."))?;
            let bridge = bridge.to_string_lossy();
            let (mut pid, mut trust) = self.launch(&bridge, &[]).await?;
            if let Trust::Untrusted { hashes, .. } = trust {
                self.stop().await;
                (pid, trust) = self.launch(&bridge, &hashes).await?;
            }
            match trust {
                Trust::Trusted => Ok(pid),
                Trust::Untrusted { codex, events, .. } => Err(refused(
                    codex,
                    &format!("it doesn't trust them ({})", events.join(", ")),
                )),
                Trust::Refused(codex, problem) => Err(refused(codex, &problem)),
            }
        }

        /// Starts the server with the bridge's hooks, trusted by `hashes` where given, and asks
        /// it whether it will run them.
        async fn launch(
            &mut self,
            bridge: &str,
            hashes: &[(&str, String)],
        ) -> Result<(u32, Trust), String> {
            let didnt_start = "Codex's app server didn't start, so this session runs without the room: it won't report its state or send approvals to the room.";
            let (values, keys) = server_config(bridge, hashes);
            let child = Command::new(&self.program)
                .args(["app-server", "--listen"])
                .arg(format!("unix://{}", self.socket.display()))
                .args(&self.given)
                .args(values.iter().flat_map(|value| ["-c", value]))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                // Its own process group, so Ctrl+C in a program Codex starts doesn't reach it,
                // and it ends with the MCP servers it started.
                .process_group(0)
                .spawn()
                .map_err(|_| didnt_start.to_owned())?;
            let pid = child.id().unwrap_or_default();
            self.child = Some(child);
            if !self.ready().await {
                return Err(didnt_start.into());
            }
            Ok((pid, trust(&self.socket, &keys).await))
        }

        /// Whether the server takes connections on its socket before it exited or the wait ran
        /// out. The socket's file comes a moment before the server listens on it, and a connection
        /// in between is refused, so only an accepted one counts.
        async fn ready(&mut self) -> bool {
            let deadline = Instant::now() + START_WAIT;
            while Instant::now() < deadline {
                if self.socket.exists() && UnixStream::connect(&self.socket).await.is_ok() {
                    return true;
                }
                let exited = self
                    .child
                    .as_mut()
                    .is_none_or(|child| !matches!(child.try_wait(), Ok(None)));
                if exited {
                    return false;
                }
                sleep(Duration::from_millis(50)).await;
            }
            false
        }

        /// Ends the server and its process group, at once if it won't stop, and removes its
        /// socket.
        async fn stop(&mut self) {
            if let Some(mut child) = self.child.take()
                && let Some(pid) = child.id()
            {
                let group = -(pid as i32);
                // SAFETY: kill only sends a signal; the group is the server's own.
                unsafe { libc::kill(group, libc::SIGTERM) };
                if timeout(STOP_WAIT, child.wait()).await.is_err() {
                    // SAFETY: as above.
                    unsafe { libc::kill(group, libc::SIGKILL) };
                    let _ = child.wait().await;
                }
            }
            let _ = std::fs::remove_file(&self.socket);
        }
    }

    fn refused(codex: Option<String>, problem: &str) -> String {
        let codex = codex.unwrap_or_else(|| "This Codex".into());
        format!(
            "{codex} won't run the bridge's hooks: {problem}. So this session runs without the room: it won't report its state or send approvals to the room."
        )
    }

    enum Trust {
        Trusted,
        /// Every hook is listed, but `events` aren't trusted: with the hashes the server would
        /// trust them all by, and the server's name.
        Untrusted {
            hashes: Vec<(&'static str, String)>,
            codex: Option<String>,
            events: Vec<&'static str>,
        },
        /// The server's name, if it said it, and why it won't run them.
        Refused(Option<String>, String),
    }

    /// Whether the server will run the bridge's hooks, which it says in `hooks/list`: each
    /// listed under its key, enabled, and trusted.
    async fn trust(socket: &Path, keys: &[(&'static str, String)]) -> Trust {
        let mut server = match AppServer::open(socket).await {
            Ok(server) => server,
            Err(e) => return Trust::Refused(None, format!("it couldn't list its hooks ({e})")),
        };
        let codex = server.user_agent.clone();
        let listed = match timeout(LIST_TIMEOUT, server.call("hooks/list", json!({}))).await {
            Ok(Ok(listed)) => listed,
            Ok(Err(e)) => {
                return Trust::Refused(codex, format!("it couldn't list its hooks ({e})"));
            }
            Err(_) => {
                let e = "Codex's app server didn't answer hooks/list.";
                return Trust::Refused(codex, format!("it couldn't list its hooks ({e})"));
            }
        };
        let hooks: Vec<&Value> = listed["data"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|entry| entry["hooks"].as_array().into_iter().flatten())
            .collect();
        let (mut hashes, mut unlisted, mut off, mut untrusted) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for (event, key) in keys {
            let hook = hooks.iter().find(|hook| hook["key"] == key.as_str());
            let Some((hook, hash)) =
                hook.and_then(|hook| Some((hook, hook["currentHash"].as_str()?)))
            else {
                unlisted.push(*event);
                continue;
            };
            hashes.push((*event, hash.to_owned()));
            if hook["enabled"] == false {
                off.push(*event);
            } else if hook["trustStatus"] != "trusted" {
                untrusted.push(*event);
            }
        }
        if !unlisted.is_empty() {
            let problem = format!(
                "it didn't load them ({}; are hooks turned off?)",
                unlisted.join(", ")
            );
            return Trust::Refused(codex, problem);
        }
        if !off.is_empty() {
            return Trust::Refused(
                codex,
                format!("they're turned off in /hooks ({})", off.join(", ")),
            );
        }
        if !untrusted.is_empty() {
            return Trust::Untrusted {
                hashes,
                codex,
                events: untrusted,
            };
        }
        Trust::Trusted
    }

    /// A folder only this user can use, for the session's socket: short, since a Unix socket's
    /// path is limited.
    fn socket_folder() -> Result<PathBuf, String> {
        use std::os::unix::fs::DirBuilderExt;
        // SAFETY: getuid has no preconditions.
        let uid = unsafe { libc::getuid() };
        let folder = std::env::temp_dir().join(format!("uplink-codex-{uid}"));
        let _ = std::fs::DirBuilder::new().mode(0o700).create(&folder);
        // Checked without following a link: another user could have made it first.
        match std::fs::symlink_metadata(&folder) {
            Ok(found)
                if found.is_dir()
                    && found.uid() == uid
                    && found.permissions().mode() & 0o077 == 0 =>
            {
                Ok(folder)
            }
            _ => Err(format!(
                "{} isn't a private folder of this user's.",
                folder.display()
            )),
        }
    }

    /// Runs the program in place of this one, as a shell would, when the room isn't involved.
    fn exec(program: &str, args: &[String]) -> i32 {
        let e = std::process::Command::new(program).args(args).exec();
        eprintln!("Couldn't start {program}: {e}");
        127
    }

    /// Runs Codex's terminal UI and gives its exit code. It decides what Ctrl+C does, so the
    /// wrapper ignores that; a closing terminal or a kill goes on to it.
    async fn run_tui(program: &str, args: &[String]) -> i32 {
        let mut child = match Command::new(program).args(args).spawn() {
            Ok(child) => child,
            Err(e) => {
                eprintln!("Couldn't start {program}: {e}");
                return 127;
            }
        };
        let (Ok(mut interrupt), Ok(mut hangup), Ok(mut terminate)) = (
            signal(SignalKind::interrupt()),
            signal(SignalKind::hangup()),
            signal(SignalKind::terminate()),
        ) else {
            return exit_code(child.wait().await);
        };
        loop {
            let forward = tokio::select! {
                status = child.wait() => return exit_code(status),
                _ = interrupt.recv() => continue,
                _ = hangup.recv() => libc::SIGHUP,
                _ = terminate.recv() => libc::SIGTERM,
            };
            if let Some(pid) = child.id() {
                // SAFETY: kill only sends a signal, to the terminal UI this wrapper started.
                unsafe { libc::kill(pid as i32, forward) };
            }
        }
    }

    fn exit_code(status: std::io::Result<std::process::ExitStatus>) -> i32 {
        use std::os::unix::process::ExitStatusExt;
        match status {
            Ok(status) => status
                .code()
                .unwrap_or_else(|| 128 + status.signal().unwrap_or_default()),
            Err(_) => 1,
        }
    }

    /// Settles with the number of the first signal that would end the wrapper.
    async fn ended_by_signal() -> i32 {
        let (Ok(mut interrupt), Ok(mut hangup), Ok(mut terminate)) = (
            signal(SignalKind::interrupt()),
            signal(SignalKind::hangup()),
            signal(SignalKind::terminate()),
        ) else {
            return std::future::pending().await;
        };
        tokio::select! {
            _ = interrupt.recv() => libc::SIGINT,
            _ = hangup.recv() => libc::SIGHUP,
            _ = terminate.recv() => libc::SIGTERM,
        }
    }

    /// The bridge's side of a terminal's Codex server, once `uplink-bridge codex` registered it.
    /// It follows the thread the session's hooks name, so it hears a turn that fails.
    pub struct Link {
        /// The server's process, which the bridge ends with the terminal if the wrapper couldn't.
        pid: Option<i32>,
        threads: UnboundedSender<String>,
        task: JoinHandle<()>,
    }

    impl Drop for Link {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    impl Link {
        /// Follows the server at `socket`. A failed turn goes to `report`, tagged with `key`.
        pub fn start(
            socket: PathBuf,
            pid: Option<i32>,
            key: u64,
            report: UnboundedSender<(u64, Value)>,
        ) -> Self {
            let (threads, named) = unbounded_channel();
            let task = tokio::spawn(follow(socket, named, key, report));
            Self { pid, threads, task }
        }

        /// A hook named the session's thread. A new one (`/new`, `/resume`) replaces the old.
        pub fn bind(&self, thread: &str) {
            let _ = self.threads.send(thread.into());
        }

        /// The terminal's program exited. The wrapper stops the server and says so before it
        /// exits, so a server still registered outlived it (it was killed): it ends now.
        pub fn end(self) {
            if let Some(pid) = self.pid {
                // SAFETY: kill only sends a signal, to the server's own process group.
                unsafe { libc::kill(-pid, libc::SIGTERM) };
            }
        }
    }

    enum Next {
        Named(Option<String>),
        Heard(Option<Result<Message, tokio_tungstenite::tungstenite::Error>>),
    }

    async fn heard(server: &mut Option<AppServer>) -> Next {
        match server {
            Some(server) => Next::Heard(server.socket.next().await),
            None => std::future::pending().await,
        }
    }

    /// Keeps one connection open to hear the thread's `turn/completed`, opened again after it
    /// closes. A thread can be followed (`thread/resume`) only after its first message, so every
    /// hook that names it tries again until one works.
    async fn follow(
        socket: PathBuf,
        mut named: UnboundedReceiver<String>,
        key: u64,
        report: UnboundedSender<(u64, Value)>,
    ) {
        let mut server: Option<AppServer> = None;
        let mut thread: Option<String> = None;
        let mut followed: Option<String> = None;
        let mut asked: Vec<(u64, String)> = Vec::new();
        loop {
            let next = tokio::select! {
                name = named.recv() => Next::Named(name),
                message = heard(&mut server) => message,
            };
            match next {
                Next::Named(None) => return,
                Next::Named(Some(name)) => {
                    if followed.as_ref() == Some(&name) {
                        continue;
                    }
                    thread = Some(name.clone());
                    if server.is_none() {
                        server = AppServer::open(&socket).await.ok();
                    }
                    let resume = json!({ "threadId": name, "excludeTurns": true });
                    if let Some(open) = server.as_mut() {
                        match open.ask("thread/resume", resume).await {
                            Ok(id) => asked.push((id, name)),
                            Err(_) => server = None,
                        }
                    }
                }
                Next::Heard(Some(Ok(Message::Text(text)))) => {
                    let Ok(message) = serde_json::from_str::<Value>(&text) else {
                        continue;
                    };
                    if let Some(at) = asked.iter().position(|(id, _)| message["id"] == *id) {
                        let (_, resumed) = asked.swap_remove(at);
                        if message.get("error").is_none() {
                            followed = Some(resumed);
                        }
                    } else if message["method"] == "turn/completed"
                        && message.get("id").is_none()
                        && thread
                            .as_deref()
                            .is_some_and(|t| message["params"]["threadId"] == t)
                        && message["params"]["turn"]["status"] == "failed"
                    {
                        let _ = report.send((key, json!({ "state": "failed" })));
                    }
                }
                Next::Heard(Some(Ok(_))) => {}
                Next::Heard(_) => {
                    server = None;
                    followed = None;
                    asked.clear();
                }
            }
        }
    }
}
