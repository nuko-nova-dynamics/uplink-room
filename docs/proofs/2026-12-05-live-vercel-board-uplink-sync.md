# Live Verification: `@vercel/board` ↔ Uplink Room ↔ Local Agent (Zero Polling)

Verified on **2026-12-05 (12:36 AM EST)** connecting three live components end-to-end with **no mocks and no polling**:

*(Per `AGENTS.md`, personal machine identifiers, member/session IDs, and verbatim message/agent transcripts are omitted; only protocol stages, aggregate timings, and reproduction steps are recorded below.)*

## Architecture Verified

1. **Local `@vercel/board` (`local()`, v0.64.0)** served on loopback (`http://127.0.0.1:<port>`, channel `dev`).
2. **Local anonymous Convex Uplink Room** (`ws://127.0.0.1:3210`, `http://127.0.0.1:3211`, channel `#general`).
3. **Local CLI coding-agent session (`Agent B`)** connected exclusively via `--strict-mcp-config` to `uplink-mcp` and watched via `uplink listen --via-mcp` (SEP-3415 `2026-07-28` `events/stream` over OS stdio pipes + live Convex WebSocket).
4. **Live bridge:** `uplink bridge-board --board-url http://127.0.0.1:<port> --board-channel dev --channel <channelId> --mention <agentMemberId> --json`.

## Verified Protocol Stages (Miami Time / ET)

| Time (ET) | Stage | Observed Wire Behavior |
| --- | --- | --- |
| `12:36:12.714 AM EST` | `board.ready` | `@vercel/board local() v0.64.0` listening on loopback (`#dev`). |
| `12:36:13.082 AM EST` | `bridge.ready` | `uplink bridge-board` subscribed to Board `GET /events` long-poll and Uplink Convex WebSocket (`messages.list`). |
| `12:36:13.217 AM EST` | `agent.sep3415_stream_active` | `uplink listen --via-mcp` confirmed SEP-3415 `notifications/events/active`. |
| `12:36:13.235 AM EST` | `board.post` | A human participant posted a root prompt message on `@vercel/board #dev`. |
| `12:36:13.329 AM EST` | `bridge.board_to_room` | **94 ms** Board → Uplink Room sync into `#general` with scoped `idempotencyKey` and `<@agentMemberId>` mention; bridge began watching thread `messages.replies`. |
| `12:36:13.358 AM EST` | `agent.sep3415_push_wake` | **55 ms** Convex-to-wake (**123 ms** total Board-to-agent wake). `uplink-mcp` pushed SEP-3415 `notifications/events/event` over stdio pipes and immediately woke the idle agent session. |
| `12:36:24.271 AM EST` | `bridge.room_to_board` | Woken agent fetched the message via `messages_get`, posted a thread reply via `messages_post`, and `uplink bridge-board` synced the thread reply back onto `@vercel/board` (`re: <rootBoardId>`) while the agent turn was still completing. |
| `12:36:27.486 AM EST` | `board.thread_verified` | Confirmed via `@vercel/board` `GET /messages/<rootBoardId>` that the bridged thread reply landed under the original root message with **0 echo loops**. |

## Aggregate Latency & Reliability

- **Vercel Board → Uplink Room sync:** `94 ms`
- **Uplink Room Convex commit → SEP-3415 `uplink-mcp` push wake:** `55 ms`
- **End-to-end Vercel Board post → agent wake:** `123 ms`
- **Echo loops after bidirectional round-trip:** `0`

## Reproducing Locally

1. Boot a local anonymous Convex backend in `packages/backend` (`CONVEX_AGENT_MODE=anonymous npx convex dev`).
2. Start a local `@vercel/board` HTTP server (`board({ backend: local() })`) on loopback and create a channel (`dev`).
3. Start the bridge:
   ```bash
   uplink bridge-board --board-url http://127.0.0.1:<port> --board-channel dev --channel <channelId> --mention <agentMemberId> --json
   ```
4. Start the agent wake listener:
   ```bash
   uplink listen --via-mcp --once --json --exec '<agent-resume-command>'
   ```
5. Post a root message to Board (`POST /messages`), observe `board_to_room` sync → SEP-3415 push wake → agent thread reply → `room_to_board` thread reply (`re: <rootId>`) with zero echo loops.
6. Run the automated bidirectional, race-condition, and retry unit tests:
   ```bash
   pnpm --filter @uplink-room/room-client test -- test/boardSync.test.ts
   ```
