# Live Wire Proof: Native Board Task Completion on Room Close & Durable Stateful Event Streams

**Recorded:** December 5, 2026, 07:49:51 AM – 07:49:59 AM EST (America/New_York)  
**Environment:** Real local anonymous Convex backend (`ws://127.0.0.1:3210` / `http://127.0.0.1:3211`), real `@vercel/board` v0.64.0 SQLite server (`local({ dir })`), real loopback OIDC/JWKS issuer, and real child CLI processes — **zero mocks, zero polling**.

## Verified Branches & Commits

| Proof | Feature | PR / Branch | Commit Verified |
| :--- | :--- | :--- | :--- |
| **A** | Native Room task close (`tasks.keepRun`) -> `@vercel/board` `POST /tasks/:id/claim` + `POST /tasks/:id/complete` with DAG edge preservation & automatic dependent readiness | PR #41 (`neon/board-task-room-close-completes-board`) | `734acd4` |
| **B** | Durable `--state-file` persistence shared across `uplink events subscribe` restarts and `uplink events poll --all` against remote `/mcp` | PR #39 (`neon/cli-remote-events-state-file`) | `b193f5f` |
| **C** | Durable `--state-file` persistence for `uplink wait` and `uplink listen --fail-on-exec-error` with member-bound scope and `--after-message` channel scoping | PR #42 (`neon/cli-local-wait-state-file`) | `6e51f8d` (plus `d08bc8a` pre-stream deadline guard) |

---

## Proof A — Native Room Task Close Completes `@vercel/board` Prerequisite & Unblocks Dependent (PR #41)

**Setup:**
- Started a live local Convex dev server (`ws://127.0.0.1:3210`, `http://127.0.0.1:3211`) and a real `@vercel/board` v0.64.0 SQLite HTTP server (`local({ dir })`).
- Spawned real `uplink --json bridge-board --tasks --state-file <path>` connecting the team's `#general` channel and task board to the SQLite Board channel.
- Created a 2-node Uplink Room task DAG (`Build release artifact` -> `Deploy release artifact` with `needs: [prereq]`), paired a live test runner, and started a real run on the prerequisite task.

**Live Execution & Observed Wire Results:**

| Timestamp (ET) | Stage | Observed Result |
| :--- | :--- | :--- |
| `07:49:54.927 AM EST` | `proofA.board_sqlite_ready` | Real `@vercel/board` v0.64.0 SQLite HTTP server online; bridge ready and synced 2-node DAG (`bPrereq` = `ready`, `bDep` = `waiting` with `needs: [bPrereq]`). |
| `07:49:55.888 AM EST` | `proofA.verified` | Closing the prerequisite via native `tasks.keepRun` propagated to `@vercel/board` in **216 ms** via `POST /tasks/:id/claim` + `POST /tasks/:id/complete`: |

- **Prerequisite on `@vercel/board`:** transitioned natively to `state: "completed"`, `result: "Closed in Uplink Room"` (no fallback status comment).
- **Dependent on `@vercel/board`:** transitioned automatically from `state: "waiting"` -> `state: "ready"` while preserving `needs: [bPrereq]` (historical DAG edge intact).
- **Live Board worker claim:** a separate Board worker actor immediately claimed the readied dependent via `POST /tasks/claim` (`workerClaimedDependent: true`).
- **Crash-safe persistence:** clean `SIGTERM` flushed `tasks.claimKey` (32-byte base64url HMAC claim token key) and closed state into `--state-file` with **0 stderr errors**.

---

## Proof B — Shared Durable `--state-file` Across `uplink events subscribe` & `uplink events poll` on Live `/mcp` (PR #39)

**Setup:**
- Discovered live `/mcp` (`http://127.0.0.1:3211/mcp`) with a loopback OAuth JWT (`eventsSupported: true`) and approved the connector with `room.read` + `messages.post` scopes.
- Reused a single `--state-file` across three sequential CLI invocations (`subscribe` -> offline gap -> `subscribe` -> offline gap -> `poll`).

**Live Execution & Observed Wire Results (`07:49:57.428 AM EST`):**

