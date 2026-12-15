use rune::{Env, Runtime};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use super::sample::show_sample;
use super::{Action, OpenSpace, describe, forward, parse};
use crate::sample::{self, JULIO};
use crate::shell::{Place, Shell, view};

const MARIA: &str = "mmaria0001";
/// The sample view's link, forwarded to loopback.
const LOOPBACK: &str = "http://127.0.0.1:52144/v/sample-view/#ticket=sample";

fn shell(scene: impl FnOnce(&mut Shell)) -> Runtime<Shell> {
    let mut state = Shell::default();
    state.teams = sample::teams(&["Nuko Nova"]);
    scene(&mut state);
    let mut rt = Runtime::new(state, view, (1920.0, 1080.0), Env::new(true, 1.0));
    settle(&mut rt);
    rt
}

/// Julio's Space, with `driver` in control at `access`.
fn space(driver: &str, access: &str) -> Runtime<Shell> {
    let (driver, access) = (driver.to_owned(), access.to_owned());
    shell(move |s| show_sample(s, &driver, &access))
}

fn settle(rt: &mut Runtime<Shell>) {
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
}

/// Changes the open Space as a live query answer would, then draws again.
fn edit(rt: &mut Runtime<Shell>, change: impl FnOnce(&mut OpenSpace)) {
    rt.update(|s, _| change(s.spaces.open.as_mut().expect("a Space is open")));
    settle(rt);
}

fn shown(rt: &Runtime<Shell>, key: &str) -> bool {
    rt.presented(key).is_some()
}

fn text(rt: &Runtime<Shell>, key: &str) -> String {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key))
        .and_then(|e| e.text.or(e.label))
        .unwrap_or_else(|| panic!("{key} shows nothing"))
}

#[test]
fn open_space_on_a_run_opens_its_screen_and_back_returns_to_the_channel() {
    let mut rt = shell(|s| {
        crate::chat::show_sample(s, "ch-reef");
        crate::runs::show_sample_run(s, "r-tests");
    });
    rt.click("run/open-space");
    settle(&mut rt);
    assert!(shown(&rt, "space/back"));
    assert!(!shown(&rt, "run/head"), "the run's panel gives way to the Space");
    rt.click("space/back");
    settle(&mut rt);
    assert!(!shown(&rt, "space/back"));
    rt.update(|s, _| {
        assert!(s.place == Place::Conversation, "back in #reef");
        assert!(s.spaces.open.is_none());
    });
}

#[test]
fn a_ready_view_opens_its_loopback_link_in_the_browser() {
    let mut rt = space(JULIO, "suggest");
    assert_eq!(text(&rt, "space/input/said"), "Input on");
    rt.click("space/open");
    assert_eq!(rt.take_url_requests(), [LOOPBACK]);

    let rt = space(MARIA, "drive");
    assert_eq!(text(&rt, "space/input/said"), "Watching: Maria is in control");
}

#[test]
fn whoever_shared_it_takes_control_back_below_ask_for_control() {
    let mut rt = space(MARIA, "suggest");
    assert!(shown(&rt, "space/take"), "Julio shared it, so the wheel comes back to him");
    assert!(!shown(&rt, "space/ask"));

    edit(&mut rt, |open| open.space.as_mut().unwrap().access = parse(Ok(json!("drive"))).unwrap());
    assert!(!shown(&rt, "space/take"), "at Ask for control even the sharer asks");
    assert!(shown(&rt, "space/ask"));

    edit(&mut rt, |open| {
        let space = open.space.as_mut().unwrap();
        space.shared_by = parse(Ok(json!({ "memberId": "msam00001", "name": "Sam" }))).unwrap();
        space.access = parse(Ok(json!("suggest"))).unwrap();
    });
    assert!(!shown(&rt, "space/take"), "a teammate can't take it below Take control");
    assert!(!shown(&rt, "space/ask"));

    edit(&mut rt, |open| open.space.as_mut().unwrap().access = parse(Ok(json!("open"))).unwrap());
    assert!(shown(&rt, "space/take"));
}

#[test]
fn asking_once_shows_that_you_asked() {
    let mut rt = space(MARIA, "drive");
    assert_eq!(text(&rt, "space/ask"), "Ask for control");
    edit(&mut rt, |open| {
        open.requests = parse(Ok(json!([{ "requestId": "sw-2", "from": { "memberId": JULIO, "name": "Julio" } }]))).unwrap();
    });
    assert_eq!(text(&rt, "space/ask"), "Asked for control");
}

#[test]
fn the_driver_settles_suggestions_and_teammates_make_them() {
    let rt = space(JULIO, "suggest");
    assert!(shown(&rt, "space/suggestion/ss-1/done"));
    assert!(shown(&rt, "space/suggestion/ss-1/dismiss"));
    // The room refuses a hand-off below Ask for control (spaces.ts answerWheelRequest), so at
    // Suggest the driver can only say Not now.
    assert!(!shown(&rt, "space/request/sw-1/grant"), "no hand-off the room would refuse");
    assert!(shown(&rt, "space/request/sw-1/deny"), "the driver answers Sam's request too");
    assert!(!shown(&rt, "space/suggest/field"), "the driver doesn't suggest to themselves");

    let mut rt = space(MARIA, "drive");
    assert!(shown(&rt, "space/suggestion/ss-1/text"));
    assert!(!shown(&rt, "space/suggestion/ss-1/done"));
    assert!(!shown(&rt, "space/request/sw-1/grant"));
    assert!(shown(&rt, "space/suggest/field"));
    assert!(!shown(&rt, "space/suggest/hint"));

    edit(&mut rt, |open| open.space.as_mut().unwrap().access = parse(Ok(json!("watch"))).unwrap());
    assert_eq!(text(&rt, "space/suggest/hint"), "Suggestions require Suggest access or higher.");
}

