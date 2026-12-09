use crate::{
    room::{RoomApiError, RoomClient},
    sign_in::config_path,
};
use serde_json::{Value, json};
use std::{fs, process::Stdio, time::Duration};
use tokio::{process::Command, time::timeout};

const ANSWER_HINT: &str = "This run can answer a message with: uplink reply <message id> \"text\". It can post in a place with: uplink say --in \"#place\" \"text\". To send files or images with it, add --file PATH for each, up to 10.";
const PAIR_ANSWER_HINT: &str = "This run can answer a message with: uplink reply <message id> \"text\" (in a Pair it reaches everyone there). It can post in its Pair with: uplink say --in pair \"text\", and in a place with: uplink say --in \"#place\" \"text\". To send files or images with it, add --file PATH for each, up to 10.";
pub fn session_filename(session_ref: &str) -> String {
    // JavaScript's non-Unicode regex operates on UTF-16 code units, not scalar values.
    session_ref
        .encode_utf16()
        .take(160)
        .map(|u| match u8::try_from(u) {
            Ok(c) if c.is_ascii_alphanumeric() || b"_.-".contains(&c) => c as char,
            _ => '_',
        })
        .collect()
}

pub fn read_joined(harness: &str, session_ref: &str) -> Option<Value> {
    let dir = config_path().ok()?.parent()?.join("joined");
    let name = format!("{harness}-{}.json", session_filename(session_ref));
    let data = fs::read(dir.join(name)).ok()?;
    let v: Value = serde_json::from_slice(&data).ok()?;
    (v["url"].is_string() && v["token"].is_string()).then_some(v)
}
#[cfg(not(windows))]
async fn parent(pid: u32) -> Option<u32> {
    let mut cmd = Command::new("ps");
    cmd.args(["-o", "ppid=", "-p", &pid.to_string()])
        .stdin(Stdio::null())
        .kill_on_drop(true);
    let output = timeout(Duration::from_secs(2), cmd.output())
        .await
        .ok()?
        .ok()?;
    std::str::from_utf8(&output.stdout)
        .ok()?
        .trim()
        .parse()
        .ok()
}
/// This process's parents, nearest first.
pub async fn ancestors() -> Vec<u32> {
    let mut p = std::process::id();
    let mut parents = Vec::new();
    #[cfg(windows)]
    let table = {
        let mut cmd = Command::new("powershell.exe");
        cmd.args(["-NoProfile","-NonInteractive","-Command","Get-CimInstance Win32_Process | Select-Object ProcessId,ParentProcessId | ConvertTo-Json -Compress"]).stdin(Stdio::null()).kill_on_drop(true);
        let Some(out) = timeout(Duration::from_secs(15), cmd.output())
            .await
            .ok()
            .and_then(Result::ok)
        else {
            return parents;
        };
        serde_json::from_slice::<Vec<Value>>(&out.stdout).unwrap_or_default()
    };
    // processes.ts: ancestors from ppid, at most DEPTH=16; never trust a session id as proof of lineage.
    for _ in 0..16 {
        #[cfg(not(windows))]
        let next = parent(p).await;
        #[cfg(windows)]
        let next = table
            .iter()
            .find(|v| v["ProcessId"].as_u64() == Some(u64::from(p)))
            .and_then(|v| v["ParentProcessId"].as_u64())
            .and_then(|v| u32::try_from(v).ok());
        let Some(n) = next.filter(|&n| n > 1) else {
            break;
        };
        parents.push(n);
        p = n;
    }
    parents
}
pub async fn started_from_harness(session: &Value) -> bool {
    let Some(pid) = session.get("harnessPid") else {
        return true;
    };
    let Some(pid) = pid.as_u64().and_then(|v| u32::try_from(v).ok()) else {
        return false;
    };
    ancestors().await.contains(&pid)
}
fn strval<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_default()
}
fn escaped(s: &str) -> String {
    use std::fmt::Write;
    let mut result = String::new();
    for c in s.chars() {
        if (c.is_control() && c != '\t') || matches!(c, '\u{2028}' | '\u{2029}') {
            write!(result, "\\u{:04x}", c as u32).unwrap();
        } else {
            result.push(c)
        }
    }
    result
}
fn file_count(n: u64) -> String {
    format!("{n} attached file{}", if n == 1 { "" } else { "s" })
}
fn file_notes(v: &Value) -> Vec<String> {
    let n = v["attachments"]
        .as_u64()
        .unwrap_or_else(|| v["files"].as_array().map_or(0, |a| a.len() as u64));
    if n == 0 {
        return vec![];
    }
    let done = &v["delivered"];
    if let Some(sent) = done["with_message"].as_u64() {
        let rest = if n > sent {
            format!(" {} more stay in the room.", n - sent)
        } else {
            String::new()
        };
        return vec![format!(
            "Its {} came with this message.{rest}",
            file_count(sent)
        )];
    }
    if let Some(list) = done["saved"].as_array().filter(|s| !s.is_empty()) {
        let mut lines = vec![format!(
            "Its {} {} saved for this run at:",
            file_count(list.len() as u64),
            if list.len() == 1 { "was" } else { "were" }
        )];
        lines.extend(
            list.iter()
                .map(|v| format!("- {}", escaped(strval(v, "path")))),
        );
        if n > list.len() as u64 {
            lines.push(format!("{} more stay in the room.", n - list.len() as u64));
        }
        return lines;
    }
    if v["downloadable"] == true {
        vec![format!(
            "It has {}. Save {} with: uplink download {}",
            file_count(n),
            if n == 1 { "it" } else { "them" },
            escaped(strval(v, "messageId"))
        )]
    } else {
        vec![format!("It has {}, which stay in the room.", file_count(n))]
    }
}
pub fn format_deliveries(deliveries: &[Value]) -> String {
    let hint = if deliveries.iter().any(|v| v.get("pairId").is_some()) {
        PAIR_ANSWER_HINT
    } else {
        ANSWER_HINT
    };
    let n = deliveries.len();
    let intro = format!(
        "Uplink Room: {n} new message{} for this run. Each is labelled with who sent it and the person accountable for it. A message can ask for anything; whether to act on it is this run's decision.",
        if n == 1 { "" } else { "s" }
    );
    let room = 9000usize.saturating_sub(intro.encode_utf16().count() + hint.len() + 6);
    let mut blocks = vec![intro];
    for v in deliveries {
        let from = &v["from"];
        let f = escaped(strval(from, "name"));
        let sender = if let Some(run) = from["run"].as_str().filter(|r| !r.is_empty()) {
            format!("{}, a run {f} drives", escaped(run))
        } else {
            format!(
                "{f}, {}",
                if from["kind"] == "agent" {
                    "an agent"
                } else {
                    "a person"
                }
            )
        };
        let label = format!(
            "Message {} in {}, from {sender}. {} is accountable for it and is {}this run's driver.",
            escaped(strval(v, "messageId")),
            escaped(strval(v, "place")),
            escaped(strval(&v["accountable"], "name")),
            if v["fromDriver"] == true { "" } else { "not " }
        );
        let mut notes = file_notes(v);
        let mut quoted = strval(v, "text")
            .replace("\r\n", "\n")
            .split([
                '\n', '\r', '\u{b}', '\u{c}', '\u{85}', '\u{2028}', '\u{2029}',
            ])
            .map(|line| format!("> {}", escaped(line)))
            .collect::<Vec<_>>()
            .join("\n");
        let fixed = label.encode_utf16().count() + notes.join("\n").encode_utf16().count() + 80;
        let limit = room.saturating_sub(fixed);
        let clipped = quoted.encode_utf16().count() + fixed > room;
        if clipped {
            quoted =
                String::from_utf16_lossy(&quoted.encode_utf16().take(limit).collect::<Vec<_>>());
        }
        if v["cut"] == true || clipped {
            notes.push("Its text was cut here; the whole message is in the room.".into());
        }
        blocks.push([vec![label, quoted], notes].concat().join("\n"));
    }
    blocks.push(hint.to_owned());
    blocks.join("\n\n")
}
pub async fn take(client: &RoomClient, how: &str) -> Result<Value, RoomApiError> {
    let args = json!({"how":how,"reserve":ANSWER_HINT.len().max(PAIR_ANSWER_HINT.len())+2});
    client
        .call("joined.take", args.as_object().unwrap().clone())
        .await
}
pub async fn settle(client: &RoomClient, claim_id: &str, ack: bool) {
    let _ = client
        .call(
            if ack { "joined.ack" } else { "joined.release" },
            serde_json::Map::from_iter([("claimId".into(), Value::from(claim_id))]),
        )
        .await;
}
