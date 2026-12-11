//! The app's line to the room, shared by every screen: one client signed in as the person on this
//! computer, whose calls and live queries run off the UI thread and come back as updates to the
//! app's state. Live queries are the same `live:query` watches `uplink mcp` and `uplink wait` use.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use rune::{AppHandle, Tx};
use serde_json::{Map, Value};
use tokio::runtime::Runtime;
use tokio::task::JoinHandle;
use uplink_core::room::{RoomApiError, RoomClient};
use uplink_core::sign_in::room_credentials;

use crate::shell::Shell;

/// The room URL a desktop build ships with, as the `uplink` CLI takes it.
const BUILT_IN_URL: Option<&str> = option_env!("UPLINK_BUILT_IN_URL");

/// How long a live query waits for its first answer before calls over HTTP stand in for it.
const LIVE_GRACE: Duration = Duration::from_secs(6);

/// How often a stand-in call asks again while the live line is still quiet.
const ASK_EVERY: Duration = Duration::from_secs(4);

/// Whether any watch has had to fall back to HTTP, and whether any has since heard live; each is
/// logged once, so someone running the app from a terminal can see which line works.
static FELL_BACK: AtomicBool = AtomicBool::new(false);
static HEARD_LIVE: AtomicBool = AtomicBool::new(false);

/// What a call or a live query answers: its result, or the room's message for why not.
pub type Answer = Result<Value, String>;

#[derive(Clone)]
pub struct Room {
    client: Arc<RoomClient>,
    /// The room's site URL, as signed in to.
    url: Arc<str>,
    runtime: Arc<Runtime>,
    app: AppHandle<Shell>,
}

impl Room {
    /// Signs in with the sign-in this computer keeps for the CLI (`uplink login`, which the
    /// setup runs). `Err(None)` when there is none; `Err(Some(why))` when it can't be used.
    pub fn connect(app: AppHandle<Shell>) -> Result<Room, Option<String>> {
        let credentials = room_credentials(BUILT_IN_URL).map_err(|e| Some(e.to_string()))?;
        let (Some(url), Some(key)) = (credentials.url, credentials.key) else {
            return Err(None);
        };
        let client = RoomClient::new(&url, &key).map_err(|e| Some(e.to_string()))?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(|e| Some(e.to_string()))?;
        Ok(Room {
            client: Arc::new(client),
            url: url.as_str().into(),
            runtime: Arc::new(runtime),
            app,
        })
    }

    /// The client, for work that is more than one call, such as an upload.
    pub fn client(&self) -> Arc<RoomClient> {
        self.client.clone()
    }

    /// The deployment's Convex address, which this computer's bridge pairs with.
    pub fn deployment_url(&self) -> Result<String, String> {
        self.client.deployment_url().map_err(|e| e.to_string())
    }

    /// The room's MCP address, which hosted assistants add as a connector (`<UPLINK_URL>/mcp`, as
    /// `uplink events` takes it).
    pub fn mcp_address(&self) -> String {
        format!("{}/mcp", self.url.trim_end_matches('/'))
    }

    /// Calls a Room API function once and hands its answer to `done` on the UI thread.
    pub fn call(
        &self,
        function: &'static str,
        args: Map<String, Value>,
        done: impl FnOnce(&mut Shell, &mut Tx, Answer) + Send + 'static,
    ) {
        let (client, app) = (self.client.clone(), self.app.clone());
        self.runtime.spawn(async move {
            let answer = client.call(function, args).await.map_err(|e| e.to_string());
            app.update(move |s, tx| done(s, tx, answer));
        });
    }

    /// Like [`Room::call`], but hands `done` the room's code for why not too ("conflict",
    /// "not_found"), for an answer that changes with it.
    pub fn call_coded(
        &self,
        function: &'static str,
        args: Map<String, Value>,
        done: impl FnOnce(&mut Shell, &mut Tx, Result<Value, RoomApiError>) + Send + 'static,
    ) {
        let (client, app) = (self.client.clone(), self.app.clone());
        self.runtime.spawn(async move {
            let answer = client.call(function, args).await;
            app.update(move |s, tx| done(s, tx, answer));
        });
    }

    /// Watches a Room API query and hands `each` every new answer on the UI thread, until the
    /// returned [`Watch`] is dropped or the room ends the watch (a revoked sign-in).
    pub fn watch(
        &self,
        function: &'static str,
        args: Map<String, Value>,
        each: impl Fn(&mut Shell, &mut Tx, Answer) + Send + Sync + 'static,
    ) -> Watch {
        self.watch_with(function, args, false, each)
    }

    /// As [`Room::watch`], but while the live line is slow, also hands `each` the stand-in calls'
    /// errors (once), so a screen with nothing to show can say why. Only for a view that clears an
    /// error when a later answer arrives, so a recovered line leaves no stale warning.
    pub fn watch_saying_when_slow(
        &self,
        function: &'static str,
        args: Map<String, Value>,
        each: impl Fn(&mut Shell, &mut Tx, Answer) + Send + Sync + 'static,
    ) -> Watch {
        self.watch_with(function, args, true, each)
    }

