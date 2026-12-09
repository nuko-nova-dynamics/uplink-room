//! `uplink-bridge rex-host`: the program a shareable Rex tab runs (ADR 0019). It runs the tab's
//! real program on a pty of its own and passes everything through, so the person uses the tab in
//! Rex as usual. It also connects to the bridge over the private local socket, and while the bridge
//! shares the tab it sends the output there and takes the room driver's input. Rex has no stream of
//! a tab's output, so this is how the room sees one.

use std::io::{Read, Write};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep, sleep_until, timeout};

use crate::bridge::decode;
use crate::config;
use crate::pty::{Pty, PtyEvent};
use crate::shell::{quote_command, terminal_shell};

/// Output kept for a share that starts later, so the room sees what is on screen (REPLAY_BYTES in
/// packages/bridge/src/rex/host.ts).
const REPLAY: usize = 256 * 1024;
/// How often a tab the bridge isn't listening for tries again (RECONNECT_MS, host.ts).
const RECONNECT: Duration = Duration::from_secs(5);
/// How long an exited program's host may take to tell the bridge, so a bridge that stopped
/// reading can't hold the tab open (EXIT_REPORT_WAIT_MS, host.ts).
const EXIT_REPORT_WAIT: Duration = Duration::from_secs(2);
/// How long a share's redraw keeps the program one column narrower (host.ts).
const REDRAW_WAIT: Duration = Duration::from_millis(50);
/// What a hosted program must not inherit from wherever the host started.
const NOT_INHERITED: [&str; 4] = [
    "UPLINK_TERMINAL_REF",
    "UPLINK_TERMINAL_SECRET",
    "UPLINK_BRIDGE_SOCKET",
    "ELECTRON_RUN_AS_NODE",
];

/// The connection to the bridge: lines go out through a task, so a bridge that reads slowly never
/// holds up the tab.
struct Link {
    to_bridge: UnboundedSender<String>,
    writing: JoinHandle<()>,
}

impl Link {
    fn send(&self, event: Value) {
        let _ = self.to_bridge.send(format!("{event}\n"));
    }
}

