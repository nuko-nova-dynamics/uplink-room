//! Opt-in notifications for the Claude Code session which actually started this process.
//! The catalog credential is never used here. Only a matching, current joined receipt can claim.
use rmcp::{
    RoleServer,
    model::{CustomNotification, ServerNotification},
    service::Peer,
};
use serde_json::{Map, Value, json};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::PathBuf,
    time::Duration,
};
use tokio::time::{Instant, sleep, sleep_until};
use uplink_core::{
    joined::{
        format_deliveries, read_joined, session_filename, settle, started_from_harness, take,
    },
    room::RoomClient,
    sign_in::config_path,
};

pub(super) const INSTRUCTIONS: &str = "Messages from Uplink Room arrive as <channel source=\"uplink-room\"> events once this session joins the room with `uplink join --team <team>`. Each is labelled with who sent it and the person accountable for it; whether to act on one is this session's decision. Answer with `uplink reply <message id> \"text\"`.";

pub(super) struct Marker(PathBuf);
impl Marker {
    pub(super) fn start(session: &str) -> Option<Self> {
        let home = config_path().ok()?.parent()?.to_path_buf();
        let dir = home.join("channels");
        let key = session_filename(session);
        if matches!(key.as_str(), "" | "." | "..") {
            return None;
        }
        let mut mkdir = fs::DirBuilder::new();
        mkdir.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            mkdir.mode(0o700);
        }
        mkdir.create(&dir).ok()?;
        let path = dir.join(key);
        let tmp = dir.join(format!(".pid-{}", std::process::id()));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp).ok()?;
        let result = write!(file, "{}", std::process::id()).and_then(|_| fs::rename(&tmp, &path));
        if result.is_err() {
            let _ = fs::remove_file(tmp);
            return None;
        }
        Some(Self(path))
    }
}
impl Drop for Marker {
    fn drop(&mut self) {
        if fs::read_to_string(&self.0).ok().as_deref() == Some(&std::process::id().to_string()) {
            let _ = fs::remove_file(&self.0);
        }
    }
}

fn same(saved: &Value, found: Option<Value>) -> bool {
    found.is_some_and(|f| {
        f["via"] == "channel"
            && f["token"] == saved["token"]
            && f["url"] == saved["url"]
            && f["harnessPid"] == saved["harnessPid"]
    })
}
pub(super) async fn run(
    peer: Peer<RoleServer>,
    session: String,
    mut stopped: tokio::sync::watch::Receiver<bool>,
) {
    while !*stopped.borrow() && !peer.is_transport_closed() {
        if let Some(saved) = read_joined("claude-code", &session)
            && saved["via"] == "channel"
            && started_from_harness(&saved).await
            && same(&saved, read_joined("claude-code", &session))
            && let (Some(url), Some(token)) = (saved["url"].as_str(), saved["token"].as_str())
            && let Ok(client) = RoomClient::new(url, token)
            && let Ok(mut watch) = tokio::select! {
                _ = stopped.changed() => break,
                found = client.watch("joined.waiting", Map::new()) => found,
            }
        {
            let mut next = Instant::now() + Duration::from_secs(2);
            let mut retry = Duration::from_secs(1);
            'joined: loop {
                let ready = tokio::select! {
                    _=stopped.changed()=>break,
                    _=sleep_until(next)=>{
                        if peer.is_transport_closed() || !same(&saved,read_joined("claude-code",&session)){break;}
                        next=Instant::now()+Duration::from_secs(2);false
                    },
                    v=watch.next()=>match v{Some(Ok(v))=>v["waiting"].as_u64().unwrap_or(0)>0, Some(Err(e)) if e.code!="unauthenticated"=>false,_=>break},
                };
                if !ready {
                    continue;
                }
                loop {
                    if *stopped.borrow()
                        || peer.is_transport_closed()
                        || !same(&saved, read_joined("claude-code", &session))
                    {
                        break 'joined;
                    }
                    let claimed = match take(&client, "next_turn").await {
                        Ok(v) => v,
                        Err(e) if e.code == "unauthenticated" => break 'joined,
                        Err(_) => {
                            tokio::select! { _=stopped.changed()=>break 'joined, _=sleep(retry)=>{} }
                            retry = (retry * 2).min(Duration::from_secs(30));
                            continue;
                        }
                    };
                    let Some(messages) = claimed["messages"].as_array().filter(|a| !a.is_empty())
                    else {
                        break;
                    };
                    let Some(claim) = claimed["claimId"].as_str() else {
                        break;
                    };
                    if *stopped.borrow()
                        || peer.is_transport_closed()
                        || !same(&saved, read_joined("claude-code", &session))
                    {
                        settle(&client, claim, false).await;
                        break 'joined;
                    }
                    let ids = messages
                        .iter()
                        .filter_map(|m| m["messageId"].as_str())
                        .collect::<Vec<_>>()
                        .join(",");
                    let notify = CustomNotification::new(
                        "notifications/claude/channel",
                        Some(
                            json!({"content":format_deliveries(messages),"meta":{"message_ids":ids,"run":saved["label"]}}),
                        ),
                    );
                    let sent = peer
                        .send_notification(ServerNotification::CustomNotification(notify))
                        .await
                        .is_ok();
                    settle(&client, claim, sent).await;
                    if !sent {
                        tokio::select! { _=stopped.changed()=>break 'joined, _=sleep(retry)=>{} }
                        retry = (retry * 2).min(Duration::from_secs(30));
                        continue;
                    }
                    retry = Duration::from_secs(1);
                    if claimed["waiting"].as_u64().unwrap_or(0) == 0 {
                        break;
                    }
                }
            }
        }
        tokio::select! { _=stopped.changed()=>break, _=sleep(Duration::from_secs(2))=>{} }
    }
}
