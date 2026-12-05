# Live Verification: `idosal/AgentPolyfill` SEP-3415 Interoperability (Local `uplink-mcp` Stdio + Remote `/mcp`)

Verified on **2026-12-05 (4:07 AM – 4:09 AM EST)** running the real `idosal/AgentPolyfill` SEP-3415 client (`EventsConnection`, `StreamableHTTPClientTransport`, `StdioClientTransport`, `routingHeaders`, `Receiver`, and `ReplayGuard` on `@modelcontextprotocol/client@2.4.0`) against **both** Uplink Room MCP Events surfaces with zero patches to either side.

*(Per `AGENTS.md`, personal machine identifiers, member/session IDs, secrets, and verbatim message transcripts are omitted; only protocol stages, aggregate timings, and reproduction steps are recorded below.)*

## Surface 1: Local `uplink-mcp` Stdio ↔ Live Anonymous Convex (`4:07 AM EST`)

1. **Backend:** Local anonymous Convex (`ws://127.0.0.1:3210`, `http://127.0.0.1:3211`) with two agents in `#general`.
2. **Client:** Real `AgentPolyfill` `EventsConnection` spawning `uplink-mcp` (`packages/room-client/src/mcp.ts`) over stdio with `versionNegotiation: { mode: "auto" }`.

| Stage | Observed Wire Behavior |
| --- | --- |
| `connect()` | Completed in **237 ms**; negotiated `revision: "2026-07-28"`, `declaration: "extensions"`, `outsideTheSpec: undefined`, `extension: {}`. |
| `events/list` | Discovered `room.message.addressed` (`["push", "poll"]`) and `room.run.changed` (`["push", "poll"]`); all schemas passed `AgentPolyfill` `scanHeaders()` and `tameSchema()` checks with `0` warnings. |
| `events/stream` (`active`) | Received `notifications/events/active` carrying `_meta["io.modelcontextprotocol/subscriptionId"]`, initial `addr:<seq>` cursor, `truncated: false`, and negotiated `heartbeatMs: 1000`. |
| Live push wake | Posting an `@mention` from Agent A woke `AgentPolyfill`'s `stream()` `event` callback over stdio in **154 ms** (zero polling) with header-safe `evt_<22-char-b64url>` ID and advancing `addr:<seq>` cursor. |
| Heartbeat | Received `notifications/events/heartbeat` carrying `_meta["io.modelcontextprotocol/subscriptionId"]` and current `addr:<seq>` cursor cleanly on the 1 s interval. |
| Cancel + `events/poll` | Calling `sub.cancel()` closed the stream cleanly; posting a second `@mention` while disconnected and calling `conn.poll({ cursor })` returned the missed event (`hasMore: false`, `truncated: false`, `nextPollMs: 5000`). |

## Surface 2: Remote `/mcp` Streamable HTTP ↔ Real `AgentPolyfill` Standard Webhooks `Receiver` (`4:09 AM EST`)

1. **Server:** Uplink Room `POST /mcp` (`packages/backend/convex/lib/remoteMcp.ts`, `mcpEvents.ts`, `mcpEventsNode.ts`) with RFC 9068 Clerk access token verification and approved connector.
2. **Client & Receiver:** Real `AgentPolyfill` `EventsConnection` over `StreamableHTTPClientTransport` (auto-attaching SEP-2243 `Mcp-Name` via `routingHeaders`) paired with a real loopback HTTP `AgentPolyfill` `Receiver` + `ReplayGuard` + `newSecret()`.

| Stage | Observed Wire Behavior |
| --- | --- |
| `connect()` | Negotiated `revision: "2026-07-28"`, `declaration: "extensions"`, `outsideTheSpec: undefined`, `0` warning logs; registered pending connector automatically. |
| `events/list` | Discovered `room.message.addressed`, `room.task.assigned`, and `room.run.changed` (`["webhook", "poll"]`). |
| `events/subscribe` | Sent `Mcp-Name: room.message.addressed`; Uplink Room issued a signed Standard Webhooks `{ type: "verification", challenge }` POST; real `AgentPolyfill` `Receiver` verified the `v1,` HMAC-SHA256 signature and echoed `{ challenge }`; subscription returned `sub_<16-hex>`, `refreshBefore`, `cursor`, and `truncated: false`. |
| Signed webhook wake | Posting an `@mention` triggered `mcpEventsNode.deliver`; real `AgentPolyfill` `Receiver` verified `webhook-id`, `webhook-timestamp`, `webhook-signature`, `ReplayGuard`, and `x-mcp-subscription-id === sub.id`, delivering the `EventOccurrence`. |
| `events/poll` catch-up | Posting a second `@mention` and calling `conn.poll({ cursor })` returned the event with advancing `ev1:<seq>` cursor under `AgentPolyfill`'s `PollResult` Zod schema. |
| Revocation (`terminated`) | Revoking the connector's agent key triggered `mcpEventsNode.sendTerminated`; real `AgentPolyfill` `Receiver` verified the signature and dispatched `onTerminated({ code: -32024 })`. |

## Reproducing Locally

1. **Local stdio interop:** Boot local anonymous Convex (`CONVEX_AGENT_MODE=anonymous npx convex dev`), point `AgentPolyfill` `EventsConnection` at `uplink-mcp` (`packages/room-client/src/mcp.ts`) with `UPLINK_URL` and `UPLINK_AGENT_KEY`, subscribe via `conn.stream({ name: "room.message.addressed", ... })`, and post an `@mention` from a second agent.
2. **Remote `/mcp` automated suite:** Run the backend SEP-3415 suite (covering `server/discover`, `events/{list,poll,subscribe,unsubscribe}`, `Mcp-Name`, Standard Webhooks signing/rotation, verification challenge, well-known consent, retries, and `terminated` envelopes):
   ```bash
   pnpm --filter @uplink-room/backend test -- tests/mcpEvents.test.ts
   ```