/// Runs the tab's program until it exits, and gives the exit code to leave with.
pub async fn run(args: &[String]) -> Result<i32, String> {
    let (own, words) = match args.iter().position(|word| word == "--") {
        Some(at) => (&args[..at], &args[at + 1..]),
        None => (args, &[][..]),
    };
    let flag = |name: &str| {
        let at = own.iter().position(|word| word == name)?;
        own.get(at + 1).cloned()
    };
    let socket = match flag("--socket") {
        Some(socket) => socket,
        None => config::socket_path(&config::home()?),
    };
    let terminal = flag("--terminal");
    let command = flag("--command").or_else(|| (!words.is_empty()).then(|| quote_command(words)));
    let session = std::env::var("REX_SESSION").ok().filter(|s| !s.is_empty());
    let block = std::env::var("REX_BLOCK").ok().filter(|b| !b.is_empty());
    let (Some(session), Some(block)) = (session, block) else {
        return Err(
            "rex-host runs inside a Rex tab, and REX_SESSION and REX_BLOCK aren't set here.".into(),
        );
    };
    // SAFETY: isatty only reads the descriptor's state.
    if unsafe { libc::isatty(1) } != 1 {
        return Err("rex-host runs in a terminal tab.".into());
    }
    let no_color = own.iter().any(|word| word == "--no-color");
    let shell = terminal_shell(
        command.as_deref(),
        own.iter().any(|word| word == "--user-shell"),
    );
    let cwd = std::env::current_dir().map_err(|e| format!("Could not find this folder: {e}"))?;
    let hello = |size: (u16, u16)| {
        let mut hello = json!({ "v": 1, "type": "rex_host", "session": session, "block": block,
            "command": shell.label, "cwd": cwd.to_string_lossy(), "cols": size.0, "rows": size.1 });
        if let Some(terminal) = &terminal {
            hello["terminalId"] = terminal.clone().into();
        }
        hello
    };

    let room_started = terminal.is_some();
    let (from_bridge_tx, mut from_bridge) = unbounded_channel();
    let mut generation = 0;
    // The room waits for its run's terminal, so that run needs the bridge from the start. A tab
    // the person opened works without one.
    let mut link = connect(&socket, hello(size()), generation, &from_bridge_tx).await;
    if room_started && link.is_none() {
        print!("Uplink Room's bridge isn't running on this machine, so this run can't start.\r\n");
        let _ = std::io::stdout().flush();
        return Ok(1);
    }
    let mut retry = (link.is_none()).then(|| Instant::now() + RECONNECT);

    let mut set = vec![("TERM", "xterm-256color")];
    let mut remove = NOT_INHERITED.to_vec();
    if no_color {
        set.push(("NO_COLOR", "1"));
        remove.push("FORCE_COLOR");
    }
    let (events_tx, mut events) = unbounded_channel();
    let mut pty = Pty::spawn(&shell, &cwd, &set, &remove, size(), 0, events_tx)?;
    let raw = Raw::start();
    let mut typed = read_input();
    let mut resized = signal(SignalKind::window_change()).map_err(|e| e.to_string())?;
    let mut hung_up = signal(SignalKind::hangup()).map_err(|e| e.to_string())?;
    let mut terminated = signal(SignalKind::terminate()).map_err(|e| e.to_string())?;
    let mut interrupted = signal(SignalKind::interrupt()).map_err(|e| e.to_string())?;

    // A run the room started streams from its first byte; a person's tab only while shared.
    let mut streaming = room_started;
    let mut closed = false;
    let mut replay: Vec<u8> = Vec::new();
    let mut partial: Vec<u8> = Vec::new();
    // What the person typed, as text: a key can reach this process in two reads.
    let mut typing: Vec<u8> = Vec::new();
    let mut stdout = std::io::stdout();
    let code = loop {
        let reconnect = retry;
        tokio::select! {
            Some((_, event)) = events.recv() => match event {
                PtyEvent::Output(bytes) => {
                    if !closed {
                        let _ = stdout.write_all(&bytes).and_then(|()| stdout.flush());
                    }
                    replay.extend_from_slice(&bytes);
                    if replay.len() > REPLAY * 2 {
                        replay = tail(&replay).to_vec();
                    }
                    if let (true, Some(link)) = (streaming, &link) {
                        partial.extend_from_slice(&bytes);
                        let mut data = String::new();
                        decode(&mut partial, &mut data);
                        if !data.is_empty() {
                            link.send(json!({ "type": "output", "data": data }));
                        }
                    }
                }
                PtyEvent::Exited(code) => break code.unwrap_or(1),
            },
            input = typed.recv() => match input {
                Some(bytes) => {
                    typing.extend_from_slice(&bytes);
                    let mut text = String::new();
                    decode(&mut typing, &mut text);
                    pty.write(&text);
                }
                // The tab is gone (closed in Rex, or Rex quit): the program ends as when a
                // terminal closes.
                None if !closed => {
                    closed = true;
                    pty.kill();
                }
                None => {}
            },
            Some((from, message)) = from_bridge.recv() => {
                if from != generation {
                    continue;
                }
                let Some(message) = message else {
                    link = None;
                    streaming = false;
                    // A run the room started ends with the bridge, like any terminal the room
                    // starts. A person's tab keeps going, and is offered again once it's back.
                    if room_started {
                        pty.kill();
                    } else {
                        retry = Some(Instant::now() + RECONNECT);
                    }
                    continue;
                };
                match message["type"].as_str() {
                    Some("stream") => {
                        let starting = message["on"] == true && !streaming;
                        streaming = message["on"] == true;
                        if let (true, Some(link)) = (starting, &link) {
                            // What the tab showed lately, from a line start, then a resize so a
                            // full-screen program draws its screen again.
                            let recent = tail(&replay);
                            partial = match recent.len() < replay.len() {
                                true => recent.splitn(2, |&b| b == b'\n').nth(1).unwrap_or(recent).to_vec(),
                                false => recent.to_vec(),
                            };
                            let mut data = String::new();
                            decode(&mut partial, &mut data);
                            link.send(json!({ "type": "output", "data": data }));
                            let (cols, rows) = size();
                            if cols > 2 {
                                pty.resize((cols - 1, rows));
                                sleep(REDRAW_WAIT).await;
                                pty.resize(size());
                            }
                        }
                    }
                    Some("input") => {
                        if let Some(data) = message["data"].as_str() {
                            pty.write(data);
                        }
                    }
                    Some("kill") => pty.kill(),
                    _ => {}
                }
            }
            _ = resized.recv() => {
                let now = size();
                pty.resize(now);
                if let Some(link) = &link {
                    link.send(json!({ "type": "size", "cols": now.0, "rows": now.1 }));
                }
            }
            _ = hung_up.recv() => {
                if !closed {
                    closed = true;
                    pty.kill();
                }
            }
            _ = terminated.recv() => pty.kill(),
            _ = interrupted.recv() => pty.kill(),
            () = async move { sleep_until(reconnect.expect("checked")).await }, if reconnect.is_some() => {
                generation += 1;
                link = connect(&socket, hello(size()), generation, &from_bridge_tx).await;
                retry = link.is_none().then(|| Instant::now() + RECONNECT);
            }
        }
    };
    drop(raw);
    if let Some(link) = link {
        let mut exit = json!({ "type": "exit", "exitCode": code });
        if closed {
            exit["closed"] = true.into();
        }
        link.send(exit);
        let Link { to_bridge, writing } = link;
        drop(to_bridge);
        let _ = timeout(EXIT_REPORT_WAIT, writing).await;
    }
    Ok(i32::try_from(code).unwrap_or(1))
}

