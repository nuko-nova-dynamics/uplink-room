use super::{Args, bad, invalid, text::Text};
use crate::room::{RoomApiError, RoomClient};
use futures_util::future::try_join_all;
use serde_json::{Value, json};
use tokio::time::{Duration, Instant, sleep};

async fn terminal_team(
    client: &RoomClient,
    args: &Args,
    id: &str,
) -> Result<Option<String>, RoomApiError> {
    if let Some(team) = args
        .get("teamId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return Ok(Some(team.into()));
    }
    if !client.key.starts_with("urs_") {
        return Ok(None);
    }
    let me = client.call("people.me", Args::new()).await?;
    let teams = me["teams"].as_array().filter(|t| t.len() > 1);
    let Some(teams) = teams else { return Ok(None) };
    let results = try_join_all(teams.iter().map(|t| async move {
        let team = t["teamId"]
            .as_str()
            .ok_or_else(|| bad("The team list had an unexpected shape."))?;
        let req = json!({"terminalId":id,"teamId":team});
        match client
            .call("terminals.get", req.as_object().unwrap().clone())
            .await
        {
            Ok(_) => Ok(Some(team.to_owned())),
            Err(e) if e.code == "not_found" => Ok(None),
            Err(e) => Err(e),
        }
    }))
    .await?;
    results
        .into_iter()
        .flatten()
        .next()
        .map(Some)
        .ok_or_else(|| {
            RoomApiError::new(
                "not_found",
                format!("No team of yours has the terminal {id}."),
                404,
            )
        })
}

#[derive(Default)]
struct Reader {
    text: Text,
    seq: u64,
    offset: usize,
    gap: bool,
    more: bool,
    truncated: bool,
    start: (u64, usize),
    parts: Vec<(u64, usize, usize, usize, usize)>,
    status: Value,
}
impl Reader {
    fn new(seq: u64, offset: usize) -> Self {
        Self {
            seq,
            offset,
            start: (seq, offset),
            status: json!({"status":"live"}),
            ..Self::default()
        }
    }
    async fn read(
        &mut self,
        client: &RoomClient,
        base: &Args,
        deadline: Instant,
    ) -> Result<bool, RoomApiError> {
        let mut got = false;
        for _ in 0..20 {
            let mut req = base.clone();
            req.insert("afterSeq".into(), json!(self.seq));
            req.insert("limit".into(), json!(16));
            let page = client.call("terminals.output", req).await?;
            self.more = page["more"].as_bool().unwrap_or(false);
            self.status = json!({});
            for k in ["status", "exitCode", "runState", "failReason"] {
                if let Some(v) = page.get(k) {
                    self.status[k] = v.clone();
                }
            }
            for c in page["chunks"]
                .as_array()
                .ok_or_else(|| bad("The terminal output had an unexpected shape."))?
            {
                let seq = c["seq"]
                    .as_u64()
                    .filter(|n| *n > 0)
                    .ok_or_else(|| bad("The terminal output had an unexpected cursor."))?;
                let data = c["data"]
                    .as_str()
                    .ok_or_else(|| bad("The terminal output had an unexpected shape."))?
                    .encode_utf16()
                    .collect::<Vec<_>>();
                let from = if self.seq.checked_add(1) == Some(seq) {
                    self.offset.min(data.len())
                } else {
                    self.gap = true;
                    0
                };
                let take = (data.len() - from).min(50000 - self.text.consumed);
                if take > 0 {
                    self.parts
                        .push((seq, from, self.text.consumed, take, data.len()));
                    self.text.push(&data[from..from + take]);
                    got = true;
                }
                if from + take < data.len() {
                    self.seq = seq - 1;
                    self.offset = from + take;
                    self.truncated = true;
                    self.more = true;
                    return Ok(got);
                }
                self.seq = seq;
                self.offset = 0;
            }
            if !self.more || Instant::now() >= deadline {
                break;
            }
        }
        Ok(got)
    }
    fn resume(&self) -> (u64, usize) {
        let p = self.text.consumed - self.text.pending.len();
        for &(seq, from, at, len, _) in &self.parts {
            if p < at + len {
                return (seq - 1, from + p - at);
            }
        }
        match self.parts.last() {
            Some(&(seq, from, _, take, len)) if from + take < len => (seq - 1, from + take),
            Some(&(seq, ..)) => (seq, 0),
            None => self.start,
        }
    }
    fn ended(&self) -> bool {
        matches!(self.status["status"].as_str(), Some("ended" | "failed"))
    }
    fn result(&self, why: &str, started: Instant, team: Option<&str>, mut hint: String) -> Value {
        let (cursor, offset) = self.resume();
        let mut res = self.status.clone();
        let mut resume = format!("afterSeq: {cursor}");
        if offset != 0 {
            resume.push_str(&format!(", afterOffset: {offset}"));
        }
        if let Some(team) = team {
            resume = format!("teamId: {team}, {resume}");
        }
        if why == "limit" {
            hint="It read 50000 characters of output, so text holds the start of what's there. Read the rest with terminals.read {terminalId, {resume}}.".into();
        }
        if !hint.is_empty() {
            res["hint"] = json!(hint.replace("{resume}", &resume));
        }
        for (k, v) in [
            ("text", json!(self.text.result())),
            ("cursor", json!(cursor)),
            ("cursorOffset", json!(offset)),
            ("stopped", json!(why)),
            ("finished", json!(matches!(why, "ended" | "prompt"))),
            (
                "truncated",
                json!(self.truncated || (why == "timeout" && self.more)),
            ),
            ("gap", json!(self.gap)),
            ("waitedMs", json!(started.elapsed().as_millis() as u64)),
        ] {
            res[k] = v;
        }
        res
    }
}

