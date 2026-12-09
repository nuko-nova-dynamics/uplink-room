//! The local socket (a named pipe on Windows) of the bridge running on this machine with the same
//! folder: one JSON line in, one JSON line back, `{ result }` or `{ error }`. Commands send their
//! requests here, and `uplink-bridge run` answers them.

use std::io;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::timeout;

/// How long a request may take (localRequest's default in packages/bridge/src/localSocket.ts).
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10 * 60);

pub enum LocalError {
    /// Nothing listens there: no bridge runs with this folder.
    NoBridge,
    Failed(String),
}

pub async fn request(path: &str, request: Value) -> Result<Value, LocalError> {
    let asked = async {
        let stream = connect(path).await.map_err(|e| match e.kind() {
            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => LocalError::NoBridge,
            _ => LocalError::Failed(format!("Could not reach the bridge at {path}: {e}")),
        })?;
        exchange(stream, request)
            .await
            .map_err(|e| LocalError::Failed(format!("The bridge at {path} failed: {e}")))?
    };
    timeout(REQUEST_TIMEOUT, asked)
        .await
        .unwrap_or_else(|_| Err(LocalError::Failed("Local bridge request timed out".into())))
}

/// True when a bridge answers with this folder. One that answers in some other way (an older
/// bridge that doesn't know `probe`) counts as running, so nothing is written under it.
pub async fn bridge_running(path: &str) -> bool {
    !matches!(
        request(path, serde_json::json!({ "type": "probe" })).await,
        Err(LocalError::NoBridge)
    )
}

async fn exchange(
    stream: impl AsyncRead + AsyncWrite + Unpin,
    request: Value,
) -> io::Result<Result<Value, LocalError>> {
    let mut stream = BufReader::new(stream);
    stream
        .get_mut()
        .write_all(format!("{request}\n").as_bytes())
        .await?;
    let mut line = String::new();
    stream.read_line(&mut line).await?;
    if !line.ends_with('\n') {
        return Ok(Err(LocalError::Failed("Bridge closed the request".into())));
    }
    let Ok(mut response) = serde_json::from_str::<Value>(&line) else {
        return Ok(Err(LocalError::Failed(
            "The bridge's answer wasn't JSON.".into(),
        )));
    };
    Ok(match response["error"].take() {
        Value::String(message) if !message.is_empty() => Err(LocalError::Failed(message)),
        _ => Ok(response["result"].take()),
    })
}

#[cfg(unix)]
async fn connect(path: &str) -> io::Result<tokio::net::UnixStream> {
    tokio::net::UnixStream::connect(path).await
}

#[cfg(windows)]
async fn connect(path: &str) -> io::Result<tokio::net::windows::named_pipe::NamedPipeClient> {
    tokio::net::windows::named_pipe::ClientOptions::new().open(path)
}

/// The longest request a running bridge reads (localSocket.ts).
const MAX_REQUEST: u64 = 1024 * 1024;

/// A request a running bridge was sent, and where its answer goes: a result, or why it failed.
pub type Asked = (Value, oneshot::Sender<Result<Value, String>>);

/// Either end of a connection to the socket.
pub trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

/// A connection that stays open after its first line, a `rex_host` hello: the rest of the stream,
/// with whatever came after the hello still in its buffer.
pub type Kept = (Value, BufReader<Box<dyn Stream>>);

