//! The Space gateway (GLOSSARY.md, ADR 0009): the bridge's door to the Spaces on its machine.
//!
//! Each Space view gets a random key and is served at `/v/<key>/`, passed on to that Space's
//! `cua-spacesd`, which Cua's viewer supports behind a gateway that serves it under a path. Each
//! route is bound to what it was issued:
//!  - **One upstream.** Requests go only to the route's own `cua-spacesd` origin. The path is
//!    rebuilt from plain segments, and anything that isn't the viewer page, a `cua.env.v1` call or
//!    the `/media` socket is 404, so no path reaches another host, port or service.
//!  - **One credential.** Every call carries the viewer ticket the route was issued, put in by the
//!    gateway in place of whatever the page sent, so a ticket saved from an earlier view gets
//!    nothing more than this view's. The media socket attaches only with a media ticket this
//!    route's own `StreamService/OpenMedia` returned.
//!
//! Closing a view forgets its key and drops its open connections at once, which is how the bridge
//! takes input away: Cua can't revoke one viewer ticket, and an attached video socket outlives it.

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper::header::{CONNECTION, CONTENT_LENGTH, CONTENT_TYPE, HeaderMap, UPGRADE};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;
use tokio::task::{AbortHandle, JoinHandle};
use url::Url;

type Body = BoxBody<Bytes, Box<dyn std::error::Error + Send + Sync>>;

/// Headers a hop must not pass on, and credentials the gateway sets itself.
const DROPPED: [&str; 12] = [
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "host",
    "cookie",
    "authorization",
    "x-cua-env-authorization",
];
/// What an upgrade passes on of the client's headers: everything but these.
const DROPPED_ON_UPGRADE: [&str; 4] = ["host", "cookie", "authorization", "x-cua-env-authorization"];
const TICKET: &str = "x-cua-env-authorization";
const OPEN_MEDIA: &str = "cua.env.v1.StreamService/OpenMedia";
/// How long a Space's answer to an upgrade may take (UPGRADE_ANSWER_MS in gateway.ts).
const UPGRADE_WAIT: Duration = Duration::from_secs(10);
/// An `OpenMedia` answer is small; anything bigger isn't one (gateway.ts).
const OPEN_MEDIA_MOST: usize = 64 * 1024;

struct Route {
    /// The Space's `cua-spacesd` base: the only origin this route reaches.
    target: Url,
    /// The viewer ticket this route was issued.
    ticket: String,
    /// Media tickets this route's own `OpenMedia` calls returned.
    media: HashSet<String>,
    /// The connections it served and the sockets it piped, which end with it.
    open: HashMap<u64, AbortHandle>,
}

type Routes = Arc<Mutex<HashMap<String, Route>>>;

struct Shared {
    routes: Routes,
    client: reqwest::Client,
    next: AtomicU64,
}

impl Shared {
    /// Notes that `open` serves `key`; a route already gone ends it at once.
    fn track(&self, key: &str, id: u64, open: &AbortHandle) {
        match self.routes.lock().expect("not poisoned").get_mut(key) {
            Some(route) => {
                route.open.entry(id).or_insert_with(|| open.clone());
            }
            None => open.abort(),
        }
    }

    fn forget(&self, id: u64) {
        for route in self.routes.lock().expect("not poisoned").values_mut() {
            route.open.remove(&id);
        }
    }
}

pub struct Gateway {
    shared: Arc<Shared>,
    urls: Vec<String>,
    listeners: Vec<JoinHandle<()>>,
}

impl Drop for Gateway {
    fn drop(&mut self) {
        for listener in &self.listeners {
            listener.abort();
        }
        let keys: Vec<String> = self.lock().keys().cloned().collect();
        for key in keys {
            self.close(&key);
        }
    }
}

