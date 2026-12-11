use rune::{Env, Runtime};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc::unbounded_channel;

use super::sample::{browser, members, show_sample};
use super::{Connection, Logins, Panel, heard, joined, open_in_browser, page, parse};
use crate::sample::{self, JULIO};
use crate::shell::{Shell, view};

const MARIA: &str = "mmaria0001";

fn shell(scene: impl FnOnce(&mut Shell)) -> Runtime<Shell> {
    let mut state = Shell::default();
    state.teams = sample::teams(&["Nuko Nova"]);
    scene(&mut state);
    let mut rt = Runtime::new(state, view, (1920.0, 1080.0), Env::new(true, 1.0));
    settle(&mut rt);
    rt
}

/// #reef with its browser panel open: `driver` drives at `access`, or none is live.
fn reef(driver: &str, access: &str) -> Runtime<Shell> {
    let (driver, access) = (driver.to_owned(), access.to_owned());
    shell(move |s| show_sample(s, &driver, &access))
}

fn settle(rt: &mut Runtime<Shell>) {
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
}

fn edit(rt: &mut Runtime<Shell>, change: impl FnOnce(&mut Panel)) {
    rt.update(|s, _| change(s.browsers.panel.as_mut().expect("the browser panel is open")));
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

/// What a control's hint says, which for one that can't be used is why.
fn help(rt: &Runtime<Shell>, key: &str) -> Option<String> {
    rt.elements().into_iter().find(|e| e.key.as_deref() == Some(key)).and_then(|e| e.help)
}

#[test]
fn the_header_button_lights_while_a_browser_is_live_and_takes_the_members_place() {
    let mut rt = reef(MARIA, "drive");
    assert_eq!(text(&rt, "browser/button"), "Shared browser, live");
    assert!(shown(&rt, "browser/lamp"));
    assert!(shown(&rt, "browser/head"));

    rt.click("main/members");
    settle(&mut rt);
    assert!(!shown(&rt, "browser/head"), "the members take the panel");
    rt.click("browser/button");
    settle(&mut rt);
    assert!(shown(&rt, "browser/head"));
    rt.update(|s, _| assert!(!s.members_open));

    let rt = reef("", "");
    assert_eq!(text(&rt, "browser/button"), "Shared browser");
    assert!(!shown(&rt, "browser/lamp"));
}

#[test]
fn keeping_logins_needs_a_name_and_starts_with_it() {
    let mut rt = reef("", "");
    assert!(shown(&rt, "browser/start/go") && help(&rt, "browser/start/go").is_none());
    rt.click("browser/logins/keep");
    settle(&mut rt);
    assert_eq!(help(&rt, "browser/start/go").as_deref(), Some("Enter a name to keep logins."));

    edit(&mut rt, |panel| {
        panel.start.name.text = "  billing admin ".into();
        panel.start.url.text = "https://billing.example.com".into();
    });
    rt.click("browser/logins/keep/30d");
    settle(&mut rt);
    assert!(help(&rt, "browser/start/go").is_none());
    rt.update(|s, _| {
        let panel = s.browsers.panel.as_ref().unwrap();
        let sent: serde_json::Map<_, _> =
            panel.start_args(panel.start.logins, None).into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
        assert_eq!(
            serde_json::Value::Object(sent),
            json!({ "channelId": "ch-reef", "access": "drive", "url": "https://billing.example.com",
                "newSavedLogin": { "name": "billing admin", "keep": "30d" } }),
        );
    });
}

#[test]
fn using_saved_logins_offers_the_kept_ones_and_starts_with_the_pick() {
    let mut rt = reef("", "");
    rt.click("browser/logins/saved");
    settle(&mut rt);
    assert!(shown(&rt, "browser/logins/use/sl-staging") && shown(&rt, "browser/logins/use/sl-store"));
    assert!(!shown(&rt, "browser/logins/use/sl-old"), "forgotten ones can't be loaded");
    rt.click("browser/logins/use/sl-store");
    settle(&mut rt);
    rt.update(|s, _| {
        let panel = s.browsers.panel.as_ref().unwrap();
        assert!(panel.start.logins == Logins::Saved);
        let sent = panel.start_args(panel.start.logins, panel.start.saved.as_deref());
        assert!(sent.contains(&("savedLoginId", json!("sl-store"))));
    });

    // With none kept, Use saved can't be picked, and says why.
    edit(&mut rt, |panel| panel.logins.retain(|l| l.status == "forgotten"));
    assert_eq!(help(&rt, "browser/logins/saved").as_deref(), Some("No saved logins in #reef-runner."));
}

#[test]
fn whoever_saved_logins_or_an_admin_can_change_them_and_forgetting_asks_first() {
    let mut rt = reef("", "");
    assert!(shown(&rt, "browser/saved/sl-store/controls"), "Julio saved these");
    assert!(!shown(&rt, "browser/saved/sl-staging/controls"), "Maria saved these");
    assert_eq!(text(&rt, "browser/saved/sl-store/meta"), "Kept until someone forgets them. Saved by Julio. Not used yet.");
    assert_eq!(text(&rt, "browser/forgotten/sl-old/said").split(" on ").next(), Some("Forgotten by Sam"));

    rt.click("browser/saved/sl-store/forget");
    settle(&mut rt);
    assert_eq!(text(&rt, "browser/saved/sl-store/forget/said"), "Forget \u{201c}store dashboard\u{201d}?");
    rt.click("browser/saved/sl-store/forget/cancel");
    settle(&mut rt);
    assert!(!shown(&rt, "browser/saved/sl-store/forget/said"));

    edit(&mut rt, |panel| panel.members = parse(Ok(members(true))).unwrap());
    assert!(shown(&rt, "browser/saved/sl-staging/controls"), "an admin can change anyone's");
}

#[test]
fn the_wheel_follows_the_access_level_and_who_you_are() {
    let mut rt = reef(MARIA, "suggest");
    assert!(!shown(&rt, "browser/take") && !shown(&rt, "browser/ask"));
    assert!(!shown(&rt, "browser/end"), "only Maria, who started it and drives, or an admin can end it");
    assert_eq!(text(&rt, "browser/suggestion/bs-1/url"), "https://staging.example.com/orders");
    assert!(!shown(&rt, "browser/suggestion/bs-1/open"), "only whoever is in control opens suggestions");
    assert!(!shown(&rt, "browser/request/bw-1"), "requests go to whoever is in control");

    let set = |access: &'static str| {
        move |s: &mut Shell| {
            if let Some(here) = &mut s.browsers.here {
                here.live = parse(Ok(json!([browser(MARIA, access, "live")]))).ok();
            }
        }
    };
    rt.update(|s, _| set("drive")(s));
    settle(&mut rt);
    assert!(shown(&rt, "browser/ask"));
    rt.update(|s, _| set("open")(s));
    settle(&mut rt);
    assert!(shown(&rt, "browser/take"));

    let mut rt = reef(JULIO, "watch");
    assert!(shown(&rt, "browser/request/bw-1"));
    assert!(shown(&rt, "browser/suggestion/bs-1/open"));
    rt.click("browser/hand-off");
    settle(&mut rt);
    // At View, control goes back only to whoever started it.
    assert!(shown(&rt, "browser/hand-off/mmaria0001"));
    assert!(!shown(&rt, "browser/hand-off/msam00001"));
    rt.click("browser/end");
    settle(&mut rt);
    assert!(shown(&rt, "browser/end/yes"), "ending asks first");
}

