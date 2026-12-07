use serde_json::{Map, Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::thread;
use uplink_core::room::RoomClient;

fn read_request(stream: &mut std::net::TcpStream) -> (String, String, Vec<u8>) {
    let mut read = BufReader::new(stream);
    let mut line = String::new();
    read.read_line(&mut line).unwrap();
    let mut headers = String::new();
    let mut size = 0;
    loop {
        let mut header = String::new();
        read.read_line(&mut header).unwrap();
        if header == "\r\n" || header.is_empty() {
            break;
        }
        if let Some((_, len)) = header.to_ascii_lowercase().split_once("content-length: ") {
            size = len.trim().parse().unwrap();
        }
        headers.push_str(&header);
    }
    let mut bytes = vec![0; size];
    read.read_exact(&mut bytes).unwrap();
    (line, headers, bytes)
}

fn serve(
    respond: impl FnOnce(&str, &str, &str) -> (u16, String) + Send + 'static,
) -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let (line, headers, bytes) = read_request(&mut stream);
        let (status, body) = respond(
            line.trim_end(),
            &headers,
            std::str::from_utf8(&bytes).unwrap(),
        );
        write!(stream,"HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
    });
    (url, server)
}

#[tokio::test]
async fn read_the_catalog_with_a_sign_in_and_call_with_an_agent_key() {
    let catalog = r#"{"version":"v1","scopes":{"room.read":"Read the room"},"functions":[{"name":"messages.search","kind":"query","scope":"room.read","description":"Search","inputSchema":{"properties":{"z":{"type":"number"},"a":{"type":"string"}}}},{"name":"people.me","kind":"query","realm":"account"}]}"#;
    let (url, server) = serve(move |line, headers, _| {
        assert_eq!(line, "GET /room/api/v1/functions HTTP/1.1");
        assert!(headers.contains("authorization: Bearer urs_fixture\r\n"));
        (200, catalog.to_owned())
    });
    let room = RoomClient::new(&format!("{url}/room///"), "urs_fixture").unwrap();
    let got = room.functions().await.unwrap();
    server.join().unwrap();
    assert_eq!(got.to_string(), catalog);

    let (url, server) = serve(|line, headers, body| {
        assert_eq!(line, "POST /room/api/v1/call HTTP/1.1");
        assert!(headers.contains("authorization: Bearer urk_fixture\r\n"));
        assert!(headers.contains("content-type: application/json\r\n"));
        let body: Value = serde_json::from_str(body).unwrap();
        assert_eq!(
            body,
            json!({"fn":"messages.search","args":{"query":"café 🚀","teamId":"t"}})
        );
        (
            200,
            r#"{"ok":true,"result":[{"z":"found","a":1}]}"#.to_owned(),
        )
    });
    let room = RoomClient::new(&format!("{url}/room"), "urk_fixture").unwrap();
    let args = Map::from_iter([
        ("query".into(), json!("café 🚀")),
        ("teamId".into(), json!("t")),
    ]);
    let result = room.call("messages.search", args).await.unwrap();
    server.join().unwrap();
    assert_eq!(result.to_string(), r#"[{"z":"found","a":1}]"#);
}

#[tokio::test]
async fn preserve_falsey_results_and_treat_an_absent_result_as_null() {
    for (body, expected) in [
        (r#"{"ok":true,"result":false}"#, Value::Bool(false)),
        (r#"{"ok":true,"result":0}"#, json!(0)),
        (r#"{"ok":true,"result":""}"#, json!("")),
        (r#"{"ok":true}"#, Value::Null),
    ] {
        let (url, server) = serve(move |_, _, _| (200, body.into()));
        assert_eq!(
            RoomClient::new(&url, "urk_fixture")
                .unwrap()
                .call("tasks.get", Map::new())
                .await
                .unwrap(),
            expected
        );
        server.join().unwrap();
    }
}

#[tokio::test]
async fn surface_room_refusals_and_distinguish_malformed_server_responses() {
    for (status, body, expected_code, expected_status, expected_text) in [
        (
            401,
            r#"{"error":{"code":"unauthenticated","message":"Sign in again."}}"#,
            "unauthenticated",
            401,
            "Sign in again.",
        ),
        (
            404,
            r#"{"error":{"code":"not_found"}}"#,
            "not_found",
            404,
            "not_found",
        ),
        (
            403,
            r#"{"error":{"code":"forbidden","message":false}}"#,
            "forbidden",
            403,
            "false",
        ),
        (
            422,
            r#"{"error":{"code":"invalid","message":[3.0,null,{}]}}"#,
            "invalid",
            422,
            "3,,[object Object]",
        ),
        (
            502,
            "not JSON",
            "bad_response",
            502,
            "/api/v1/call: not JSON",
        ),
        (
            200,
            "<html>",
            "bad_response",
            200,
            "/api/v1/call did not return JSON.",
        ),
        (
            200,
            r#"{"ok":"true","result":7}"#,
            "bad_response",
            200,
            "The response was not a Room API result.",
        ),
    ] {
        let (url, server) = serve(move |_, _, _| (status, body.into()));
        let e = RoomClient::new(&url, "urk_fixture")
            .unwrap()
            .call("tasks.get", Map::new())
            .await
            .unwrap_err();
        server.join().unwrap();
        assert_eq!(
            (e.code.as_str(), e.status),
            (expected_code, expected_status)
        );
        assert!(e.message.ends_with(expected_text), "{}", e.message);
    }
    let (url, server) = serve(|_, _, _| (200, r#"{"functions":{}}"#.into()));
    let e = RoomClient::new(&url, "urk_fixture")
        .unwrap()
        .functions()
        .await
        .unwrap_err();
    server.join().unwrap();
    assert_eq!((e.code.as_str(), e.status), ("bad_response", 200));
}

#[test]
fn a_plaintext_remote_room_must_not_receive_the_bearer() {
    for url in [
        "http://room.example.com",
        "http://10.0.0.5:3211",
        "ws://room.example.com",
    ] {
        let e = RoomClient::new(url, "urs_fixture")
            .err()
            .expect("insecure address accepted");
        assert_eq!((e.code.as_str(), e.status), ("insecure_url", 0));
    }
}

#[tokio::test]
async fn offline_room_errors_are_distinct_from_http_error_statuses() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = thread::spawn(move || drop(listener.accept().unwrap()));
    let err = RoomClient::new(&url, "urs_fixture")
        .unwrap()
        .functions()
        .await
        .unwrap_err();
    server.join().unwrap();
    assert_eq!((err.code.as_str(), err.status), ("network_error", 0));
    assert!(err.message.starts_with(&format!("Could not reach {url}: ")));
}

#[tokio::test]
async fn a_non_room_error_page_includes_only_the_short_unicode_preview() {
    let prefix = "🚀".repeat(100);
    let expected = prefix.clone();
    let (url, server) = serve(move |_, _, _| (503, format!("{prefix}cut here")));
    let e = RoomClient::new(&url, "urk_fixture")
        .unwrap()
        .functions()
        .await
        .unwrap_err();
    server.join().unwrap();
    assert_eq!((e.code.as_str(), e.status), ("bad_response", 503));
    assert_eq!(
        e.message,
        format!("HTTP 503 from {url}/api/v1/functions: {expected}")
    );
}

#[tokio::test]
async fn follow_fetch_redirects_without_disclosing_the_key_or_referrer_to_another_origin() {
    let (destination, last) = serve(|_, headers, _| {
        assert!(!headers.contains("authorization:"));
        assert!(!headers.contains("referer:"));
        (200, r#"{"version":"v1","functions":[]}"#.into())
    });
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let redirects = thread::spawn(move || {
        for hop in 1..=20 {
            let (mut stream, _) = listener.accept().unwrap();
            let (_, headers, _) = read_request(&mut stream);
            assert!(headers.contains("authorization: Bearer urk_fixture"));
            let target = if hop < 20 {
                format!("/next/{hop}")
            } else {
                format!("{destination}/catalog")
            };
            write!(stream, "HTTP/1.1 302 Found\r\nLocation: {target}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        }
    });
    let catalog = RoomClient::new(&url, "urk_fixture")
        .unwrap()
        .functions()
        .await
        .unwrap();
    assert_eq!(catalog["version"], "v1");
    redirects.join().unwrap();
    last.join().unwrap();
}

#[tokio::test]
async fn upload_uses_the_correct_grant_and_sends_only_file_bytes_to_storage() {
    for (as_run, key, declared_type, expected_type, fn_name, args) in [
        (
            false,
            "urs_fixture",
            None,
            "image/png",
            "messages.attachUrl",
            json!({"teamId": "t_fixture"}),
        ),
        (
            true,
            "urr_fixture",
            Some("image/fixture"),
            "image/fixture",
            "joined.attachUrl",
            json!({}),
        ),
    ] {
        let payload = b"\x89PNG\r\n\x1a\n\x00\xff";
        let storage = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let grant = format!(
            "http://{}/attachment?signature=fixture",
            storage.local_addr().unwrap()
        );
        let (url, room_server) = serve(move |line, headers, body| {
            assert_eq!(line, "POST /api/v1/call HTTP/1.1");
            assert!(headers.contains(&format!("authorization: Bearer {key}\r\n")));
            assert_eq!(
                serde_json::from_str::<Value>(body).unwrap(),
                json!({"fn": fn_name, "args": args})
            );
            (
                200,
                json!({"ok": true, "result": {"uploadUrl": grant, "uploadId": "u_fixture"}})
                    .to_string(),
            )
        });
        let storage_server = thread::spawn(move || {
            let (mut stream, _) = storage.accept().unwrap();
            let (line, headers, bytes) = read_request(&mut stream);
            assert_eq!(
                line.trim_end(),
                "POST /attachment?signature=fixture HTTP/1.1"
            );
            assert_eq!(bytes, payload);
            assert!(headers.contains(&format!("content-type: {expected_type}\r\n")));
            assert!(!headers.contains("authorization:"));
            assert!(!headers.contains("referer:"));
            let body = b"\xef\xbb\xbf{\"storageId\":\"s_fixture\"}";
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(body).unwrap();
        });
        let room = RoomClient::new(&url, key).unwrap();
        let attachment = room
            .upload(
                payload.to_vec(),
                "café.PNG",
                declared_type,
                Some("t_fixture"),
                as_run,
            )
            .await
            .unwrap();
        room_server.join().unwrap();
        storage_server.join().unwrap();
        assert_eq!(
            serde_json::to_value(attachment).unwrap(),
            json!({"uploadId":"u_fixture","storageId":"s_fixture","name":"café.PNG"})
        );
    }
}

#[tokio::test]
async fn upload_distinguishes_a_bad_grant_from_a_storage_http_failure() {
    let (bad_room, bad_grant) = serve(|_, _, _| {
        (
            200,
            r#"{"ok":true,"result":{"uploadId":"u_fixture"}}"#.into(),
        )
    });
    let e = RoomClient::new(&bad_room, "urk_fixture")
        .unwrap()
        .upload(b"samples".to_vec(), "a.txt", None, None, false)
        .await
        .unwrap_err();
    bad_grant.join().unwrap();
    assert_eq!(
        (e.code.as_str(), e.status, e.message.as_str()),
        (
            "bad_response",
            200,
            "messages.attachUrl returned no upload URL."
        )
    );

    let (storage_url, store) = serve(|line, headers, body| {
        assert_eq!(line, "POST /storage HTTP/1.1");
        assert!(!headers.contains("authorization:"));
        assert_eq!(body, "samples");
        (413, r#"{"storageId":"not-a-success"}"#.into())
    });
    let (room_url, grant) = serve(move |_, _, _| {
        (200, json!({"ok":true,"result":{"uploadId":"u_fixture","uploadUrl":format!("{storage_url}/storage")}}).to_string())
    });
    let e = RoomClient::new(&room_url, "urk_fixture")
        .unwrap()
        .upload(b"samples".to_vec(), "a.txt", None, None, false)
        .await
        .unwrap_err();
    grant.join().unwrap();
    store.join().unwrap();
    assert_eq!(
        (e.code.as_str(), e.status, e.message.as_str()),
        (
            "bad_response",
            413,
            "The upload of a.txt failed (HTTP 413)."
        )
    );
}

#[tokio::test]
async fn run_event_poll_uses_legacy_whitespace_without_changing_the_scoped_ids() {
    use uplink_core::events::{EventSink, poll, stream};

    let run_ids = json!(["\u{85}", " \u{feff}run-a\u{85} "]);
    let on_wire = run_ids.clone();
    let (url, server) = serve(move |line, headers, body| {
        assert_eq!(line, "POST /api/v1/call HTTP/1.1");
        assert!(headers.contains("authorization: Bearer urk_fixture\r\n"));
        assert_eq!(
            serde_json::from_str::<Value>(body).unwrap(),
            json!({"fn":"runs.changes","args":{"teamId":"team-fixture","runIds":on_wire,"after":2}})
        );
        (
            200,
            r#"{"ok":true,"result":{"changes":[],"cursor":3}}"#.into(),
        )
    });
    let room = RoomClient::new(&url, "urk_fixture").unwrap();
    let params = |ids: Value| {
        json!({"name":"room.run.changed","cursor":"run:2",
            "arguments":{"teamId":"team-fixture","runIds":ids}})
    };
    let invalid = params(json!(["run-a", " \u{feff}\u{2028}\t"]));
    // The listener must only see the valid request. The shared parser rejects
    // a blank member before a poll or stream can open a connection or emit.
    let invalid_poll = poll(&room, &invalid).await.unwrap_err();
    let fail_if_emitted: &EventSink<'_> = &|_, _| panic!("invalid run selector emitted an event");
    let invalid_stream = stream(&room, &invalid, fail_if_emitted).await.unwrap_err();
    for error in [invalid_poll, invalid_stream] {
        assert_eq!(error.code, -32602);
        assert_eq!(
            error.message,
            "arguments.runIds must be an array of non-empty strings."
        );
    }
    let result = poll(&room, &params(run_ids)).await.unwrap();
    assert_eq!(result["cursor"], "run:3");
    assert_eq!(result["events"], json!([]));
    server.join().unwrap();
}

#[tokio::test]
async fn incomplete_bodies_are_neither_retryable_nor_room_refusals() {
    for status in ["200 OK", "401 Unauthorized"] {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = read_request(&mut stream);
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: 16\r\nConnection: close\r\n\r\n{{"
            )
            .unwrap();
        });
        let e = RoomClient::new(&url, "urk_fixture")
            .unwrap()
            .call("runs.changesNamed", Map::new())
            .await
            .unwrap_err();
        server.join().unwrap();
        assert_eq!(
            (e.code.as_str(), e.status, e.message.as_str()),
            ("error", 0, "terminated"),
            "{status}"
        );
    }
}
