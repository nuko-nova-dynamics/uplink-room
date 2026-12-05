import { api } from "@uplink-room/backend/api";
import { InMemoryTransport, type JSONRPCMessage } from "@modelcontextprotocol/server";
import { describe, expect, test } from "vitest";
import { main } from "../src/cli.ts";
import { RoomApiError, RoomClient } from "../src/client.ts";
import { serveRoomMcp } from "../src/mcp.ts";
import { openMcpEventStream } from "../src/mcpEventClient.ts";
import { pollRoomEvents, streamRoomEvents, type EventOccurrence } from "../src/mcpEvents.ts";
import { fetchTo, newBackend, newTeamWithAgent, SITE_URL } from "./support.ts";

const MODERN_META = {
  "io.modelcontextprotocol/protocolVersion": "2026-07-28",
  "io.modelcontextprotocol/clientInfo": { name: "pair-test", version: "1.0.0" },
  "io.modelcontextprotocol/clientCapabilities": {},
} as const;

function createLiveWatchHub(t: ReturnType<typeof newBackend>, key: string) {
  const client = new RoomClient({ url: SITE_URL, key, fetch: fetchTo(t) });
  type Sub = {
    fn: string;
    args: Record<string, unknown>;
    onUpdate: (r: unknown) => void;
    onError?: (err: RoomApiError) => void;
    active: boolean;
  };
  const subs = new Set<Sub>();
  const watch = (
    fn: string,
    args: Record<string, unknown>,
    onUpdate: (result: unknown) => void,
    onError?: (err: RoomApiError) => void,
  ) => {
    const sub: Sub = { fn, args, onUpdate, onError, active: true };
    subs.add(sub);
    void client
      .call(fn, args)
      .then((r) => {
        if (sub.active) sub.onUpdate(r);
      })
      .catch((e: unknown) => {
        if (sub.active) onError?.(e instanceof RoomApiError ? e : new RoomApiError("watch_failed", String(e), 0));
      });
    return () => {
      sub.active = false;
      subs.delete(sub);
    };
  };
  const notify = async () => {
    for (const sub of Array.from(subs)) {
      if (!sub.active) continue;
      try {
        const r = await client.call(sub.fn, sub.args);
        if (sub.active) sub.onUpdate(r);
      } catch (e) {
        if (sub.active) sub.onError?.(e instanceof RoomApiError ? e : new RoomApiError("watch_failed", String(e), 0));
      }
    }
  };
  return { client, watch, notify };
}

async function setupAgentInPair() {
  const t = newBackend();
  const { admin, key } = await newTeamWithAgent(t, ["room.read", "messages.post", "pairs.join"]);
  const hub = createLiveWatchHub(t, key);
  const pair = await admin.mutation(api.pairs.create, {});
  const { code } = await admin.mutation(api.pairs.code, { pairId: pair.pairId });
  await hub.client.call("pairs.join", { code });
  return { t, admin, key, hub, pairId: pair.pairId as string };
}

function createRpcClient(transport: InMemoryTransport) {
  let nextId = 1;
  const pending = new Map<number, (msg: Record<string, unknown>) => void>();
  const notifications: Array<{ method: string; params: Record<string, unknown> }> = [];
  transport.onmessage = (raw: JSONRPCMessage) => {
    const msg = raw as Record<string, unknown>;
    if ("id" in msg && typeof msg.id === "number" && ("result" in msg || "error" in msg)) {
      const resolve = pending.get(msg.id);
      if (resolve) {
        pending.delete(msg.id);
        resolve(msg);
      }
      return;
    }
    if (typeof msg.method === "string") {
      notifications.push({ method: msg.method, params: (msg.params ?? {}) as Record<string, unknown> });
    }
  };
  const request = (method: string, params: Record<string, unknown> = {}) => {
    const id = nextId++;
    const response = new Promise<Record<string, unknown>>((resolve) => pending.set(id, resolve));
    void transport.send({
      jsonrpc: "2.0",
      id,
      method,
      params: { ...params, _meta: MODERN_META },
    } as JSONRPCMessage);
    return { id, response };
  };
  return { request, notifications };
}

