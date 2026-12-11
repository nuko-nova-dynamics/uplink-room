//! Diagnostic only: does a live watch against a hosted room answer at all?
use std::time::Duration;
use uplink_core::room::RoomClient;

#[tokio::main(flavor = "multi_thread")]
async fn main() {
    let url = std::env::args().nth(1).expect("site url");
    let client = RoomClient::new(&url, "ur_probe_not_a_key").expect("client");
    println!("http call: {:?}", tokio::time::timeout(Duration::from_secs(20), client.call("people.me", Default::default())).await.map(|r| r.map(|_| "ok")));
    let watched = tokio::time::timeout(Duration::from_secs(40), async {
        let mut watch = client.watch("people.me", Default::default()).await?;
        Ok::<_, uplink_core::room::RoomApiError>(watch.next().await)
    })
    .await;
    match watched {
        Ok(Ok(Some(answer))) => println!("live watch answered: {:?}", answer.map(|_| "value")),
        Ok(Ok(None)) => println!("live watch ended with no answer"),
        Ok(Err(e)) => println!("live watch failed to start: {e}"),
        Err(_) => println!("live watch: NO ANSWER in 40s"),
    }
}
