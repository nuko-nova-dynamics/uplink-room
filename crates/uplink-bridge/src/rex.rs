//! Rex tabs (ADR 0019). A Rex tab whose program runs through `uplink-bridge rex-host` connects to
//! the bridge over its local socket, and the bridge can then share it like any terminal; for a run
//! the room starts "In Rex", the bridge opens such a tab itself. Every call to Rex goes through its
//! CLI with `--autostart=false`, so the bridge never starts a Rex server. Only labels and counts are
//! read from Rex, never what a tab shows. Rex tabs are offered on macOS and Linux only.

use std::collections::{HashMap, HashSet};
use std::env;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};

use crate::adapters::{Follower, program_status};
use crate::local::{self, Kept, LocalError};
use crate::shell::{expand_home, quote_command};

/// In `register_machine`'s `tools`: this bridge opens and shares Rex tabs.
pub const TOOL: &str = "rex-tabs";
/// In the room's features: it takes `rex_found` and `terminal_size`.
pub const FEATURE: &str = "rex";
/// The Rex session the room's runs open in, made when it's missing.
const ROOM_SESSION: &str = "Uplink Room";
/// How often the bridge looks at Rex's sessions (DISCOVERY_MS in packages/bridge/src/rex/tabs.ts).
pub const DISCOVERY: Duration = Duration::from_secs(30);
/// How long a run the room starts in Rex waits for its tab to connect (OPEN_WAIT_MS, tabs.ts).
const OPEN_WAIT: Duration = Duration::from_secs(20);
/// Rex keeps labels to 128 characters (LABEL_MAX, tabs.ts).
const LABEL_MAX: usize = 128;
/// A Rex call's limits (rexJson in packages/bridge/src/rex/rexCli.ts).
const CALL_WAIT: Duration = Duration::from_secs(10);
const MOST_OUTPUT: u64 = 4 * 1024 * 1024;
/// How long a tab's run state waits for `rex events` to start before it reads the tab's status
/// anyway (SNAPSHOT_WAIT_MS in packages/bridge/src/adapters/rex.ts).
const SNAPSHOT_WAIT: Duration = Duration::from_secs(2);
/// A host never sends a line this long; a client that does isn't one (tabs.ts).
const MOST_LINE: u64 = 8 * 1024 * 1024;
/// Rex's name for a terminal block, the only kind of tab that can be shared.
const TERMINAL_BLOCK: &str = "com.superlogical.terminal";

/// Where Rex's CLI is: `UPLINK_REX`, else `rex` on PATH, `~/.local/bin/rex`, or the one inside Rex
/// Beta.app. The desktop app starts its bridge with a GUI app's short PATH, which usually lacks
/// `~/.local/bin`.
#[cfg(unix)]
pub fn executable() -> Option<PathBuf> {
    if let Some(chosen) = env::var_os("UPLINK_REX").filter(|chosen| !chosen.is_empty()) {
        return resolve(Path::new(&chosen));
    }
    let home = env::home_dir().unwrap_or_default();
    [
        PathBuf::from("rex"),
        home.join(".local/bin/rex"),
        "/Applications/Rex Beta.app/Contents/Helpers/Rex Server.rex/Contents/MacOS/rex".into(),
    ]
    .iter()
    .find_map(|name| resolve(name))
}

#[cfg(windows)]
pub fn executable() -> Option<PathBuf> {
    None
}

/// A program by this path, or by this name on PATH, that can run.
#[cfg(unix)]
fn resolve(name: &Path) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let runs = |path: &Path| {
        path.metadata()
            .is_ok_and(|found| found.is_file() && found.permissions().mode() & 0o111 != 0)
    };
    if name.components().count() > 1 {
        return runs(name).then(|| name.into());
    }
    env::split_paths(&env::var_os("PATH")?)
        .map(|dir| dir.join(name))
        .find(|path| runs(path))
}

