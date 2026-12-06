//! 30-minute spike: embed a native OS WebView (`wry` / WKWebView on macOS) directly inside a Rune
//! window using `rune::WindowHandle::with_raw_handle` + `wry::WebViewBuilder::build_as_child`.
//! Tests page loading, JS -> Rust IPC, Rust -> JS evaluation, and side-by-side layout with Rune UI.

use clap::Parser;
use parking_lot::Mutex;
use rune::tok::{TextStyle, type_};
use rune::{App, AppSpec, Color, Cx, El, Tx, Waker, WindowHandle, col, el, row, text};
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use wry::dpi::{LogicalPosition, LogicalSize};
use wry::{Rect, WebView, WebViewBuilder};

#[derive(Parser, Debug, Clone)]
struct Args {
    /// URL to load in the embedded webview (if omitted, loads an inline diagnostic page + example.com button).
    #[arg(long, default_value = "https://example.com")]
    url: String,
    /// Exit after N seconds for automated capture.
    #[arg(long)]
    exit_after_secs: Option<u64>,
}

thread_local! {
    static EMBEDDED_WEBVIEW: RefCell<Option<WebView>> = const { RefCell::new(None) };
}

struct Shared {
    t0: Instant,
    args: Args,
    status: Mutex<String>,
    ipc_messages: Mutex<Vec<String>>,
    waker: Mutex<Option<Waker>>,
    dirty: AtomicBool,
}

struct State {
    shared: Arc<Shared>,
}

fn c_hex(hex: u32) -> Color {
    rune::color::hex(&format!("#{hex:06x}")).unwrap_or(Color::WHITE)
}

fn ts(size: f32, weight: f32) -> TextStyle {
    TextStyle {
        size,
        weight,
        ..type_::BODY
    }
}

fn attach_webview(window: WindowHandle, shared: Arc<Shared>) {
    let url = shared.args.url.clone();
    let shared_ipc = shared.clone();
    let result = window.with_raw_handle(|raw| {
        WebViewBuilder::new()
            .with_bounds(Rect {
                position: LogicalPosition::new(240.0, 56.0).into(),
                size: LogicalSize::new(704.0, 568.0).into(),
            })
            .with_url(&url)
            .with_ipc_handler(move |msg| {
                let body = msg.body().to_string();
                println!("[webview-spike] IPC from JS: {body}");
                shared_ipc.ipc_messages.lock().push(body);
                shared_ipc.dirty.store(true, Ordering::Release);
                if let Some(w) = shared_ipc.waker.lock().as_ref() {
                    w();
                }
            })
            .with_initialization_script(
                "window.addEventListener('DOMContentLoaded', () => { \
                    const info = { \
                        title: document.title, \
                        href: location.href, \
                        hasRTC: typeof RTCPeerConnection === 'function', \
                        hasAudioCtx: typeof AudioContext === 'function', \
                        ua: navigator.userAgent.slice(0, 60) \
                    }; \
                    window.ipc.postMessage(JSON.stringify(info)); \
                });",
            )
            .build_as_child(&raw)
    });

    match result {
        Ok(Ok(wv)) => {
            let ms = shared.t0.elapsed().as_millis();
            println!("[webview-spike] SUCCESS: attached wry child WKWebView in {ms} ms, loading {url}");
            *shared.status.lock() = format!("WKWebView attached ({ms} ms) -> {url}");
            EMBEDDED_WEBVIEW.with(|slot| *slot.borrow_mut() = Some(wv));
        }
        Ok(Err(e)) => {
            println!("[webview-spike] wry build_as_child error: {e}");
            *shared.status.lock() = format!("wry error: {e}");
        }
        Err(e) => {
            println!("[webview-spike] WindowHandle::with_raw_handle error: {e}");
            *shared.status.lock() = format!("raw_handle error: {e}");
        }
    }
    shared.dirty.store(true, Ordering::Release);
    if let Some(w) = shared.waker.lock().as_ref() {
        w();
    }
}