#[test]
fn a_browser_that_ended_here_says_why() {
    let mut rt = reef("", "");
    let ended = |reason: &str, status: &str| {
        let mut ended = browser(MARIA, "drive", status);
        ended["endReason"] = reason.into();
        ended["endedBy"] = json!({ "memberId": MARIA, "name": "Maria", "kind": "person" });
        parse(Ok(ended)).ok()
    };
    edit(&mut rt, |panel| panel.ended = ended("idle", "ended"));
    assert_eq!(text(&rt, "browser/ended"), "Ended after 10 minutes without input.");
    edit(&mut rt, |panel| panel.ended = ended("longest_session", "ended"));
    assert_eq!(text(&rt, "browser/ended"), "Ended after reaching the 2 hours limit.");
    edit(&mut rt, |panel| panel.ended = ended("ended", "stopping"));
    assert_eq!(
        text(&rt, "browser/ended"),
        "Maria ended the browser. It's shutting down at Hyperbeam and counts toward the team's limit until it's gone.",
    );
}

#[test]
fn joining_opens_the_page_in_the_system_browser_and_the_panel_follows_it() {
    let mut rt = reef(MARIA, "drive");
    assert_eq!(text(&rt, "browser/open"), "Open in browser");
    let joined_with = |answer: serde_json::Value| {
        move |s: &mut Shell, tx: &mut rune::Tx| {
            open_in_browser(s);
            let opened = s.browsers.opened;
            joined(s, tx, opened, "Shared browser in #reef-runner", Ok(answer));
        }
    };
    rt.update(joined_with(json!({ "embedUrl": "https://abc-1.hyperbeam.com/x", "ticket": "hbt_sample", "expiresAt": 0 })));
    settle(&mut rt);
    let opened = rt.take_url_requests();
    assert_eq!(opened.len(), 1);
    assert!(opened[0].starts_with("http://127.0.0.1:") && !opened[0].contains("hbt_sample"), "{}", opened[0]);
    assert_eq!(text(&rt, "browser/stage/said"), "Connecting…");

    let mut opened = 0;
    rt.update(|s, _| opened = s.browsers.opened);
    let hear = |rt: &mut Runtime<Shell>, event: page::Event| {
        rt.update(|s, _| {
            heard(s, opened, event);
        });
        settle(rt);
    };
    hear(&mut rt, page::Event::Playing);
    assert_eq!(text(&rt, "browser/stage/said"), "You're watching. Only Maria's input reaches the page.");
    hear(&mut rt, page::Event::Closing(Some(42_400)));
    assert_eq!(text(&rt, "browser/stage/said"), "Ends in 42 seconds unless someone uses it.");
    hear(&mut rt, page::Event::Ended("unauthorized".into()));
    assert_eq!(text(&rt, "browser/stage/said"), "Browser access denied.");
    assert_eq!(text(&rt, "browser/open"), "Reconnect");
    hear(&mut rt, page::Event::Closed);
    rt.update(|s, _| assert!(s.browsers.viewing.is_none(), "a closed tab is no longer watched"));

    // Only Hyperbeam's own pages are opened.
    rt.update(joined_with(json!({ "embedUrl": "https://example.com/x", "ticket": "hbt_sample" })));
    settle(&mut rt);
    assert!(rt.take_url_requests().is_empty());
    rt.update(|s, _| {
        let connection = &s.browsers.viewing.as_ref().unwrap().connection;
        assert!(matches!(connection, Connection::Lost(_)), "{connection:?}");
    });
}