impl Gateway {
    /// Listens on every host, all on one port: `port`, or one the system picks when that is taken.
    /// Hosts it can't listen on are left out; none at all is an error.
    pub async fn start(hosts: &[String], port: u16) -> Result<Self, String> {
        let client = reqwest::Client::builder()
            // Only the route's own Space, reached directly and over HTTP/1.1, where sockets upgrade.
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .http1_only()
            .build()
            .map_err(|e| e.to_string())?;
        let shared = Arc::new(Shared {
            routes: Routes::default(),
            client,
            next: AtomicU64::new(0),
        });
        let (mut urls, mut listeners) = (Vec::new(), Vec::new());
        let mut port = port;
        for host in hosts {
            let listener = match TcpListener::bind((host.as_str(), port)).await {
                Err(e)
                    if e.kind() == std::io::ErrorKind::AddrInUse
                        && port != 0
                        && listeners.is_empty() =>
                {
                    TcpListener::bind((host.as_str(), 0)).await
                }
                bound => bound,
            };
            let Ok(listener) = listener else {
                continue;
            };
            port = listener.local_addr().map_err(|e| e.to_string())?.port();
            let shown = if host.contains(':') {
                format!("[{host}]")
            } else {
                host.clone()
            };
            urls.push(format!("http://{shown}:{port}"));
            listeners.push(tokio::spawn(accept(listener, Arc::clone(&shared))));
        }
        if listeners.is_empty() {
            return Err("The Space gateway could not listen on any address.".into());
        }
        Ok(Self {
            shared,
            urls,
            listeners,
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Route>> {
        self.shared.routes.lock().expect("not poisoned")
    }

    pub fn urls(&self) -> &[String] {
        &self.urls
    }

    /// Opens a route to a Space's `cua-spacesd`, bound to the viewer ticket it was issued. Returns
    /// its key; the view is served at `/v/<key>/`.
    pub fn open(&self, target: &str, ticket: &str) -> Option<String> {
        let mut base = Url::parse(target).ok()?;
        if !base.path().ends_with('/') {
            let path = format!("{}/", base.path());
            base.set_path(&path);
        }
        base.set_query(None);
        base.set_fragment(None);
        let key = crate::bridge::new_secret();
        self.lock().insert(
            key.clone(),
            Route {
                target: base,
                ticket: ticket.into(),
                media: HashSet::new(),
                open: HashMap::new(),
            },
        );
        Some(key)
    }

    /// Gives a route a fresh viewer ticket for calls from now on. Its key, path and open sockets
    /// stay as they are, so attached video keeps playing.
    pub fn renew(&self, key: &str, ticket: &str) {
        if let Some(route) = self.lock().get_mut(key) {
            route.ticket = ticket.into();
        }
    }

    /// Forgets a route and drops its connections.
    pub fn close(&self, key: &str) {
        let route = self.lock().remove(key);
        for open in route.into_iter().flat_map(|route| route.open.into_values()) {
            open.abort();
        }
    }
}

/// Where the gateway listens by default: loopback, and the machine's Tailscale addresses
/// (100.64.0.0/10), which only the tailnet reaches.
pub fn default_hosts() -> Vec<String> {
    let mut hosts = vec!["127.0.0.1".to_owned()];
    for interface in if_addrs::get_if_addrs().unwrap_or_default() {
        if let IpAddr::V4(ip) = interface.ip()
            && !interface.is_loopback()
            && ip.octets()[0] == 100
            && (64..=127).contains(&ip.octets()[1])
        {
            hosts.push(ip.to_string());
        }
    }
    hosts
}

async fn accept(listener: TcpListener, shared: Arc<Shared>) {
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            continue;
        };
        let id = shared.next.fetch_add(1, Ordering::Relaxed);
        let me = Arc::new(OnceLock::<AbortHandle>::new());
        let served = {
            let (shared, me) = (Arc::clone(&shared), Arc::clone(&me));
            tokio::spawn(async move {
                let service = service_fn(|req| {
                    let (shared, me) = (Arc::clone(&shared), Arc::clone(&me));
                    async move { Ok::<_, Infallible>(handle(req, &shared, id, &me).await) }
                });
                let _ = http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service)
                    .with_upgrades()
                    .await;
                shared.forget(id);
            })
        };
        let _ = me.set(served.abort_handle());
    }
}

