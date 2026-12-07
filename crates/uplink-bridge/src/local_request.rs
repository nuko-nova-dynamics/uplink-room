use serde_json::{Value, json};
use std::{
    env, io,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::timeout;

pub fn path(home: &Path) -> PathBuf {
    if let Some(value) = env::var_os("UPLINK_BRIDGE_SOCKET") {
        return value.into();
    }
    #[cfg(unix)]
    {
        // packages/bridge/src/platform.ts:215–220 uses the digest only above 100 bytes on Unix.
        let short = home.join("bridge.sock");
        if short.as_os_str().len() <= 100 {
            return short;
        }
    }
    // Match platform.ts: both clients must address the same home, including long Unix paths.
    let hash = ring::digest::digest(&ring::digest::SHA256, home.to_string_lossy().as_bytes());
    let id: String = hash.as_ref()[..6]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    #[cfg(windows)]
    return PathBuf::from(format!(r"\\.\pipe\uplink-bridge-{id}"));
    #[cfg(unix)]
    return env::temp_dir().join(format!("uplink-bridge-{id}.sock"));
}
pub fn absent(result: &io::Result<()>) -> bool {
    matches!(result, Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused))
}
pub async fn send(path: &Path, kind: &str) -> io::Result<()> {
    request(path, json!({"type":kind})).await.map(|_| ())
}
pub async fn request(path: &Path, message: Value) -> io::Result<Value> {
    #[cfg(unix)]
    let mut stream = tokio::net::UnixStream::connect(path).await?;
    #[cfg(windows)]
    let mut stream = tokio::net::windows::named_pipe::ClientOptions::new().open(path)?;
    // packages/bridge/src/localSocket.ts:201–205 sets an inactivity timeout, not a total deadline.
    let idle = Duration::from_secs(10 * 60);
    timeout(idle, stream.write_all(format!("{}\n", message).as_bytes())).await??;
    let mut buf = Vec::new();
    let mut chunk = [0; 4096];
    loop {
        let n = timeout(idle, stream.read(&mut chunk)).await??;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Bridge closed the request",
            ));
        }
        if let Some(end) = chunk[..n].iter().position(|&b| b == b'\n') {
            buf.extend_from_slice(&chunk[..end]);
            let response: Value = serde_json::from_slice(&buf)?;
            return match response.get("error").and_then(Value::as_str) {
                Some(message) if !message.is_empty() => Err(io::Error::other(message.to_owned())),
                _ if response.is_object() => Ok(response["result"].clone()),
                _ => Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Invalid local bridge response",
                )),
            };
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}
