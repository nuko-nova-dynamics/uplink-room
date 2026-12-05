# Live Wire Proof #6: Multi-Stream `--state-file` v2, Bidirectional Board Task Edit Sync, and Shared-Receiver Remote MCP Multiplexing

- **Recorded:** 2026-12-05, 09:00:10–09:00:18 AM EST (`America/New_York`)
- **Commits verified live (detached worktrees, zero mocks, zero polling):**
  - **PR #47 (`neon/multi-stream-state-file` @ `6804992`):** Durable multi-stream `--state-file` (schema v2) for `uplink wait`, `tail`, and `listen [--via-mcp]`.
  - **PR #48 (`neon/board-task-edit-sync` @ `2e51cd2`):** Bidirectional task title & description edit sync in `uplink bridge-board --tasks` over real `@vercel/board` `POST /messages/:id/edit` + HTTP `403` non-author thread fallback.
  - **PR #49 (`neon/cli-remote-events-unsubscribe` @ `4267f4c`):** Multi-event shared-receiver `uplink events subscribe <eventNames...>` and live `uplink events unsubscribe`.
- **Live infrastructure:**
  - Local anonymous Convex backend (`ws://127.0.0.1:3210`, HTTP site `http://127.0.0.1:3211`, real `/mcp` SEP-3415 endpoint, real WebSockets, real paired runner machine).
  - Real `@vercel/board` v0.64.0 SQLite server (`local({ dir })`) served over real HTTP.
  - Real spawned `uplink` CLI processes (`packages/room-client/src/cli.ts`).

---

## Proof A — PR #47 (`6804992`): Multi-Stream `--state-file` v2

Exercised `uplink wait --event messages,runs --state-file <path>` and `uplink listen --event messages,runs --state-file <path> --fail-on-exec-error --once` over real Convex WebSockets:

1. **Turn 1 concurrent baseline persistence (`423 ms`):**
   - Started `uplink wait --event messages,runs --channel <ch> --after addr:0 --state-file <path>` with a pre-existing mention on `messages` and an active run on `runs`.
   - Woke immediately on the existing mention while establishing and saving a non-null durable baseline cursor for the sibling `room.run.changed` stream in schema v2.
2. **Offline dual-stream catch-up (`1936 ms` across 2 zero-flag turns):**
   - While no CLI process was running, stopped the live run (`api.runs.stop`) and posted a second mention.
   - Ran `uplink wait --event messages,runs --channel <ch> --state-file <path>` twice with zero manual `--after` flags: drained both offline events (`room.message.addressed` and `room.run.changed`) with zero loss and zero duplicates.
3. **Cross-agent state guard:**
   - Re-running with a second agent key against the same `--state-file` was rejected pre-flight with a `member=` scope mismatch error (exit non-zero).
4. **Atomic `--fail-on-exec-error` recovery (`288 ms`):**
   - `uplink listen --event messages,runs --state-file <path> --fail-on-exec-error --once` with an `--exec` command exiting `7` preserved cursors and `seenEventIds` untouched.
   - Re-running with a succeeding `--exec` re-delivered and acknowledged the exact missed mention cleanly.

---

## Proof B — PR #48 (`2e51cd2`): Bidirectional Task Title & Description Edit Sync

Exercised `uplink --json bridge-board --tasks --state-file <path>` connecting live Convex to real `@vercel/board` v0.64.0 SQLite:

1. **Room → Board real `POST /messages/:id/edit` (`71 ms`):**
   - Created a Room task (`Deploy Service v1`), waited for bridge creation on Board, then edited title and description via `api.tasks.update` (`Deploy Service v2` / `Updated plan + canary checks`).
   - Bridge updated the Board task card in place via `POST /messages/:id/edit` with exact text `"Deploy Service v2\n\nUpdated plan + canary checks"` — zero provenance footer leaked, zero echo back to Room.
   - *Note:* Running this live wire proof against real SQLite `@vercel/board` caught that PR #48's initial implementation called `PATCH /messages/:id` instead of `@vercel/board`'s real `POST /messages/:id/edit` route; fixed in `2e51cd2` before recording this proof.
2. **Board → Room edit preserving live status footer (`104 ms`):**
   - Alice created a Board task (`Audit Auth v1`), Worker claimed it (`POST /tasks/:id/claim`, appending `Board status: claimed by Worker` in Room), and Alice edited the Board card via `POST /messages/:id/edit` (`Audit Auth v2`).
   - Bridge updated the Room task's title and description while preserving `Board status: claimed by Worker` untouched, with zero echo back to Board.
3. **Room → Board HTTP `403` non-author fallback (`63 ms`):**
   - Editing Alice's Board-origin task in Room triggered `@vercel/board`'s real HTTP `403` (`only the author can edit a message`) and cleanly posted the fallback thread reply (`Uplink Room task updated: **Audit Auth v2.1**`).
4. **Clean shutdown:** `0` stderr errors.

---

## Proof C — PR #49 (`4267f4c`): Multi-Event Shared-Receiver Remote Subscribe & Live Unsubscribe

Exercised `uplink events subscribe room.message.addressed room.run.changed` and `uplink events unsubscribe` against real local Convex `/mcp` (`http://127.0.0.1:3211/mcp`):

1. **Single shared Standard Webhooks HTTP receiver:**
   - Spawned `uplink --json events subscribe room.message.addressed room.run.changed --host 127.0.0.2 --path /hooks --arg room.run.changed='{"runId":"..."}' --max-events 2 --exec ...`.
   - Passed live Convex HMAC verification challenges for both events on **one** shared HTTP server (`port 44587`, distinct paths `/hooks/1` and `/hooks/2` with independent 32-byte `whsec_` signing secrets).
2. **Live signed webhook deliveries & sequential `--exec`:**
   - Posted `<@connectorMemberId>` mention → signed `room.message.addressed` webhook delivered and executed in **`97 ms`**.
   - Called `api.runs.stop` on the connector's run → signed `room.run.changed` webhook delivered and executed in **`139 ms`**.
   - Process exited `0` after `--max-events 2`, unsubscribing both remote subscriptions cleanly with `0` stderr errors.
3. **Live `uplink --json events unsubscribe`:**
   - Opened a standalone remote subscription and removed it via `uplink --json events unsubscribe room.message.addressed --callback-url <url>`.
   - Real Convex `/mcp` returned `resultType: "complete"`, exit `0`.

---

## Sanitized Timeline (America/New_York)

```text
[09:00:10.048 AM EST] oidc.ready {"port":44149}
[09:00:12.718 AM EST] convex.ready {"url":"http://127.0.0.1:3210","siteUrl":"http://127.0.0.1:3211"}
[09:00:13.057 AM EST] room.bootstrapped {"channelName":"general","agentName":"StateAgent1"}
[09:00:16.393 AM EST] proofA.multi_state_v2_verified {"turn1WithRunBaselineMs":423,"offlineDrainBothMs":1936,"memberMismatchRejected":true,"failOnExecErrorRetryMs":288}
[09:00:17.334 AM EST] proofB.task_edit_sync_verified {"roomToBoardPatchMs":71,"boardToRoomEditMs":104,"statusFooterPreserved":true,"nonAuthor403FallbackMs":63,"stderrErrors":0}
[09:00:18.543 AM EST] proofC.remote_multiplex_and_unsubscribe_verified {"sharedPort":44587,"paths":["/hooks/1","/hooks/2"],"remoteMentionWebhookMs":97,"remoteRunWebhookMs":139,"cliUnsubscribeResultType":"complete","stderrErrors":0}
```
