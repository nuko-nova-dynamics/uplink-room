//! The Notetaker (ADR 0008): an ordinary agent on the Room API. It watches the calls it's asked to
//! join, joins with `calls.join`, transcribes each participant, and when the last person leaves
//! posts call notes and proposes tasks. A team member decides which proposed tasks become tasks.
//!
//! Only one process per agent takes calls: the one holding the agent's call lease
//! (`calls.claimLease`). It watches invites only while it holds the lease, and on taking it over
//! rejoins the live calls a crashed process was in and writes the notes it left unwritten
//! (`calls.unfinished`).

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::future::Future;
use std::io::Write;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::watch;
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{Instant, MissedTickBehavior, Sleep, interval, interval_at, sleep};
use uplink_core::live::LiveWatch;
use uplink_core::room::{RoomApiError, RoomClient};

use crate::media::{Heard, Media, member_of};
use crate::summary::{SummaryInput, Summarizer, TranscriptLine, owner_for, safe_name};
use crate::transcribe::{Hints, Transcriber, Transcription};
use crate::utterances::{Segmenter, Utterance};

/// The agent's call lease lasts 45 seconds in the room; this process claims or renews it this often.
const LEASE_RENEW: Duration = Duration::from_secs(15);
/// The lease's length if the room doesn't say (calls.claimLease returns leaseMs).
const LEASE_MS: f64 = 45_000.0;
/// The lease counts as gone this long before it runs out, for clock drift and slow replies.
const LEASE_MARGIN: Duration = Duration::from_secs(5);
/// After a failed join, wait this long (doubling, up to a minute) before trying again.
const JOIN_RETRY: Duration = Duration::from_secs(5);
const JOIN_RETRY_MAX: Duration = Duration::from_secs(60);
/// Retries of a join that reached the room but failed after, once its invite is gone.
const MAX_LOCAL_JOIN_RETRIES: u32 = 6;
const HEARTBEAT: Duration = Duration::from_secs(20);
const HEARTBEAT_RETRY_MAX: Duration = Duration::from_secs(15);
/// Heard lines go to the room this often, at most this many at a time.
const FLUSH: Duration = Duration::from_secs(3);
const FLUSH_BATCH: usize = 50;
/// Finishing a call retries what the room hasn't taken for this long before giving up (logged).
const FINISH_GIVE_UP: Duration = Duration::from_secs(10 * 60);
/// Retries while finishing start at this wait, which doubles up to `RETRY_MAX`.
const RETRY_FIRST: Duration = Duration::from_secs(1);
const RETRY_MAX: Duration = Duration::from_secs(30);
/// The summarizer runs at most this many times per call.
const SUMMARY_ATTEMPTS: u32 = 3;

