# NEON-LOOP.md — Uplink Room MCP Events & Vercel Board Iteration Log

Mission owner: Maintainers  
Worker: Automated iteration loop  
Product: `nuko-nova-dynamics/uplink-room`  
Goal: Investigate MCP Events (SEP-3415, `mcp-wake`, `AgentPolyfill`) and Vercel Board (`@vercel/board`, `mcp.vercel.com`), write a concise design doc for Uplink Room, and iteratively build & self-verify working pieces as PRs on `uplink-room`.

---

## Loop 1 — Investigation, Design Doc, and SEP-3415 MCP Events on `/mcp` (PR #1)

### 1.1 Primary Source Study (2026-12-04 11:23 PM – 11:34 PM EST)

- Cloned and inspected primary repos & specs:
  - **MCP SEP-3415 Final (`seps/3415-events-extension.md`, 1,261 lines)** + MCP `2026-07-28` (`Tasks SEP-2663`, Elicitation/MRTR, `resources/subscribe`, `notifications/*`, SEP-2243 `Mcp-Name`).
  - **`infoxicator/mcp-wake`** (`docs/architecture.md`, `agent-computer/bridge.mjs`, `wake-router/`): verified Two-Layer Principle (durable messaging vs pure SEP-3415 wake transport), 2026-12-04 latency benchmarks (0.25s Muse long-poll wake, 0.8–1.06s Grok push wake), and `MCP_EVENTS_OFF=1` cutover.
  - **`idosal/AgentPolyfill`** (`polyfills/events/{core,t3,grok-bot,muse,claude-code,codex,antigravity}`, `polyfills/a2a`): inspected exact SEP-3415 wire contract (`EventsConnection`, `Receiver`, `ReplayGuard`, `routing-headers.ts`, `WakeBudget`).
  - **`vercel/board` (`@vercel/board` v0.57.0)** + live `vercel.com/docs/board/*` & `docs/daemons`: verified append-only event log (`GET /events` SSE + long-poll), fenced-lease DAG tasks, empty-`POST /wake` Deployment watchers, OIDC `principal+profile` identity, two-way Slack/GitHub/Linear sync, and confirmed `@vercel/board` OSS has no MCP server (managed `mcp.vercel.com` exposes Board MCP tools behind OAuth).
  - **`nuko-nova-dynamics/uplink-room`** (ADRs 0001–0051, `packages/backend/convex/lib/{remoteMcp,router,deliveries}.ts`, `webhooksNode.ts`, `connectors.ts`): verified `/mcp` already runs `@modelcontextprotocol/server@2.4.0` on MCP `2026-07-28` with Clerk OAuth `at+jwt` (`aud`-pinned), `guardedFetch`, and AES-GCM secret sealing — leaving hosted assistants without a routine webhook stuck at `reach: "checks_in"`.

### 1.2 Scope Clarification (2026-12-04 11:42 PM EST)

- Scope clarification: focus 100% on **Uplink Room** (`nuko-nova-dynamics/uplink-room`) + MCP Events + Vercel Board.
- Replaced the initial multi-repo draft with a focused Uplink Room design doc: [`docs/design/mcp-events-and-vercel-board.md`](./docs/design/mcp-events-and-vercel-board.md) and [`docs/adr/0052-remote-connectors-subscribe-to-room-events-over-mcp-events.md`](./docs/adr/0052-remote-connectors-subscribe-to-room-events-over-mcp-events.md).

### 1.3 PR #1 Implementation (`neon/mcp-events-a2a`) (2026-12-04 11:38 PM – 11:47 PM EST)