#[test]
fn the_screen_says_why_the_space_is_not_showing() {
    let mut rt = space(MARIA, "drive");
    edit(&mut rt, |open| open.forward = None);
    assert_eq!(text(&rt, "space/state/title"), "Opening Space…");

    edit(&mut rt, |open| {
        let view = open.view.as_mut().unwrap();
        view.status = "closed".into();
        view.closed_reason = Some("wheel_moved".into());
    });
    assert_eq!(text(&rt, "space/state/said"), "Control changed. Reopening Space…");

    edit(&mut rt, |open| {
        let view = open.view.as_mut().unwrap();
        view.status = "failed".into();
        view.fail_reason = Some("cua_failed".into());
    });
    assert!(text(&rt, "space/state/said").contains("Cua didn't respond"));
    assert!(shown(&rt, "space/retry"));

    edit(&mut rt, |open| open.space.as_mut().unwrap().power = "stopped".into());
    assert_eq!(text(&rt, "space/state/title"), "Space stopped");
    assert!(!shown(&rt, "space/open"));

    edit(&mut rt, |open| open.space.as_mut().unwrap().status = "ended".into());
    assert_eq!(text(&rt, "space/state/title"), "Space no longer shared");
}

#[test]
fn space_actions_read_as_people_would_say_them() {
    let said = |action| describe(&parse::<Action>(Ok(action)).unwrap());
    assert_eq!(said(json!({ "kind": "click", "x": 412.4, "y": 229.6, "count": 2 })), "double-clicked at 412, 230");
    assert_eq!(said(json!({ "kind": "click", "x": 1, "y": 2, "button": "right" })), "right-clicked at 1, 2");
    assert_eq!(said(json!({ "kind": "scroll", "dx": -3, "dy": 0 })), "scrolled left");
    assert_eq!(said(json!({ "kind": "key", "keys": ["cmd", "shift", "p"] })), "pressed Cmd+Shift+P");
    let long = "x".repeat(41);
    assert_eq!(said(json!({ "kind": "type", "text": long })), format!("typed “{}…”", "x".repeat(40)));
}

/// A stand-in Space gateway: answers every request with `status` and a two-byte body.
async fn gateway(status: &'static str) -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut head = [0u8; 1024];
                let _ = stream.read(&mut head).await;
                let answer = format!("HTTP/1.1 {status}\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
                let _ = stream.write_all(answer.as_bytes()).await;
            });
        }
    });
    port
}

async fn fetch(port: u16) -> std::io::Result<String> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await?;
    stream.write_all(b"GET /v/view-1/ HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").await?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await?;
    Ok(answer)
}

#[test]
fn the_forward_uses_the_first_link_that_serves_the_view_until_dropped() {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let other_bridge = gateway("404 Not Found").await;
        let serving = gateway("200 OK").await;
        let closed = TcpListener::bind(("127.0.0.1", 0)).await.unwrap().local_addr().unwrap().port();
        let links = [closed, other_bridge, serving].map(|port| format!("http://127.0.0.1:{port}/v/view-1/#ticket=t1"));

        let forward = forward::open(links.to_vec()).await.expect("one link serves the view");
        let local = url::Url::parse(&forward.url).unwrap();
        let port = local.port().unwrap();
        assert_eq!((local.host_str(), local.path(), local.fragment()), (Some("127.0.0.1"), "/v/view-1/", Some("ticket=t1")));
        assert!(![closed, other_bridge, serving].contains(&port), "the view gets a port of its own");

        let serve = tokio::spawn(forward.serve());
        let answer = fetch(port).await.unwrap();
        assert!(answer.starts_with("HTTP/1.1 200 OK") && answer.ends_with("ok"), "{answer}");

        serve.abort();
        let _ = serve.await;
        assert!(fetch(port).await.is_err(), "the port closes with the view");

        assert!(forward::open(vec![format!("http://127.0.0.1:{other_bridge}/v/view-1/")]).await.is_none());
    });
}

#[test]
fn a_view_the_room_refused_is_asked_for_again_only_when_you_try_again() {
    let mut rt = space(JULIO, "drive");
    edit(&mut rt, |open| open.view = None);
    assert!(super::needs_view(&rt.state), "with no view, one is asked for");
    edit(&mut rt, |open| {
        open.forward = None;
        open.view_refused = Some("No free slot on the machine.".into());
    });
    assert!(!super::needs_view(&rt.state), "a refusal isn't asked again on every answer");
    // It says why, with Try again.
    assert!(text(&rt, "space/state/said").ends_with("No free slot on the machine."));
    assert!(shown(&rt, "space/retry"));
    rt.update(|s, _| super::retry(s));
    assert!(rt.state.spaces.open.as_ref().expect("a Space is open").view_refused.is_none());
}

#[test]
fn showing_another_place_closes_the_space() {
    let mut rt = space(JULIO, "drive");
    rt.update(|s, _| {
        s.place = Place::Inbox;
        super::poll(s);
    });
    assert!(rt.state.spaces.open.is_none());
    // On the Space, it stays.
    let mut rt = space(JULIO, "drive");
    rt.update(|s, _| super::poll(s));
    assert!(rt.state.spaces.open.is_some());
}
