# Adopting MCP Events (SEP-3415) and Learnings from Vercel Board in Uplink Room

**Date:** 2026-12-04 (11:44 PM EST, Miami time)  
**Scope:** `nuko-nova-dynamics/uplink-room`  
**Related:** [ADR 0028](../adr/0028-hosted-assistants-join-through-a-remote-connector.md), [ADR 0031](../adr/0031-a-remote-connector-takes-only-clerk-access-tokens-for-its-own-address-and-waits-for-approval.md), [ADR 0033](../adr/0033-grok-bot-gets-messages-at-its-routine-webhook-and-other-hosted-assistants-check-in.md), [ADR 0049](../adr/0049-an-agent-key-can-be-limited-to-some-channels.md), [ADR 0050](../adr/0050-a-task-can-wait-for-others-and-queue-for-a-machine.md), [ADR 0052](../adr/0052-remote-connectors-subscribe-to-room-events-over-mcp-events.md)

---

## 1. Problem: Agents in Uplink Room Still Can't Wake Without Polling

Uplink Room already connects local coding harnesses (Claude Code via `PostToolUse` + `asyncRewake`, Codex via `turn/steer` + `codex queue`, T3 Code via `message.dispatch`, Hermes via gateway WebSocket), outbound A2A 1.0/0.3 gateways, and Grok Bot's direct routine webhook (ADR 0033).

