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

/// How long a live query waits for its first answer before saying it can't reach the room.
const SLOW_TO_HEAR: Duration = Duration::from_secs(15);

/// What a live query says when the room hasn't answered it in [`SLOW_TO_HEAR`]: the calls got
/// through, so it's the live line that's blocked, most often by a firewall, VPN or network filter.
pub const UNREACHABLE: &str = "Can't reach the room's live updates. Uplink Room keeps trying. If this \
    stays, a firewall, VPN or network filter on this computer may be blocking it.";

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
        self.watch_with(function, args, None, each)
    }

    /// As [`Room::watch`], but if the first answer hasn't come in [`SLOW_TO_HEAR`], hands `each`
    /// an [`UNREACHABLE`] error once and keeps waiting. Only for a view that clears an error when
    /// a later answer arrives, so a recovered line leaves no stale warning.
    pub fn watch_saying_when_slow(
        &self,
        function: &'static str,
        args: Map<String, Value>,
        each: impl Fn(&mut Shell, &mut Tx, Answer) + Send + Sync + 'static,
    ) -> Watch {
        self.watch_with(function, args, Some(SLOW_TO_HEAR), each)
    }

    fn watch_with(
        &self,
        function: &'static str,
        args: Map<String, Value>,
        slow: Option<Duration>,
        each: impl Fn(&mut Shell, &mut Tx, Answer) + Send + Sync + 'static,
    ) -> Watch {
        let (client, app) = (self.client.clone(), self.app.clone());
        let each = Arc::new(each);
        let task = self.runtime.spawn(async move {
            let mut deadline = slow.map(|slow| tokio::time::Instant::now() + slow);
            let late = || {
                let each = each.clone();
                app.update(move |s, tx| each(s, tx, Err(UNREACHABLE.into())));
            };
            let mut watch = match patiently(client.watch(function, args), &mut deadline, &late).await {
                Ok(watch) => watch,
                Err(e) => {
                    let each = each.clone();
                    app.update(move |s, tx| each(s, tx, Err(e.to_string())));
                    return;
                }
            };
            while let Some(answer) = patiently(watch.next(), &mut deadline, &late).await {
                deadline = None;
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

/// Awaits `work`. If `deadline` comes first, calls `late` once, clears `deadline`, and keeps
/// awaiting.
async fn patiently<T>(
    work: impl Future<Output = T>,
    deadline: &mut Option<tokio::time::Instant>,
    late: impl FnOnce(),
) -> T {
    tokio::pin!(work);
    if let Some(at) = *deadline {
        tokio::select! {
            done = &mut work => return done,
            () = tokio::time::sleep_until(at) => {
                *deadline = None;
                late();
            }
        }
    }
    work.await
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::time::Duration;

    use tokio::time::{sleep, Instant};

    use super::patiently;

    #[tokio::test]
    async fn a_slow_answer_says_so_once_and_still_arrives() {
        let told = Cell::new(0);
        let mut deadline = Some(Instant::now() + Duration::from_millis(20));
        let late = || told.set(told.get() + 1);
        let slow = async {
            sleep(Duration::from_millis(80)).await;
            7
        };
        let answer = patiently(slow, &mut deadline, &late).await;
        assert_eq!(answer, 7);
        assert_eq!(told.get(), 1);
        assert!(deadline.is_none());
        // Once said, later waits stay quiet however long they take.
        patiently(sleep(Duration::from_millis(40)), &mut deadline, &late).await;
        assert_eq!(told.get(), 1);
    }

    #[tokio::test]
    async fn a_quick_answer_says_nothing() {
        let told = Cell::new(0);
        let mut deadline = Some(Instant::now() + Duration::from_secs(5));
        let answer = patiently(async { 3 }, &mut deadline, || told.set(1)).await;
        assert_eq!((answer, told.get()), (3, 0));
        assert!(deadline.is_some());
    }
}