/// Runs one Rex command and reads its JSON answer. `REX_SERVER` goes as `-S`: Rex reads it only as
/// a default and goes on to the computer's own server when the one it names is gone, so a bridge
/// set up for one server could act on another.
async fn call(rex: &Path, args: &[&str]) -> Result<Value, String> {
    let server = env::var("REX_SERVER")
        .ok()
        .filter(|server| !server.is_empty());
    let mut child = Command::new(rex)
        .arg("--autostart=false")
        .args(server.iter().flat_map(|server| ["-S", server]))
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("Could not run Rex: {e}"))?;
    let mut out = child.stdout.take().expect("piped");
    let mut err = child.stderr.take().expect("piped");
    let answered = async move {
        let (mut output, mut errors) = (Vec::new(), Vec::new());
        let mut limited = (&mut out).take(MOST_OUTPUT + 1);
        let (read, _) = tokio::join!(
            limited.read_to_end(&mut output),
            err.read_to_end(&mut errors)
        );
        read.map_err(|e| format!("Could not read Rex's answer: {e}"))?;
        if output.len() as u64 > MOST_OUTPUT {
            return Err("Rex wrote too much output.".into());
        }
        let status = child.wait().await.map_err(|e| format!("Rex failed: {e}"))?;
        if !status.success() {
            let said = String::from_utf8_lossy(&errors);
            let first = said.trim().lines().next().unwrap_or_default().to_owned();
            return Err(match first.is_empty() {
                true => format!("rex exited with {}", status.code().unwrap_or(-1)),
                false => first,
            });
        }
        let text = String::from_utf8_lossy(&output);
        match text.trim() {
            "" => Ok(Value::Null),
            text => {
                serde_json::from_str(text).map_err(|e| format!("Rex's answer wasn't JSON: {e}"))
            }
        }
    };
    timeout(CALL_WAIT, answered)
        .await
        .unwrap_or_else(|_| Err("Rex didn't answer in time.".into()))
}

/// The first terminal block a `rex new` or `rex window new` answer names.
fn opened_block(opened: &Value) -> Option<String> {
    let block = match &opened["block_ids"][0] {
        Value::Null => &opened["initial_windows"][0]["block_ids"][0],
        block => block,
    };
    block.as_str().map(Into::into)
}

/// Opens a tab running `host` (a `rex-host` command line) in `session`, or in a new "Uplink Room"
/// session when there's none. `--interactive`: the program finds what the person's own tabs find
/// on PATH (version managers set up in `.zshrc`).
async fn open_tab(
    rex: &Path,
    session: Option<&str>,
    title: &str,
    cwd: &str,
    focus: bool,
    host: &[String],
) -> Result<Value, String> {
    let mut args = match session {
        Some(session) => vec!["window", "new", "-s", session, title],
        None => vec!["new", ROOM_SESSION, "--window", title],
    };
    args.extend(["-c", cwd, "--interactive", "--json"]);
    if !focus && session.is_some() {
        args.push("--focus=false");
    }
    args.push("--");
    args.extend(host.iter().map(String::as_str));
    call(rex, &args).await
}

/// The id of the "Uplink Room" session, if Rex has one. Fails when no Rex server answers.
async fn room_session(rex: &Path) -> Result<Option<String>, String> {
    let listed = call(rex, &["ls", "--json"]).await?;
    let sessions = listed["sessions"].as_array().cloned().unwrap_or_default();
    Ok(sessions
        .iter()
        .find(|s| {
            s["label"].as_str().unwrap_or_default().to_lowercase() == ROOM_SESSION.to_lowercase()
        })
        .and_then(|s| s["session_id"].as_str())
        .map(Into::into))
}

/// The words that start a tab's `rex-host`, which connects back to the bridge at `socket`.
fn host_words(
    socket: &str,
    terminal: Option<&str>,
    command: Option<&str>,
) -> Result<Vec<String>, String> {
    let bridge = env::current_exe().map_err(|e| format!("Could not find this program: {e}"))?;
    let mut words = vec![
        bridge.to_string_lossy().into_owned(),
        "rex-host".into(),
        "--socket".into(),
        socket.into(),
    ];
    if let Some(terminal) = terminal {
        words.extend(["--terminal".into(), terminal.into()]);
    }
    if let Some(command) = command {
        words.extend(["--command".into(), command.into()]);
    }
    Ok(words)
}

/// What a host tells the bridge after its hello.
pub enum HostEvent {
    Output(String),
    Size(u16, u16),
    /// The program exited. `closed`: the tab closed first (or Rex quit), which ended it.
    Exit {
        code: i64,
        closed: bool,
    },
}