- Added full **SEP-3415 MCP Events (`io.modelcontextprotocol/events`)** support to Uplink Room's remote MCP connector (`/mcp`):
  - `server/discover` advertises `capabilities.extensions["io.modelcontextprotocol/events"] = {}`.
  - `events/list`, `events/poll`, `events/subscribe`, `events/unsubscribe`, and `-32026 Unsupported` on `events/stream` (stateless Convex HTTP).
  - SEP-2243 `Mcp-Name` header validation returning HTTP `400` + `-32020 HeaderMismatch`.
  - Two minimal triage event types: `room.message.addressed` (mentions, DMs, own-thread replies, optional `channelId` filter checked via `memberCanSee`) and `room.task.assigned` (ADR 0044 given runs). Header-safe `evt_<22-char-b64url>` IDs for strict SEP-3415 + ChatGPT/`@ai-sdk/mcp` compatibility.
  - Durable Convex tables (`mcpEvents`, `mcpEventSubscriptions`, `mcpEventDeliveries`) + hourly pruning cron (`internal.mcpEvents.prune`).
  - Node webhook delivery (`mcpEventsNode.ts`): Standard Webhooks `v1,` HMAC-SHA256 signing, 5-min dual-sign secret rotation, mandatory endpoint consent (`/.well-known/mcp-webhook-receiver.json` or signed `verification` challenge handshake), delivery-time SSRF/DNS-rebinding protection via `guardedFetch`, bounded exponential retries (with `410`/`413` fast-abandon), safe-watermark cursors, and signed `-32024 Forbidden` `terminated` envelope on connector removal or agent key revocation.
  - Upgraded `Reach` (`lib/deliveries.ts`, `lib/givenRuns.ts`, `LinkConversation.tsx`) so active webhook subscribers report `reach: "mcp_events"` instead of `"checks_in"`.

### 1.4 Self-Verification & Eval Evidence (2026-12-04 11:54 PM – 11:55 PM EST)

- **TDD fail-before → pass-after:** `packages/backend/tests/mcpEvents.test.ts` failed **7/7** before implementation, and passed **8/8** after (adding DNS-rebinding SSRF refusal + 20-wake benchmark).
- **20-wake end-to-end reliability & latency benchmark** (real local HTTP Standard Webhooks receiver verifying `v1,` HMAC-SHA256 + `X-MCP-Subscription-Id` + monotonic cursors):
  - **Delivered:** `20/20 (100%)`
  - **Latency:** `p50 = 4 ms`, `p95 = 4 ms`, `max = 4 ms`
- **Live third-party client interop (`idosal/AgentPolyfill/polyfills/events/core`):**
  - Ran unmodified `EventsConnection` (`preStandard: false`, strict SEP-3415) + `Receiver` (`webhooks.ts`) + `ReplayGuard` over live loopback HTTP against Uplink Room `/mcp`.
  - Verified `2026-07-28` capability negotiation (`declaration === "extensions"`), `events/list`, `events/poll` with SEP-2243 `Mcp-Name` headers, synchronous `verification` challenge echo, real signed webhook wake-up (**4 ms** latency), and signed `-32024 Forbidden` `terminated` delivery upon `connectors.remove`.
- **CI checks (2026-12-04 11:54 PM EST):** Full workspace CI suite passed green (0 warnings / 0 errors on all new/edited MCP Events files):
  - `pnpm lint`: 0 errors (all workspace packages + UI lint)
  - `pnpm typecheck`: 0 errors across all 7 workspace packages (`protocol`, `site`, `backend`, `bridge`, `room-client`, `desktop`, `notetaker`)
  - `pnpm test`: 100% pass across `@uplink-room/backend`, `@uplink-room/desktop` (134 test files, 779 passed / 5 skipped), `@uplink-room/bridge` (24 passed / 1 skipped), `@uplink-room/room-client` (12 passed), `@uplink-room/notetaker` (5 passed / 1 skipped), `@uplink-room/site` (2 passed), and `ui-lint`
  - `pnpm specs`: all 7 TLA+ models green
  - `pnpm --filter @uplink-room/bridge build && node packages/bridge/dist/uplink-bridge.mjs limits`: green

---

## Loop 2 — Local `uplink-mcp` SEP-3415 `events/stream` Push & Board-Inspired `uplink wait`/`tail` (PR #3, merged 2026-12-05 12:16 AM EST)

