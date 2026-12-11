//! The app's line to the room, shared by every screen: one client signed in as the person on this
//! computer, whose calls and live queries run off the UI thread and come back as updates to the
//! app's state. Live queries are the same `live:query` watches `uplink mcp` and `uplink wait` use.

use std::sync::Arc;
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

/// How long a live query may take to give its first answer before the view says why it has none.
const FIRST_ANSWER: Duration = Duration::from_secs(30);

/// What a live query hands its view when the room gives no first answer in time.
pub const NO_ANSWER: &str = "Couldn't reach the room: it didn't answer in 30 seconds.";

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
        let (client, app) = (self.client.clone(), self.app.clone());
        let each = Arc::new(each);
        let task = self.runtime.spawn(async move {
            // The room's first answer, within FIRST_ANSWER: a connection that never opens would
            // otherwise show as loading for good. After the problem, Try again watches anew.
            let first = tokio::time::timeout(FIRST_ANSWER, async {
                let mut watch = client.watch(function, args).await?;
                let answer = watch.next().await;
                Ok::<_, RoomApiError>((watch, answer))
            });
            let mut watch = match first.await {
                Ok(Ok((watch, Some(answer)))) => {
                    let each = each.clone();
                    app.update(move |s, tx| each(s, tx, answer.map_err(|e| e.to_string())));
                    watch
                }
                Ok(Ok((_, None))) => return,
                Ok(Err(e)) => {
                    app.update(move |s, tx| each(s, tx, Err(e.to_string())));
                    return;
                }
                Err(_) => {
                    app.update(move |s, tx| each(s, tx, Err(NO_ANSWER.to_owned())));
                    return;
                }
            };
            while let Some(answer) = watch.next().await {
                let each = each.clone();
                app.update(move |s, tx| each(s, tx, answer.map_err(|e| e.to_string())));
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
