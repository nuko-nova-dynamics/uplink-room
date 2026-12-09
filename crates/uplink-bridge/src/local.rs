//! Requests to the bridge running on this machine with the same folder, over its local socket (a
//! named pipe on Windows): one JSON line out, one JSON line back, `{ result }` or `{ error }`.

use std::io;
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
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