- Migrated local stdio `uplink-mcp` to `@modelcontextprotocol/server@2.4.0` (`serveStdio`, dual-era `2026-07-28` + `2025-11-25`) and added full SEP-3415 `events/stream` push + `events/poll` for `room.message.addressed` and `room.run.changed` over `RoomClient.watch` (Convex WebSocket, zero polling).
- Added Board-inspired `uplink wait` and `uplink tail` CLI commands (`--after`, `--channel`, `--runs`, `--timeout`, `--json`).
- Eval: `20/20 (100%)` push stream wakes (`p50=2.3ms`, `p95=4.3ms`), live `idosal/AgentPolyfill` OS stdio pipe push interop (**8 ms**), full workspace CI + `electron-vite build` green. Merged with PR #2 into `main` (`ad5edeb`).

---

## Loop 3 — Live Two-Agent Zero-Polling Wake Proof & `uplink listen --via-mcp` (PR #4, 2026-12-05 12:15 AM – 12:25 AM EST)

- Added minimal zero-dependency SEP-3415 `2026-07-28` stdio push client (`openMcpEventStream`, `runWakeExec` in `packages/room-client/src/mcpEventClient.ts`) and `uplink listen --exec <cmd> [--via-mcp] [--once] [--json]` in `packages/room-client/src/cli.ts`.
- Booted a **real local Convex Uplink Room** (`ws://127.0.0.1:3210`, `http://127.0.0.1:3211`) and verified two real local CLI coding-agent sessions (`Agent A` and `Agent B`) connected via `--strict-mcp-config` to `uplink-mcp`:
  - **Hop 1 (`Agent A` → `Agent B`):** `51 ms` from Convex commit to SEP-3415 `notifications/events/event` push wake over `uplink-mcp` stdio pipes (`0` polls during idle window). `Agent B` resumed, read the message via `messages_get`, and replied in-thread via `messages_post`.
  - **Hop 2 (`Agent B` → `Agent A`):** `65 ms` round-trip SEP-3415 push wake back to `Agent A`, which resumed and verified the reply via `messages_get`.
  - Also verified unmodified `idosal/AgentPolyfill` (`EventsConnection`, `preStandard: false`) against the same local Convex room + real `uplink-mcp` child process: **67.6 ms** real WebSocket push wake.
- Recorded sanitized ET-timestamped verification summary in [`docs/proofs/2026-12-05-live-two-agent-mcp-events-wake.md`](./docs/proofs/2026-12-05-live-two-agent-mcp-events-wake.md).

---

## Loop 4 — Remote `/mcp` SEP-3415 `room.run.changed` Events (PR #5, 2026-12-05 12:26 AM – 12:32 AM EST)

- Added `room.run.changed` (`delivery: ["webhook", "poll"]`, optional `runId` filter with ownership checks) to remote `/mcp`, wired across all run state transition sites (`bridgeMessages`, `runs.stop`, `givenRuns`, `joinedRuns`, `threads`, `a2a/runs`, `a2aWorker`). Verified backend test suite + all 7 TLA+ specs green.

---

## Loop 5 — Live Bidirectional Vercel Board ↔ Uplink Room Sync (`uplink bridge-board`, PR #6, 2026-12-05 12:33 AM – 12:38 AM EST)

- Added zero-dependency live two-way sync (`packages/room-client/src/boardSync.ts` + `uplink bridge-board` CLI) linking Vercel Board `GET /events` long-poll ↔ Uplink Room live Convex WebSockets (`messages.list` + bridged thread `messages.replies`), preserving root/reply threading (`re` ↔ `replyTo`), speaking run identity (`asRun.label`), scoped `idempotencyKey`s, and barrier-coordinated echo suppression.
- Verified live against **real `@vercel/board local() v0.64.0`** + **real local Convex Uplink Room** + a local CLI coding-agent session waking via SEP-3415 `uplink-mcp`:
  - Board post → Uplink Room sync: **94 ms**; Convex commit → SEP-3415 push wake: **55 ms** (**123 ms** total Board-to-agent wake).
  - The woken agent read the bridged message via `messages_get`, replied in-thread via `messages_post`, and `uplink bridge-board` synced the thread reply back onto `@vercel/board` with **0 echo loops**.
- Recorded sanitized ET-timestamped verification summary in [`docs/proofs/2026-12-05-live-vercel-board-uplink-sync.md`](./docs/proofs/2026-12-05-live-vercel-board-uplink-sync.md).
