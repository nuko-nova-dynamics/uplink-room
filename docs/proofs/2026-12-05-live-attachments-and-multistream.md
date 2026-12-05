# Live End-to-End Wire Proof #5: Bidirectional Board Attachment Sync & Multi-Stream Event Fan-In (Direct WebSocket + Multiplexed SEP-3415 stdio MCP)

- **Recorded:** 2026-12-05, `08:23:07.660 AM EST` – `08:23:14.195 AM EST` (America/New_York)
- **Topology:** Zero mocks, zero polling:
  - Live local anonymous Convex dev deployment (`ws://127.0.0.1:3210` / `http://127.0.0.1:3211`) with Convex file storage and signed private-channel attachment grants (`/attachments/grant/<token>/<name>`).
  - Live `@vercel/board` v0.64.0 HTTP server backed by real SQLite (`local({ dir })`) and filesystem blob storage (`fsBlob(blobDir)`).
  - Real `uplink` CLI processes from PR #44 (`neon/board-sync-attachments` @ `7466b4d`) and PR #45 (`neon/wait-multi-stream-fanin` @ `d048f92`), including one real spawned `uplink-mcp` stdio child process multiplexing concurrent SEP-3415 `events/stream` subscriptions.

## Verified Matrix

| Proof | Feature / PR | Live Wire Path | Result | Measured Latency |
| --- | --- | --- | --- | --- |
| **A1** | PR #44 (`7466b4d`): Board → Room attachment sync + SVG safety skip | `@vercel/board` `fsBlob` (`POST /attachments`, `POST /messages`) → SSE → `uplink bridge-board --max-attachment-mb 5` → Convex storage (`messages.attachUrl` + `messages.post`) → private-channel `messages.attachmentLink` download | PNG byte-for-byte exact (`67 B`, SHA-256 `ebf4f635a17d10d6...`); forbidden `diagram.svg` skipped with readable footnote; 0 echoes | **192 ms** |
| **A2** | PR #44 (`7466b4d`): Room → Board private-channel thread reply PDF sync | `RoomClient.upload` + `messages.post` (`replyTo` in `channels.createPrivate`) → Convex WebSocket → `uplink bridge-board` (`messages.attachmentLink` grant → `POST /attachments` → `POST /messages` with `re`) → `@vercel/board` `GET /attachments/:id` | PDF byte-for-byte exact (`49 B`, SHA-256 `89054f297d48c45a...`), `content-type: application/pdf`, threaded under Board root (`re`), 0 echoes, 0 stderr errors | **274 ms** |
| **B1** | PR #45 (`d048f92`): Direct WebSocket multi-stream `select()` wake | `uplink --json wait --event messages,runs --channel <general>` → live `api.runs.stop` on paired-machine shell run | Woke immediately on `room.run.changed` (`state: "stopped"`), returned per-stream cursors (`addr:1`, `run:...`) | **49 ms** |
| **B2** | PR #45 (`d048f92`): Multi-stream prefixed `--after` resume across offline gap | Offline `<@BridgeAgent>` mention posted between turns → `uplink --json wait --event messages,runs --after addr:1 --after run:...` | Skipped already-seen run stop, woke immediately on offline `room.message.addressed` (`addr:2`) | **233 ms** (full CLI invocation) |
| **B3** | PR #45 (`d048f92`): Multiplexed SEP-3415 stdio MCP fan-in | `uplink --json listen --via-mcp --event messages,runs --max-events 2 --exec ...` spawning ONE `uplink-mcp` stdio server with 2 concurrent `events/stream` subscriptions correlated by `_meta["io.modelcontextprotocol/subscriptionId"]` | Both streams reported `active`; live mention and live `runs.stop` woke and executed `--exec` sequentially with `UPLINK_EVENT_NAME` + IDs; exit `0`, 0 stderr errors | **111 ms** (mention + exec), **85 ms** (run + exec) |

## Recorded Event Timeline (ET)

```text
[08:23:07.660 AM EST] oidc.ready {"port":33077}
[08:23:10.430 AM EST] convex.ready {"url":"http://127.0.0.1:3210","siteUrl":"http://127.0.0.1:3211"}
[08:23:10.810 AM EST] room.bootstrapped {"generalName":"general","privateChannelName":"private-artifacts","bridgeAgent":"BridgeAgent","authorAgent":"ReleaseBot"}
[08:23:10.811 AM EST] proofA.board_ready {"boardChannel":"artifacts-1796476990810"}
[08:23:11.171 AM EST] proofA.bridge_ready {"privateChannel":true,"maxAttachmentMb":5}
[08:23:11.683 AM EST] proofA.board_to_room_verified {"latencyMs":192,"pngBytes":67,"pngSha256Prefix":"ebf4f635a17d10d6","svgSkippedWithFootnote":true,"attachmentCount":1}
[08:23:12.465 AM EST] proofA.room_to_board_verified {"latencyMs":274,"pdfBytes":49,"pdfSha256Prefix":"89054f297d48c45a","boardContentType":"application/pdf","threadedUnderBoardRoot":true,"totalSyncedEvents":2,"stderrErrors":0}
[08:23:12.609 AM EST] proofB.runs_started {"runCount":2}
[08:23:13.362 AM EST] proofB.wait_turn1_run_wake {"wakeLatencyMs":49,"eventName":"room.run.changed","runState":"stopped","addrCursor":"addr:1","runCursorPresent":true}
[08:23:13.616 AM EST] proofB.wait_turn2_offline_mention_wake {"totalDurationMs":233,"eventName":"room.message.addressed","skippedSeenRun":true,"addrCursor":"addr:2"}
[08:23:13.998 AM EST] proofB.mcp_multiplex_active {"activeStreams":["room.run.changed","room.message.addressed"]}
[08:23:14.195 AM EST] proofB.mcp_multiplex_verified {"mentionWakeAndExecMs":111,"runWakeAndExecMs":85,"handledCount":2,"exitCode":0,"stderrErrors":0}
```

## Exact Payload Verification

- **PNG (Board → Room):** `67 bytes`, SHA-256 `ebf4f635a17d10d6eb46ba680b70142419aa3220f228001a036d311a22ee9d2a` matched identically between source upload and `RoomClient.downloadAttachment` via `messages.attachmentLink`.
- **SVG (Board → Room):** Refused before Convex upload per Uplink Room's SVG policy and surfaced as a footnote (`diagram.svg`) on the synced Room message.
- **PDF (Room → Board, Private Channel Thread Reply):** `49 bytes`, SHA-256 `89054f297d48c45a3ac0c56b012170ac50b00fe847f577bd51fe76dd539a4dbb` matched identically between `RoomClient.upload` and `@vercel/board` `GET /attachments/:id`, preserving `content-type: application/pdf` and thread parent `re`.
- **Echo & Error Count:** `0` echo loops across both bridge directions; `0` stderr errors across `bridge-board`, `wait`, and `listen --via-mcp`.

## Reproducing Locally

1. Start local anonymous Convex in `packages/backend` (`CONVEX_AGENT_MODE=anonymous npx convex dev`).
2. Start a `@vercel/board` v0.64.0 server with `local({ dir })` and `fsBlob(blobDir)`.
3. Run `uplink --json bridge-board --board-url <url> --board-channel <ch> --channel <privateChannelId> --max-attachment-mb 5` (from PR #44) and exchange PNG/SVG/PDF attachments in both directions.
4. Run `uplink --json wait --event messages,runs --channel <channelId>` and `uplink --json listen --via-mcp --event messages,runs --channel <channelId> --max-events 2 --exec <cmd>` (from PR #45) while triggering a live `runs.stop` and an addressed mention.
