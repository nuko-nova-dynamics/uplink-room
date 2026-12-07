use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Output, Stdio},
    time::Duration,
};
use tempfile::TempDir;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    process::{Child, Command},
    task::JoinHandle,
    time::timeout,
};
use tokio_tungstenite::{accept_async, tungstenite::Message};

fn fixture() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let doc = json!({"url":"https://previous.invalid","token":"old-fixture","teamId":"old-team",
        "machineId":"old-machine","belongsTo":"old-owner","linkedBy":"old-linker","afterSeq":22,
        "limits":{"mostOpenAccess":"watch","slots":0,"longestProfileMs":42},"t3":{"token":"t3-fixture"},"localSetting":true});
    fs::write(path.join("bridge.json"), doc.to_string()).unwrap();
    fs::create_dir(path.join("profiles")).unwrap();
    for name in [
        "threads.json",
        "t3-threads.json",
        "profiles/shared",
        "unrelated",
    ] {
        fs::write(path.join(name), "fixture").unwrap();
    }
    dir
}
fn saved(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path.join("bridge.json")).unwrap()).unwrap()
}
fn socket(path: &Path) -> PathBuf {
    #[cfg(unix)]
    {
        path.join("test.sock")
    }
    #[cfg(windows)]
    {
        PathBuf::from(format!(
            r"\\.\pipe\uplink-test-{}",
            path.file_name().unwrap().to_string_lossy()
        ))
    }
}
fn invoke(dir: &Path, args: &[&str]) -> Child {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_uplink-bridge"));
    cmd.env("UPLINK_BRIDGE_HOME", dir)
        .env("UPLINK_BRIDGE_SOCKET", socket(dir))
        .args(args)
        .kill_on_drop(true)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}
async fn finished(proc: Child) -> Output {
    timeout(Duration::from_secs(10), proc.wait_with_output())
        .await
        .expect("CLI did not finish")
        .unwrap()
}
fn assert_cleared(path: &Path, before: &Value) {
    let v = saved(path);
    for k in ["limits", "t3", "localSetting"] {
        assert_eq!(v[k], before[k]);
    }
    for f in ["profiles", "threads.json", "t3-threads.json"] {
        assert!(!path.join(f).exists());
    }
    assert_eq!(
        fs::read_to_string(path.join("unrelated")).unwrap(),
        "fixture"
    );
}