describe("SEP-3415 room.pair.message events and CLI --pair support", () => {
  test("events/list advertises room.pair.message and events/poll validates pairId + paginates cursors", async () => {
    const { admin, hub, pairId } = await setupAgentInPair();
    const [clientTransport, serverTransport] = InMemoryTransport.createLinkedPair();
    const server = serveRoomMcp(hub.client, { transport: serverTransport, watch: hub.watch });
    const rpc = createRpcClient(clientTransport);
    await clientTransport.start();
    await rpc.request("server/discover").response;

    // 1. events/list includes room.pair.message with required pairId
    const listed = (await rpc.request("events/list").response) as {
      result?: { events: Array<{ name: string; delivery: string[]; inputSchema: { required?: string[] } }> };
    };
    const desc = listed.result?.events.find((e) => e.name === "room.pair.message");
    expect(desc).toBeDefined();
    expect(desc?.delivery).toEqual(["push", "poll"]);
    expect(desc?.inputSchema.required).toEqual(["pairId"]);

    // 2. Missing pairId -> -32602 InvalidParams
    const missing = (await rpc.request("events/poll", { name: "room.pair.message", cursor: null }).response) as {
      error?: { code: number };
    };
    expect(missing.error?.code).toBe(-32602);

    // 3. Pair the caller isn't in -> -32023 NotFound
    const otherPair = await admin.mutation(api.pairs.create, {});
    const outsider = (await rpc.request("events/poll", {
      name: "room.pair.message",
      arguments: { pairId: otherPair.pairId },
      cursor: null,
    }).response) as { error?: { code: number } };
    expect(outsider.error?.code).toBe(-32023);

    // 4. Baseline cursor then poll new messages with pair:<seq> cursor
    const base = (await rpc.request("events/poll", {
      name: "room.pair.message",
      arguments: { pairId },
      cursor: null,
    }).response) as { result?: { events: EventOccurrence[]; cursor: string; hasMore: boolean } };
    expect(base.result?.events).toEqual([]);
    expect(base.result?.cursor).toBe("pair:0");

    await admin.mutation(api.pairs.post, { pairId: pairId as never, text: "First pair note" });
    await admin.mutation(api.pairs.post, { pairId: pairId as never, text: "Second pair note" });

    const page1 = (await rpc.request("events/poll", {
      name: "room.pair.message",
      arguments: { pairId },
      cursor: "pair:0",
      maxEvents: 1,
    }).response) as { result?: { events: EventOccurrence[]; cursor: string; hasMore: boolean } };
    expect(page1.result?.events).toHaveLength(1);
    expect(page1.result?.events[0]?.data.body).toBe("First pair note");
    expect(page1.result?.cursor).toBe("pair:1");
    expect(page1.result?.hasMore).toBe(true);

    const page2 = (await rpc.request("events/poll", {
      name: "room.pair.message",
      arguments: { pairId },
      cursor: page1.result?.cursor,
      maxEvents: 10,
    }).response) as { result?: { events: EventOccurrence[]; cursor: string; hasMore: boolean } };
    expect(page2.result?.events).toHaveLength(1);
    expect(page2.result?.events[0]?.data.body).toBe("Second pair note");
    expect(page2.result?.cursor).toBe("pair:2");
    expect(page2.result?.hasMore).toBe(false);

    await server.close();
  });

  test("events/stream pushes live room.pair.message notifications and terminates cleanly when agent leaves the Pair", async () => {
    const { admin, hub, pairId } = await setupAgentInPair();
    const [clientTransport, serverTransport] = InMemoryTransport.createLinkedPair();
    const server = serveRoomMcp(hub.client, { transport: serverTransport, watch: hub.watch });
    const rpc = createRpcClient(clientTransport);
    await clientTransport.start();
    await rpc.request("server/discover").response;

    const streamReq = rpc.request("events/stream", {
      name: "room.pair.message",
      arguments: { pairId },
      cursor: null,
    });
    const deadline1 = Date.now() + 2000;
    while (!rpc.notifications.some((n) => n.method === "notifications/events/active") && Date.now() < deadline1) {
      await new Promise((r) => setTimeout(r, 10));
    }
    expect(rpc.notifications.some((n) => n.method === "notifications/events/active")).toBe(true);

    // Post in the Pair -> live push wake
    const posted = await admin.mutation(api.pairs.post, { pairId: pairId as never, text: "Ping across teams" });
    await hub.notify();

    const deadline2 = Date.now() + 2000;
    while (!rpc.notifications.some((n) => n.method === "notifications/events/event") && Date.now() < deadline2) {
      await new Promise((r) => setTimeout(r, 10));
    }
    const pushed = rpc.notifications.find((n) => n.method === "notifications/events/event")!;
    expect(pushed.params.name).toBe("room.pair.message");
    expect(pushed.params.cursor).toBe(`pair:${posted.seq}`);
    expect((pushed.params.data as Record<string, unknown>).body).toBe("Ping across teams");
    expect((pushed.params.data as Record<string, unknown>).pairId).toBe(pairId);

    // Leave the Pair -> next watch update sees not_found and emits notifications/events/terminated
    await hub.client.call("pairs.leave", { pairId });
    await hub.notify();

    const streamDone = await streamReq.response;
    expect(streamDone.result).toMatchObject({ resultType: "complete" });
    const term = rpc.notifications.find((n) => n.method === "notifications/events/terminated");
    expect(term).toBeDefined();

    await server.close();
  });

  test("openMcpEventStream receives pushed room.pair.message events from uplink-mcp", async () => {
    const { admin, hub, pairId } = await setupAgentInPair();
    const [clientTransport, serverTransport] = InMemoryTransport.createLinkedPair();
    const server = serveRoomMcp(hub.client, { transport: serverTransport, watch: hub.watch });

    const ac = new AbortController();
    const seen: EventOccurrence[] = [];
    const streamPromise = openMcpEventStream({
      transport: clientTransport,
      name: "room.pair.message",
      arguments: { pairId },
      cursor: null,
      signal: ac.signal,
      onActive: () => {
        void (async () => {
          await admin.mutation(api.pairs.post, { pairId: pairId as never, text: "Wake pair stream" });
          await hub.notify();
        })();
      },
      onEvent: (ev) => {
        seen.push(ev);
        ac.abort();
      },
    });

    const result = await streamPromise;
    expect(seen).toHaveLength(1);
    expect(seen[0]?.name).toBe("room.pair.message");
    expect(seen[0]?.data.body).toBe("Wake pair stream");
    expect(seen[0]?.cursor).toBe("pair:1");
    expect(result.cursor).toBe("pair:1");
    await server.close();
  });

  test("uplink wait --pair wakes on live Pair messages, resumes with --after, and rejects conflicting flags", async () => {
    const { t, admin, key, hub, pairId } = await setupAgentInPair();
    const env = { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key };

    // Conflicting flags -> usage error (code 1)
    let conflictErr = "";
    const badCode = await main(["wait", "--pair", pairId, "--runs"], {
      fetch: fetchTo(t),
      env,
      stdout: () => {},
      stderr: (s) => void (conflictErr += s),
    });
    expect(badCode).toBe(1);
    expect(conflictErr).toContain("usage:");
    expect(conflictErr).toContain("--pair");

    // Live wait -> wakes on post
    let out1 = "";
    const wait1 = main(["wait", "--pair", pairId, "--timeout", "3s", "--json"], {
      fetch: fetchTo(t),
      env,
      watchEvents: hub.watch,
      stdout: (s) => void (out1 += s),
      stderr: () => {},
    });
    await new Promise((r) => setTimeout(r, 30));
    await admin.mutation(api.pairs.post, { pairId: pairId as never, text: "Pair msg 1" });
    await hub.notify();

    expect(await wait1).toBe(0);
    const parsed1 = JSON.parse(out1) as { events: EventOccurrence[]; cursor: string; stopped: string };
    expect(parsed1.stopped).toBe("events");
    expect(parsed1.events).toHaveLength(1);
    expect(parsed1.events[0]?.data.body).toBe("Pair msg 1");
    expect(parsed1.cursor).toBe("pair:1");

    // Post another while idle, then resume with --after pair:1
    await admin.mutation(api.pairs.post, { pairId: pairId as never, text: "Pair msg 2" });
    let out2 = "";
    const code2 = await main(["wait", "--pair", pairId, "--after", parsed1.cursor, "--timeout", "2s", "--json"], {
      fetch: fetchTo(t),
      env,
      watchEvents: hub.watch,
      stdout: (s) => void (out2 += s),
      stderr: () => {},
    });
    expect(code2).toBe(0);
    const parsed2 = JSON.parse(out2) as { events: EventOccurrence[]; cursor: string };
    expect(parsed2.events).toHaveLength(1);
    expect(parsed2.events[0]?.data.body).toBe("Pair msg 2");
    expect(parsed2.cursor).toBe("pair:2");
  });

  test("uplink listen --pair --once --exec exports UPLINK_PAIR_ID and UPLINK_MESSAGE_ID to woken command", async () => {
    const { t, admin, key, hub, pairId } = await setupAgentInPair();
    const env = { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key };
    const execCmd = `${JSON.stringify(process.execPath)} -e "console.log('PAIR:' + process.env.UPLINK_PAIR_ID + ':' + process.env.UPLINK_EVENT_NAME + ':' + process.env.UPLINK_EVENT_CURSOR)"`;

    let stdout = "";
    const listenPromise = main(["listen", "--pair", pairId, "--once", "--json", "--exec", execCmd], {
      fetch: fetchTo(t),
      env,
      watchEvents: hub.watch,
      stdout: (s) => void (stdout += s),
      stderr: () => {},
    });
    await new Promise((r) => setTimeout(r, 30));
    await admin.mutation(api.pairs.post, { pairId: pairId as never, text: "Trigger listen exec" });
    await hub.notify();

    expect(await listenPromise).toBe(0);
    const lines = stdout
      .trim()
      .split("\n")
      .map((l) => JSON.parse(l) as { type: string; stdout?: string; event?: EventOccurrence });
    const handled = lines.find((l) => l.type === "handled");
    expect(handled?.stdout?.trim()).toBe(`PAIR:${pairId}:room.pair.message:pair:1`);
  });

  test("drains Pair bursts larger than 500 messages completely without stalling at a 10-page cap", async () => {
    const pairId = "pair_burst";
    const now = Date.now();
    const total = 620;
    const allMessages = Array.from({ length: total }, (_, idx) => ({
      messageId: `pm_${idx + 1}`,
      seq: idx + 1,
      body: `msg ${idx + 1}`,
      at: now + idx,
      from: { kind: "person", name: "Sender" },
    }));
    let liveCount = 0;

    const stubClient = new RoomClient({
      url: SITE_URL,
      key: "urk_test",
      fetch: async (_input, init) => {
        const body = JSON.parse(String(init?.body ?? "{}")) as {
          fn: string;
          args: { pairId: string; afterSeq?: number; limit?: number };
        };
        const current = allMessages.slice(0, liveCount);
        const limit = Math.min(body.args.limit ?? 50, 200);
        const rows =
          body.args.afterSeq !== undefined
            ? current.filter((m) => m.seq > body.args.afterSeq!).slice(0, limit)
            : current.slice(-limit);
        return new Response(
          JSON.stringify({ ok: true, result: { pairId, seq: liveCount, messages: rows } }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      },
    });

    let pushSnapshot: ((raw: unknown) => void) | undefined;
    const ac = new AbortController();
    const receivedSeqs: number[] = [];

    const streamPromise = streamRoomEvents(
      stubClient,
      {
        name: "room.pair.message",
        arguments: { pairId },
        cursor: null,
        signal: ac.signal,
        watch: (_fn, _args, onUpdate) => {
          pushSnapshot = onUpdate;
          return () => {};
        },
      },
      {
        onActive: () => {},
        onEvent: (ev) => {
          receivedSeqs.push(Number(ev.data.seq));
          if (receivedSeqs.length === total) ac.abort();
        },
      },
    );

    await new Promise((r) => setTimeout(r, 20));
    liveCount = total;
    // Deliver only the newest 50 messages in the watch snapshot (571..620), triggering burst drain from pair:0.
    pushSnapshot?.({ pairId, seq: total, messages: allMessages.slice(-50) });

    const res = await streamPromise;
    expect(receivedSeqs).toHaveLength(total);
    expect(receivedSeqs[0]).toBe(1);
    expect(receivedSeqs[receivedSeqs.length - 1]).toBe(total);
    expect(res.cursor).toBe(`pair:${total}`);
  });

  test("maxAgeMs lookback recovers 150 recent Pair messages across pages and reports truncated when >200 fall in window", async () => {
    const pairId = "pair_lookback";
    const now = Date.now();
    const makeStub = (count: number) => {
      const msgs = Array.from({ length: count }, (_, idx) => ({
        messageId: `pm_${idx + 1}`,
        seq: idx + 1,
        body: `recent ${idx + 1}`,
        at: now - 1_000 + idx,
        from: { kind: "person", name: "Sender" },
      }));
      return new RoomClient({
        url: SITE_URL,
        key: "urk_test",
        fetch: async (_input, init) => {
          const body = JSON.parse(String(init?.body ?? "{}")) as {
            args: { afterSeq?: number; limit?: number };
          };
          const limit = Math.min(body.args.limit ?? 50, 200);
          const rows =
            body.args.afterSeq !== undefined
              ? msgs.filter((m) => m.seq > body.args.afterSeq!).slice(0, limit)
              : msgs.slice(-limit);
          return new Response(
            JSON.stringify({ ok: true, result: { pairId, seq: count, messages: rows } }),
            { status: 200, headers: { "content-type": "application/json" } },
          );
        },
      });
    };

    // 150 recent messages within maxAgeMs, maxEvents: 100 -> first page gets 1..100 with hasMore: true, truncated: false
    const client150 = makeStub(150);
    const p1 = await pollRoomEvents(client150, {
      name: "room.pair.message",
      arguments: { pairId },
      cursor: null,
      maxAgeMs: 60_000,
      maxEvents: 100,
    });
    expect(p1.events).toHaveLength(100);
    expect(p1.events[0]?.data.seq).toBe(1);
    expect(p1.events[99]?.data.seq).toBe(100);
    expect(p1.cursor).toBe("pair:100");
    expect(p1.hasMore).toBe(true);
    expect(p1.truncated).toBe(false);

    const p2 = await pollRoomEvents(client150, {
      name: "room.pair.message",
      arguments: { pairId },
      cursor: p1.cursor,
      maxEvents: 100,
    });
    expect(p2.events).toHaveLength(50);
    expect(p2.events[0]?.data.seq).toBe(101);
    expect(p2.events[49]?.data.seq).toBe(150);
    expect(p2.cursor).toBe("pair:150");
    expect(p2.hasMore).toBe(false);

    // 250 recent messages exceed PAIR_PAGE_MAX (200) -> explicitly reports truncated: true
    const client250 = makeStub(250);
    const pTrunc = await pollRoomEvents(client250, {
      name: "room.pair.message",
      arguments: { pairId },
      cursor: null,
      maxAgeMs: 60_000,
      maxEvents: 100,
    });
    expect(pTrunc.truncated).toBe(true);
    expect(pTrunc.hasMore).toBe(true);
    expect(pTrunc.events[0]?.data.seq).toBe(51);
  });

  test("uplink wait --pair --after pair:0 with 3 queued messages returns cursor pair:1 and never skips messages 2 and 3", async () => {
    const { t, admin, key, hub, pairId } = await setupAgentInPair();
    const env = { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key };

    await admin.mutation(api.pairs.post, { pairId: pairId as never, text: "Queued 1" });
    await admin.mutation(api.pairs.post, { pairId: pairId as never, text: "Queued 2" });
    await admin.mutation(api.pairs.post, { pairId: pairId as never, text: "Queued 3" });

    let cursor = "pair:0";
    const bodies: string[] = [];
    for (let i = 0; i < 3; i++) {
      let out = "";
      const code = await main(["wait", "--pair", pairId, "--after", cursor, "--timeout", "2s", "--json"], {
        fetch: fetchTo(t),
        env,
        watchEvents: hub.watch,
        stdout: (s) => void (out += s),
        stderr: () => {},
      });
      expect(code).toBe(0);
      const parsed = JSON.parse(out) as { events: EventOccurrence[]; cursor: string };
      expect(parsed.events).toHaveLength(1);
      bodies.push(String(parsed.events[0]!.data.body));
      cursor = parsed.cursor;
      expect(cursor).toBe(`pair:${i + 1}`);
    }
    expect(bodies).toEqual(["Queued 1", "Queued 2", "Queued 3"]);
  });

  test("retries Pair gap drain automatically after a transient HTTP 503 failure", async () => {
    const pairId = "pair_retry";
    const now = Date.now();
    const total = 65;
    const allMessages = Array.from({ length: total }, (_, idx) => ({
      messageId: `pm_${idx + 1}`,
      seq: idx + 1,
      body: `burst ${idx + 1}`,
      at: now + idx,
      from: { kind: "person", name: "Sender" },
    }));
    let liveCount = 0;
    let drainAttempts = 0;

    const flakyClient = new RoomClient({
      url: SITE_URL,
      key: "urk_test",
      fetch: async (_input, init) => {
        const body = JSON.parse(String(init?.body ?? "{}")) as {
          args: { afterSeq?: number; limit?: number };
        };
        if (body.args.afterSeq !== undefined) {
          drainAttempts++;
          if (drainAttempts === 1) {
            return new Response("Temporary Outage", { status: 503 });
          }
        }
        const current = allMessages.slice(0, liveCount);
        const limit = Math.min(body.args.limit ?? 50, 200);
        const rows =
          body.args.afterSeq !== undefined
            ? current.filter((m) => m.seq > body.args.afterSeq!).slice(0, limit)
            : current.slice(-limit);
        return new Response(
          JSON.stringify({ ok: true, result: { pairId, seq: liveCount, messages: rows } }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      },
    });

    let pushSnapshot: ((raw: unknown) => void) | undefined;
    const ac = new AbortController();
    const receivedSeqs: number[] = [];
    const transientErrors: number[] = [];

    const streamPromise = streamRoomEvents(
      flakyClient,
      {
        name: "room.pair.message",
        arguments: { pairId },
        cursor: null,
        signal: ac.signal,
        watch: (_fn, _args, onUpdate) => {
          pushSnapshot = onUpdate;
          return () => {};
        },
      },
      {
        onActive: () => {},
        onTransientError: (err) => {
          transientErrors.push(err.code);
        },
        onEvent: (ev) => {
          receivedSeqs.push(Number(ev.data.seq));
          if (receivedSeqs.length === total) ac.abort();
        },
      },
    );

    await new Promise((r) => setTimeout(r, 20));
    liveCount = total;
    // Only one snapshot arrives (newest 50 of 65); first gap-drain HTTP call returns 503, then retry recovers all 65.
    pushSnapshot?.({ pairId, seq: total, messages: allMessages.slice(-50) });

    const res = await streamPromise;
    expect(drainAttempts).toBe(2);
    expect(transientErrors.length).toBeGreaterThanOrEqual(1);
    expect(receivedSeqs).toHaveLength(total);
    expect(receivedSeqs[0]).toBe(1);
    expect(receivedSeqs[receivedSeqs.length - 1]).toBe(total);
    expect(res.cursor).toBe(`pair:${total}`);
  });
});
