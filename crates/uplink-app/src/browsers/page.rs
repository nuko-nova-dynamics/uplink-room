//! Rune draws no web pages, so a shared browser opens in the system browser, from a page this
//! serves on loopback. The page runs Hyperbeam's web SDK with the embed URL and one-time ticket
//! from `browsers.join`, as the Electron app's `uplink-frame://browser` frame did, and reports how
//! the connection is doing. Each join gets its own port and a random path, and the port closes when
//! the task serving it is dropped.

use std::io;

use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc::UnboundedSender;

const PAGE: &str = include_str!("page.html");
const SCRIPT: &str = include_str!("page.js");
/// `@hyperbeam/web` 0.0.39's own bundle (`dist/index.js`, MIT), the version the Electron app used
/// (apps/desktop/package.json).
const SDK: &str = include_str!("hyperbeam.js");

/// Hyperbeam only, as the Electron frame allowed (apps/desktop/src/main/browserFrame.ts), plus this
/// page's own origin for its connect details and reports. It blocks the SDK's fallback host too.
const POLICY: &str = "default-src 'none'; script-src 'self' blob:; style-src 'self' 'unsafe-inline'; \
connect-src 'self' https://*.hyperbeam.com wss://*.hyperbeam.com; img-src data: blob: https://*.hyperbeam.com; \
media-src blob: mediastream: https://*.hyperbeam.com; font-src data: https://*.hyperbeam.com; worker-src blob:; \
frame-src https://*.hyperbeam.com; form-action 'none'; base-uri 'none'; object-src 'none'";

/// A request's head may be this long (crates/uplink/src/cli/sign_in.rs, `request_url`).
const MOST_HEAD: usize = 16 * 1024;

/// What the page says about its connection.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Connecting,
    Playing,
    Reconnecting,
    Failed,
    /// Hyperbeam warned it ends in this many milliseconds unless someone uses it, or took the
    /// warning back.
    Closing(Option<u64>),
    /// Hyperbeam disconnected the page, and why.
    Ended(String),
    /// The SDK couldn't connect.
    Error,
    /// The tab was closed or left.
    Closed,
}

/// A loopback port bound for one join.
pub struct Page {
    listener: std::net::TcpListener,
    token: String,
    connect: String,
    /// The page's address, to open in the browser.
    pub url: String,
}

/// Binds a port for a page that joins the browser at `embed_url` with `ticket`. Only Hyperbeam
/// session pages are opened (apps/desktop/src/renderer/lib/browserFrameMessage.ts, `EMBED_URL`).
pub fn open(embed_url: &str, ticket: &str, title: &str) -> io::Result<Page> {
    if !hyperbeam_page(embed_url) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Invalid browser URL."));
    }
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0))?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
    let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let connect = json!({ "embedUrl": embed_url, "ticket": ticket, "title": title }).to_string();
    Ok(Page { url: format!("http://127.0.0.1:{port}/{token}/"), listener, token, connect })
}

fn hyperbeam_page(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else { return false };
    let Some((host, _)) = rest.split_once('/') else { return false };
    let Some(name) = host.strip_suffix(".hyperbeam.com") else { return false };
    !name.is_empty() && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

impl Page {
    /// Serves the page and hands on what it reports, until this is dropped.
    pub async fn serve(self, events: UnboundedSender<Event>) {
        let Ok(port) = self.listener.local_addr().map(|a| a.port()) else { return };
        let Ok(listener) = TcpListener::from_std(self.listener) else { return };
        let host = format!("127.0.0.1:{port}");
        while let Ok((stream, _)) = listener.accept().await {
            let event = answer(stream, &host, &self.token, &self.connect).await;
            if let Some(event) = event
                && events.send(event).is_err()
            {
                return;
            }
        }
    }
}

/// Answers one request, and returns what the page reported in it, if anything.
async fn answer(mut stream: TcpStream, host: &str, token: &str, connect: &str) -> Option<Event> {
    let mut head = Vec::new();
    let mut chunk = [0u8; 2048];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") && head.len() < MOST_HEAD {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            break;
        }
        head.extend_from_slice(&chunk[..n]);
    }
    let head = String::from_utf8_lossy(&head);
    let mut lines = head.lines();
    let mut request = lines.next()?.split_whitespace();
    let (method, target) = (request.next()?, request.next()?);
    // Another name for loopback is how a web page elsewhere would reach this (DNS rebinding).
    let named = lines
        .filter_map(|line| line.split_once(':'))
        .any(|(name, value)| name.eq_ignore_ascii_case("host") && value.trim() == host);
    let path = target.strip_prefix('/').and_then(|p| p.strip_prefix(token)).filter(|_| named);
    let (status, kind, body, event) = match (method, path) {
        ("GET", Some("/")) => (200, "text/html; charset=utf-8", PAGE, None),
        ("GET", Some("/page.js")) => (200, "text/javascript; charset=utf-8", SCRIPT, None),
        ("GET", Some("/hyperbeam.js")) => (200, "text/javascript; charset=utf-8", SDK, None),
        ("GET", Some("/connect")) => (200, "application/json", connect, None),
        ("POST", Some(path)) => match path.strip_prefix("/event/").and_then(event) {
            Some(event) => (204, "text/plain", "", Some(event)),
            None => (404, "text/plain", "", None),
        },
        _ => (404, "text/plain", "", None),
    };
    let reason = match status {
        200 => "OK",
        204 => "No Content",
        _ => "Not Found",
    };
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\ncontent-type: {kind}\r\ncontent-length: {}\r\ncache-control: no-store\r\n\
x-content-type-options: nosniff\r\nreferrer-policy: no-referrer\r\ncontent-security-policy: {POLICY}\r\n\
connection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.write_all(body.as_bytes()).await;
    let _ = stream.shutdown().await;
    event
}

/// A report's path, after `/event/`, as page.js sends it.
fn event(path: &str) -> Option<Event> {
    let (kind, rest) = path.split_once('/').map_or((path, None), |(kind, rest)| (kind, Some(rest)));
    Some(match (kind, rest) {
        ("state", Some("connecting")) => Event::Connecting,
        ("state", Some("playing")) => Event::Playing,
        ("state", Some("reconnecting")) => Event::Reconnecting,
        ("state", Some("failed")) => Event::Failed,
        ("closing", None) => Event::Closing(None),
        ("closing", Some(ms)) => Event::Closing(Some(ms.parse().ok()?)),
        ("ended", Some(reason)) => Event::Ended(reason.to_owned()),
        ("error", None) => Event::Error,
        ("closed", None) => Event::Closed,
        _ => return None,
    })
}
