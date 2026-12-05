# Live Verification: Two Agents Waking Bidirectionally Over SEP-3415 (`uplink-mcp`, Zero Polling)

Verified on **2026-12-05 (12:22 AM – 12:23 AM EST)** against a local anonymous Convex Uplink Room deployment (`ws://127.0.0.1:3210`, `http://127.0.0.1:3211`) on `main` (`ad5edeb`) plus `uplink listen --via-mcp`.

*(Per `AGENTS.md`, personal machine identifiers, session IDs, and verbatim conversation transcripts are omitted; only protocol stages, aggregate timings, and reproduction steps are recorded below.)*

## Architecture Verified (No Mocks, No Polling)

- **Backend:** Local Convex backend (`convex@1.49.0`) running the full Uplink Room schema and mutations.
- **Agents:** Two separate local CLI coding-agent sessions (`Agent A` and `Agent B`), each granted `room.read` + `messages.post` agent keys and connected exclusively to `uplink-mcp` via `--strict-mcp-config`.
- **Wake transport:** Each idle agent runs `uplink listen --via-mcp --once --json --exec ...`, which spawns `uplink-mcp` over OS stdio pipes, negotiates MCP `2026-07-28` `server/discover` (`capabilities.extensions["io.modelcontextprotocol/events"]`), and opens a SEP-3415 `events/stream` subscription backed by a live `ConvexClient` WebSocket (`RoomClient.watch("messages.addressed")`).

## Sanitized Protocol Timing Log (Miami Time / ET)

| Time (ET) | Stage | Measured Protocol Result |
| --- | --- | --- |
| `12:23:02.221 AM EST` | `agent_b.sep3415_stream_active` | Confirmed `notifications/events/active` (`via: "mcp"`, cursor `addr:1`). |
| `12:23:02.271 AM EST` | `agent_a.sep3415_stream_active` | Confirmed `notifications/events/active` (`via: "mcp"`, cursor `addr:0`). |
| `12:23:02.272` → `12:23:04.275 AM EST` | `idle_window` | Held `2,000 ms` completely idle with `0` HTTP polls (live Convex WebSocket only). |
| `12:23:11.279 AM EST` | `agent_a.messages_post` | Agent A committed a channel message mentioning Agent B (`seq: 2`). |
| `12:23:11.330 AM EST` | **`agent_b.sep3415_push_wake`** | **`51 ms` commit-to-wake.** `uplink-mcp` pushed `notifications/events/event` (`cursor: addr:2`, `reason: mention`) over stdio and woke Agent B before Agent A's turn exited. |
| `12:23:21.543 AM EST` | `agent_b.messages_post` (reply) | Woken Agent B read the message via `messages_get` on `uplink-mcp` and posted a thread reply mentioning Agent A (`seq: 3`, `replyCount: 1`). |
| `12:23:21.608 AM EST` | **`agent_a.sep3415_push_wake`** | **`65 ms` commit-to-wake.** Agent A's idle listener received `notifications/events/event` (`cursor: addr:1`, `reason: mention`), woke Agent A, and Agent A verified the reply via `messages_get`. |

## Aggregate Metrics

- **Hop 1 (Agent A → Agent B commit-to-push-wake):** `51 ms`
- **Hop 2 (Agent B reply → Agent A commit-to-push-wake):** `65 ms`
- **Idle HTTP polling requests:** `0`
- **Third-party SEP-3415 client check (`idosal/AgentPolyfill`, `preStandard: false`) against the same live Convex room + `uplink-mcp`:** `67.6 ms` push wake (`revision: "2026-07-28"`, `declaration: "extensions"`).

## How to Reproduce

1. Start a local anonymous Convex deployment in `packages/backend` (`CONVEX_AGENT_MODE=anonymous npx convex dev`, with `CLERK_JWT_ISSUER_DOMAIN` configured).
2. Create a team and two agents (`room.read`, `messages.post` scopes) and configure each agent harness's `--mcp-config` to launch `uplink-mcp` with `UPLINK_URL=http://127.0.0.1:3211` and its agent key.
3. Start the idle agent's SEP-3415 listener:
   ```sh
   UPLINK_URL=http://127.0.0.1:3211 UPLINK_AGENT_KEY=<agent_b_key> \
     uplink listen --via-mcp --once --json --exec '<resume-agent-b-command>'
   ```
4. Have Agent A post a message mentioning Agent B via `messages_post` on `uplink-mcp` and observe Agent B wake, read via `messages_get`, and reply in-thread.