#[tokio::test]
async fn offline_unlink_clears_room_identity_and_shared_files_only() {
    let d = fixture();
    let p = d.path();
    let original = saved(p);
    // A writer once died holding the TS lock. Unlink cannot require deleting it by hand.
    fs::write(
        p.join("bridge.json.lock"),
        json!({"pid":std::process::id(),"nonce":"old","at":1}).to_string(),
    )
    .unwrap();
    let out = finished(invoke(p, &["unlink"])).await;
    assert!(out.status.success(), "{:?}", out.stderr);
    assert_cleared(p, &original);
    let v = saved(p);
    assert_eq!(v["url"], original["url"]);
    for field in [
        "token",
        "teamId",
        "machineId",
        "belongsTo",
        "linkedBy",
        "afterSeq",
    ] {
        assert!(v.get(field).is_none());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(p.join("bridge.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
}

// The live peer can change the machine-local session while the CLI waits for its reply.
fn bridge_peer(path: &Path, kind: &'static str, error: bool) -> JoinHandle<bool> {
    #[cfg(unix)]
    let server = tokio::net::UnixListener::bind(socket(path)).unwrap();
    #[cfg(windows)]
    let server = tokio::net::windows::named_pipe::ServerOptions::new()
        .first_pipe_instance(true)
        .create(socket(path))
        .unwrap();
    let path = path.to_owned();
    tokio::spawn(async move {
        #[cfg(unix)]
        let stream = server.accept().await.unwrap().0;
        #[cfg(windows)]
        let stream = {
            server.connect().await.unwrap();
            server
        };
        let mut stream = BufReader::new(stream);
        let mut line = String::new();
        stream.read_line(&mut line).await.unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&line).unwrap(),
            json!({"type":kind})
        );
        if !error && kind == "unlink" {
            for f in ["threads.json", "t3-threads.json"] {
                fs::remove_file(path.join(f)).unwrap();
            }
            fs::remove_dir_all(path.join("profiles")).unwrap();
            // The active bridge may have changed its local T3 session since CLI startup.
            let mut changed = saved(&path);
            changed["t3"] = json!({"token":"updated-fixture"});
            fs::write(path.join("bridge.json"), changed.to_string()).unwrap();
        }
        let reply = if error {
            json!({"error":"refused by fixture"})
        } else {
            json!({"result":{}})
        };
        stream
            .write_all(format!("{reply}\n").as_bytes())
            .await
            .unwrap();
        !error
    })
}

#[tokio::test]
async fn stop_sharing_does_not_unlink_and_needs_a_live_acknowledgement() {
    let d = fixture();
    let p = d.path();
    let before = saved(p);
    assert!(
        !finished(invoke(p, &["stop-sharing"]))
            .await
            .status
            .success()
    );
    let peer = bridge_peer(p, "stop-sharing", false);
    assert!(
        finished(invoke(p, &["stop-sharing"]))
            .await
            .status
            .success()
    );
    assert!(peer.await.unwrap());
    assert_eq!(saved(p), before);
    assert!(p.join("profiles/shared").exists());
}
#[tokio::test]
async fn refused_live_unlink_leaves_pairing_alone() {
    let d = fixture();
    let p = d.path();
    let before = saved(p);
    let peer = bridge_peer(p, "unlink", true);
    assert!(!finished(invoke(p, &["unlink"])).await.status.success());
    assert!(!peer.await.unwrap());
    assert_eq!(saved(p), before);
    assert!(p.join("profiles/shared").exists());
}
#[tokio::test]
async fn live_unlink_preserves_updates_made_while_waiting_for_the_daemon() {
    let d = fixture();
    let p = d.path();
    let mut before = saved(p);
    let peer = bridge_peer(p, "unlink", false);
    assert!(finished(invoke(p, &["unlink"])).await.status.success());
    assert!(peer.await.unwrap());
    before["t3"] = json!({"token":"updated-fixture"});
    assert_cleared(p, &before);
    assert!(saved(p).get("token").is_none());
}
#[tokio::test]
async fn active_bridge_does_not_consume_the_pair_code_or_change_the_pairing() {
    let d = fixture();
    let p = d.path();
    let before = saved(p);
    let convex = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", convex.local_addr().unwrap());
    let peer = bridge_peer(p, "probe", true);
    let result = tokio::select! {
        result=finished(invoke(p,&["pair","fixture","--url",&url]))=>result,
        _=convex.accept()=>panic!("pair contacted the room while a bridge was running"),
    };
    assert!(!result.status.success());
    assert!(!peer.await.unwrap());
    assert_eq!(saved(p), before);
    assert!(p.join("profiles/shared").exists());
}

async fn pair(path: &Path, answer: Value) -> (Output, String) {
    let srv = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", srv.local_addr().unwrap());
    let child = invoke(path, &["pair", "fixture", "--url", &url]);
    let mut output = Box::pin(finished(child));
    let (conn, _) = tokio::select! {
        client = &mut output => panic!("pair exited before asking the room: {}",String::from_utf8_lossy(&client.stderr)),
        result = srv.accept() => result.unwrap(),
    };
    let mut ws = accept_async(conn).await.unwrap();
    let mut query_version = 0;
    loop {
        let frame = timeout(Duration::from_secs(10), ws.next())
            .await
            .expect("pair mutation stalled")
            .unwrap()
            .unwrap();
        let Message::Text(s) = frame else {
            continue;
        };
        let req: Value = serde_json::from_str(&s).unwrap();
        if req["type"] == "ModifyQuerySet" {
            query_version = req["newVersion"].as_u64().unwrap();
            continue;
        }
        if req["type"] != "Mutation" {
            continue;
        }
        assert!(matches!(
            req["udfPath"].as_str(),
            Some("bridge:pair" | "bridge.js:pair")
        ));
        let args = &req["args"][0];
        assert_eq!(args["code"], "fixture");
        assert_eq!(args["acceptsRefusals"], true);
        assert!(args["hostname"].as_str().is_some_and(|v| !v.is_empty()));
        let os = match std::env::consts::OS {
            "macos" => "darwin",
            "windows" => "win32",
            v => v,
        };
        assert_eq!(args["os"], os);
        let frames = [
            json!({"type":"MutationResponse","requestId":req["requestId"],"success":true,"result":answer,"ts":"AQAAAAAAAAA=","logLines":[]}),
            json!({"type":"Transition","startVersion":{"querySet":0,"identity":0,"ts":"AAAAAAAAAAA="},"endVersion":{"querySet":query_version,"identity":0,"ts":"AQAAAAAAAAA="},"modifications":[]}),
        ];
        for frame in frames {
            ws.send(Message::Text(frame.to_string().into()))
                .await
                .unwrap();
        }
        break;
    }
    (output.await, url)
}

#[tokio::test]
async fn exchanging_a_code_replaces_the_entire_previous_pairing() {
    let d = fixture();
    let p = d.path();
    let before = saved(p);
    let (out, url) = pair(
        p,
        json!({"machineId":"new-m","teamId":"new-t","token":"new-fixture","belongsTo":null}),
    )
    .await;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!String::from_utf8_lossy(&out.stdout).contains("new-fixture"));
    let got = saved(p);
    assert_eq!(got["machineId"], "new-m");
    assert_eq!(got["teamId"], "new-t");
    assert_eq!(got["token"], "new-fixture");
    assert_eq!(got["url"], url);
    assert_eq!(got["afterSeq"], 0);
    assert_eq!(got.get("belongsTo"), Some(&Value::Null));
    assert!(got.get("linkedBy").is_none());
    assert_cleared(p, &before);
}

#[tokio::test]
async fn refused_code_preserves_all_local_state() {
    let d = fixture();
    let p = d.path();
    let before = saved(p);
    let (out, _) = pair(
        p,
        json!({"thrown":true,"refused":{"code":"forbidden","message":"Expired code."}}),
    )
    .await;
    assert!(!out.status.success());
    assert_eq!(saved(p), before);
    assert!(p.join("threads.json").exists());
    assert!(p.join("profiles/shared").exists());
}