/// What comes back to the bridge's loop from its Rex tabs.
pub enum News {
    /// From the host on connection `conn`.
    Host(u64, HostEvent),
    Looked(Found),
    /// Rex opened the tab for a run the room started (its session and tab, when Rex said), or
    /// couldn't, with the reason the room hears.
    Opened(String, Result<Option<(String, String)>, &'static str>),
    /// A run the room started waited OPEN_WAIT for its tab.
    OpenExpired(String),
}

/// What the last look at Rex found: whether a Rex server answered, each hosted tab's session and
/// tab labels, and how many other terminal tabs Rex has (which can't be shared).
#[derive(Default)]
pub struct Found {
    running: bool,
    labels: HashMap<String, (String, String)>,
    others: usize,
}

/// One `rex-host` connected to the bridge.
struct Host {
    session: String,
    block: String,
    command: String,
    cwd: String,
    size: (u16, u16),
    to_host: UnboundedSender<Value>,
    reading: JoinHandle<()>,
}

impl Drop for Host {
    fn drop(&mut self) {
        self.reading.abort();
    }
}

/// A run the room started in Rex, waiting for its tab's host.
struct Waiting {
    /// The room's `start_terminal`.
    message: Value,
    /// Where Rex opened it, to close a tab that never connects.
    opened: Option<(String, String)>,
}

/// The Rex tabs on this machine that the bridge can share.
pub struct Tabs {
    rex: Option<PathBuf>,
    socket: String,
    news: UnboundedSender<News>,
    hosts: HashMap<u64, Host>,
    next_conn: u64,
    found: Found,
    looking: bool,
    look_again: bool,
    reporting: bool,
    last_report: Option<Value>,
    waiting: HashMap<String, Waiting>,
}

impl Tabs {
    pub fn new(socket: &str, news: UnboundedSender<News>) -> Self {
        Self {
            rex: executable(),
            socket: socket.into(),
            news,
            hosts: HashMap::new(),
            next_conn: 0,
            found: Found::default(),
            looking: false,
            look_again: false,
            reporting: false,
            last_report: None,
            waiting: HashMap::new(),
        }
    }

    /// Whether this machine can open and share Rex tabs: it has Rex's CLI, and isn't Windows.
    pub fn available(&self) -> bool {
        self.rex.is_some()
    }

    /// A host connected. Returns its connection, and the room's run it is when the room started it.
    pub fn connect(&mut self, (hello, stream): Kept) -> Option<(u64, Option<Value>)> {
        let text = |field: &str| hello[field].as_str().map(str::to_owned);
        let size = |field: &str| hello[field].as_u64().and_then(|n| u16::try_from(n).ok());
        let (Some(session), Some(block), Some(cols), Some(rows)) =
            (text("session"), text("block"), size("cols"), size("rows"))
        else {
            return None;
        };
        self.rex.as_ref()?;
        let conn = self.next_conn;
        self.next_conn += 1;
        let (read, mut write) = tokio::io::split(stream);
        let (to_host, mut queued) = unbounded_channel::<Value>();
        tokio::spawn(async move {
            while let Some(message) = queued.recv().await {
                if write
                    .write_all(format!("{message}\n").as_bytes())
                    .await
                    .is_err()
                {
                    return;
                }
            }
            let _ = write.shutdown().await;
        });
        let news = self.news.clone();
        let reading = tokio::spawn(async move {
            let mut read = BufReader::new(read);
            loop {
                let mut line = Vec::new();
                match (&mut read)
                    .take(MOST_LINE)
                    .read_until(b'\n', &mut line)
                    .await
                {
                    Ok(_) if line.last() == Some(&b'\n') => {}
                    _ => break,
                }
                let Some(event) = host_event(&line) else {
                    continue;
                };
                let exited = matches!(event, HostEvent::Exit { .. });
                let _ = news.send(News::Host(conn, event));
                if exited {
                    return;
                }
            }
            // A host that goes away without saying its program exited took the program with it.
            let _ = news.send(News::Host(
                conn,
                HostEvent::Exit {
                    code: 129,
                    closed: true,
                },
            ));
        });
        self.hosts.insert(
            conn,
            Host {
                session,
                block,
                command: text("command").unwrap_or_default(),
                cwd: text("cwd").unwrap_or_default(),
                size: (cols, rows),
                to_host,
                reading,
            },
        );
        self.look();
        let room_run = text("terminalId").and_then(|id| self.waiting.remove(&id));
        Some((conn, room_run.map(|waiting| waiting.message)))
    }

    /// A host's program exited, and its tab can't be shared any more.
    pub fn gone(&mut self, conn: u64) {
        if self.hosts.remove(&conn).is_some() {
            self.look();
        }
    }

    pub fn set_size(&mut self, conn: u64, size: (u16, u16)) {
        if let Some(host) = self.hosts.get_mut(&conn) {
            host.size = size;
        }
    }

    /// Looks at Rex's sessions in the background; a look asked for during one follows it.
    pub fn look(&mut self) {
        let Some(rex) = self.rex.clone() else {
            return;
        };
        if std::mem::replace(&mut self.looking, true) {
            self.look_again = true;
            return;
        }
        let hosted: HashSet<String> = self.hosts.values().map(|host| host.block.clone()).collect();
        let news = self.news.clone();
        tokio::spawn(async move {
            let _ = news.send(News::Looked(look(&rex, &hosted).await));
        });
    }

    pub fn looked(&mut self, found: Found) {
        self.found = found;
        self.looking = false;
        if std::mem::take(&mut self.look_again) {
            self.look();
        }
    }

    /// The room takes `rex_found` from now on.
    pub fn enable_reports(&mut self) {
        self.reporting = self.available();
    }