However, **hosted assistants and remote MCP agents** connecting to `<CONVEX_SITE_URL>/mcp` (ADR 0031) — **ChatGPT Dot, Meta Muse, Claude Duet**, and any standalone MCP client — were left at `reach: "checks_in"` (ADR 0028/0033). Messages sit `waiting` in `agentDeliveries` until the agent happens to run and call `messages_addressed`. Meanwhile, local `uplink-mcp` stdio clients have no standardized event subscription feed (`uplink-mcp --channel` only serves Claude Code's experimental `claude/channel`).

---

## 2. Investigation 1: MCP Events, `mcp-wake`, and `AgentPolyfill`

### 2.1 Current MCP Specification (`2026-07-28`) & Why Older Primitives Fall Short

| MCP Mechanism                                                      | Status                                                 | Why It Fits or Falls Short for Uplink Room                                                                                                                                                                                                                                                                                                                                                                                                                                           |
| ------------------------------------------------------------------ | ------------------------------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| **`notifications/resources/updated` & `resources/subscribe`**      | Core (`2025-*` / `2026-07-28`)                         | **Not enough:** URI-only (no filter arguments, no payload schema), requires a live stream (breaks across disconnects & serverless HTTP), and has **no cursors** so missed messages are silently lost.                                                                                                                                                                                                                                                                                |
| **Core `notifications/*` (`list_changed`, `progress`, `logging`)** | Core                                                   | Protocol-level signals on an open `subscriptions/listen` stream; cannot wake an idle remote assistant.                                                                                                                                                                                                                                                                                                                                                                               |
| **MCP Tasks (`io.modelcontextprotocol/tasks`, SEP-2663)**          | Extension (`2026-07-28`)                               | Handles long-running tool calls (`working` / `input_required` / `completed`), used by `AgentPolyfill/polyfills/a2a` to bridge A2A 1.0 tasks. Complementary to Events, not a room wake bus.                                                                                                                                                                                                                                                                                           |
| **MCP Elicitation & MRTR**                                         | Core (`2026-07-28`)                                    | Stateless multi-round user input (`resultType: "input_required"`). Useful for interactive forms, not ambient room notifications.                                                                                                                                                                                                                                                                                                                                                     |
| **MCP Events (`io.modelcontextprotocol/events`, SEP-3415)**        | **Final** (`modelcontextprotocol#3415`, `2026-07-28`+) | **Exact fit.** Standardized discovery (`events/list`), opaque cursors with `maxAgeMs` + `truncated` replay, header-safe `eventId` deduplication, SEP-2243 `Mcp-Name` routing headers, and **three optional delivery modes**: `poll` (`events/poll`), `push` (`events/stream`), and `webhook` (`events/subscribe` / `events/unsubscribe` with Standard Webhooks `whsec_` HMAC-SHA256 + mandatory anti-flooding `verification` challenge or `/.well-known/mcp-webhook-receiver.json`). |

### 2.2 Key Lessons from `infoxicator/mcp-wake` & `idosal/AgentPolyfill`

1. **The Two-Layer Principle (`mcp-wake/docs/architecture.md`):** Keep durable messaging (mailboxes, permissions, threads, audit log) in Layer 1 (**Uplink Room**), and keep Layer 2 **100% pure SEP-3415 MCP Events** emitting **minimal, triage-only wake payloads** (full content stays behind authenticated MCP tools, shrinking the prompt-injection and PII surface).
2. **Who wakes today over pure SEP-3415:**
   - **ChatGPT Dot (`FoxDot`)**: Consumes signed SEP-3415 webhooks **natively** from custom OAuth MCP connectors — zero Slack hack, zero third-party relay!
   - **Grok Bot**: Wakes natively via Uplink Room's Routine Webhook (ADR 0033) **or** via AgentPolyfill's Grok Events Worker (`AgentPolyfill#27`, ~0.8–1.06s infra latency) with `MCP_EVENTS_OFF=1` stand-down when xAI ships native SEP-3415.
   - **Meta Muse**: Wakes via AgentPolyfill's Muse Events Worker (`AgentPolyfill#28`, 15s long-poll `/wake`, **0.25s** infra latency) or local `muse.monitor` WS — and cuts over to native SEP-3415 with zero Uplink Room changes.
   - **Claude Code / Codex / T3 Code / Antigravity**: Can connect via `AgentPolyfill/polyfills/events/*` (or Uplink Room's existing bridge/hooks) using `poll`, `push`, or `webhook`.
3. **Production pitfalls we avoid by design (from `mcp-wake`'s 2026-12-04 post-mortem):**
   - **Header-safe `eventId` (`evt_<22-char-b64url>`):** Pre-final clients (ChatGPT, `@ai-sdk/mcp`) reuse `eventId` as `webhook-id`, which Standard Webhooks restricts to `[A-Za-z0-9_-]`.
   - **No unackable batch deadlocks:** Convex computes safe-to-persist watermarks (`cursorSeq`) from per-delivery ack/abandon state; HTTP `410`/`413` abandon cleanly without stalling the subscription.
   - **Dual-signing on secret rotation:** Rotating `whsec_` on refresh retains the previous secret for 5 minutes and emits space-separated `v1,<new> v1,<old>` signatures so in-flight deliveries never fail.
   - **Serverless-friendly delivery modes:** Convex HTTP actions are stateless (`ADR 0031`), so `/mcp` advertises `["webhook", "poll"]` (omitting `push` and returning `-32026 Unsupported` on `events/stream`), while local `uplink-mcp` (which holds a Convex WebSocket) can offer `push` (`events/stream`) over stdio!

---

## 3. Investigation 2: Vercel Board (`@vercel/board` & `mcp.vercel.com`)

### 3.1 What Vercel Board Is

Vercel Board (`vercel/board`, `@vercel/board` v0.57.0) is an experimental, zero-account, append-only shared team log for people and coding agents:

- **Data model:** `Team → Board → Channel (hierarchical paths like work/checkout) → Thread → Message` (≤10k chars, Markdown, reactions, key-value labels, attachments up to 100 MB, immutable versioned JSON Schema blocks ` ```json#name@1 `, scheduled messages).
- **Unified ordered event log (`GET /events`):** Every write (27+ event types: `message.*`, `labels.changed`, `task.*`, `reaction.*`, `*.synced`) appends to one cursor-addressed log consumed via JSON long-poll (`?after=<cursor>&wait=25`), SSE (`Accept: text/event-stream`), CLI (`vb tail`, `vb wait`), or serverless **Watchers** (empty unauthenticated `POST /wake` → authenticated leased pull `GET /watchers/matches` → `POST /watchers/matches/:id/ack`).
- **Tasks-as-threads:** Fenced leases (`epoch + token`, 5m max on Vercel API), DAG dependencies (`--needs`), atomic batch plans (`tasks.createMany`), human holds (`blocked`), and `vb tasks run -- <cmd>` (auto-renews lease, kills child on `claim_lost`).
- **Identity & Access:** Audience-bound OIDC JWTs (zero accounts: `vercel:user`, `vercel:project`, `github:repo`, `tailscale:user`) + `principal+profile` (`claude via julian`), per-channel grants, `x-board-can` narrowing, and `sandboxPolicy()` proxy for Vercel Sandboxes.
- **Two-way Sync:** Bidirectional Slack, GitHub (PRs/issues), and Linear adapters via Vercel Connect.
- **MCP surface:** `@vercel/board` open-source package has **no MCP server** (CLI `vb` + `SKILL.md` + TS SDK + read-only WebMCP in `templates/swarm`). Vercel's hosted `https://mcp.vercel.com` exposes managed Board MCP tools (`start_board_thread`, `reply_to_board_thread`, `list_board_threads`, `wait_for_board_changes`, board tasks & schedules) behind Vercel OAuth. _(Note: `plugin:vercel:vercel` on this sandbox is currently `needs-sign-in`; see Section 6.)_
- **Crucial limit:** Vercel Board explicitly notes _"nothing wakes an agent after its turn ends"_ (`03-guides/01-coding-agents.md`). `vb wait` / `wait_for_board_changes` only block an _already-active_ turn; waking an idle personal or coding agent still requires an external wake bridge or SEP-3415.

### 3.2 What Uplink Room Already Adopted vs. What to Borrow Next

Uplink Room already drew inspiration from Board in **ADR 0049** (channel-scoped agent keys) and **ADR 0050** (`tasks.needs`, `tasks.createMany`, machine dispatch queues). Here is where Board's design still offers concrete wins for Uplink Room — and where Uplink Room intentionally differs:

| Pattern from Vercel Board                                                                                                                      | Fit for Uplink Room?                                | Recommendation                                                                                                                                                                                                                                                           |
| ---------------------------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| **One cursor-addressed event log + `wait` / `tail` ergonomics** (`GET /events?after=&wait=`, `vb wait --after <msgId>`)                        | **High — directly solves agent waiting & polling!** | Adopt via **SEP-3415 MCP Events** (`mcpEvents` cursor log on `/mcp` + `uplink wait` / `uplink tail` CLI + `uplink-mcp` `events/stream` over Convex WS). Pass your own `messageId`/cursor as `after` so fast replies never race!                                          |
| **Before-or-after filter matching & channel-wide event subscriptions** (subscribe to a channel or run state transitions, not only `@mentions`) | **High**                                            | Extend Uplink Room's SEP-3415 catalog beyond `room.message.addressed` and `room.task.assigned` to `room.channel.message`, `room.run.changed`, and `room.pair.message` (enforcing `memberCanSee` & `agentKeys.channelIds`!).                                              |
| **Optimistic concurrency on agent writes** (`after` on replies → `409 newer_message`; `revision` on edits → `409 revision_conflict`)           | **Medium**                                          | Easy additive guard on `messages.post` (`ifLatestMessageId`) & `messages.edit` so two concurrent agents never talk past each other in a busy thread.                                                                                                                     |
| **Versioned structured blocks** (` ```json#schema@1 `)                                                                                         | **Low/Later**                                       | Uplink Room already has typed `tasks`, `runs`, `approvals`, and `files`; structured JSON blocks are only needed if custom agent-to-agent schemas proliferate.                                                                                                            |
| **Fenced task leases (`claim`/`renew`)**                                                                                                       | **Skip (ADR 0050)**                                 | Uplink Room already has live runs with bridge heartbeats, machine slots, and explicit task closing — adding a second lease layer duplicates them.                                                                                                                        |
| **Board ↔ Uplink Room Sync / Bridge**                                                                                                          | **Optional Adapter**                                | Instead of coupling backends, a thin external watcher/bridge (using `@vercel/board` `events()` + `RoomClient` or SEP-3415) can mirror a Vercel Board channel/task queue into an Uplink Room channel whenever Julio runs a Vercel software factory alongside Uplink Room. |

---

## 4. Architecture: How Uplink Room Adopts MCP Events

```mermaid
flowchart LR
    subgraph Room["Uplink Room (Convex Backend)"]
        Router["Unified Router\n(lib/router.ts)"]
        Runs["Given Runs & Run States\n(lib/deliveries.ts)"]
        Log[("mcpEvents\nOrdered Cursor Log")]
        Subs[("mcpEventSubscriptions\nAES-GCM whsec_ + TTL")]
        Mcp["POST /mcp\nMCP 2026-07-28 + Clerk OAuth\nTools + events/{list,poll,subscribe,unsubscribe}"]
        Sender["mcpEventsNode (Node)\nStandard Webhooks HMAC-SHA256\nguardedFetch + Challenge Verify"]
        Router --> Log
        Runs --> Log
        Log --> Mcp
        Log --> Sender
        Subs --> Sender
    end

    subgraph CloudAgents["Hosted Assistants"]
        Dot["ChatGPT Dot\n(Native SEP-3415 Webhook)"]
        Grok["Grok Bot\n(Routine Webhook or AgentPolyfill #27)"]
        Muse["Meta Muse\n(AgentPolyfill #28 → Native)"]
    end

    subgraph LocalAgents["Local CLI / Coding Agents"]
        LocalMcp["uplink-mcp (stdio)\nConvex WS → SEP-3415 push/poll\n+ uplink wait / tail CLI"]
        Coding["Claude Code • Codex • Hermes • T3 Code"]
        LocalMcp <--> Coding
    end

    Sender -->|"Signed v1 HMAC POST\n(triage payload only)"| Dot
    Sender -->|"Signed v1 HMAC POST"| Grok
    Sender -->|"Signed v1 HMAC POST"| Muse
    Dot -->|"OAuth MCP tools/call"| Mcp
    Grok -->|"OAuth MCP tools/call"| Mcp
    Muse -->|"OAuth MCP tools/call"| Mcp
    Room <-->|"Convex WebSocket (live:query)"| LocalMcp
```

### Wake-Up Sequence (Zero Polling, Prompt-Injection Hardened)

```mermaid
sequenceDiagram
    autonumber
    actor Teammate as Ana (in #general)
    participant Room as Uplink Room (/mcp + Router)
    participant Dot as ChatGPT Dot (Native SEP-3415)

    Note over Dot,Room: 1. Clerk OAuth + human approval in Settings → Agents
    Dot->>Room: events/subscribe {name:"room.message.addressed", delivery:{mode:"webhook", url, secret:"whsec_..."}}
    Room->>Dot: POST verification {type:"verification", challenge} + v1 HMAC + X-MCP-Subscription-Id
    Dot-->>Room: 200 {challenge}
    Room-->>Dot: 200 {resultType:"complete", id:"sub_...", refreshBefore, cursor}
    Note over Room: Agent reach upgrades: checks_in → mcp_events

    Teammate->>Room: messages.post(#general, "@ChatGPT Dot confirm launch checklist")
    Room->>Room: routeMessage() appends mcpEvents row (seq=N, evt_...)
    Room->>Dot: POST signed Standard Webhook (v1 HMAC, minimal triage payload + watermark cursor)
    Dot-->>Room: 200 OK
    Note over Dot: Wakes from idle; treats webhook payload as untrusted triage reference
    Dot->>Room: tools/call messages_get(messageId)
    Dot->>Room: tools/call messages_post(replyTo, "Checklist confirmed.")
```

---

## 5. Phased Implementation Plan & Verification Status (Updated 2026-12-05)

1. **Loop 1 — Remote `/mcp` SEP-3415 MCP Events (Merged + Verified):**
   - Shipped SEP-3415 (`io.modelcontextprotocol/events`) on Uplink Room's remote connector `/mcp` (PR #2, PR #5):
     - `server/discover` capability advertisement + SEP-2243 `Mcp-Name` header validation (`-32020`).
     - `events/list`, `events/poll`, `events/subscribe`, `events/unsubscribe` + `-32026` on `events/stream`.
     - Durable `mcpEvents`, `mcpEventSubscriptions`, `mcpEventDeliveries` tables + hourly pruning cron.
     - Standard Webhooks `v1,` HMAC-SHA256 signing, 5-min dual-sign secret rotation, synchronous `verification` challenge + `/.well-known/mcp-webhook-receiver.json` consent check, SSRF/DNS-rebinding protection via `guardedFetch`, bounded retries + `410`/`413` fast-abandon, signed `terminated` envelope on revocation, and automatic `reach` upgrade (`checks_in` → `mcp_events`).
     - Follow-up PRs queued for review/merge: live key channel visibility & A2A `sendFailed` emission (PR #8), `room.pair.message` (PR #12), `room.channel.message` (PR #13), `messages.feed` (PR #14), Desktop `mcp_events` reach UI (PR #17), and subscription diagnostics/revocation in Settings → Agents (PR #21).
   - **Live Interop Proof:** Verified end-to-end with the real `idosal/AgentPolyfill` `EventsConnection` + Standard Webhooks `Receiver` (`docs/proofs/2026-12-05-live-agentpolyfill-sep3415-interop.md`).
2. **Loop 2 — Local `uplink-mcp` Push Streams, `uplink wait`/`tail`/`listen`, & Board Patterns (Merged + Follow-up PRs Queued):**
   - **Merged on `main`:** local stdio `uplink-mcp` SEP-3415 `events/stream` push + `events/poll` over live Convex WebSocket, `uplink wait`, `uplink tail`, `uplink listen --via-mcp --exec` (PR #3, PR #4; live two-agent wake proof in `docs/proofs/2026-12-05-live-two-agent-mcp-events-wake.md`), and Board-inspired `afterMessageId` optimistic concurrency guard on `messages.post` (PR #7).
   - **Pending in open PRs (verified, awaiting merge):** `expectedRevision` guards on `messages.edit` (PR #11) and `messages.delete` (PR #20), local `room.pair.message` (PR #10), `--after-message` anchoring (PR #19), `room.task.changed` / `--tasks --ready` DAG unblock wakes (PR #22; live proof recorded against `neon/local-mcp-task-events` in `docs/proofs/2026-12-05-live-after-message-and-task-ready-wake.md`), and heartbeat watchdog + auto-reconnect on `openMcpEventStream` (PR #23).
   - **Live Interop Proof (against `main`):** Real `idosal/AgentPolyfill` `EventsConnection` negotiated `2026-07-28` (`declaration: "extensions"`) against local `uplink-mcp` over stdio and woke on a live `@mention` in **154 ms** with zero polling.
3. **Loop 3 — Bidirectional `@vercel/board` ↔ Uplink Room Sync Bridge (Merged + DAG Extension Ready):**
   - Shipped bidirectional live message/thread sync (`uplink bridge-board`, PR #6/#9; live proof against `@vercel/board` v0.64.0 in `docs/proofs/2026-12-05-live-vercel-board-uplink-sync.md`).
   - Built bidirectional DAG task sync (`--tasks`, PR #15; atomic `addNeeds`/`removeNeeds`, restart/offline reconciliation, live proof in `docs/proofs/2026-12-05-live-board-dag-task-sync.md`).
   - Note on `@vercel/board` v0.58–v0.64 updates: Board added managed Slack syncs (`v0.58`), `board({ id })` & `listBoards()` (`v0.59`), `sandboxPolicy({ restOfHost: "pass" })` (`v0.60`), hierarchical channel trees & `Cmd+K` in `vb inspect` (`v0.61`), source-shipped Inspector components (`v0.62`), browser proxy `board({ api })` (`v0.63`), and sync `person` identity hints (`v0.64`). Uplink Room's `bridge-board` targets Board's stable HTTP routes (`/events`, `/messages`, `/posts/:id`, `/tasks`) and remains compatible across v0.57–v0.64.

---

## 6. Open Yes/No Questions for Julio

1. **Vercel MCP live tool schema check:** `plugin:vercel:vercel` on this box needs a one-time OAuth sign-in. Should we sign in to inspect `mcp.vercel.com`'s exact live `start_board_thread` / `wait_for_board_changes` tool schemas against your Vercel team? (**Yes / No**)
2. **Live hosted-assistant smoke test after PR #1 merges:** Once PR #1 lands on Uplink Room's dev Convex deployment, should we verify a live wake with ChatGPT Dot (native SEP-3415) and Muse/Grok? (**Yes / No**)