/// Writes one line of the Notetaker's log on standard output, with the time.
pub fn log(message: &str) {
    let now = jiff::Timestamp::now().strftime("%Y-%m-%dT%H:%M:%S%.3fZ");
    // Whoever read the output is gone, so stop rather than fail on every line after.
    if writeln!(std::io::stdout(), "{now} {message}").is_err() {
        std::process::exit(0);
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Invite {
    call_id: String,
    channel_id: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Member {
    member_id: String,
    name: String,
    kind: String,
}

impl Member {
    fn is_person(&self) -> bool {
        self.kind == "person"
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CallView {
    ended_at: Option<Value>,
    participants: Vec<Member>,
    everyone: Vec<Member>,
}

impl CallView {
    fn ended(&self) -> bool {
        self.ended_at.as_ref().is_some_and(|at| !at.is_null())
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Joined {
    url: String,
    token: String,
    participation_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Unfinished {
    call_id: String,
    channel_id: String,
    ended: bool,
}

#[derive(Debug, Deserialize)]
struct Transcript {
    lines: Vec<TranscriptEntry>,
}

#[derive(Debug, Deserialize)]
struct TranscriptEntry {
    speaker: Member,
    text: String,
    at: f64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Channel {
    channel_id: String,
    name: String,
}

/// A heard line. The key makes a retried upload idempotent in the room (calls.addTranscript).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Line {
    speaker_id: String,
    text: String,
    at: u64,
    key: String,
}

/// The people's names, safe for a prompt or a log: agents and names with nothing left are skipped.
fn person_names(members: &[Member]) -> Vec<String> {
    members
        .iter()
        .filter(|m| m.is_person())
        .filter_map(|m| safe_name(&m.name))
        .collect()
}

fn parse<T: for<'de> Deserialize<'de>>(value: Value) -> Result<T, String> {
    serde_json::from_value(value).map_err(|e| format!("The room's answer had an unexpected shape: {e}"))
}

/// A proposed task's key: the same task always gets the same key, so the room proposes it once.
fn proposal_key(title: &str, description: Option<&str>, owner_id: Option<&str>) -> String {
    let content = json!([title, description.unwrap_or(""), owner_id.unwrap_or("")]).to_string();
    Sha256::digest(content.as_bytes())[..16]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[derive(Default)]
struct Lease {
    /// Goes up each time this process starts or stops taking calls. A join remembers the
    /// generation it started under and is undone if it changed by the time the join is set up:
    /// another process may have held the lease meanwhile and joined the same call.
    generation: u64,
    /// When the lease runs out by this process's own clock, the margin taken off.
    valid_until: Option<Instant>,
    taking_calls: bool,
}

impl Lease {
    fn valid(&self) -> bool {
        self.valid_until.is_some_and(|until| Instant::now() < until)
    }
}

/// How a call this process was in ended.
enum CallEnd {
    Finished,
    /// Undone before it was set up: stopped, or the lease it was joined under is gone.
    Abandoned,
    /// `reached_room`: calls.join succeeded (so the invite cleared) before something else failed.
    JoinFailed { reason: String, reached_room: bool },
}

/// What ending a call does.
struct Ending {
    summarize: bool,
    /// False when another process took over the call: it keeps the membership.
    leave_room: bool,
    /// False when the key may no longer add lines.
    retry_lines: bool,
}

enum NotesError {
    /// This process no longer holds the lease it was writing under: another one may write the same notes.
    LeaseLost,
    Failed(String),
}

impl fmt::Display for NotesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LeaseLost => f.write_str("this process no longer holds the call lease"),
            Self::Failed(reason) => f.write_str(reason),
        }
    }
}

struct Retry {
    invite: Invite,
    attempt: u32,
    reached_room: bool,
}

/// What the run loop keeps about the calls it takes.
#[derive(Default)]
struct Taking {
    /// The latest pending invites, from the live `calls.invitations` query.
    invites: Vec<Invite>,
    watch: Option<LiveWatch>,
    /// Joins waiting to be tried again, by call, with their attempt.
    retries: HashMap<String, u32>,
    timers: JoinSet<Retry>,
    /// Invites not joined because the lease looked expired, to join once it's renewed.
    skipped: HashSet<String>,
    /// Calls being joined, in, or being finished.
    active: HashSet<String>,
    calls: JoinSet<(Invite, u32, CallEnd)>,
    /// Calls this process finished or took over: it never rejoins them or writes their notes again.
    handled: HashSet<String>,
    recovering: Option<JoinHandle<Result<Value, RoomApiError>>>,
    /// Notes being written for calls that ended while no Notetaker was in them.
    recovered: JoinSet<(String, Result<(), NotesError>)>,
}

/// What a call's finished notes are written from.
struct NotesCall {
    call_id: String,
    channel_id: String,
    /// Lines the room never took: they still belong in the notes.
    pending: Vec<Line>,
    language: Option<String>,
}

pub struct Notetaker<M, T> {
    room: RoomClient,
    media: M,
    transcriber: T,
    summarizer: Summarizer,
    threshold: f64,
    /// Names this process for the agent's call lease.
    holder: String,
    lease: Mutex<Lease>,
    stopping: watch::Sender<bool>,
}

impl<M: Media, T: Transcriber> Notetaker<M, T> {
    /// `threshold` is the level that counts as speech (`--vad-threshold`).
    pub fn new(
        room: RoomClient,
        media: M,
        transcriber: T,
        summarizer: Summarizer,
        threshold: f64,
    ) -> Arc<Self> {
        Arc::new(Self {
            room,
            media,
            transcriber,
            summarizer,
            threshold,
            holder: format!("notetaker-{}", uuid::Uuid::new_v4()),
            lease: Mutex::new(Lease::default()),
            stopping: watch::Sender::new(false),
        })
    }

    /// Takes calls until `stop` resolves. Then it leaves every call at once (writing what was
    /// heard, but no notes), finishes the notes it is writing for calls that ended, waits for
    /// those it took over from a crashed process while it keeps renewing the lease, and releases
    /// the lease so another process can take calls at once.
    pub async fn run(self: Arc<Self>, stop: impl Future<Output = ()>) {
        let mut taking = Taking::default();
        let mut ticks = interval(LEASE_RENEW);
        ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut stopping = false;
        tokio::pin!(stop);
        while !(stopping && taking.calls.is_empty() && taking.recovered.is_empty()) {
            tokio::select! {
                () = &mut stop, if !stopping => {
                    stopping = true;
                    self.begin_stop(&mut taking);
                }
                _ = ticks.tick() => self.tick(&mut taking).await,
                update = next_update(&mut taking.watch) => match update {
                    Some(Ok(invites)) => self.invitations(&mut taking, invites),
                    Some(Err(e)) => log(&format!("Watching invites failed: {e}")),
                    None => self.stop_taking(&mut taking, "Watching invites ended: not taking new calls."),
                },
                Some(ended) = taking.calls.join_next() => {
                    let (invite, attempt, end) = ended.unwrap_or_else(|e| std::panic::resume_unwind(e.into_panic()));
                    self.call_ended(&mut taking, invite, attempt, end);
                }
                Some(retry) = taking.timers.join_next() => {
                    if let Ok(retry) = retry {
                        self.retry(&mut taking, retry).await;
                    }
                }
                listed = finished(&mut taking.recovering) => {
                    taking.recovering = None;
                    match listed {
                        Ok(Ok(list)) => self.recover(&mut taking, list),
                        Ok(Err(e)) => log(&format!("Couldn't list unfinished calls (will try again): {e}")),
                        Err(e) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
                        Err(_) => {}
                    }
                }
                Some(written) = taking.recovered.join_next() => {
                    let (call_id, result) = written.unwrap_or_else(|e| std::panic::resume_unwind(e.into_panic()));
                    if let Err(e) = result {
                        log(&format!("Couldn't write the call notes: {e}"));
                        // Retried once this process holds the lease again, by the next listing.
                        if matches!(e, NotesError::LeaseLost) {
                            taking.handled.remove(&call_id);
                        }
                    }
                }
            }
        }
        let _ = self
            .call("calls.releaseLease", json!({ "holder": self.holder }))
            .await;
    }

    async fn call(&self, function: &str, args: Value) -> Result<Value, RoomApiError> {
        let args = match args {
            Value::Object(args) => args,
            _ => Map::new(),
        };
        self.room.call(function, args).await
    }

    fn lease(&self) -> MutexGuard<'_, Lease> {
        self.lease.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn is_stopping(&self) -> bool {
        *self.stopping.borrow()
    }

    /// Whether this process still holds the lease it held at `generation`, by the room's last
    /// answer and its own clock.
    fn holds(&self, generation: u64) -> bool {
        let lease = self.lease();
        lease.taking_calls && lease.valid() && lease.generation == generation && !self.is_stopping()
    }

    /// Claims or renews the lease. While stopping it only renews: it takes no new calls, and once
    /// the lease is gone it stops claiming and the notes it took over aren't written.
    async fn tick(self: &Arc<Self>, taking: &mut Taking) {
        let stopping = self.is_stopping();
        if stopping && !self.lease().valid() {
            return;
        }
        // Timed from before the request: the room started the lease no earlier than this.
        let sent = Instant::now();
        let claim = self
            .call("calls.claimLease", json!({ "holder": self.holder }))
            .await;
        let held = match claim {
            Ok(claim) => {
                let held = claim["held"] == true;
                let ms = claim["leaseMs"].as_f64().unwrap_or(LEASE_MS);
                self.lease().valid_until =
                    held.then(|| sent + Duration::from_millis(ms as u64) - LEASE_MARGIN);
                held
            }
            Err(e) => {
                // A blip changes nothing while the lease lasts. Past its end, another process may hold it.
                log(&format!("Couldn't claim the call lease: {e}"));
                let (taking_calls, valid) = {
                    let lease = self.lease();
                    (lease.taking_calls, lease.valid())
                };
                if taking_calls && !valid {
                    self.stop_taking(
                        taking,
                        "The call lease ran out while renewing failed: not taking new calls.",
                    );
                } else if stopping && !valid {
                    self.lose_lease_while_stopping(taking, "The call lease ran out while renewing failed");
                }
                return;
            }
        };
        if stopping {
            if !held {
                self.lose_lease_while_stopping(taking, "Another process holds the call lease");
            }
            return;
        }
        let taking_calls = self.lease().taking_calls;
        if held && taking_calls {
            let skipped: Vec<Invite> = taking
                .invites
                .iter()
                .filter(|i| taking.skipped.contains(&i.call_id))
                .cloned()
                .collect();
            taking.skipped.clear();
            for invite in skipped {
                self.join_invite(taking, invite, 0);
            }
        }
        taking.skipped.clear();
        if held && !taking_calls {
            log("Holding the call lease: taking calls.");
            match self.room.watch("calls.invitations", Map::new()).await {
                Ok(watch) => {
                    taking.watch = Some(watch);
                    let mut lease = self.lease();
                    lease.generation += 1;
                    lease.taking_calls = true;
                }
                Err(e) => log(&format!("Watching invites failed: {e}")),
            }
        } else if !held && taking_calls {
            self.stop_taking(taking, "Another process holds the call lease: not taking new calls.");
        }
        if held && self.lease().taking_calls && taking.recovering.is_none() {
            let me = Arc::clone(self);
            taking.recovering =
                Some(tokio::spawn(async move { me.call("calls.unfinished", json!({})).await }));
        }
    }

    /// Stops watching invites and drops pending join retries. Calls already joined run to their end.
    fn stop_taking(&self, taking: &mut Taking, reason: &str) {
        log(reason);
        {
            let mut lease = self.lease();
            lease.generation += 1;
            lease.taking_calls = false;
        }
        taking.watch = None;
        taking.invites.clear();
        taking.retries.clear();
        taking.timers.abort_all();
    }

    /// While stopping: the lease is gone, so notes taken over from another process are left to
    /// whoever holds it.
    fn lose_lease_while_stopping(&self, taking: &Taking, reason: &str) {
        self.lease().generation += 1;
        if !taking.recovered.is_empty() {
            log(&format!("{reason}: not writing the notes for calls I took over."));
        }
    }

    fn begin_stop(&self, taking: &mut Taking) {
        self.stopping.send_replace(true);
        self.lease().taking_calls = false;
        taking.watch = None;
        taking.invites.clear();
        taking.retries.clear();
        taking.timers.abort_all();
        // Nothing was started from a listing still in flight; the next holder lists them again.
        if let Some(listing) = taking.recovering.take() {
            listing.abort();
        }
    }

    fn invitations(self: &Arc<Self>, taking: &mut Taking, invites: Value) {
        let invites: Vec<Invite> = if invites.is_null() {
            Vec::new()
        } else {
            match parse(invites) {
                Ok(invites) => invites,
                Err(e) => return log(&format!("Watching invites failed: {e}")),
            }
        };
        taking.invites = invites.clone();
        for invite in invites {
            self.join_invite(taking, invite, 0);
        }
    }

    /// Joins an invite unless already in (or waiting to retry) that call. The lease must still be
    /// this process's by its own clock: another process may have it once it runs out.
    fn join_invite(self: &Arc<Self>, taking: &mut Taking, invite: Invite, attempt: u32) {
        let generation = {
            let lease = self.lease();
            if self.is_stopping() || !lease.taking_calls {
                return;
            }
            if !lease.valid() {
                taking.skipped.insert(invite.call_id);
                return;
            }
            lease.generation
        };
        if taking.active.contains(&invite.call_id)
            || (attempt == 0 && taking.retries.contains_key(&invite.call_id))
        {
            return;
        }
        taking.retries.remove(&invite.call_id);
        taking.active.insert(invite.call_id.clone());
        let me = Arc::clone(self);
        taking.calls.spawn(async move {
            let end = me.take_call(&invite, generation).await;
            (invite, attempt, end)
        });
    }

    fn call_ended(&self, taking: &mut Taking, invite: Invite, attempt: u32, end: CallEnd) {
        taking.active.remove(&invite.call_id);
        match end {
            CallEnd::Finished => {
                taking.handled.insert(invite.call_id);
            }
            CallEnd::Abandoned => {}
            CallEnd::JoinFailed {
                reason,
                reached_room,
            } => {
                if self.is_stopping() {
                    return;
                }
                log(&format!("Couldn't join {}: {reason}", invite.call_id));
                self.retry_later(taking, invite, attempt, reached_room);
            }
        }
    }

    fn retry_later(&self, taking: &mut Taking, invite: Invite, attempt: u32, reached_room: bool) {
        let delay = JOIN_RETRY
            .saturating_mul(2u32.saturating_pow(attempt))
            .min(JOIN_RETRY_MAX);
        taking.retries.insert(invite.call_id.clone(), attempt);
        taking.timers.spawn(async move {
            sleep(delay).await;
            Retry {
                invite,
                attempt,
                reached_room,
            }
        });
    }

    /// Tries a failed join again: while its invite is pending, or, for a join that reached the
    /// room before failing (LiveKit unreachable), while the room says the call is live. If asking
    /// the room fails (a blip), it reschedules instead of giving up, within the same limit.
    async fn retry(self: &Arc<Self>, taking: &mut Taking, retry: Retry) {
        let Retry {
            invite,
            attempt,
            reached_room,
        } = retry;
        if taking.retries.get(&invite.call_id) != Some(&attempt) {
            return;
        }
        taking.retries.remove(&invite.call_id);
        if self.is_stopping() || taking.active.contains(&invite.call_id) {
            return;
        }
        // Checked with the room right now: another process may have taken over.
        self.tick(taking).await;
        {
            let lease = self.lease();
            if !lease.taking_calls || !lease.valid() {
                return;
            }
        }
        if let Some(still) = taking
            .invites
            .iter()
            .find(|i| i.call_id == invite.call_id)
            .cloned()
        {
            return self.join_invite(taking, still, attempt + 1);
        }
        if !reached_room || attempt + 1 > MAX_LOCAL_JOIN_RETRIES {
            return;
        }
        match self
            .call("calls.get", json!({ "callId": invite.call_id }))
            .await
            .map_err(|e| e.to_string())
            .and_then(|view| match view {
                Value::Null => Ok(None),
                view => parse::<CallView>(view).map(Some),
            }) {
            Ok(Some(view)) if !view.ended() => self.join_invite(taking, invite, attempt + 1),
            Ok(_) => {}
            Err(e) => {
                log(&format!(
                    "Couldn't check call {} (will try again): {e}",
                    invite.call_id
                ));
                self.retry_later(taking, invite, attempt + 1, reached_room);
            }
        }
    }

    /// Takes over what a crashed process left: joins live calls this agent was in and isn't any
    /// more, and writes notes and proposals for calls that ended meanwhile. Proposal keys make a
    /// repeat harmless.
    fn recover(self: &Arc<Self>, taking: &mut Taking, list: Value) {
        let list: Vec<Unfinished> = if list.is_null() {
            Vec::new()
        } else {
            match parse(list) {
                Ok(list) => list,
                Err(e) => return log(&format!("Couldn't list unfinished calls (will try again): {e}")),
            }
        };
        for call in list {
            let generation = {
                let lease = self.lease();
                if self.is_stopping() || !lease.taking_calls || !lease.valid() {
                    return;
                }
                lease.generation
            };
            if taking.handled.contains(&call.call_id) || taking.active.contains(&call.call_id) {
                continue;
            }
            if !call.ended {
                log(&format!(
                    "Joining call {} again: no Notetaker is in it.",
                    call.call_id
                ));
                let invite = Invite {
                    call_id: call.call_id,
                    channel_id: call.channel_id,
                };
                self.join_invite(taking, invite, 0);
                continue;
            }
            taking.handled.insert(call.call_id.clone());
            log(&format!(
                "Writing the notes for call {}: it ended while no Notetaker was in it.",
                call.call_id
            ));
            let me = Arc::clone(self);
            let notes = NotesCall {
                call_id: call.call_id.clone(),
                channel_id: call.channel_id,
                pending: Vec::new(),
                language: None,
            };
            // Written only while this process holds the lease it took the call under.
            taking.recovered.spawn(async move {
                let result = me.notes(&notes, Some(generation)).await;
                (call.call_id, result)
            });
        }
    }

    /// Joins one call and takes its notes until it ends.
    async fn take_call(self: &Arc<Self>, invite: &Invite, generation: u64) -> CallEnd {
        let call_id = &invite.call_id;
        // Stopped, or without its lease, while this join was in flight: undo what it opened.
        let abandoned = || {
            let lost = !self.holds(generation);
            if lost && !self.is_stopping() {
                log(&format!(
                    "Lost the call lease while joining call {call_id}: leaving it."
                ));
            }
            lost
        };
        // With callId the room joins only this call, and never starts a new one if it ended.
        let joined = self
            .call(
                "calls.join",
                json!({ "channelId": invite.channel_id, "callId": call_id }),
            )
            .await
            .map_err(|e| e.to_string())
            .and_then(parse::<Joined>);
        let joined = match joined {
            Ok(joined) => joined,
            Err(reason) => {
                return CallEnd::JoinFailed {
                    reason,
                    reached_room: false,
                };
            }
        };
        if abandoned() {
            self.leave(&joined.participation_id).await;
            return CallEnd::Abandoned;
        }
        let (session, heard) = match self.media.join(&joined.url, &joined.token).await {
            Ok(media) => media,
            Err(reason) => {
                self.leave(&joined.participation_id).await;
                return CallEnd::JoinFailed {
                    reason,
                    reached_room: true,
                };
            }
        };
        if abandoned() {
            self.media.leave(session).await;
            self.leave(&joined.participation_id).await;
            return CallEnd::Abandoned;
        }
        log(&format!("Joined call {call_id}."));
        let call = Call {
            call_id: call_id.clone(),
            channel_id: invite.channel_id.clone(),
            participation_id: joined.participation_id,
            segmenters: HashMap::new(),
            queue: VecDeque::new(),
            pending: Vec::new(),
            call_names: Vec::new(),
            team_names: Vec::new(),
            languages: Vec::new(),
        };
        self.in_call(call, session, heard).await;
        CallEnd::Finished
    }

    async fn leave(&self, participation_id: &str) {
        let _ = self
            .call("calls.leave", json!({ "participationId": participation_id }))
            .await;
    }

    /// Listens until the call ends, then finishes it: leaves the media at once, transcribes what
    /// was heard, makes sure the room has every line, leaves, and writes the notes.
    async fn in_call(
        &self,
        mut call: Call,
        session: M::Session,
        mut heard: tokio::sync::mpsc::UnboundedReceiver<Heard>,
    ) {
        let mut heartbeat = interval_at(Instant::now() + HEARTBEAT, HEARTBEAT);
        let mut heartbeat_retry: Option<Pin<Box<Sleep>>> = None;
        let mut heartbeat_failures = 0;
        let mut flusher = interval_at(Instant::now() + FLUSH, FLUSH);
        // The team's names help speech-to-text spell people the call mentions. Without them it still works.
        let members = self.call("teams.members", json!({}));
        tokio::pin!(members);
        let mut members_listed = false;
        let mut view = match self
            .room
            .watch("calls.get", Map::from_iter([("callId".into(), json!(call.call_id))]))
            .await
        {
            Ok(view) => Some(view),
            Err(e) => {
                log(&format!("Couldn't watch call {}: {e}", call.call_id));
                None
            }
        };
        let mut stopping = self.stopping.subscribe();
        let mut transcribing: Option<Pin<Box<dyn Future<Output = Heard_> + Send + '_>>> = None;
        let ending = loop {
            if transcribing.is_none()
                && let Some(utterance) = call.queue.pop_front()
            {
                transcribing = Some(Box::pin(self.transcribe(utterance, call.hints())));
            }
            tokio::select! {
                heard = heard.recv() => match heard {
                    Some(Heard::Audio { speaker, samples, at }) => call.hear(speaker, samples, at, self.threshold),
                    Some(Heard::SpeakerGone(speaker)) => call.speaker_gone(&speaker),
                    Some(Heard::Replaced) => {
                        // Another process with this agent's identity joined: it takes over the call and its notes.
                        log(&format!("Another Notetaker process took over call {}; stopping here.", call.call_id));
                        break Ending { summarize: false, leave_room: false, retry_lines: true };
                    }
                    Some(Heard::Disconnected) | None => {
                        log(&format!("LiveKit disconnected from call {}.", call.call_id));
                        break Ending { summarize: true, leave_room: true, retry_lines: true };
                    }
                },
                done = async { transcribing.as_mut().expect("checked").await }, if transcribing.is_some() => {
                    transcribing = None;
                    call.transcribed(done);
                }
                _ = heartbeat.tick() => {
                    heartbeat_retry = None;
                    match self.beat(&mut call, &mut heartbeat_failures).await {
                        Beat::Alive => {}
                        Beat::Retry(delay) => heartbeat_retry = Some(Box::pin(sleep(delay))),
                        Beat::Revoked => break Ending { summarize: false, leave_room: false, retry_lines: false },
                    }
                }
                () = async { heartbeat_retry.as_mut().expect("checked").await }, if heartbeat_retry.is_some() => {
                    heartbeat_retry = None;
                    match self.beat(&mut call, &mut heartbeat_failures).await {
                        Beat::Alive => {}
                        Beat::Retry(delay) => heartbeat_retry = Some(Box::pin(sleep(delay))),
                        Beat::Revoked => break Ending { summarize: false, leave_room: false, retry_lines: false },
                    }
                }
                _ = flusher.tick() => self.flush_lines(&mut call).await,
                listed = &mut members, if !members_listed => {
                    members_listed = true;
                    match listed.map_err(|e| e.to_string()).and_then(parse::<Vec<Member>>) {
                        Ok(members) => call.team_names = person_names(&members),
                        Err(e) => log(&format!("Couldn't list the team's members (names won't help transcription): {e}")),
                    }
                }
                update = next_update(&mut view) => match update {
                    Some(Ok(Value::Null)) | Some(Err(_)) => {}
                    Some(Ok(update)) => if let Ok(update) = parse::<CallView>(update) {
                        call.call_names = person_names(&update.everyone);
                        let people_left = update.participants.iter().any(Member::is_person);
                        if update.ended() || !people_left {
                            break Ending { summarize: true, leave_room: true, retry_lines: true };
                        }
                    },
                    None => view = None,
                },
                () = async { drop(stopping.wait_for(|stopping| *stopping).await) } => {
                    break Ending { summarize: false, leave_room: true, retry_lines: true };
                }
            }
        };
        drop(view);
        self.media.leave(session).await;
        for segmenter in call.segmenters.values_mut() {
            call.queue.extend(segmenter.flush());
        }
        if let Some(transcribing) = transcribing {
            let done = transcribing.await;
            call.transcribed(done);
        }
        while let Some(utterance) = call.queue.pop_front() {
            let done = self.transcribe(utterance, call.hints()).await;
            call.transcribed(done);
        }
        self.finish_lines(&mut call, ending.retry_lines).await;
        if ending.leave_room {
            self.leave(&call.participation_id).await;
            log(&format!("Left call {}.", call.call_id));
        }
        if ending.summarize {
            let language = call.language();
            let notes = NotesCall {
                call_id: call.call_id,
                channel_id: call.channel_id,
                pending: call.pending,
                language,
            };
            if let Err(e) = self.notes(&notes, None).await {
                log(&format!("Couldn't write the call notes: {e}"));
            }
        }
    }

    async fn transcribe(&self, utterance: Utterance, hints: Hints) -> Heard_ {
        let speaker = utterance.speaker.clone();
        let at = utterance.started_at;
        let result = self.transcriber.transcribe(utterance, hints).await;
        (speaker, at, result)
    }

    /// One heartbeat. A failure never ends the notes: a network error is retried with backoff,
    /// and if the room dropped the Notetaker (`conflict`) while the call is still live, it joins
    /// again. Only the room (the call ended), LiveKit (disconnected for good) or a revoked key
    /// ends the notes.
    async fn beat(&self, call: &mut Call, failures: &mut u32) -> Beat {
        let error = match self
            .call(
                "calls.heartbeat",
                json!({ "participationId": call.participation_id }),
            )
            .await
        {
            Ok(_) => {
                *failures = 0;
                return Beat::Alive;
            }
            Err(error) => error,
        };
        match error.code.as_str() {
            "conflict" => match self.rejoin(call).await {
                Ok(true) => {
                    log(&format!(
                        "Joined call {} again after the room dropped me.",
                        call.call_id
                    ));
                    *failures = 0;
                    return Beat::Alive;
                }
                Ok(false) => {}
                Err(e) => log(&format!("Couldn't rejoin {}: {e}", call.call_id)),
            },
            "unauthenticated" | "forbidden" => {
                // The key was revoked or lost its scope: stop listening at once. It can't leave or write notes either.
                log(&format!(
                    "Not allowed in call {} any more ({}); disconnecting.",
                    call.call_id, error.code
                ));
                return Beat::Revoked;
            }
            _ => {}
        }
        *failures += 1;
        let delay = Duration::from_secs(2u64.saturating_pow(*failures)).min(HEARTBEAT_RETRY_MAX);
        log(&format!(
            "Heartbeat failed ({error}); trying again in {}s.",
            delay.as_secs()
        ));
        Beat::Retry(delay)
    }

    /// Joins the call again if it's still live; `false` if it ended.
    async fn rejoin(&self, call: &mut Call) -> Result<bool, String> {
        let view = self
            .call("calls.get", json!({ "callId": call.call_id }))
            .await
            .map_err(|e| e.to_string())?;
        if view.is_null() || parse::<CallView>(view)?.ended() {
            return Ok(false);
        }
        // callId: the room refuses if this call ended meanwhile, instead of starting a new one.
        let rejoined = self
            .call(
                "calls.join",
                json!({ "channelId": call.channel_id, "callId": call.call_id }),
            )
            .await
            .map_err(|e| e.to_string())?;
        call.participation_id = parse::<Joined>(rejoined)?.participation_id;
        Ok(true)
    }

    /// Sends heard lines, a batch at a time. A batch leaves `pending` only once the room took it.
    async fn flush_lines(&self, call: &mut Call) {
        while !call.pending.is_empty() {
            let batch = call.pending.len().min(FLUSH_BATCH);
            let sent = self
                .call(
                    "calls.addTranscript",
                    json!({ "callId": call.call_id, "lines": &call.pending[..batch] }),
                )
                .await;
            if let Err(e) = sent {
                log(&format!(
                    "Couldn't add to the transcript yet (kept to send again): {e}"
                ));
                return;
            }
            call.pending.drain(..batch);
        }
    }

    /// Lines the room hasn't taken yet are retried with backoff until it does; only after a long,
    /// logged give-up does finishing go on without them, and then the notes still include them.
    async fn finish_lines(&self, call: &mut Call, retry: bool) {
        let started = Instant::now();
        let mut wait = RETRY_FIRST;
        loop {
            self.flush_lines(call).await;
            let left = call.pending.len();
            if left == 0 {
                return;
            }
            if !retry {
                return log(&format!(
                    "Dropped {left} line(s) of call {}: not allowed to add them.",
                    call.call_id
                ));
            }
            if started.elapsed() >= FINISH_GIVE_UP {
                return log(&format!(
                    "Gave up adding {left} line(s) to the transcript of {} after {}s; the notes include them.",
                    call.call_id,
                    started.elapsed().as_secs()
                ));
            }
            sleep(wait).await;
            wait = (wait * 2).min(RETRY_MAX);
        }
    }

    /// Writes the call notes and proposes the tasks. A failed step is retried with backoff until
    /// the finish give-up time; the summary is made once and kept (at most three tries, since each
    /// runs the summarizer), so a retry never posts different notes. Each proposed task carries a
    /// key from its content, so the room proposes it once however often it's sent. Proposed even
    /// when there are none: that tells the room the notes are complete (calls.unfinished).
    async fn notes(&self, call: &NotesCall, may_write: Option<u64>) -> Result<(), NotesError> {
        let started = Instant::now();
        let input = self
            .retry_step(call, started, may_write, "read the transcript", || {
                self.notes_input(call)
            })
            .await?;
        let Some((input, people)) = input else {
            return Ok(());
        };
        let mut attempt = 1;
        let summary = loop {
            match self.summarizer.summarize(&input).await {
                Ok(summary) => break summary,
                Err(e) if attempt >= SUMMARY_ATTEMPTS => return Err(NotesError::Failed(e)),
                Err(e) => {
                    log(&format!(
                        "Summarizing call {} failed (try {attempt} of {SUMMARY_ATTEMPTS}): {e}",
                        call.call_id
                    ));
                    sleep(RETRY_FIRST * attempt).await;
                    attempt += 1;
                }
            }
        };
        if !summary.dropped.is_empty() {
            log(&format!(
                "Left {} point(s) out of the notes for call {}: they cite no line of the transcript, or one it doesn't have.",
                summary.dropped.len(),
                call.call_id
            ));
        }
        let posted = json!({ "callId": call.call_id, "body": summary.notes });
        self.retry_step(call, started, may_write, "post the call notes", || async {
            self.call("calls.postNotes", posted.clone())
                .await
                .map_err(|e| e.to_string())
        })
        .await?;
        let tasks: Vec<Value> = summary
            .tasks
            .iter()
            .map(|task| {
                let owner_id = task
                    .owner
                    .as_deref()
                    .and_then(|owner| owner_for(owner, &people, |p: &Member| &p.name))
                    .map(|p| p.member_id.as_str());
                let mut proposed = json!({ "title": task.title });
                if let Some(description) = &task.description {
                    proposed["description"] = json!(description);
                }
                if let Some(owner_id) = owner_id {
                    proposed["ownerId"] = json!(owner_id);
                }
                proposed["key"] = json!(proposal_key(
                    &task.title,
                    task.description.as_deref(),
                    owner_id
                ));
                proposed
            })
            .collect();
        let proposed = json!({ "callId": call.call_id, "tasks": tasks });
        self.retry_step(call, started, may_write, "propose the tasks", || async {
            self.call("calls.propose", proposed.clone())
                .await
                .map_err(|e| e.to_string())
        })
        .await?;
        Ok(())
    }

    /// What the summarizer gets: the room's transcript plus lines it never took. `None` when
    /// nobody said anything.
    async fn notes_input(
        &self,
        call: &NotesCall,
    ) -> Result<Option<(SummaryInput, Vec<Member>)>, String> {
        let at_call = json!({ "callId": call.call_id });
        let transcript: Transcript = self
            .call("calls.transcript", at_call.clone())
            .await
            .map_err(|e| e.to_string())
            .and_then(parse)?;
        let view: CallView = self
            .call("calls.get", at_call)
            .await
            .map_err(|e| e.to_string())
            .and_then(parse)?;
        let mut lines: Vec<(String, String, u64)> = transcript
            .lines
            .into_iter()
            .map(|line| (line.speaker.name, line.text, line.at as u64))
            .collect();
        lines.extend(call.pending.iter().map(|line| {
            let speaker = view
                .everyone
                .iter()
                .find(|m| m.member_id == line.speaker_id)
                .map_or("Someone", |m| &m.name);
            (speaker.to_owned(), line.text.clone(), line.at)
        }));
        if lines.is_empty() {
            return Ok(None);
        }
        lines.sort_by_key(|&(_, _, at)| at);
        let channels: Vec<Channel> = self
            .call("channels.list", json!({}))
            .await
            .map_err(|e| e.to_string())
            .and_then(parse)?;
        // Names go to the summarizer clean: no email addresses or line breaks, whatever a member picked.
        let people: Vec<Member> = view
            .everyone
            .into_iter()
            .filter(Member::is_person)
            .map(|m| Member {
                name: safe_name(&m.name).unwrap_or_else(|| "Teammate".into()),
                ..m
            })
            .collect();
        // The rest of the team, so a name the call mentions is spelled right. The notes don't need it.
        let team: Vec<Member> = match self.call("teams.members", json!({})).await {
            Ok(team) => parse(team).unwrap_or_default(),
            Err(_) => Vec::new(),
        };
        let others: Vec<Member> = team
            .into_iter()
            .filter(|m| !people.iter().any(|p| p.member_id == m.member_id))
            .collect();
        let input = SummaryInput {
            channel: channels
                .into_iter()
                .find(|c| c.channel_id == call.channel_id)
                .map_or_else(|| "channel".into(), |c| c.name),
            people: people.iter().map(|p| p.name.clone()).collect(),
            others: person_names(&others),
            lines: lines
                .into_iter()
                .map(|(speaker, text, at)| TranscriptLine {
                    speaker: safe_name(&speaker).unwrap_or_else(|| "Teammate".into()),
                    text,
                    at,
                })
                .collect(),
            // The language speech-to-text heard most picks the notes' headings. A call taken over
            // from a crashed process has none: English.
            language: call.language.clone(),
        };
        Ok(Some((input, people)))
    }

    /// Runs `step` until it succeeds, with backoff, until the finish give-up time (counted from
    /// `started`); then fails with its last error.
    async fn retry_step<R, F: Future<Output = Result<R, String>>>(
        &self,
        call: &NotesCall,
        started: Instant,
        may_write: Option<u64>,
        what: &str,
        mut step: impl FnMut() -> F,
    ) -> Result<R, NotesError> {
        let mut wait = RETRY_FIRST;
        loop {
            if let Some(generation) = may_write {
                let lease = self.lease();
                if lease.generation != generation || !lease.valid() {
                    return Err(NotesError::LeaseLost);
                }
            }
            match step().await {
                Ok(result) => return Ok(result),
                Err(e) => {
                    if self.is_stopping() || started.elapsed() + wait > FINISH_GIVE_UP {
                        return Err(NotesError::Failed(e));
                    }
                    log(&format!(
                        "Couldn't {what} for call {}, trying again in {}s: {e}",
                        call.call_id,
                        wait.as_secs()
                    ));
                    sleep(wait).await;
                    wait = (wait * 2).min(RETRY_MAX);
                }
            }
        }
    }
}

/// An utterance's speaker, when it started, and what the transcriber made of it.
type Heard_ = (String, u64, Result<Transcription, String>);

enum Beat {
    Alive,
    Retry(Duration),
    Revoked,
}

/// One call this process is in.
struct Call {
    call_id: String,
    channel_id: String,
    /// This process's join of the call: heartbeats and the leave name it.
    participation_id: String,
    /// One per join heard, so a member on two devices isn't mixed into one stream.
    segmenters: HashMap<String, Segmenter>,
    /// Utterances waiting to be transcribed, one at a time, in order.
    queue: VecDeque<Utterance>,
    /// Heard but not yet in the room. A line leaves this list only once the room has it.
    pending: Vec<Line>,
    /// Names of the people who have been in the call, from the room's view of it.
    call_names: Vec<String>,
    /// Names of the team's other people, which people in the call may mention.
    team_names: Vec<String>,
    /// How many utterances the transcriber was sure were in each language, in the order first heard.
    languages: Vec<(String, u32)>,
}

impl Call {
    fn hear(&mut self, speaker: String, samples: Vec<i16>, at: u64, threshold: f64) {
        let segmenter = self
            .segmenters
            .entry(speaker.clone())
            .or_insert_with(|| Segmenter::new(speaker, threshold));
        self.queue.extend(segmenter.push(samples, at));
    }

    fn speaker_gone(&mut self, speaker: &str) {
        if let Some(segmenter) = self.segmenters.get_mut(speaker) {
            self.queue.extend(segmenter.flush());
        }
    }

    fn transcribed(&mut self, (speaker, at, result): Heard_) {
        let transcription = match result {
            Ok(transcription) => transcription,
            Err(e) => return log(&format!("Transcription failed: {e}")),
        };
        if let Some(language) = transcription.language {
            match self.languages.iter_mut().find(|(l, _)| *l == language) {
                Some((_, count)) => *count += 1,
                None => self.languages.push((language, 1)),
            }
        }
        if !transcription.text.is_empty() {
            // Audio is cut per join (each device separately); the line names the member.
            self.pending.push(Line {
                speaker_id: member_of(&speaker).to_owned(),
                text: transcription.text,
                at,
                key: uuid::Uuid::new_v4().to_string(),
            });
        }
    }

    /// The language most of the call has been in.
    fn language(&self) -> Option<String> {
        let mut most: Option<&(String, u32)> = None;
        for heard in &self.languages {
            if most.is_none_or(|most| heard.1 > most.1) {
                most = Some(heard);
            }
        }
        most.map(|(language, _)| language.clone())
    }

    /// The call's names (its people first, then the rest of the team) and its language so far.
    fn hints(&self) -> Hints {
        let mut names: Vec<String> = Vec::new();
        for name in self.call_names.iter().chain(&self.team_names) {
            if !names.contains(name) {
                names.push(name.clone());
            }
        }
        Hints {
            names,
            language: self.language(),
        }
    }
}

/// The next result of a watch, or `None` once it closed; never resolves without one.
async fn next_update(watch: &mut Option<LiveWatch>) -> Option<Result<Value, RoomApiError>> {
    match watch {
        Some(watch) => watch.next().await,
        None => std::future::pending().await,
    }
}

/// A task's result once it ends; never resolves without one.
async fn finished<R>(task: &mut Option<JoinHandle<R>>) -> Result<R, tokio::task::JoinError> {
    match task {
        Some(task) => task.await,
        None => std::future::pending().await,
    }
}