fn plain(status: StatusCode, text: &'static str) -> Response<Body> {
    let mut response = Response::new(Full::new(Bytes::from(text)).map_err(|e| match e {}).boxed());
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert(CONTENT_TYPE, "text/plain".parse().expect("a header value"));
    response
}

/// An answer after which the connection closes, so nothing more is read from it.
fn closing(status: StatusCode) -> Response<Body> {
    let mut response = Response::new(Full::new(Bytes::new()).map_err(|e| match e {}).boxed());
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert(CONNECTION, "close".parse().expect("a header value"));
    response
}

/// The segments of a path under a route, or None when it is anything but plain segments: no
/// empty, `.` or `..` segment, and no encoded or literal slash, backslash, dot or `@` that
/// `cua-spacesd` or a URL parser could read as another path or host.
fn segments(path: &str) -> Option<Vec<&str>> {
    let mut segments: Vec<&str> = path.strip_prefix('/')?.split('/').collect();
    if segments.last() == Some(&"") {
        segments.pop();
    }
    let risky = |segment: &str| {
        let lower = segment.to_ascii_lowercase();
        segment.contains(['\\', '@'])
            || ["%2e", "%2f", "%5c", "%40", "%00"]
                .iter()
                .any(|escaped| lower.contains(escaped))
    };
    segments
        .iter()
        .all(|s| !s.is_empty() && *s != "." && *s != ".." && !risky(s))
        .then_some(segments)
}

/// What a route serves: the viewer page, `cua.env.v1` calls, and the media socket.
fn allowed(segments: &[&str], method: &Method, upgrade: bool) -> bool {
    let letters = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphabetic());
    if upgrade {
        return segments == ["media"] && method == Method::GET;
    }
    match segments {
        ["viewer", ..] => method == Method::GET || method == Method::HEAD,
        [service, call] => {
            service
                .strip_prefix("cua.env.v1.")
                .is_some_and(letters)
                && letters(call)
                && (method == Method::POST || method == Method::OPTIONS)
        }
        _ => false,
    }
}

struct Found {
    key: String,
    target: Url,
    ticket: String,
    open_media: bool,
}

/// The route and the upstream URL for a request, or the status that refuses it.
fn resolve(shared: &Shared, req: &Request<Incoming>, upgrade: bool) -> Result<Found, StatusCode> {
    let rest = req
        .uri()
        .path()
        .strip_prefix("/v/")
        .ok_or(StatusCode::NOT_FOUND)?;
    let (key, path) = rest.find('/').map_or((rest, "/"), |at| rest.split_at(at));
    let key_shaped = (16..=64).contains(&key.len())
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    let routes = shared.routes.lock().expect("not poisoned");
    let route = routes
        .get(key)
        .filter(|_| key_shaped)
        .ok_or(StatusCode::NOT_FOUND)?;
    let parts = segments(path).ok_or(StatusCode::BAD_REQUEST)?;
    if !allowed(&parts, req.method(), upgrade) {
        return Err(StatusCode::NOT_FOUND);
    }
    let slash = if path.ends_with('/') && !parts.is_empty() {
        "/"
    } else {
        ""
    };
    let mut target = route.target.clone();
    target.set_path(&format!("{}{}{slash}", route.target.path(), parts.join("/")));
    target.set_query(req.uri().query());
    // The URL may differ from the route's base only in its path and query.
    if target.origin() != route.target.origin() || !target.path().starts_with(route.target.path())
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    Ok(Found {
        key: key.into(),
        target,
        ticket: route.ticket.clone(),
        open_media: parts.join("/") == OPEN_MEDIA,
    })
}