/// The running bridge's side of the socket. Dropping it stops answering.
pub struct Server {
    accepting: JoinHandle<()>,
    #[cfg(unix)]
    path: String,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.accepting.abort();
        #[cfg(unix)]
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Starts answering at `path`, handing each request to `requests` and each Rex tab's host to
/// `hosts`. Only this account can connect: the Unix socket is made private, and a named pipe's
/// default security admits only its creator, SYSTEM and administrators to write.
pub async fn serve(
    path: &str,
    requests: mpsc::UnboundedSender<Asked>,
    hosts: mpsc::UnboundedSender<Kept>,
) -> Result<Server, String> {
    let mut listener = Listener::bind(path).await?;
    let accepting = tokio::spawn(async move {
        while let Ok(stream) = listener.accept().await {
            tokio::spawn(answer(Box::new(stream), requests.clone(), hosts.clone()));
        }
    });
    Ok(Server {
        accepting,
        #[cfg(unix)]
        path: path.into(),
    })
}

async fn answer(
    stream: Box<dyn Stream>,
    requests: mpsc::UnboundedSender<Asked>,
    hosts: mpsc::UnboundedSender<Kept>,
) {
    let mut stream = BufReader::new(stream);
    let mut line = Vec::new();
    let mut limited = (&mut stream).take(MAX_REQUEST);
    let read = limited.read_until(b'\n', &mut line);
    if !matches!(timeout(REQUEST_TIMEOUT, read).await, Ok(Ok(_))) || line.last() != Some(&b'\n') {
        return;
    }
    let Ok(request) = serde_json::from_slice::<Value>(&line) else {
        return;
    };
    if request["type"] == "rex_host" {
        let _ = hosts.send((request, stream));
        return;
    }
    let (answered, answer) = oneshot::channel();
    if requests.send((request, answered)).is_err() {
        return;
    }
    // The asker sends nothing after its request, so anything read now means it went, and the
    // bridge stops waiting on its behalf (a hook Claude Code or Codex gave up on).
    let mut more = [0u8; 1];
    let answered = tokio::select! {
        answered = answer => answered,
        _ = stream.read(&mut more) => return,
    };
    let response = match answered {
        Ok(Ok(result)) => json!({ "result": result }),
        Ok(Err(error)) => json!({ "error": error }),
        Err(_) => return,
    };
    let _ = stream
        .get_mut()
        .write_all(format!("{response}\n").as_bytes())
        .await;
    let _ = stream.get_mut().shutdown().await;
}

#[cfg(unix)]
struct Listener(tokio::net::UnixListener);

#[cfg(unix)]
impl Listener {
    async fn bind(path: &str) -> Result<Self, String> {
        use std::os::unix::fs::{FileTypeExt, PermissionsExt};
        match std::fs::symlink_metadata(path) {
            Ok(found) if !found.file_type().is_socket() => {
                return Err(format!("Bridge socket path {path} is occupied"));
            }
            // A socket no bridge answers on is left by one that exited without removing it.
            Ok(_) => match request(path, json!({ "type": "probe" })).await {
                Err(LocalError::NoBridge) => match std::fs::remove_file(path) {
                    Err(e) if e.kind() != io::ErrorKind::NotFound => {
                        return Err(format!("Could not remove {path}: {e}"));
                    }
                    _ => {}
                },
                _ => return Err("A bridge is already running".into()),
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("Could not use {path}: {e}")),
        }
        let listener = tokio::net::UnixListener::bind(path).map_err(|e| match e.kind() {
            io::ErrorKind::AddrInUse => "A bridge is already running".into(),
            _ => format!("Could not listen at {path}: {e}"),
        })?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("Could not make {path} private: {e}"))?;
        Ok(Self(listener))
    }

    async fn accept(&mut self) -> io::Result<tokio::net::UnixStream> {
        Ok(self.0.accept().await?.0)
    }
}

#[cfg(windows)]
struct Listener {
    path: String,
    next: tokio::net::windows::named_pipe::NamedPipeServer,
}

#[cfg(windows)]
impl Listener {
    async fn bind(path: &str) -> Result<Self, String> {
        // A named pipe ends with the process that made it, so none is ever stale.
        let next = tokio::net::windows::named_pipe::ServerOptions::new()
            .first_pipe_instance(true)
            .create(path)
            .map_err(|e| match e.kind() {
                io::ErrorKind::PermissionDenied => "A bridge is already running".into(),
                _ => format!("Could not listen at {path}: {e}"),
            })?;
        Ok(Self {
            path: path.into(),
            next,
        })
    }

    async fn accept(&mut self) -> io::Result<tokio::net::windows::named_pipe::NamedPipeServer> {
        self.next.connect().await?;
        let fresh = tokio::net::windows::named_pipe::ServerOptions::new().create(&self.path)?;
        Ok(std::mem::replace(&mut self.next, fresh))
    }
}