    /// `rex_found`, when the room takes it and what it would see changed. `shared` names the
    /// terminal sharing each connection that is shared.
    pub fn report(&mut self, shared: &HashMap<u64, String>) -> Option<Value> {
        if !self.reporting {
            return None;
        }
        let report = json!({ "v": 1, "type": "rex_found", "running": self.found.running,
            "tabs": self.list(shared), "otherTabs": self.found.others });
        if self.last_report.as_ref() == Some(&report) {
            return None;
        }
        self.last_report = Some(report.clone());
        Some(report)
    }

    /// The tabs the bridge can share, as the room sees them.
    pub fn list(&self, shared: &HashMap<u64, String>) -> Vec<Value> {
        let mut tabs: Vec<Value> = self
            .hosts
            .iter()
            .map(|(conn, host)| {
                let (session, title) = self.labels(host);
                let mut tab = json!({ "tabRef": host.block, "sessionRef": host.session,
                    "session": session, "title": title, "command": host.command });
                if !host.cwd.is_empty() {
                    tab["cwd"] = host.cwd.clone().into();
                }
                if let Some(terminal) = shared.get(conn) {
                    tab["terminalRef"] = terminal.clone().into();
                }
                tab
            })
            .collect();
        let key = |tab: &Value| (tab["session"].to_string(), tab["title"].to_string());
        tabs.sort_by_key(key);
        tabs
    }

    fn labels(&self, host: &Host) -> (String, String) {
        let (session, title) = self
            .found
            .labels
            .get(&host.block)
            .cloned()
            .unwrap_or_default();
        (
            session,
            if title.is_empty() {
                host.command.clone()
            } else {
                title
            },
        )
    }

    /// A connected tab by its id, the end of it (at least four characters), or its label: its
    /// connection and its id.
    pub fn find(&self, target: &str) -> Option<(u64, String)> {
        let found = |conn: u64| (conn, self.hosts[&conn].block.clone());
        if let Some(conn) = self.find_block(target) {
            return Some(found(conn));
        }
        let lower = target.to_lowercase();
        let matches: Vec<u64> = self
            .hosts
            .iter()
            .filter(|(_, host)| {
                (target.len() >= 4 && host.block.ends_with(target))
                    || self.labels(host).1.to_lowercase() == lower
            })
            .map(|(&conn, _)| conn)
            .collect();
        match matches[..] {
            [conn] => Some(found(conn)),
            _ => None,
        }
    }

    pub fn find_block(&self, block: &str) -> Option<u64> {
        self.hosts
            .iter()
            .find(|(_, host)| host.block == block)
            .map(|(&conn, _)| conn)
    }

    /// Ends the program in a tab the room started.
    pub fn kill(&self, conn: u64) {
        if let Some(host) = self.hosts.get(&conn) {
            let _ = host.to_host.send(json!({ "type": "kill" }));
        }
    }

    /// Starts sharing a connected tab: its host sends its output from now on. `owns`: the room
    /// started it, so ending the terminal ends its program; a person's tab only stops sharing.
    pub fn share(&self, conn: u64, owns: bool) -> Option<Shared> {
        let host = self.hosts.get(&conn)?;
        let _ = host.to_host.send(json!({ "type": "stream", "on": true }));
        Some(Shared {
            conn,
            owns,
            rex: self.rex.clone()?,
            session: host.session.clone(),
            block: host.block.clone(),
            command: host.command.clone(),
            cwd: host.cwd.clone(),
            size: host.size,
            to_host: host.to_host.clone(),
        })
    }

    /// Opens a Rex tab for the room's `start_terminal` with `inRex`, in the "Uplink Room" session.
    /// The tab doesn't take focus. Its host connecting, or the reason it can't, comes as news.
    pub fn open(&mut self, message: &Value, one_shot: bool, no_color: bool) {
        let (Some(rex), Some(id)) = (self.rex.clone(), message["terminalId"].as_str()) else {
            return;
        };
        let title: String = match message["title"].as_str().map(str::trim) {
            Some(title) if !title.is_empty() => title.chars().take(LABEL_MAX).collect(),
            _ => "Run".into(),
        };
        let cwd = match message["cwd"].as_str() {
            Some(cwd) => expand_home(cwd),
            None => env::home_dir().unwrap_or_default(),
        };
        let mut host = host_words(&self.socket, Some(id), message["command"].as_str());
        if let Ok(words) = &mut host {
            // As in a plain terminal: a shell's one-shot command runs in the person's own shell
            // setup, and it and a shell an agent opens run without colors.
            words.extend(one_shot.then(|| "--user-shell".into()));
            words.extend(no_color.then(|| "--no-color".into()));
        }
        self.waiting.insert(
            id.into(),
            Waiting {
                message: message.clone(),
                opened: None,
            },
        );
        let (news, id) = (self.news.clone(), id.to_owned());
        tokio::spawn(async move {
            let opened = match room_session(&rex).await {
                Err(_) => Err("rex_unavailable"),
                Ok(session) => match host {
                    Err(_) => Err("rex_tab_failed"),
                    Ok(host) => {
                        let cwd = cwd.to_string_lossy();
                        match open_tab(&rex, session.as_deref(), &title, &cwd, false, &host).await {
                            Err(_) => Err("rex_tab_failed"),
                            Ok(opened) => Ok(session
                                .or_else(|| opened["session_id"].as_str().map(Into::into))
                                .zip(opened_block(&opened))),
                        }
                    }
                },
            };
            let failed = opened.is_err();
            let _ = news.send(News::Opened(id.clone(), opened));
            if !failed {
                sleep(OPEN_WAIT).await;
                let _ = news.send(News::OpenExpired(id));
            }
        });
    }