async fn terminal(client: &RoomClient, args: &Args, run: bool) -> Result<Value, RoomApiError> {
    let id = args
        .get("terminalId")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            invalid(if run {
                "Pass terminalId (from runs_start) and command."
            } else {
                "Pass terminalId (from runs_start)."
            })
        })?;
    let command = if run {
        Some(
            args.get("command")
                .and_then(Value::as_str)
                .ok_or_else(|| invalid("Pass terminalId (from runs_start) and command."))?,
        )
    } else {
        None
    };
    let team = terminal_team(client, args, id).await?;
    let mut base = Args::new();
    base.insert("terminalId".into(), json!(id));
    if let Some(ref t) = team {
        base.insert("teamId".into(), json!(t));
    }
    let ms = args
        .get("waitMs")
        .and_then(Value::as_f64)
        .unwrap_or(if run { 30000.0 } else { 60000.0 })
        .clamp(1000.0, 600000.0);
    let idle = args
        .get("idleMs")
        .and_then(Value::as_f64)
        .unwrap_or(2000.0)
        .clamp(250.0, ms);
    let (mut reader, prompt) = if let Some(command) = command {
        let mut tail = base.clone();
        tail.insert("maxChars".into(), json!(2000));
        let before = client.call("terminals.read", tail).await?;
        let prompt = before["text"]
            .as_str()
            .unwrap_or("")
            .trim_end()
            .split('\n')
            .next_back()
            .unwrap_or("")
            .trim()
            .to_string();
        if matches!(before["status"].as_str(), Some("ended" | "failed")) {
            let why = if before["status"] == "ended" {
                "ended"
            } else {
                "failed to start"
            };
            let reason = before["failReason"]
                .as_str()
                .filter(|v| !v.is_empty())
                .map(|s| format!(" ({s})"))
                .unwrap_or_default();
            return Err(RoomApiError::new(
                "invalid",
                format!("This terminal has {why}{reason}. Start another with runs.start."),
                400,
            ));
        }
        let command = command.trim_end_matches(['\r', '\n']);
        if command.trim().is_empty() {
            return Err(invalid("Pass a command to run."));
        }
        let mut write = base.clone();
        write.insert("data".into(), json!(format!("{command}\n")));
        client.call("terminals.input", write).await?;
        (
            Reader::new(
                before["cursor"].as_u64().unwrap_or(0),
                before["cursorOffset"].as_u64().unwrap_or(0) as usize,
            ),
            prompt,
        )
    } else {
        (
            Reader::new(
                args.get("afterSeq").and_then(Value::as_u64).unwrap_or(0),
                args.get("afterOffset").and_then(Value::as_u64).unwrap_or(0) as usize,
            ),
            String::new(),
        )
    };
    let started = Instant::now();
    let deadline = started + Duration::from_secs_f64(ms / 1000.0);
    let mut last = started;
    let mut first = true;
    loop {
        if run || !first {
            sleep(Duration::from_millis(if run { 400 } else { 500 })).await;
        }
        first = false;
        if reader.read(client, &base, deadline).await? {
            last = Instant::now();
        }
        let now = Instant::now();
        let quiet = now.duration_since(last) >= Duration::from_secs_f64(idle / 1000.0);
        let done = |why, hint| reader.result(why, started, team.as_deref(), hint);
        if reader.truncated {
            return Ok(done("limit", String::new()));
        }
        if !reader.more && reader.ended() {
            return Ok(done("ended", String::new()));
        }
        if run {
            let text = reader.text.result();
            if !reader.more
                && !prompt.is_empty()
                && text
                    .trim_end()
                    .rsplit_once('\n')
                    .is_some_and(|(_, s)| s.trim() == prompt)
            {
                return Ok(done("prompt", String::new()));
            }
            let next = "the command may still be running. Read the rest with terminals.read {terminalId, {resume}} until the shell's prompt comes back.";
            if now >= deadline && (!quiet || reader.more) {
                return Ok(done(
                    "timeout",
                    format!("Still printing after {ms} ms; {next}"),
                ));
            }
            if quiet && !reader.more && (now >= deadline || !text.is_empty()) {
                return Ok(done("quiet", format!("No output for {idle} ms; {next}")));
            }
        } else if now >= deadline {
            let status = reader.status["status"].as_str().unwrap_or("live");
            return Ok(done(
                "timeout",
                format!(
                    "The terminal is still {status} after {ms} ms. Wait again with {{resume}}, or read it with terminals.read; an interactive shell ends only when you type exit."
                ),
            ));
        }
    }
}

pub async fn run_in_terminal(client: &RoomClient, args: &Args) -> Result<Value, RoomApiError> {
    terminal(client, args, true).await
}
pub async fn wait_for_terminal(client: &RoomClient, args: &Args) -> Result<Value, RoomApiError> {
    terminal(client, args, false).await
}
