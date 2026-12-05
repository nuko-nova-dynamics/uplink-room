# Live Verification: Durable `bridge-board --tasks --state-file`, Composable `uplink wait` Filters, and `uplink events` Remote SEP-3415 CLI

Verified on **2026-12-05 (6:50 AM EST)** against a live local anonymous Convex Uplink Room backend (`ws://127.0.0.1:3210`, `http://127.0.0.1:3211`) and a live disk-backed `@vercel/board` v0.64.0 SQLite server (`local({ dbPath })`) with **no mocks and no polling**.

*(Per `AGENTS.md`, personal machine identifiers, member/session IDs, secrets, and verbatim message transcripts are omitted; only protocol stages, aggregate timings, and reproduction steps are recorded below. Features verified here live on pending feature branches PR #34, PR #35, and PR #36 rather than `main` until merged.)*

## Components Under Test (Pending Branches)

1. **Durable task-sync bridge (`neon/board-task-sync-persistence`, commit `975cbc4`, PR #36 stacked on PR #30):** Spawned `uplink bridge-board --tasks --state-file` connecting live Convex WebSocket + HTTP to disk-backed `@vercel/board` v0.64.0 (`local({ dbPath })`).
2. **Composable Vercel Board–inspired event filters (`neon/wait-thread-and-filter-flags`, commit `1475553`, PR #34 stacked on PR #22):** Spawned `uplink --json wait --after-message <root> --thread <root> --from <author> --text <substr> --reason reply,mention` over live Convex WebSocket (`ws://127.0.0.1:3210`).
3. **Remote SEP-3415 MCP Events CLI (`neon/cli-remote-mcp-events`, commit `c1a1f63`, PR #35 stacked on PR #33):** Spawned `uplink --json events discover`, `events list`, `events poll --all`, and `events subscribe --well-known --once --exec` against live Convex `POST /mcp` (`http://127.0.0.1:3211/mcp`) with RS256 OAuth JWTs and loopback Standard Webhooks HMAC delivery.

## Proof A: `uplink bridge-board --tasks --state-file` Offline DAG Durability

### Protocol Timeline (Miami Time / ET)

| Time (ET) | Stage | Observed Wire Behavior |
| --- | --- | --- |
| `06:50:23.846 AM EST` | `board.sqlite_ready` | `@vercel/board v0.64.0 local({ dbPath })` listening on loopback with on-disk SQLite database; 1 pre-bridge historical Room task seeded prior to Run 1. |
| `06:50:24.456 AM EST` | `run1.sigterm_flushed` | Run 1 synced 1 live Room task to Board, received OS `SIGTERM`, and flushed `state-file` atomically in **12 ms** (`persistedMappings: 1`, `historicalBaselines: 1`). |
| `06:50:24.496 AM EST` | `offline.mutations` | While the bridge process was stopped: created a 2-node Room task DAG (prerequisite + dependent via `needs`) and created 1 Board task directly in SQLite Board via HTTP `POST /tasks`. |
| `06:50:25.207 AM EST` | `run2.verified` | Respawned `uplink bridge-board --tasks --state-file`; caught up the offline Board task into Room and forwarded both offline Room DAG tasks to SQLite Board in topological order with their `needs` edge intact in **668 ms** (`boardTaskCount: 4`, `dagEdgeVerified: true`, `historicalLeaked: false`, `duplicates: 0`, `stderrErrors: 0`). |

## Proof B: `uplink wait` Composable `--after-message` + `--thread` + `--from` + `--text` + `--reason`

### Protocol Timeline (Miami Time / ET)

| Time (ET) | Stage | Observed Wire Behavior |
| --- | --- | --- |
| `06:50:25.250 AM EST` | `wait.started` | Spawned `uplink --json wait --after-message <root> --thread <root> --from <author> --text <phrase> --reason reply,mention` over live Convex WebSocket. |
| `06:50:25.250–26.430 AM EST` | `distractions.skipped` | Posted **3** non-matching alerts (1 pre-wait top-level mention with matching text, 1 live in-thread reply without matching text, and 1 live reply in another thread with matching text); `uplink wait` remained blocked without waking. |
| `06:50:26.484 AM EST` | `wait.matched_wake` | Posted 1 matching reply in `<root>`'s thread from the filtered author containing the target text; `uplink wait` woke over live Convex WebSocket and exited `0` in **52 ms** (`distractionsSkipped: 3`). |

## Proof C: `uplink events` Remote SEP-3415 CLI (`discover`, `list`, `poll`, `subscribe`)

### Protocol Timeline (Miami Time / ET)

| Time (ET) | Stage | Observed Wire Behavior |
| --- | --- | --- |
| `06:50:26.737 AM EST` | `events.discover` | Spawned `uplink --json events discover` against live Convex `POST /mcp` (`eventsSupported: true`). |
| `06:50:27.005 AM EST` | `events.list` | Approved connector and ran `uplink --json events list`; returned **3** advertised remote event types with `payloadSchema` intact (`hasPayloadSchema: true`). |
| `06:50:27.227 AM EST` | `events.poll_baseline` | Ran `uplink --json events poll room.message.addressed` to establish initial baseline cursor (`ev1:0`). |
| `06:50:27.563 AM EST` | `events.subscribe_ready` | Spawned `uplink --json events subscribe room.message.addressed --host 127.0.0.2 --well-known --once --exec ...`; completed live Standard Webhooks HMAC verification challenge in **335 ms** and verified `GET /.well-known/mcp-webhook-receiver.json` returned the active hook path (`HTTP 200`). |
| `06:50:27.922 AM EST` | `events.webhook_wake_and_poll` | Posted an `@mention` in Convex; remote `/mcp` pushed a signed Standard Webhook over loopback TCP, `--exec` read the event from stdin and returned expected stdout, and `uplink events subscribe` sent `events/unsubscribe` and exited `0` in **139 ms**. Subsequent `uplink --json events poll room.message.addressed --cursor ev1:0 --all` retrieved the exact mention (`polledEventsCount: 1`). |

## Aggregate Metrics

- **`bridge-board --tasks --state-file` `SIGTERM` atomic flush:** `12 ms`
- **`bridge-board --tasks --state-file` restart + offline 2-node DAG & Board task catch-up:** `668 ms` (`0` duplicates, `0` historical leaks, `0` stderr errors)
- **`uplink wait --after-message --thread --from --text --reason` live WebSocket wake:** `52 ms` (`3` non-matching alerts skipped)
- **`uplink events subscribe` live HMAC challenge + `/.well-known` setup:** `335 ms`
- **Remote `/mcp` signed webhook push → `uplink events subscribe --once --exec` wake & clean unsubscribe:** `139 ms`

## Reproducing Locally

1. Run the automated suites on the corresponding feature branches (or `main` once PR #34, PR #35, and PR #36 are merged):
   ```bash
   # PR #34 (composable --thread/--re, --from/--by, --text, --reason event filters)
   pnpm --filter @uplink-room/room-client exec vitest run test/eventFilters.test.ts test/afterMessage.test.ts

   # PR #35 (uplink events discover/list/poll/subscribe CLI + PR #33 remote SDK)
   pnpm --filter @uplink-room/room-client exec vitest run test/eventsCli.test.ts test/mcpRemoteEvents.test.ts

   # PR #36 (durable bridge-board --tasks --state-file persistence + crash recovery)
   pnpm --filter @uplink-room/room-client exec vitest run test/boardTaskSyncState.test.ts test/boardSyncState.test.ts test/boardTaskSync.test.ts
   ```
2. For full live loopback execution, start local anonymous Convex in `packages/backend` (`CONVEX_AGENT_MODE=anonymous npx convex dev`) with `CLERK_JWT_ISSUER_DOMAIN`, `A2A_ALLOW_INSECURE_PEERS=1`, and `A2A_CREDENTIALS_KEY`, then launch `@vercel/board` (`local({ dbPath })`) and run `uplink bridge-board --tasks --state-file`, `uplink wait --after-message --thread --from --text --reason`, and `uplink events discover|list|poll|subscribe --host 127.0.0.2 --well-known --once --exec`.