    /// Rex answered an open. Returns the reason the room's run failed, if it did.
    pub fn opened(
        &mut self,
        id: &str,
        opened: Result<Option<(String, String)>, &'static str>,
    ) -> Option<&'static str> {
        match opened {
            Err(reason) => self.waiting.remove(id).map(|_| reason),
            Ok(place) => {
                if let Some(waiting) = self.waiting.get_mut(id) {
                    waiting.opened = place;
                }
                None
            }
        }
    }

    /// A run the room started never connected. Returns true when it was still waiting; its tab, if
    /// Rex said which, is closed so none stays behind that the room doesn't know about.
    pub fn expired(&mut self, id: &str) -> bool {
        let Some(waiting) = self.waiting.remove(id) else {
            return false;
        };
        if let (Some(rex), Some((session, block))) = (self.rex.clone(), waiting.opened) {
            tokio::spawn(async move {
                let _ = call(&rex, &["block", "close", "-s", &session, &block]).await;
            });
        }
        true
    }
}

/// One line a host sent, if it's an event the bridge knows.
fn host_event(line: &[u8]) -> Option<HostEvent> {
    let event: Value = serde_json::from_slice(line).ok()?;
    let size = |field: &str| event[field].as_u64().and_then(|n| u16::try_from(n).ok());
    match event["type"].as_str()? {
        "output" => Some(HostEvent::Output(event["data"].as_str()?.into())),
        "size" => Some(HostEvent::Size(size("cols")?, size("rows")?)),
        "exit" => Some(HostEvent::Exit {
            code: event["exitCode"].as_i64().unwrap_or(0),
            closed: event["closed"] == true,
        }),
        _ => None,
    }
}

/// Reads Rex's sessions and their windows. Only the first 64 sessions are read (tabs.ts).
async fn look(rex: &Path, hosted: &HashSet<String>) -> Found {
    let Ok(listed) = call(rex, &["ls", "--json"]).await else {
        return Found::default();
    };
    let mut found = Found {
        running: true,
        ..Found::default()
    };
    let sessions = listed["sessions"].as_array().cloned().unwrap_or_default();
    for session in sessions.iter().take(64) {
        let Some(id) = session["session_id"].as_str() else {
            continue;
        };
        let label = session["label"].as_str().unwrap_or_default();
        let Ok(view) = call(rex, &["window", "ls", "-s", id, "--json"]).await else {
            continue;
        };
        for window in view["windows"].as_array().into_iter().flatten() {
            let blocks: Vec<&Value> = window["layers"]
                .as_array()
                .into_iter()
                .flatten()
                .flat_map(|layer| layer["blocks"].as_array().into_iter().flatten())
                .filter(|block| block["creator_name"] == TERMINAL_BLOCK)
                .collect();
            let tab = window["label"].as_str().unwrap_or_default();
            for block in &blocks {
                let Some(block_id) = block["block_id"].as_str().filter(|b| hosted.contains(*b))
                else {
                    found.others += 1;
                    continue;
                };
                // A window with several terminals names each by its own label too.
                let title = match block["label"].as_str() {
                    Some(name) if blocks.len() > 1 && !name.is_empty() => format!("{tab} · {name}"),
                    _ => tab.into(),
                };
                found.labels.insert(block_id.into(), (label.into(), title));
            }
        }
    }
    found
}

/// A shared tab's link to its host: the room driver's input and kills go to the tab, resizes go
/// through Rex.
pub struct Shared {
    pub conn: u64,
    pub owns: bool,
    rex: PathBuf,
    pub session: String,
    pub block: String,
    pub command: String,
    pub cwd: String,
    pub size: (u16, u16),
    to_host: UnboundedSender<Value>,
}

impl Shared {
    pub fn write(&self, data: &str) {
        let _ = self.to_host.send(json!({ "type": "input", "data": data }));
    }

