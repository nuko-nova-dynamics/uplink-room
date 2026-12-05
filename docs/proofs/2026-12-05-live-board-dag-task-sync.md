# Live Verification: `@vercel/board` ↔ Uplink Room Bidirectional DAG Task Sync (`--tasks`)

Verified on **2026-12-05 (3:05 AM EST)** connecting a live `@vercel/board` server (`local()`, v0.64.0) and a live local anonymous Convex Uplink Room backend through the real spawned `uplink bridge-board --tasks --json` CLI process with **no mocks and no polling**.

*(Per `AGENTS.md`, personal machine identifiers, member/session IDs, and verbatim message/agent transcripts are omitted; only protocol stages, aggregate timings, and reproduction steps are recorded below.)*

## Architecture Verified

1. **Local `@vercel/board` (`local({ memory: true })`, v0.64.0)** served on loopback (`http://127.0.0.1:<port>`), exposing `POST /tasks`, `POST /tasks/:id/claim`, `POST /tasks/:id/complete`, `POST /tasks/:id/needs`, `GET /messages/:id`, `GET /posts/:id`, `GET /tasks`, and `GET /events`.
2. **Local anonymous Convex Uplink Room** (`ws://127.0.0.1:3210`, `http://127.0.0.1:3211`) watched live over WebSocket (`RoomClient.watch("tasks.board")`) with an agent key holding `room.read`, `messages.post`, and `work.manage`.
3. **Real spawned CLI bridge:** `uplink bridge-board --board-url http://127.0.0.1:<port> --board-channel <channel> --channel <channelId> --tasks --json` (stopped with `SIGINT` and restarted mid-run to verify restart recovery).

## Verified Protocol Stages (Miami Time / ET)

| Time (ET) | Stage | Observed Wire Behavior |
| --- | --- | --- |
| `03:05:35.332 AM EST` | `board.ready` | `@vercel/board local() v0.64.0` listening on loopback. |
| `03:05:35.636 AM EST` | `bridge1.ready` | `uplink bridge-board --tasks` connected to Board `GET /events` long-poll (`boardCursor=0`) and Uplink Convex WebSocket (`tasks.board` + `messages.list`). |
| `03:05:35.737 AM EST` | `bridge1.board_to_room` (`created`) | Board task `#2` (`ready`) imported into Convex `tasks.create` with scoped `idempotencyKey`. |
| `03:05:35.863 AM EST` | `bridge1.board_to_room` (`created`) | Dependent Board task `#4` (`waiting`, `needs: ["#2"]`) imported into Convex with real DAG edge `needs: [<uT1>]` (**226 ms** total for 2-task DAG). |
| `03:05:36.020 AM EST` | `bridge1.board_to_room` (`claimed`) | Claiming `#2` on `@vercel/board` updated `<uT1>` description footer (`Board status: claimed ...`). |
| `03:05:36.106 AM EST` | `bridge1.board_to_room` (`completed`) | Completing `#2` on `@vercel/board` updated `<uT1>` description footer (`Board status: completed ...`). |
| `03:05:36.193 AM EST` | `bridge1.board_to_room` (`needs_changed`) | **272 ms** from Board completion: bridge automatically released `<uT2>`'s satisfied Room dependency (`needs: []`) while holding the inbound barrier continuously, producing **0 spurious `room_to_board` echoes**. |
| `03:05:36.291 AM EST` | `bridge1.board_to_room` (`ready`) | `@vercel/board` emitted automatic `task.ready` for `#4`, synced to `<uT2>` description footer (**370 ms** from completion). |
| `03:05:36.433 AM EST` | `bridge1.room_to_board` (`created`) | Creating a 2-task DAG (`<uT3>` → `<uT4>`) in Convex pushed `#10` (`ready`) and `#12` (`waiting`, `needs: ["#10"]`) to `@vercel/board` via idempotent `POST /tasks` (**143 ms** total over live Convex WebSocket). |
| `03:05:36.566 AM EST` | `bridge1.room_to_board` (`needs_changed`) | Updating `<uT4>.needs` to `[<uT3>, <uT2>]` in Convex propagated `POST /tasks/12/needs` (`needs: ["10", "4"]`) to `@vercel/board` in **75 ms** with **0 reverse echoes**. |
| `03:05:36.877 AM EST` | `bridge2.ready` | Killed `bridge1` (`SIGINT`) and launched fresh `bridge2` (`uplink bridge-board --tasks`); startup restored both Board-origin provenance markers and Room-origin `GET /posts/:clientId` mappings (`boardCursor=14`). |
| `03:05:36.981 AM EST` | `bridge2.board_to_room` (`claimed`) | Claiming Room-origin task `#10` on `@vercel/board` with **zero Room mutations** synced `Board status: claimed` back to `<uT3>` in Convex in **104 ms**. |
| `03:05:37.389 AM EST` | `final_audit` | Verified `4/4` tasks on `@vercel/board`, `4/4` added tasks in Convex, `0` duplicate tasks, `0` spurious echoes, and `0` errors across both bridge lifetimes. |

## Aggregate Latency & Reliability

- **Board → Room 2-task DAG creation:** `226 ms`
- **Board `complete` → Room dependent `needs` release:** `272 ms` (`0` spurious `room_to_board` echoes)
- **Room → Board 2-task DAG creation (live Convex WebSocket):** `143 ms`
- **Room `tasks.update` (`needs`) → Board `POST /tasks/:id/needs`:** `75 ms`
- **Post-restart Room-origin task Board `claim` → Room footer sync:** `104 ms`
- **Duplicates / echo loops / errors across restart:** `0 / 0 / 0`

## Reproducing Locally

1. Boot a local anonymous Convex backend in `packages/backend` (`CONVEX_AGENT_MODE=anonymous npx convex dev`) with an agent key scoped to `room.read`, `messages.post`, and `work.manage`.
2. Start a local `@vercel/board` HTTP server (`board({ backend: local({ memory: true }) })`) on loopback with `["read", "post", "label", "manage"]` access.
3. Run the live bridge:
   ```bash
   uplink bridge-board --board-url http://127.0.0.1:<port> --board-channel work --channel <channelId> --tasks --json
   ```
4. Create dependent tasks on both sides, complete a Board prerequisite, update `needs` in Uplink Room, restart `uplink bridge-board --tasks`, and claim a Room-originated task on Board to observe full bidirectional DAG sync and restart restoration.
5. Run the automated bidirectional DAG, retry, restart, reopen, and cycle-reconciliation suite:
   ```bash
   pnpm --filter @uplink-room/room-client test -- test/boardTaskSync.test.ts
   ```
