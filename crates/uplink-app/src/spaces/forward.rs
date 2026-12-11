//! A Space view opens in the browser from a loopback port that this forwards to the bridge's Space
//! gateway. Cua's viewer decodes video with WebCodecs, which needs a secure context: an
//! `http://127.0.0.1` page is one, a Tailscale or LAN address over http is not. Each view gets its
//! own port, so its own origin. Dropping the forward's task closes the port and every connection
//! through it at once.

use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;
use url::Url;

/// How many of a view's links are tried, and how long each gets to answer
/// (main/spaceForward.ts, `firstReachable`).
const TRIED: usize = 8;
const ANSWER: Duration = Duration::from_millis(1500);

/// A loopback port, bound for a view, and the gateway it forwards to.
pub struct Forward {
    listener: TcpListener,
    gateway: (String, u16),
    /// The view's link on loopback, with the same path and fragment.
    pub url: String,
}

/// Binds a loopback port for the first of a view's links that serves it, or none.
pub async fn open(urls: Vec<String>) -> Option<Forward> {
    for link in urls.iter().take(TRIED) {
        let Ok(mut url) = Url::parse(link) else { continue };
        let (Some(host), Some(port)) = (url.host_str().map(str::to_owned), url.port_or_known_default()) else { continue };
        if url.scheme() != "http" {
            continue;
        }
        let host = host.trim_start_matches('[').trim_end_matches(']').to_owned();
        if !serves(&host, port, url.path()).await {
            continue;
        }
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.ok()?;
        let local = listener.local_addr().ok()?;
        url.set_host(Some("127.0.0.1")).ok()?;
        url.set_port(Some(local.port())).ok()?;
        return Some(Forward { listener, gateway: (host, port), url: url.into() });
    }
    None
}

/// Whether the gateway answers 200 for the view's page. Answering at all isn't enough: this
/// computer may run a bridge whose own gateway listens on the same port and doesn't know the
/// remote view's key.
async fn serves(host: &str, port: u16, path: &str) -> bool {
    let ask = async {
        let mut stream = TcpStream::connect((host, port)).await.ok()?;
        let request = format!("GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\n\r\n");
        stream.write_all(request.as_bytes()).await.ok()?;
        let mut head = [0u8; 12];
        stream.read_exact(&mut head).await.ok()?;
        Some(head.starts_with(b"HTTP/1.") && &head[8..12] == b" 200")
    };
    matches!(tokio::time::timeout(ANSWER, ask).await, Ok(Some(true)))
}

impl Forward {
    /// Pipes each connection to the gateway until this is dropped.
    pub async fn serve(self) {
        let mut pipes = JoinSet::new();
        while let Ok((mut local, _)) = self.listener.accept().await {
            while pipes.try_join_next().is_some() {}
            let gateway = self.gateway.clone();
            pipes.spawn(async move {
                if let Ok(mut upstream) = TcpStream::connect((gateway.0.as_str(), gateway.1)).await {
                    let _ = tokio::io::copy_bidirectional(&mut local, &mut upstream).await;
                }
            });
        }
    }
}