    /// Rex applies a size only while no Rex app shows the tab, so the person's own view wins.
    pub fn resize(&self, (cols, rows): (u16, u16)) {
        let (rex, session, block) = (self.rex.clone(), self.session.clone(), self.block.clone());
        tokio::spawn(async move {
            let size = json!({ "columns": cols, "rows": rows }).to_string();
            let _ = call(
                &rex,
                &[
                    "block", "call", "-s", &session, "-b", &block, "resize", &size,
                ],
            )
            .await;
        });
    }

    /// Ends a run the room started. A tab the person opened is never ended from here: it only
    /// stops sending its output.
    pub fn kill(&self) {
        let message = match self.owns {
            true => json!({ "type": "kill" }),
            false => json!({ "type": "stream", "on": false }),
        };
        let _ = self.to_host.send(message);
    }

    /// Follows the tab's run: its program status, as Rex keeps it for the tab's terminal block.
    /// Rex's status can only be answered in the tab, so a blocked program waits on a question.
    pub fn follow(&self, key: u64, report: UnboundedSender<(u64, Value)>) -> Follower {
        let (rex, session, block) = (self.rex.clone(), self.session.clone(), self.block.clone());
        Follower(tokio::spawn(async move {
            follow(&rex, &session, &block, key, &report).await;
            // Rex stopped telling: the run's state isn't known any more.
            let _ = report.send((key, json!({ "state": "unknown" })));
        }))
    }
}

