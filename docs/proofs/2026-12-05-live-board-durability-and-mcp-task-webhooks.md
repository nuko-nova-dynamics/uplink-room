# Live Verification: Durable `bridge-board --state-file` Restarts & Remote `/mcp` `room.task.changed` DAG Webhooks

Verified on **2026-12-05 (5:58 AM – 5:59 AM EST)** against a live local anonymous Convex Uplink Room backend (`ws://127.0.0.1:3210`, `http://127.0.0.1:3211`) and a live disk-backed `@vercel/board` v0.64.0 SQLite server (`local({ dbPath })`) with **no mocks and no polling**.

*(Per `AGENTS.md`, personal machine identifiers, member/session IDs, secrets, and verbatim message transcripts are omitted; only protocol stages, aggregate timings, and reproduction steps are recorded below. Features verified here live on pending feature branches PR #29, PR #30, and PR #31 rather than `main` until merged.)*

## Components Under Test (Pending Branches)

1. **Uplink Room backend (`neon/remote-mcp-task-events`, commit `2a2258e`, PR #29 stacked on PR #26):** Local anonymous Convex deployment (`convex@1.49.0`) with remote `/mcp` SEP-3415 `room.task.changed` (`projectId`, `readyOnly`, paginated background DAG readiness cascade) and Standard Webhooks HMAC signing.
2. **Vercel Board sync bridge (`neon/board-sync-state-persistence`, commit `ebd6978`, PR #30 stacked on PR #25):** Spawned `uplink bridge-board --state-file` connecting live Convex WebSocket + HTTP to disk-backed `@vercel/board` v0.64.0 (`local({ dbPath })`).
3. **First-party SEP-3415 webhook receiver CLI (`neon/cli-webhook-receiver`, commit `044697e`, PR #31 stacked on PR #27):** Spawned `uplink webhook-receiver --well-known --state-file --exec` verifying `webhook-signature` (HMAC-SHA256) and persisting replay deduplication atomically across restarts.

## Proof 1: `uplink bridge-board --state-file` SIGTERM & Offline Catch-Up

### Protocol Timeline (Miami Time / ET)

| Time (ET) | Stage | Observed Wire Behavior |
| --- | --- | --- |
| `05:58:56.337 AM EST` | `board.sqlite_ready` | `@vercel/board v0.64.0 local({ dbPath })` listening on loopback with on-disk SQLite database. |
| `05:58:56.682 AM EST` | `bridge.session1_ready` | Spawned `uplink bridge-board --state-file` baselined 1 pre-bridge historical Room message and went live. |
| `05:58:56.904 AM EST` | `bridge.session1_synced` | Bridged 1 Board root → Room and 1 Room root → Board bidirectionally with zero echo loops. |
| `05:58:56.917 AM EST` | `bridge.session1_sigterm` | Sent OS `SIGTERM`; bridge flushed `state-file` atomically (`persistedRecords: 2`, `baselineIds: 1`) and exited cleanly in **13 ms**. |
| `05:58:59.588 AM EST` | `offline_window` | While the bridge process was stopped: posted **55** top-level Room messages (>50 live watch window), 1 thread reply under offline message #01, 1 offline Room edit on the pre-restart Room root, 1 offline Room reaction (`🚀`) on the pre-restart Board root, plus 1 offline Board edit, 1 offline Board thread reply under the pre-restart Room root, and 1 new offline Board post. |
| `05:59:01.220 AM EST` | `bridge.session2_verified` | Respawned `uplink bridge-board --state-file`; caught up all **55** paginated offline Room messages in exact chronological order (`01` → `55`), threaded the offline reply under message #01 on Board, applied both offline edits and the offline reaction, and synced all 3 offline Board actions into Room in **1,157 ms** with **0 duplicates**, **0 historical leaks**, and **0 sync errors**. |

## Proof 2: Remote `/mcp` `room.task.changed` (`readyOnly` DAG Cascade) ↔ `uplink webhook-receiver`

### Protocol Timeline (Miami Time / ET)

| Time (ET) | Stage | Observed Wire Behavior |
| --- | --- | --- |
| `05:59:01.383 AM EST` | `receiver.ready` | Spawned `uplink webhook-receiver --well-known --state-file --exec` with an auto-generated `whsec_` secret; `GET /.well-known/mcp-webhook-receiver.json` returned the active hook path (`HTTP 200`). |
| `05:59:01.693 AM EST` | `mcp.subscribe_challenge` | Remote `POST /mcp` (`events/subscribe`, `room.task.changed`, `{ projectId, readyOnly: true }`) completed the live Standard Webhooks HMAC-signed verification challenge against the spawned receiver in **185 ms**. |
| `05:59:01.765 AM EST` | `dag.step1_ready_wake` | Created a 2-step DAG (`build` unblocked, `deploy` needing `build`); `build` (`change: "created"`, `ready: true`) delivered a verified HMAC webhook and woke `--exec` in **65 ms**. Blocked `deploy` and a subsequent cosmetic title edit on `build` produced **0** spurious wakes (`readyOnly` filter). |
| `05:59:02.348 AM EST` | `dag.step2_cascade_wake` | Completed a run on `build` (`runs.start` → `runs.report("done")`) and closed `build` via `tasks.keepRun`; Convex's scheduled paginated cascade (`internal.mcpEvents.cascadeReadyDependents`) emitted `deploy` (`change: "ready"`, `ready: true`) and woke `--exec` over Standard Webhooks HTTP in **63 ms**. |
| `05:59:02.683 AM EST` | `receiver.replay_restart` | Sent `SIGTERM` to `uplink webhook-receiver` (`persistedWebhookIds: 2` saved atomically to `--state-file`), restarted with the same `--state-file`, and replayed a previously accepted signed `webhook-id` → returned `HTTP 200` duplicate with **0** duplicate `--exec` runs (`totalExecWakes: 2`). |

## Aggregate Metrics

- **`bridge-board` `SIGTERM` atomic state flush:** `13 ms`
- **`bridge-board` restart + 55-message paginated offline Room + Board catch-up:** `1,157 ms` (`0` duplicates, `0` pre-bridge leaks, `0` errors)
- **Remote `/mcp` `events/subscribe` live HMAC verification challenge:** `185 ms`
- **DAG initial unblocked task → `uplink webhook-receiver --exec` wake:** `65 ms`
- **DAG prerequisite close (`tasks.keepRun`) → background cascade → `uplink webhook-receiver --exec` wake:** `63 ms`
- **Duplicate `--exec` runs on signed replay after receiver restart:** `0`

## Reproducing Locally

1. Run the automated suites on the corresponding feature branches (or `main` once PR #29, PR #30, and PR #31 are merged):
   ```bash
   # PR #29 (remote /mcp room.task.changed + DAG cascade + ADR 0016/0049 enforcement)
   pnpm --filter @uplink-room/backend exec vitest run tests/mcpTaskEvents.test.ts tests/mcpEvents.test.ts

   # PR #30 (durable bridge-board --state-file persistence, WAL crash recovery, and paginated catch-up)
   pnpm --filter @uplink-room/room-client exec vitest run test/boardSyncState.test.ts test/boardSync.test.ts

   # PR #31 (uplink webhook-receiver CLI, replay state persistence, and --exec cancellation)
   pnpm --filter @uplink-room/room-client exec vitest run test/webhookReceiverCli.test.ts test/mcpWebhookReceiver.test.ts
   ```
2. For full live loopback execution, start local anonymous Convex in `packages/backend` (`CONVEX_AGENT_MODE=anonymous npx convex dev`) with `A2A_ALLOW_INSECURE_PEERS=1`, `A2A_CREDENTIALS_KEY`, and a local OIDC JWKS issuer (`CLERK_JWT_ISSUER_DOMAIN`), then launch `@vercel/board` (`local({ dbPath })`), `uplink bridge-board --state-file`, and `uplink webhook-receiver --well-known --state-file --exec`.