    fn watch_with(
        &self,
        function: &'static str,
        args: Map<String, Value>,
        say_when_slow: bool,
        each: impl Fn(&mut Shell, &mut Tx, Answer) + Send + Sync + 'static,
    ) -> Watch {
        let (client, app) = (self.client.clone(), self.app.clone());
        let each = Arc::new(each);
        let task = self.runtime.spawn(async move {
            let deliver = |answer: Answer| {
                let each = each.clone();
                app.update(move |s, tx| each(s, tx, answer));
            };
            let first = async {
                let mut watch = client.watch(function, args.clone()).await?;
                let answer = watch.next().await;
                Ok::<_, RoomApiError>((watch, answer))
            };
            // Calls over HTTP stand in until the live line gives its first answer, for a
            // network that lets plain requests through but holds WebSockets.
            let fallback = asking_over_http(&client, function, &args, say_when_slow, &deliver);
            let (mut watch, answer) = match meanwhile_after(first, LIVE_GRACE, fallback).await {
                Ok(first) => first,
                Err(e) => return deliver(Err(e.to_string())),
            };
            if !HEARD_LIVE.swap(true, Ordering::Relaxed) && FELL_BACK.load(Ordering::Relaxed) {
                eprintln!("uplink-app: live updates answered after all; each watch stops asking over HTTP as it hears");
            }
            let Some(answer) = answer else { return };
            deliver(answer.map_err(|e| e.to_string()));
            while let Some(answer) = watch.next().await {
                deliver(answer.map_err(|e| e.to_string()));
            }
        });
        Watch(task)
    }

    /// Runs `work` off the UI thread and hands its result to `done` on it. Dropping the returned
    /// [`Watch`] stops the work.
    pub fn spawn<T: Send + 'static>(
        &self,
        work: impl Future<Output = T> + Send + 'static,
        done: impl FnOnce(&mut Shell, &mut Tx, T) + Send + 'static,
    ) -> Watch {
        Watch(self.start(work, done))
    }

    /// As [`Room::spawn`], for work that runs to its end whatever the view does meanwhile.
    pub fn run<T: Send + 'static>(
        &self,
        work: impl Future<Output = T> + Send + 'static,
        done: impl FnOnce(&mut Shell, &mut Tx, T) + Send + 'static,
    ) {
        // Dropping a task's handle leaves the task running.
        drop(self.start(work, done));
    }

    fn start<T: Send + 'static>(
        &self,
        work: impl Future<Output = T> + Send + 'static,
        done: impl FnOnce(&mut Shell, &mut Tx, T) + Send + 'static,
    ) -> JoinHandle<()> {
        let app = self.app.clone();
        self.runtime.spawn(async move {
            let result = work.await;
            app.update(move |s, tx| done(s, tx, result));
        })
    }

    /// Hands `done` to the UI thread once `delay` has passed, for a view that keeps time while
    /// it's open.
    pub fn after(&self, delay: Duration, done: impl FnOnce(&mut Shell, &mut Tx) + Send + 'static) {
        let app = self.app.clone();
        self.runtime.spawn(async move {
            tokio::time::sleep(delay).await;
            app.update(done);
        });
    }
}

/// A live query, or work started with [`Room::spawn`], in progress; dropping it ends the watch and
/// its connection, or stops the work.
pub struct Watch(JoinHandle<()>);

impl Drop for Watch {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Awaits `first`. If it hasn't finished within `grace`, runs `meanwhile` beside it until it
/// does; `first`'s result is what this returns.
async fn meanwhile_after<T>(first: impl Future<Output = T>, grace: Duration, meanwhile: impl Future<Output = ()>) -> T {
    tokio::pin!(first);
    tokio::select! {
        done = &mut first => return done,
        () = tokio::time::sleep(grace) => {}
    }
    tokio::select! {
        biased;
        done = &mut first => done,
        () = meanwhile => first.await,
    }
}

/// Asks the room for `function` over HTTP every [`ASK_EVERY`], handing on each answer that
/// differs from the last. Errors go on only when `say_errors`, and only before any answer, once.
async fn asking_over_http(
    client: &RoomClient,
    function: &'static str,
    args: &Map<String, Value>,
    say_errors: bool,
    deliver: &impl Fn(Answer),
) {
    if !FELL_BACK.swap(true, Ordering::Relaxed) {
        eprintln!(
            "uplink-app: live updates from {} haven't answered in {}s; asking over HTTP every {}s meanwhile",
            client.deployment_url().unwrap_or_default(),
            LIVE_GRACE.as_secs(),
            ASK_EVERY.as_secs(),
        );
    }
    let (mut last, mut said) = (None, false);
    loop {
        match client.call(function, args.clone()).await {
            Ok(value) if last.as_ref() != Some(&value) => {
                last = Some(value.clone());
                deliver(Ok(value));
            }
            Ok(_) => {}
            Err(e) => {
                eprintln!("uplink-app: {function} over HTTP: {e}");
                if say_errors && last.is_none() && !said {
                    said = true;
                    deliver(Err(e.to_string()));
                }
            }
        }
        tokio::time::sleep(ASK_EVERY).await;
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::time::Duration;

    use tokio::time::sleep;

    use super::meanwhile_after;

    #[tokio::test]
    async fn a_quick_first_answer_needs_no_stand_in() {
        let ran = Cell::new(false);
        let answer = meanwhile_after(async { 3 }, Duration::from_millis(50), async { ran.set(true) }).await;
        assert_eq!((answer, ran.get()), (3, false));
    }

    #[tokio::test]
    async fn a_slow_first_answer_has_a_stand_in_until_it_comes() {
        let asked = Cell::new(0);
        let slow = async {
            sleep(Duration::from_millis(150)).await;
            7
        };
        let stand_in = async {
            loop {
                asked.set(asked.get() + 1);
                sleep(Duration::from_millis(20)).await;
            }
        };
        let answer = meanwhile_after(slow, Duration::from_millis(30), stand_in).await;
        assert_eq!(answer, 7);
        assert!(asked.get() >= 3, "asked {} times", asked.get());
        // The stand-in stops with the first answer.
        let then = asked.get();
        sleep(Duration::from_millis(60)).await;
        assert_eq!(asked.get(), then);
    }
}