async fn follow(
    rex: &Path,
    session: &str,
    block: &str,
    key: u64,
    report: &UnboundedSender<(u64, Value)>,
) {
    let server = env::var("REX_SERVER")
        .ok()
        .filter(|server| !server.is_empty());
    let Ok(mut events) = Command::new(rex)
        .arg("--autostart=false")
        .args(server.iter().flat_map(|server| ["-S", server]))
        .args(["events", "-s", session, "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
    else {
        return;
    };
    let mut lines = BufReader::new(events.stdout.take().expect("piped")).lines();
    // The status is read once the stream is live, so no change falls between the two: Rex's
    // `events` first prints its own client_connected, and one that doesn't gets it after a wait.
    let first = match timeout(SNAPSHOT_WAIT, lines.next_line()).await {
        Ok(Ok(Some(line))) => Some(line),
        Ok(_) => return,
        Err(_) => None,
    };
    let snapshot = call(
        rex,
        &[
            "block",
            "call",
            "-s",
            session,
            "-b",
            block,
            "program_status",
        ],
    )
    .await;
    let records = snapshot
        .ok()
        .and_then(|value| value["records"].as_array().cloned());
    if let Some(records) = records.filter(|records| !records.is_empty()) {
        let record = records
            .iter()
            .find(|r| r["state"] == "blocked")
            .unwrap_or(&records[0]);
        let _ = report.send((key, status(record)));
    }
    let mut next = first;
    loop {
        if let Some(update) = next
            .as_deref()
            .and_then(|line| event_state(line, session, block))
        {
            let _ = report.send((key, update));
        }
        next = match lines.next_line().await {
            Ok(Some(line)) => Some(line),
            _ => return,
        };
    }
}

/// A change to the tab's run in one line of `rex events -s SESSION --json`.
fn event_state(line: &str, session: &str, block: &str) -> Option<Value> {
    let event: Value = serde_json::from_str(line).ok()?;
    if event["type"] != "session_event" || event["payload"]["session_id"] != session {
        return None;
    }
    let wrapped = &event["payload"]["event"];
    let change = &wrapped["payload"];
    if wrapped["type"] != "block_event"
        || change["block_id"] != block
        || change["creator_name"] != TERMINAL_BLOCK
    {
        return None;
    }
    match change["name"].as_str()? {
        "program_status_changed" => Some(status(&change["payload"]["record"])),
        "program_status_removed" => Some(json!({ "state": "unknown" })),
        "child_exited" => {
            let done = change["payload"]["exit_code"] == 0;
            Some(json!({ "state": if done { "done" } else { "failed" } }))
        }
        _ => None,
    }
}

/// A Rex program status as a run state: what blocks a program is answered in the tab.
fn status(record: &Value) -> Value {
    let mut state = program_status(record);
    if let Some(text) = state["prompt"]["text"].as_str() {
        let text = format!("{text} Answer it in the terminal.");
        state["prompt"] = json!({ "kind": "question", "text": text });
    }
    state
}

/// The longest one of a screen's automatic replies is, and how many one input may carry
/// (MAX_REPLY_LENGTH and MAX_REPLIES in packages/protocol/src/terminalReplies.ts).
const MAX_REPLY_LENGTH: usize = 32;
const MAX_REPLIES: usize = 8;

/// True when `data` is one to eight of the replies a terminal screen (xterm.js 6.0) sends on its
/// own, one after another, and nothing else (terminalReplies.ts). A Rex tab's program gets those
/// replies from Rex, so the room screen's, which the room marks, would answer every query twice.
pub fn is_terminal_replies(data: &str) -> bool {
    if data.is_empty() || data.len() > MAX_REPLIES * MAX_REPLY_LENGTH {
        return false;
    }
    let mut rest = data.as_bytes();
    let mut count = 0;
    while !rest.is_empty() {
        let Some(len) = reply(rest).filter(|&len| len <= MAX_REPLY_LENGTH) else {
            return false;
        };
        count += 1;
        if count > MAX_REPLIES {
            return false;
        }
        rest = &rest[len..];
    }
    true
}

/// The length of the reply `text` starts with: focus in and out, device attributes, status and
/// cursor position reports, mode reports, window and cell size reports, color reports, and status
/// strings, each with the values xterm.js can send.
fn reply(text: &[u8]) -> Option<usize> {
    let shapes: [fn(&mut Scan) -> bool; 10] = [
        |s| s.lit("\x1b[") && s.one_of(b"IO"),
        |s| s.lit("\x1b[?1;2c"),
        |s| s.lit("\x1b[>0;276;0c"),
        |s| s.lit("\x1b[0n"),
        |s| {
            s.lit("\x1b[") && s.maybe("?") && s.number(3) && s.lit(";") && s.number(3) && s.lit("R")
        },
        |s| {
            s.lit("\x1b[")
                && s.maybe("?")
                && s.number(5)
                && s.lit(";")
                && s.one_of(b"01234")
                && s.lit("$y")
        },
        |s| s.lit("\x1b[8;") && s.number(3) && s.lit(";") && s.number(3) && s.lit("t"),
        |s| {
            s.lit("\x1b[")
                && s.one_of(b"46")
                && s.lit(";")
                && s.number(5)
                && s.lit(";")
                && s.number(5)
                && s.lit("t")
        },
        |s| {
            s.lit("\x1b]")
                && (s.lit("10") || s.lit("11") || s.lit("12") || (s.lit("4;") && s.color_index()))
                && s.lit(";rgb:")
                && s.hex4()
                && s.lit("/")
                && s.hex4()
                && s.lit("/")
                && s.hex4()
                && s.lit("\x1b\\")
        },
        |s| {
            s.lit("\x1bP")
                && (s.lit("0$r")
                    || s.lit("1$r")
                        && (s.alt(|s| s.one_of(b"01") && s.lit("\"q"))
                            || s.lit("61;1\"p")
                            || s.alt(|s| s.number(3) && s.lit(";") && s.number(3) && s.lit("r"))
                            || s.lit("0m")
                            || s.alt(|s| s.one_of(b"0123456") && s.lit(" q"))))
                && s.lit("\x1b\\")
        },
    ];
    shapes.iter().find_map(|shape| {
        let mut scan = Scan { text, at: 0 };
        shape(&mut scan).then_some(scan.at)
    })
}

/// Reads one reply's shape from the start of some bytes. Each step moves on only when it matches.
struct Scan<'a> {
    text: &'a [u8],
    at: usize,
}

impl Scan<'_> {
    fn rest(&self) -> &[u8] {
        &self.text[self.at..]
    }

    fn lit(&mut self, word: &str) -> bool {
        let found = self.rest().starts_with(word.as_bytes());
        if found {
            self.at += word.len();
        }
        found
    }

    fn maybe(&mut self, word: &str) -> bool {
        self.lit(word);
        true
    }

    fn one_of(&mut self, set: &[u8]) -> bool {
        let found = self.rest().first().is_some_and(|c| set.contains(c));
        if found {
            self.at += 1;
        }
        found
    }

    /// Tries a sequence of steps, and takes it back when it doesn't match as a whole.
    fn alt(&mut self, steps: impl FnOnce(&mut Self) -> bool) -> bool {
        let start = self.at;
        let found = steps(self);
        if !found {
            self.at = start;
        }
        found
    }

    fn digits(&self) -> usize {
        self.rest()
            .iter()
            .take_while(|c| c.is_ascii_digit())
            .count()
    }

    /// A number of up to `most` digits that doesn't start with 0.
    fn number(&mut self, most: usize) -> bool {
        let len = self.digits();
        let found = (1..=most).contains(&len) && self.rest()[0] != b'0';
        if found {
            self.at += len;
        }
        found
    }

    /// A color's index, 0 to 255.
    fn color_index(&mut self) -> bool {
        let len = self.digits();
        let digits = &self.rest()[..len];
        let value = std::str::from_utf8(digits)
            .ok()
            .and_then(|d| d.parse::<u16>().ok());
        let found = (1..=3).contains(&len)
            && (len == 1 || digits[0] != b'0')
            && value.is_some_and(|v| v <= 255);
        if found {
            self.at += len;
        }
        found
    }

    fn hex4(&mut self) -> bool {
        let found = self.rest().len() >= 4
            && self.rest()[..4]
                .iter()
                .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'));
        if found {
            self.at += 4;
        }
        found
    }
}

