use std::{future::Future, time::Duration};

use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::{FutureExt, SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::{
    net::{TcpListener, TcpStream},
    time::timeout,
};
use tokio_tungstenite::{
    WebSocketStream, accept_async,
    tungstenite::{Error, Message, error::ProtocolError},
};
use uplink_core::{live::LiveWatch, room::RoomClient};

async fn within<T>(future: impl Future<Output = T>) -> T {
    timeout(Duration::from_secs(5), future)
        .await
        .expect("loopback Convex protocol stalled")
}

struct Peer {
    ws: WebSocketStream<TcpStream>,
    query_id: u64,
    query_set: u64,
    tick: u64,
}

impl Peer {
    async fn open(key: &str) -> (Self, LiveWatch) {
        within(async {
            let (listener, site_port) = loop {
                let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
                if let Some(site_port) = listener.local_addr().unwrap().port().checked_add(1) {
                    break (listener, site_port);
                }
            };
            let room = RoomClient::new(&format!("http://127.0.0.1:{site_port}"), key).unwrap();
            let args = json!({"needle":"café 🚀","archived":false});
            let (watch, peer) = tokio::join!(
                room.watch("messages.search", args.as_object().unwrap().clone()),
                Self::accept(listener, key, &args)
            );
            (peer, watch.unwrap())
        })
        .await
    }

    async fn accept(listener: TcpListener, key: &str, args: &Value) -> Self {
        let mut ws = accept_async(listener.accept().await.unwrap().0)
            .await
            .unwrap();
        loop {
            let frame = ws.next().await.unwrap().unwrap();
            let Message::Text(text) = frame else { continue };
            let msg: Value = serde_json::from_str(&text).unwrap();
            assert_ne!(msg["type"], "Authenticate", "Room keys are query arguments");
            if msg["type"] != "ModifyQuerySet" {
                continue;
            }
            let Some(add) = msg["modifications"]
                .as_array()
                .unwrap()
                .iter()
                .find(|m| m["type"] == "Add")
            else {
                continue;
            };
            assert!(matches!(
                add["udfPath"].as_str(),
                Some("live:query" | "live.js:query")
            ));
            assert_eq!(
                add["args"],
                json!([{"key":key, "fn":"messages.search", "args":args, "acceptsRefusals":true}])
            );
            return Self {
                ws,
                query_id: add["queryId"].as_u64().unwrap(),
                query_set: msg["newVersion"].as_u64().unwrap(),
                tick: 0,
            };
        }
    }

    async fn change(&mut self, mut modification: Value) {
        let version = |query_set, tick: u64| {
            json!({
                "querySet":query_set, "identity":0, "ts":STANDARD.encode(tick.to_le_bytes())
            })
        };
        let start = version(if self.tick == 0 { 0 } else { self.query_set }, self.tick);
        self.tick += 1;
        modification["queryId"] = json!(self.query_id);
        modification["logLines"] = json!([]);
        modification["journal"] = Value::Null;
        let end = version(self.query_set, self.tick);
        let data = json!({"type":"Transition","startVersion":start,"endVersion":end,"modifications":[modification]});
        self.ws
            .send(Message::Text(data.to_string().into()))
            .await
            .unwrap();
    }

    async fn value(&mut self, value: Value) {
        self.change(json!({"type":"QueryUpdated","value":value}))
            .await;
    }

    // A wire-level barrier: the SDK has read every preceding frame before it
    // replies. Keep polling the public watch while waiting for that reply.
    async fn barrier(&mut self) {
        self.ws
            .send(Message::Ping(b"processed".as_slice().into()))
            .await
            .unwrap();
        within(async {
            loop {
                if let Message::Pong(payload) = self.ws.next().await.unwrap().unwrap() {
                    assert_eq!(payload.as_ref(), b"processed");
                    break;
                }
            }
        })
        .await;
    }
}

#[tokio::test]
async fn suppress_only_adjacent_duplicate_snapshots() {
    let (mut peer, mut watch) = Peer::open("urk_fixture").await;
    peer.value(json!("A")).await;
    assert_eq!(within(watch.next()).await.unwrap().unwrap(), "A");
    peer.value(json!("A")).await;
    let (next, ()) = tokio::join!(within(watch.next()), async {
        peer.barrier().await;
        peer.value(json!("B")).await;
    });
    assert_eq!(next.unwrap().unwrap(), "B");
    peer.value(json!("A")).await;
    assert_eq!(within(watch.next()).await.unwrap().unwrap(), "A");
}

#[tokio::test]
async fn format_numbers_like_js_without_hiding_distinct_raw_updates() {
    let (mut peer, mut watch) = Peer::open("urs_fixture").await;
    peer.value(json!([3.0,1e-6,1e-7,1e20,1e21,9007199254740992_f64,{"$float":"AAAAAAAA8H8="}]))
        .await;
    assert_eq!(
        within(watch.next()).await.unwrap().unwrap().to_string(),
        "[3,0.000001,1e-7,100000000000000000000,1e+21,9007199254740992,null]"
    );
    peer.value(json!(0)).await;
    assert_eq!(
        within(watch.next()).await.unwrap().unwrap().to_string(),
        "0"
    );
    // Convex encodes negative zero in little-endian IEEE-754 bytes. It
    // prints as zero in JS too, but is a distinct source value.
    peer.value(json!({"$float":"AAAAAAAAAIA="})).await;
    assert_eq!(
        within(watch.next()).await.unwrap().unwrap().to_string(),
        "0"
    );
}

#[tokio::test]
async fn preserve_business_values_and_deliver_tagged_and_legacy_refusals() {
    let (mut peer, mut watch) = Peer::open("urk_fixture").await;
    let business = json!({"refused":{"code":"forbidden","message":"Not a thrown refusal."}});
    peer.value(business.clone()).await;
    assert_eq!(within(watch.next()).await.unwrap().unwrap(), business);
    peer.value(json!({"thrown":true,"refused":{"code":"forbidden","message":"Access revoked."}}))
        .await;
    let error = within(watch.next()).await.unwrap().unwrap_err();
    assert_eq!(
        (error.code.as_str(), error.message.as_str(), error.status),
        ("forbidden", "Access revoked.", 0)
    );
    peer.change(json!({"type":"QueryFailed","errorMessage":"wrapper","errorData":{"code":"not_found","message":"No such room."}})).await;
    let error = within(watch.next()).await.unwrap().unwrap_err();
    assert_eq!(
        (error.code.as_str(), error.message.as_str(), error.status),
        ("not_found", "No such room.", 0)
    );
    peer.change(json!({"type":"QueryFailed","errorMessage":"Disconnected."}))
        .await;
    let error = within(watch.next()).await.unwrap().unwrap_err();
    assert_eq!(
        (error.code.as_str(), error.message.as_str(), error.status),
        ("watch_failed", "Disconnected.", 0)
    );
    peer.value(json!("recovered")).await;
    assert_eq!(within(watch.next()).await.unwrap().unwrap(), "recovered");
}

#[tokio::test]
async fn revoked_watch_returns_one_refusal_then_ends_and_disconnects() {
    let refusal = json!({"code":"unauthenticated", "message":"Key revoked."});
    for modification in [
        json!({"type":"QueryUpdated","value":{"thrown":true,"refused":refusal}}),
        json!({"type":"QueryFailed","errorMessage":"wrapper","errorData":refusal}),
    ] {
        let (mut peer, mut watch) = Peer::open("urk_fixture").await;
        // A normal business result containing the same code is not revocation.
        let authorized = json!({"refused":refusal});
        peer.value(authorized.clone()).await;
        assert_eq!(within(watch.next()).await.unwrap().unwrap(), authorized);
        peer.change(modification).await;
        let error = within(watch.next()).await.unwrap().unwrap_err();
        assert_eq!(
            (error.code.as_str(), error.message.as_str()),
            ("unauthenticated", "Key revoked.")
        );
        assert!(
            matches!(watch.next().now_or_never(), Some(None)),
            "revoked watch should end without waiting for another frame"
        );
        within(async {
            while let Some(frame) = peer.ws.next().await {
                match frame {
                    Ok(Message::Close(_))
                    | Err(Error::Protocol(ProtocolError::ResetWithoutClosingHandshake)) => break,
                    Err(Error::Io(e))
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::ConnectionReset
                                | std::io::ErrorKind::ConnectionAborted
                        ) =>
                    {
                        break;
                    }
                    Ok(_) => continue,
                    Err(e) => panic!("unexpected WebSocket error: {e}"),
                }
            }
        })
        .await;
        assert!(matches!(watch.next().now_or_never(), Some(None)));
    }
}