async fn handle(
    mut req: Request<Incoming>,
    shared: &Shared,
    id: u64,
    me: &OnceLock<AbortHandle>,
) -> Response<Body> {
    let upgrade = req.headers().contains_key(UPGRADE);
    let found = match resolve(shared, &req, upgrade) {
        Ok(found) => found,
        Err(status) if upgrade => return closing(status),
        Err(StatusCode::NOT_FOUND) => return plain(StatusCode::NOT_FOUND, "No such Space view."),
        Err(status) => return plain(status, "Bad path."),
    };
    if let Some(me) = me.get() {
        shared.track(&found.key, id, me);
    }
    if upgrade {
        let client_side = hyper::upgrade::on(&mut req);
        return pass_upgrade(req, client_side, found, shared).await;
    }
    let mut headers = HeaderMap::new();
    for (name, value) in req.headers() {
        if !DROPPED.contains(&name.as_str()) {
            headers.append(name, value.clone());
        }
    }
    headers.insert(TICKET, bearer(&found.ticket));
    let sent = shared
        .client
        .request(req.method().clone(), found.target)
        .headers(headers)
        .body(reqwest::Body::wrap(req.into_body()))
        .send()
        .await;
    let Ok(mut reply) = sent else {
        return plain(StatusCode::BAD_GATEWAY, "The Space didn't answer.");
    };
    let mut response = Response::new(Full::new(Bytes::new()).map_err(|e| match e {}).boxed());
    *response.status_mut() = reply.status();
    for (name, value) in reply.headers() {
        let skip = DROPPED.contains(&name.as_str())
            || name == "set-cookie"
            || (found.open_media && name == CONTENT_LENGTH);
        if !skip {
            response.headers_mut().append(name, value.clone());
        }
    }
    if !found.open_media {
        let body: Response<reqwest::Body> = reply.into();
        *response.body_mut() = body.into_body().map_err(Into::into).boxed();
        return response;
    }
    // Read the answer to learn the media ticket this route may attach with, then pass it on.
    let mut body = Vec::new();
    loop {
        match reply.chunk().await {
            Ok(Some(chunk)) => body.extend_from_slice(&chunk),
            Ok(None) => break,
            Err(_) => return plain(StatusCode::BAD_GATEWAY, "The Space didn't answer."),
        }
        if body.len() > OPEN_MEDIA_MOST {
            return plain(StatusCode::BAD_GATEWAY, "The Space's answer was too large.");
        }
    }
    let kind = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    let tickets = media_tickets(&body, kind);
    if let Some(route) = shared
        .routes
        .lock()
        .expect("not poisoned")
        .get_mut(&found.key)
    {
        route.media.extend(tickets);
    }
    *response.body_mut() = Full::new(Bytes::from(body)).map_err(|e| match e {}).boxed();
    response
}

fn bearer(ticket: &str) -> hyper::header::HeaderValue {
    format!("Bearer {ticket}")
        .parse()
        .unwrap_or_else(|_| hyper::header::HeaderValue::from_static(""))
}

/// The media tickets an upgrade presents: `?ticket=` and `cua.ticket.<t>` (or the older
/// `rcdp.v2.ticket.<t>`) subprotocols.
fn presented(req: &Request<Incoming>, target: &Url) -> Vec<String> {
    let mut tickets: Vec<String> = target
        .query_pairs()
        .filter(|(name, _)| name == "ticket")
        .map(|(_, value)| value.into_owned())
        .collect();
    let protocols = req
        .headers()
        .get_all("sec-websocket-protocol")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','));
    for protocol in protocols.map(str::trim) {
        if let Some(ticket) = protocol
            .strip_prefix("cua.ticket.")
            .or_else(|| protocol.strip_prefix("rcdp.v2.ticket."))
        {
            tickets.push(ticket.into());
        }
    }
    tickets
}