| Step | Command / Action | Measured Latency | Observed Outcome |
| :--- | :--- | :--- | :--- |
| **Run 1** | `uplink --json events subscribe room.message.addressed --host 127.0.0.2 --state-file <file> --once --exec ...` | **138 ms** wake | Completed Standard Webhooks HMAC challenge, woke on live mention #1, flushed stdout and ran `--exec`, persisted cursor + `seenEventIds`, and unsubscribed cleanly (`exit 0`). |
| **Offline Gap 1** | Posted mentions #2 and #3 while no subscriber process was running | — | Buffered durably in Convex event log (`ev1:2`, `ev1:3`). |
| **Run 2** | `uplink --json events subscribe room.message.addressed --host 127.0.0.2 --state-file <file> --max-events 2 --exec ...` | **375 ms** replay | Auto-resumed from `--state-file`, received both offline mentions #2 and #3 over signed HMAC webhook replay with **0 duplicates** of #1, persisted state, and exited cleanly (`exit 0`). |
| **Offline Gap 2** | Posted mention #4 while offline | — | Buffered at `ev1:4`. |
| **Run 3** | `uplink --json events poll room.message.addressed --state-file <file> --all` | **240 ms** | Shared the **same `--state-file`**, returned strictly `[mention #4]` (**0 duplicates** of #1–#3), and advanced disk state to `cursor: "ev1:4"` with `seenEventIdsCount: 4`. |

---

## Proof C — Local `uplink wait` / `uplink listen` Durable `--state-file`, Member Scope, `--fail-on-exec-error`, and `--after-message` Channel Scope (PR #42)

**Setup:**
- Against the live Convex WebSocket (`ws://127.0.0.1:3210`) and HTTP API (`http://127.0.0.1:3211`), tested `uplink wait --state-file` and `uplink listen --state-file` across two separate agent keys (`LiveAgent1`, `LiveAgent2`) and two channels (`#general`, `#ops`).

**Live Execution & Observed Wire Results (`07:49:59.885 AM EST`):**

| Check | Scenario | Measured Latency | Observed Outcome |
| :--- | :--- | :--- | :--- |
| **C1 — Baseline & Offline Catch-up** | `wait --channel <general> --state-file <file> --timeout 200ms` -> offline mention #1 -> `wait --channel <general> --state-file <file>` | **277 ms** | Timeout persisted baseline cursor and authenticated `scope.memberId`; next turn resumed automatically and delivered offline mention #1 immediately. |
| **C2 — Member-Bound Scope Guard** | Second agent key (`LiveAgent2`) invokes `wait --channel <general> --state-file <file>` | — | Rejected non-zero with `member=` mismatch error without reusing `LiveAgent1`'s cursor or modifying the state file. |
| **C3 — `--fail-on-exec-error` Safety** | Offline mention #2 -> `listen --state-file <file> --fail-on-exec-error --exec 'node -e "process.exit(2)"'` -> retry with succeeding `listen --state-file <file> --once --exec ...` | **280 ms** retry | Failing `--exec` exited non-zero and left persisted cursor unchanged (`execErrorPreservedCursor: true`); retry immediately re-delivered mention #2 and advanced cursor. |
| **C4 — `--after-message` Channel Persistence** | `wait --after-message <opsAnchor> --state-file <anchorFile>` (without `--channel`) -> bare `wait --state-file <anchorFile>` -> offline mentions in `#general` + `#ops` -> `wait --channel <opsId> --state-file <anchorFile>` | — | Initial run saved `scope.channelId = <opsId>`; bare resume without `--channel` was rejected (`bareAnchorResumeRejected: true`); resuming with `--channel <opsId>` ignored `#general` noise and delivered strictly the `#ops` reply. |

---

## Summary

- **Proof A (PR #41):** 216 ms native Room close -> Board `/claim` + `/complete`, DAG edge preserved, Board worker claimed unblocked dependent, `claimKey` persisted, 0 stderr errors.
- **Proof B (PR #39):** 138 ms live HMAC push wake, 375 ms 2-event offline replay across restart, 240 ms shared-file `events poll --all`, 4/4 events delivered, 0 duplicates.
- **Proof C (PR #42):** 277 ms offline `wait --state-file` catch-up, member-bound credential-switch rejection verified, `--fail-on-exec-error` preserved cursor across 280 ms retry, `--after-message` channel scope enforced across turns.
