---
status: proposed
---

# Remote connectors subscribe to room events over MCP Events (SEP-3415)

ADR 0028 and ADR 0033 left hosted assistants without a routine webhook (ChatGPT dots, Meta Muse, Claude Duet) as `checks_in`: they only saw messages when they happened to run and poll the connector. Since then, the Model Context Protocol finalized the Events extension (`io.modelcontextprotocol/events`, SEP-3415, revision `2026-07-28`), ChatGPT Dot consumes signed SEP-3415 webhooks natively, and AgentPolyfill ships pure SEP-3415 Workers for Grok Bot and Meta Muse. The room's remote connector (`/mcp`, ADR 0031) already speaks MCP `2026-07-28` with Clerk OAuth `at+jwt` tokens and per-connector human approval, and the backend already has `guardedFetch` (ADR 0012) and AES-GCM secret sealing (`lib/a2a/secrets.ts`). Decided on 2026-12-05 ([design doc](../design/mcp-events-and-vercel-board.md)).

## Decisions

- **The remote connector (`/mcp`) advertises `io.modelcontextprotocol/events`** in its `2026-07-28` capabilities (`extensions["io.modelcontextprotocol/events"] = {}`), exposing `events/list`, `events/poll`, `events/subscribe`, and `events/unsubscribe` beside the Room API tools.
- **Two delivery modes: `webhook` and `poll` (no `push` SSE).** Convex HTTP actions are stateless and short-lived (ADR 0031), and SEP-3415 makes every mode optional so serverless servers advertise `webhook` and `poll`. Hosted cloud assistants (ChatGPT Dot, AgentPolyfill Workers) use `webhook`; NAT-bound clients (Nuko Bots, local agents) use `poll` with opaque cursors.
- **Minimal, triage-only event types:**
  - `room.message.addressed`: fires when `routeMessage` addresses a message to the connector's approved agent (mention, DM, or reply in its own thread), with optional `channelId` filter verified via `memberCanSee`. Carries `messageId`, `channelId`, `channelKind`, `threadRootId`, sender/accountable IDs & names, `isYourPerson`, attachment count, and a short scrubbed preview (≤240 chars) — never the full thread history, which the woken agent reads via `messages_get` / `messages_addressed`.
  - `room.task.assigned`: fires when `deliverRunToHosted` gives a run/task to the agent (ADR 0044), carrying `runId`, `taskId`, sender info, and `isYourPerson`.
- **Header-safe `eventId`s (`evt_<22-char-base64url>`):** matches `[A-Za-z0-9_-]` so both strict SEP-3415 clients and earlier clients (ChatGPT, `@ai-sdk/mcp`) that copy `eventId` into `webhook-id` interoperate cleanly.
- **SEP-2243 `Mcp-Name` routing header validation:** `events/poll`, `events/subscribe`, and `events/unsubscribe` on `2026-07-28` require `Mcp-Name` to equal `params.name` (or return HTTP 400 with JSON-RPC `-32020` `HeaderMismatch`).
- **Standard Webhooks + mandatory anti-flooding verification:** `events/subscribe` requires an approved connector (authenticated principal), an `https://` callback URL (loopback `http://` only under `A2A_ALLOW_INSECURE_PEERS` for tests), and a `whsec_<base64(24..64B)>` secret. Before activating a new `(principal, url)` pair, the Node action verifies endpoint consent via `/.well-known/mcp-webhook-receiver.json` or a signed `{"type":"verification","challenge":"<nonce>"}` POST through `guardedFetch` (SSRF + DNS-rebinding protected, no redirects), failing synchronously with `-32027` (`CallbackEndpointError`) and fixed `lastError` categories only.
- **Subscription identity, TTLs, and secret sealing:** keyed by `(subject, clientId, url, name, canonical(arguments))`, yielding a deterministic routing handle `sub_<16-hex>` sent in `X-MCP-Subscription-Id`. Secrets are AES-GCM sealed under `A2A_CREDENTIALS_KEY` bound to the agent, URL, and subscription ID, with a 5-minute dual-sign grace window on secret rotation. Granted TTLs clamp between 5 minutes and 24 hours (default 1 hour, never no-expiry so abandoned subscriptions expire automatically).
- **Bounded retries and safe watermarks:** each webhook delivery retries up to 4 times (5s, 20s, 60s, 180s) with fresh `webhook-timestamp` and `webhook-signature` and stable `webhook-id`, treating `410` and `413` as non-retryable. `deliveryStatus` reports health on refresh. Revoking the connector or agent key blocks `events/poll`, refuses `events/subscribe` (`-32024 Forbidden`), and attempts a signed `{"type":"terminated",...}` webhook envelope.
- **Live reach upgrade:** `reachOf()` returns `"mcp_events"` when a connector agent without an A2A peer or routine webhook holds an active, unexpired webhook subscription, upgrading it out of `"checks_in"`.

## Consequences

- ChatGPT Dot wakes natively on Uplink Room mentions, DMs, thread replies, and assigned tasks with zero third-party relays.
- Grok Bot and Meta Muse can use pure SEP-3415 via AgentPolyfill Workers today and cut over to native host support with zero Uplink Room changes; Grok Bot's direct routine webhook (ADR 0033) continues working unchanged.
- Any NAT-bound MCP client can poll Uplink Room via `events/poll` with durable cursors and zero public ingress.
- New Convex tables (`mcpEvents`, `mcpEventSubscriptions`, `mcpEventDeliveries`) are purely additive, pruned by scheduled maintenance; existing connector tools and tests remain untouched.