/// `rex-open`, `rex-tabs`, `share-rex` and `unshare-rex`.
pub async fn command(name: &str, args: &[String], socket: &str) -> Result<(), String> {
    let asked = |request: Value| async move {
        local::request(socket, request).await.map_err(|e| match e {
            LocalError::NoBridge => {
                "No bridge is running with this config. Start one with uplink-bridge run."
                    .to_owned()
            }
            LocalError::Failed(reason) => reason,
        })
    };
    let flag = |words: &[String], name: &str| {
        let at = words.iter().position(|word| word == name)?;
        words.get(at + 1).cloned()
    };
    match name {
        "rex-open" => open_command(args, socket).await,
        "rex-tabs" => {
            let listed = asked(json!({ "type": "rex-tabs" })).await?;
            let tabs = listed["tabs"].as_array().cloned().unwrap_or_default();
            if tabs.is_empty() {
                println!("No shareable Rex tabs. Open one with uplink-bridge rex-open -- COMMAND.");
            }
            for tab in tabs {
                let field = |name: &str| tab[name].as_str().unwrap_or_default().to_owned();
                let shared = if tab["terminalRef"].is_string() {
                    "  (shared)"
                } else {
                    ""
                };
                let (tab_ref, session, title) = (field("tabRef"), field("session"), field("title"));
                println!(
                    "{tab_ref}  {session} / {title}  {}{shared}",
                    field("command")
                );
            }
            Ok(())
        }
        "share-rex" => {
            let target = args.iter().enumerate().find(|&(at, word)| {
                !word.starts_with("--") && (at == 0 || args[at - 1] != "--access")
            });
            let Some((_, target)) = target else {
                return Err(
                    "Usage: uplink-bridge share-rex <tab> [--access watch|suggest|drive|open]"
                        .into(),
                );
            };
            let mut request = json!({ "type": "share-rex", "target": target });
            if let Some(access) = flag(args, "--access") {
                request["access"] = access.into();
            }
            let shared = asked(request).await?;
            println!(
                "Sharing Rex tab {}",
                shared["localRef"].as_str().unwrap_or_default()
            );
            Ok(())
        }
        _ => {
            let Some(target) = args.first() else {
                return Err("Usage: uplink-bridge unshare-rex <tab>".into());
            };
            asked(json!({ "type": "unshare-rex", "target": target })).await?;
            println!("Stopped sharing that Rex tab. It keeps running in Rex.");
            Ok(())
        }
    }
}

/// Opens a shareable Rex tab: beside the tab this runs in, else in the "Uplink Room" session. It
/// needs no bridge yet; the tab connects once one runs.
async fn open_command(args: &[String], socket: &str) -> Result<(), String> {
    let rex = executable()
        .ok_or("Rex's CLI isn't on this machine (looked for rex on PATH and in ~/.local/bin).")?;
    // Only the words before `--` are rex-open's; the rest is the command, flags and all.
    let (own, words) = match args.iter().position(|word| word == "--") {
        Some(at) => (&args[..at], &args[at + 1..]),
        None => (args, &[][..]),
    };
    let flag = |name: &str| {
        let at = own.iter().position(|word| word == name)?;
        own.get(at + 1).cloned()
    };
    let cwd = match flag("--cwd") {
        Some(cwd) => cwd,
        None => env::current_dir()
            .map_err(|e| format!("Could not find this folder: {e}"))?
            .to_string_lossy()
            .into_owned(),
    };
    let title = flag("--title")
        .or_else(|| words.first().cloned())
        .unwrap_or_else(|| "Shell".into());
    let command = (!words.is_empty()).then(|| quote_command(words));
    let host = host_words(socket, None, command.as_deref())?;
    let session = match flag("--session").or_else(|| env::var("REX_SESSION").ok()) {
        Some(session) => Some(session),
        None => room_session(&rex).await?,
    };
    let opened = open_tab(&rex, session.as_deref(), &title, &cwd, true, &host).await?;
    let block = opened_block(&opened);
    println!(
        "Opened Rex tab {}. Share it in Uplink Room (Settings, Machines) or with uplink-bridge share-rex {}.",
        block.as_deref().unwrap_or_default(),
        block.as_deref().unwrap_or("TAB"),
    );
    Ok(())
}