/// Connects to the bridge and says which tab this is. What the bridge sends comes to `from_bridge`
/// tagged with `generation`, then `None` once the connection closes.
async fn connect(
    socket: &str,
    hello: Value,
    generation: u64,
    from_bridge: &UnboundedSender<(u64, Option<Value>)>,
) -> Option<Link> {
    let stream = UnixStream::connect(socket).await.ok()?;
    let (read, mut write) = stream.into_split();
    let (to_bridge, mut queued): (_, UnboundedReceiver<String>) = unbounded_channel();
    let writing = tokio::spawn(async move {
        while let Some(line) = queued.recv().await {
            if write.write_all(line.as_bytes()).await.is_err() {
                return;
            }
        }
        let _ = write.shutdown().await;
    });
    let from_bridge = from_bridge.clone();
    tokio::spawn(async move {
        let mut lines = BufReader::new(read).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if let Ok(message) = serde_json::from_str(&line) {
                let _ = from_bridge.send((generation, Some(message)));
            }
        }
        let _ = from_bridge.send((generation, None));
    });
    let link = Link { to_bridge, writing };
    link.send(hello);
    Some(link)
}

/// The end of `bytes` that fits in REPLAY, starting on a whole character.
fn tail(bytes: &[u8]) -> &[u8] {
    let mut start = bytes.len().saturating_sub(REPLAY);
    while start < bytes.len() && bytes[start] & 0xc0 == 0x80 {
        start += 1;
    }
    &bytes[start..]
}

/// The tab's size, columns by rows.
fn size() -> (u16, u16) {
    // SAFETY: TIOCGWINSZ writes a winsize into the one given.
    let mut size: libc::winsize = unsafe { std::mem::zeroed() };
    let read = unsafe { libc::ioctl(1, libc::TIOCGWINSZ, &mut size) } == 0;
    match read && size.ws_col > 0 && size.ws_row > 0 {
        true => (size.ws_col, size.ws_row),
        false => (80, 24),
    }
}

/// What the person types in the tab, read on a thread of its own; the channel closes when the tab
/// does.
fn read_input() -> UnboundedReceiver<Vec<u8>> {
    let (typed, input) = unbounded_channel();
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin();
        let mut buffer = vec![0; 64 * 1024];
        loop {
            match stdin.read(&mut buffer) {
                Ok(0) => return,
                Ok(n) => {
                    if typed.send(buffer[..n].to_vec()).is_err() {
                        return;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => return,
            }
        }
    });
    input
}

/// The tab's input in raw mode, so every key reaches the program as typed, until dropped.
struct Raw(Option<libc::termios>);

impl Raw {
    fn start() -> Self {
        // SAFETY: tcgetattr fills the termios given, and tcsetattr only reads it.
        unsafe {
            let mut saved: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(0, &mut saved) != 0 {
                return Self(None);
            }
            let mut raw = saved;
            libc::cfmakeraw(&mut raw);
            libc::tcsetattr(0, libc::TCSANOW, &raw);
            Self(Some(saved))
        }
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        if let Some(saved) = &self.0 {
            // SAFETY: as in `start`.
            unsafe { libc::tcsetattr(0, libc::TCSANOW, saved) };
        }
    }
}