async fn request(port: u16, head: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    stream.write_all(head.as_bytes()).await.unwrap();
    let mut answer = String::new();
    let _ = stream.read_to_string(&mut answer).await;
    answer
}

#[test]
fn the_page_is_served_only_under_its_own_path_and_reports_until_dropped() {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let page = page::open("https://abc-1.hyperbeam.com/x", "hbt_sample", "Shared browser in #reef").unwrap();
        let url = url::Url::parse(&page.url).unwrap();
        let (port, path) = (url.port().unwrap(), url.path().to_owned());
        let host = format!("Host: 127.0.0.1:{port}");
        let (events, mut reports) = unbounded_channel();
        let serve = tokio::spawn(page.serve(events));

        let answer = request(port, &format!("GET {path} HTTP/1.1\r\n{host}\r\n\r\n")).await;
        assert!(answer.starts_with("HTTP/1.1 200") && answer.contains("page.js"), "{answer}");
        let answer = request(port, &format!("GET {path}connect HTTP/1.1\r\n{host}\r\n\r\n")).await;
        assert!(answer.contains("\"ticket\":\"hbt_sample\"") && answer.contains("abc-1.hyperbeam.com"), "{answer}");

        // Another path, or the same one under another name for this computer, gets nothing.
        let answer = request(port, &format!("GET /connect HTTP/1.1\r\n{host}\r\n\r\n")).await;
        assert!(answer.starts_with("HTTP/1.1 404"), "{answer}");
        let answer = request(port, &format!("GET {path}connect HTTP/1.1\r\nHost: localtest.me:{port}\r\n\r\n")).await;
        assert!(answer.starts_with("HTTP/1.1 404"), "{answer}");

        request(port, &format!("POST {path}event/closing/42400 HTTP/1.1\r\n{host}\r\nContent-Length: 0\r\n\r\n")).await;
        request(port, &format!("POST {path}event/closed HTTP/1.1\r\n{host}\r\nContent-Length: 0\r\n\r\n")).await;
        assert_eq!(reports.recv().await, Some(page::Event::Closing(Some(42_400))));
        assert_eq!(reports.recv().await, Some(page::Event::Closed));

        serve.abort();
        let _ = serve.await;
        assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err(), "the port closes with the page");
    });
    assert!(page::open("https://hyperbeam.com.example.net/x", "t", "t").is_err());
}