/// Passes a media socket on to the Space. Only the Space's 101 opens the pipe: any other answer
/// closes the connection, so a client can't follow a refused upgrade with ordinary requests that
/// skip this gateway's path and ticket rules.
async fn pass_upgrade(
    req: Request<Incoming>,
    client_side: hyper::upgrade::OnUpgrade,
    found: Found,
    shared: &Shared,
) -> Response<Body> {
    let tickets = presented(&req, &found.target);
    let issued = {
        let routes = shared.routes.lock().expect("not poisoned");
        routes
            .get(&found.key)
            .is_some_and(|route| !tickets.is_empty() && tickets.iter().all(|t| route.media.contains(t)))
    };
    if !issued {
        return closing(StatusCode::FORBIDDEN);
    }
    let mut headers = HeaderMap::new();
    for (name, value) in req.headers() {
        if !DROPPED_ON_UPGRADE.contains(&name.as_str()) {
            headers.append(name, value.clone());
        }
    }
    headers.insert(TICKET, bearer(&found.ticket));
    let sent = shared.client.get(found.target).headers(headers).send();
    let reply = match tokio::time::timeout(UPGRADE_WAIT, sent).await {
        Ok(Ok(reply)) => reply,
        Ok(Err(_)) => return closing(StatusCode::BAD_GATEWAY),
        Err(_) => return closing(StatusCode::GATEWAY_TIMEOUT),
    };
    if reply.status() != StatusCode::SWITCHING_PROTOCOLS {
        return closing(reply.status());
    }
    let mut response = Response::new(Full::new(Bytes::new()).map_err(|e| match e {}).boxed());
    *response.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
    *response.headers_mut() = reply.headers().clone();
    let id = shared.next.fetch_add(1, Ordering::Relaxed);
    let routes = Arc::clone(&shared.routes);
    let pipe = tokio::spawn(async move {
        let (Ok(client), Ok(mut space)) = (client_side.await, reply.upgrade().await) else {
            return;
        };
        let _ = tokio::io::copy_bidirectional(&mut TokioIo::new(client), &mut space).await;
        for route in routes.lock().expect("not poisoned").values_mut() {
            route.open.remove(&id);
        }
    });
    shared.track(&found.key, id, &pipe.abort_handle());
    response
}

/// Media tickets in a gRPC-Web `OpenMediaResponse` (field 2, a string), binary or base64 text.
fn media_tickets(body: &[u8], content_type: &str) -> Vec<String> {
    use base64::Engine;
    let decoded;
    let bytes = if content_type.contains("grpc-web-text") {
        let text: Vec<u8> = body.iter().copied().filter(|b| !b.is_ascii_whitespace()).collect();
        decoded = base64::engine::general_purpose::STANDARD
            .decode(text)
            .unwrap_or_default();
        &decoded[..]
    } else {
        body
    };
    let mut tickets = Vec::new();
    let mut rest = bytes;
    while rest.len() >= 5 {
        let flag = rest[0];
        let length = u32::from_be_bytes([rest[1], rest[2], rest[3], rest[4]]) as usize;
        let end = (5 + length).min(rest.len());
        let message = &rest[5..end];
        rest = &rest[end..];
        // A trailer frame, not a message.
        if flag & 0x80 != 0 {
            continue;
        }
        if let Some(ticket) = string_field(message, 2) {
            tickets.push(ticket);
        }
    }
    tickets
}

/// A top-level string field of a protobuf message.
fn string_field(message: &[u8], field: u64) -> Option<String> {
    let mut at = 0;
    let varint = |at: &mut usize| -> Option<u64> {
        let mut value = 0u64;
        for shift in (0..64).step_by(7) {
            let byte = *message.get(*at)?;
            *at += 1;
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Some(value);
            }
        }
        None
    };
    while at < message.len() {
        let tag = varint(&mut at)?;
        match tag & 7 {
            0 => {
                varint(&mut at)?;
            }
            1 => at += 8,
            5 => at += 4,
            2 => {
                let length = usize::try_from(varint(&mut at)?).ok()?;
                let value = message.get(at..at.checked_add(length)?)?;
                if tag >> 3 == field {
                    return String::from_utf8(value.to_vec()).ok();
                }
                at += length;
            }
            _ => return None,
        }
    }
    None
}
