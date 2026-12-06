# Live Verification: `--after-message` Anchored Wake & `--tasks --ready` DAG Unblock Wake

Verified on **2026-12-05 (3:53 AM EST)** on stacked feature branch `neon/local-mcp-task-events` (commit `8b0484d`, pending merge via PR #19 and PR #22) against a live local anonymous Convex Uplink Room backend (`ws://127.0.0.1:3210`, `http://127.0.0.1:3211`) running the real spawned `uplink` CLI and `uplink-mcp` stdio server with **no mocks and no polling**.

*(Per `AGENTS.md`, personal machine identifiers, member/session IDs, secrets, and verbatim message transcripts are omitted; only protocol stages, aggregate timings, and reproduction steps are recorded below.)*

## Scenarios Verified (Miami Time / ET)

| Time (ET) | Command | Observed Wire Behavior | Latency |
| --- | --- | --- | --- |
| `03:53:02 AM EST` | `uplink wait --channel <ch> --after-message <anchorId> --json` | Resolved `<anchorId>` via `messages.get` and caught a reply posted **before** `uplink wait` started (eliminating post-then-wait races, matching Vercel Board's `vb wait --after <msgId>`). | **192 ms** (cold process start + anchor resolve + immediate replay) |
| `03:53:03 AM EST` | `uplink listen --via-mcp --channel <ch> --after-message <anchorId> --once --exec ...` | Resolved `<anchorId>` before opening SEP-3415 `events/stream` through `uplink-mcp` stdio and woke `--exec` immediately upon a live `@mention` posted in `#general`. | **85 ms** (post → SEP-3415 stdio push → wake) |
| `03:53:04 AM EST` | `uplink wait --tasks --ready --json` | Watched `tasks.board` live over Convex WebSocket while Task B depended on Task A (`needs: [A]`); closing Task A immediately unblocked Task B (`ready: true`) and woke `uplink wait`. | **83 ms** (prereq close → WS DAG unblock wake) |
| `03:53:05 AM EST` | `uplink listen --via-mcp --tasks --ready --once --exec ...` | Subscribed to `room.task.changed` (`readyOnly: true`) over SEP-3415 `events/stream` via `uplink-mcp`; closing Task C's prerequisite pushed `room.task.changed` over stdio and woke `--exec`. | **76 ms** (prereq close → SEP-3415 stdio push → wake) |

## Reproducing Locally

1. Check out the stacked feature branch `neon/local-mcp-task-events` (PR #22, stacked on PR #19 `neon/wait-after-message`; or `main` once PR #19 and PR #22 are merged).
2. Boot local anonymous Convex in `packages/backend`: `CONVEX_AGENT_MODE=anonymous npx convex dev`.
3. Run the automated suites added by PR #19 and PR #22 covering `--after-message` anchoring (`resolveAfterMessageAnchor`) and `room.task.changed` / `--tasks --ready` (including channel-scoped `ready` authority and sibling DAG unblocking):
   ```bash
   pnpm --filter @uplink-room/room-client test -- test/afterMessage.test.ts test/taskEvents.test.ts
   ```