fn view(s: &State, _cx: &mut Cx<State>) -> El {
    let status = s.shared.status.lock().clone();
    let msgs = s.shared.ipc_messages.lock().clone();

    let header = row()
        .key("header")
        .w_full()
        .h(56.0)
        .pl(84.0)
        .pr(16.0)
        .items_center()
        .justify_between()
        .fill(c_hex(0x0E0E0E))
        .border(1.0, c_hex(0x2C2C2C))
        .child(
            text("Rune + wry Embedded WebView Spike")
                .font(ts(14.0, 600.0))
                .color(c_hex(0xECECEC)),
        )
        .child(text(status).font(ts(12.0, 400.0)).color(c_hex(0x3ECF8E)));

    let sidebar = col()
        .key("sidebar")
        .w(240.0)
        .h_full()
        .padding(14.0)
        .gap(10.0)
        .fill(c_hex(0x141414))
        .border(1.0, c_hex(0x2C2C2C))
        .child(
            text("Rune Native Sidebar")
                .font(ts(13.0, 600.0))
                .color(c_hex(0xECECEC)),
        )
        .child(
            text("The right pane is a native OS WKWebView attached via WindowHandle::with_raw_handle + wry::build_as_child.")
                .font(ts(12.0, 400.0))
                .color(c_hex(0xA1A1A1))
                .wrap(),
        )
        .child(
            el().key("btn-ping")
                .role("button")
                .focusable(true)
                .h(30.0)
                .px(12.0)
                .radius(15.0)
                .fill(c_hex(0xECECEC))
                .center()
                .on_press(|_: &mut State| {
                    EMBEDDED_WEBVIEW.with(|slot| {
                        if let Some(wv) = slot.borrow().as_ref() {
                            let _ = wv.evaluate_script(
                                "window.ipc.postMessage('ping-from-rune: ' + document.title)",
                            );
                        }
                    });
                })
                .child(
                    text("Eval JS in WebView")
                        .font(ts(12.0, 600.0))
                        .color(c_hex(0x121212)),
                ),
        )
        .child(
            text("IPC Messages from JS:")
                .font(ts(12.0, 600.0))
                .color(c_hex(0xECECEC)),
        )
        .children(msgs.iter().enumerate().map(|(i, m)| {
            text(m.clone())
                .key(format!("ipc-{i}"))
                .font(ts(11.0, 400.0))
                .color(c_hex(0x6CB2FF))
                .wrap()
        }));

    let placeholder = col()
        .key("wv-host")
        .grow(1.0)
        .h_full()
        .center()
        .fill(c_hex(0x1A1A1A))
        .child(
            text("Native WKWebView host area")
                .font(ts(13.0, 400.0))
                .color(c_hex(0x8C8C8C)),
        );

    col()
        .key("root")
        .w_full()
        .h_full()
        .fill(c_hex(0x121212))
        .child(header)
        .child(row().grow(1.0).w_full().child(sidebar).child(placeholder))
}

static WV_SHARED: OnceLock<Arc<Shared>> = OnceLock::new();

fn init_state() -> State {
    State {
        shared: WV_SHARED.get().expect("WV_SHARED").clone(),
    }
}

fn setup_wv(s: &mut State, wake: Waker) {
    *s.shared.waker.lock() = Some(wake);
}

fn poll_wv(s: &mut State, _dt: f64, _tx: &mut Tx) -> bool {
    s.shared.dirty.swap(false, Ordering::AcqRel)
}

fn main() {
    let args = Args::parse();
    let shared = Arc::new(Shared {
        t0: Instant::now(),
        args: args.clone(),
        status: Mutex::new("Waiting for window…".into()),
        ipc_messages: Mutex::new(Vec::new()),
        waker: Mutex::new(None),
        dirty: AtomicBool::new(true),
    });

    if let Some(secs) = args.exit_after_secs {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(secs));
            std::process::exit(0);
        });
    }

    let win_shared = shared.clone();
    let _ = WV_SHARED.set(shared);

    App::new(AppSpec {
        setup: Some(setup_wv),
        poll: Some(poll_wv),
        ..AppSpec::new(
            "Rune + wry Embedded WebView Spike",
            (960.0, 640.0),
            init_state,
            view,
        )
    })
    .on_window(move |window| {
        if let Some(num) = window.window_number() {
            println!("WINDOW_ID={num}");
        }
        attach_webview(window.clone(), win_shared.clone());
    })
    .run();
}
