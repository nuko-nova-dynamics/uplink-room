import { api } from "@uplink-room/backend/api";
import { InMemoryTransport } from "@modelcontextprotocol/server";
import type { JSONRPCMessage } from "@modelcontextprotocol/server";
import { describe, expect, test } from "vitest";
import { main } from "../src/cli.ts";
import { RoomApiError, RoomClient } from "../src/client.ts";
import { serveRoomMcp } from "../src/mcp.ts";
import { bridgeSays, fetchTo, linkMachine, newBackend, newTeamWithAgent, SITE_URL } from "./support.ts";

async function setupAgent(t: ReturnType<typeof newBackend>, scopes?: string[]) {
  const base = await newTeamWithAgent(t, scopes);
  const client = new RoomClient({ url: SITE_URL, key: base.key, fetch: fetchTo(t) });
  const me = (await client.call("members.me")) as { memberId: string };
  return { ...base, agentMemberId: me.memberId };
}

/**
 * Tiny reactive watch harness over a convex-test backend: whenever the test calls `notify()`,
 * every active `watch(fn, args, onUpdate, onError)` re-queries the real backend and pushes the
 * fresh snapshot immediately, mirroring Convex's live WebSocket query push.
 */
function createLiveWatchHub(t: ReturnType<typeof newBackend>, key: string) {
  const client = new RoomClient({ url: SITE_URL, key, fetch: fetchTo(t) });
  type Sub = {
    fn: string;
    args: Record<string, unknown>;
    onUpdate: (result: unknown) => void;
    onError?: (error: RoomApiError) => void;
    active: boolean;
  };
  const subs = new Set<Sub>();
  const watch = (
    fn: string,
    args: Record<string, unknown>,
    onUpdate: (result: unknown) => void,
    onError?: (error: RoomApiError) => void,
  ): (() => void) => {
    const sub: Sub = { fn, args, onUpdate, onError, active: true };
    subs.add(sub);
    void client
      .call(fn, args)
      .then((res) => {
        if (sub.active) sub.onUpdate(res);
      })
      .catch((err: unknown) => {
        if (!sub.active) return;
        const apiErr = err instanceof RoomApiError ? err : new RoomApiError("watch_failed", String(err), 0);
        sub.onError?.(apiErr);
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
        const res = await client.call(sub.fn, sub.args);
        if (sub.active) sub.onUpdate(res);
      } catch (err) {
        if (!sub.active) continue;
        const apiErr = err instanceof RoomApiError ? err : new RoomApiError("watch_failed", String(err), 0);
        sub.onError?.(apiErr);
      }
    }
  };
  const failAll = (error: RoomApiError) => {
    for (const sub of Array.from(subs)) {
      if (sub.active) sub.onError?.(error);
    }
  };
  return { client, watch, notify, failAll, activeCount: () => subs.size };
}

/** Raw MCP 2026-07-28 JSON-RPC client over InMemoryTransport to verify exact SEP-3415 wire framing. */
async function connectModern(
  client: RoomClient,
  options: { watch?: ReturnType<typeof createLiveWatchHub>["watch"]; minHeartbeatMs?: number } = {},
) {
  const [serverSide, clientSide] = InMemoryTransport.createLinkedPair();
  const handle = serveRoomMcp(client, {
    transport: serverSide,
    ...(options.watch ? { watch: options.watch } : {}),
    ...(options.minHeartbeatMs !== undefined ? { minHeartbeatMs: options.minHeartbeatMs } : {}),
  });

  const pending = new Map<string | number, { resolve: (msg: Record<string, unknown>) => void }>();
  const notifications: Array<{ method: string; params: Record<string, unknown> }> = [];
  const notifWaiters: Array<() => void> = [];
  let nextId = 1;

  clientSide.onmessage = (raw: JSONRPCMessage) => {
    const msg = raw as Record<string, unknown>;
    if ("id" in msg && msg.id !== undefined && ("result" in msg || "error" in msg)) {
      const id = msg.id as string | number;
      const entry = pending.get(id);
      if (entry) {
        pending.delete(id);
        entry.resolve(msg);
      }
      return;
    }
    if (typeof msg.method === "string") {
      notifications.push({
        method: msg.method,
        params: (msg.params ?? {}) as Record<string, unknown>,
      });
      for (const wake of notifWaiters.splice(0)) wake();
    }
  };
  await clientSide.start();

  const request = (method: string, params: Record<string, unknown> = {}) => {
    const id = nextId++;
    const promise = new Promise<Record<string, unknown>>((resolve) => {
      pending.set(id, { resolve });
    });
    void clientSide.send({
      jsonrpc: "2.0",
      id,
      method,
      params: {
        ...params,
        _meta: {
          "io.modelcontextprotocol/protocolVersion": "2026-07-28",
          "io.modelcontextprotocol/clientInfo": { name: "sep3415-test", version: "0.1.0" },
          "io.modelcontextprotocol/clientCapabilities": {},
        },
      },
    } as JSONRPCMessage);
    return { id, promise };
  };

  const cancel = async (requestId: string | number) => {
    await clientSide.send({
      jsonrpc: "2.0",
      method: "notifications/cancelled",
      params: { requestId, reason: "client unsubscribed" },
    } as JSONRPCMessage);
  };

  const waitForNotification = async (
    predicate: (n: { method: string; params: Record<string, unknown> }) => boolean,
    timeoutMs = 2000,
  ) => {
    const deadline = Date.now() + timeoutMs;
    while (true) {
      const found = notifications.find(predicate);
      if (found) return found;
      const remaining = deadline - Date.now();
      if (remaining <= 0) {
        throw new Error(
          `Timed out waiting for notification. Received: ${JSON.stringify(notifications.map((n) => n.method))}`,
        );
      }
      await new Promise<void>((resolve) => {
        const timer = setTimeout(resolve, Math.min(remaining, 50));
        notifWaiters.push(() => {
          clearTimeout(timer);
          resolve();
        });
      });
    }
  };

  const close = async () => {
    await clientSide.close();
    await handle.close();
  };

  return { request, cancel, notifications, waitForNotification, close };
}

describe("SEP-3415 local MCP Events (uplink-mcp)", () => {
  test("server/discover advertises io.modelcontextprotocol/events, events/list describes push+poll events, and events/poll tracks cursors + channel filters", async () => {
    const t = newBackend();
    const { admin, teamId, key, generalId, agentMemberId } = await setupAgent(t);
    const otherChannelId = await admin.mutation(api.channels.create, {
      teamId,
      name: "ops",
    });

    const hub = createLiveWatchHub(t, key);
    const conn = await connectModern(hub.client, { watch: hub.watch });

    // 1. Discovery advertises SEP-3415 under capabilities.extensions
    const disc = await conn.request("server/discover").promise;
    expect(disc.error).toBeUndefined();
    const discResult = disc.result as { capabilities?: { extensions?: Record<string, unknown> } };
    expect(discResult.capabilities?.extensions?.["io.modelcontextprotocol/events"]).toEqual({});

    // 2. events/list returns room.message.addressed and room.run.changed with push + poll delivery
    const listResp = await conn.request("events/list").promise;
    expect(listResp.error).toBeUndefined();
    const listResult = listResp.result as {
      resultType: string;
      events: Array<{ name: string; delivery: string[] }>;
    };
    expect(listResult.resultType).toBe("complete");
    expect(listResult.events.map((e) => e.name)).toEqual(
      expect.arrayContaining(["room.message.addressed", "room.run.changed"]),
    );
    for (const ev of listResult.events) {
      expect(ev.delivery).toEqual(ev.name === "room.task.changed" ? ["push"] : ["push", "poll"]);
    }

    // 3. Unknown event returns -32023 NotFound; webhook subscribe returns -32026 Unsupported
    const missing = await conn.request("events/poll", { name: "room.unknown", cursor: null }).promise;
    expect((missing.error as { code: number }).code).toBe(-32023);

    const subResp = await conn.request("events/subscribe", {
      name: "room.message.addressed",
      delivery: { mode: "webhook", url: "https://example.com/hook", secret: "whsec_dGVzdA==" },
    }).promise;
    expect((subResp.error as { code: number }).code).toBe(-32026);

    // 4. Fresh poll with cursor: null establishes baseline without replaying older history
    await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: `<@${agentMemberId}> older message before baseline`,
    });
    const baseline = await conn.request("events/poll", {
      name: "room.message.addressed",
      cursor: null,
    }).promise;
    expect(baseline.error).toBeUndefined();
    const baseRes = baseline.result as { events: unknown[]; cursor: string; hasMore: boolean };
    expect(baseRes.events).toEqual([]);
    expect(baseRes.cursor).toMatch(/^addr:\d+$/);

    // 5. Post to #ops and #general; polling with channelId=generalId returns only #general and advances cursor
    await admin.mutation(api.messages.post, {
      teamId,
      channelId: otherChannelId,
      body: `<@${agentMemberId}> ignore ops`,
    });
    const msgId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: `<@${agentMemberId}> please review PR #2`,
    });

    const polled = await conn.request("events/poll", {
      name: "room.message.addressed",
      arguments: { channelId: generalId },
      cursor: baseRes.cursor,
    }).promise;
    expect(polled.error).toBeUndefined();
    const pollRes = polled.result as {
      events: Array<{ eventId: string; name: string; data: { messageId: string; channelId: string; preview: string } }>;
      cursor: string;
    };
    expect(pollRes.events).toHaveLength(1);
    expect(pollRes.events[0]!.eventId).toMatch(/^evt_[A-Za-z0-9_-]{22}$/);
    expect(pollRes.events[0]!.name).toBe("room.message.addressed");
    expect(pollRes.events[0]!.data.messageId).toBe(msgId);
    expect(pollRes.events[0]!.data.channelId).toBe(generalId);
    expect(pollRes.events[0]!.data.preview).toContain("please review PR #2");
    expect(pollRes.cursor).not.toBe(baseRes.cursor);

    // Polling again with updated cursor returns empty
    const empty = await conn.request("events/poll", {
      name: "room.message.addressed",
      arguments: { channelId: generalId },
      cursor: pollRes.cursor,
    }).promise;
    expect((empty.result as { events: unknown[] }).events).toEqual([]);

    await conn.close();
  });

  test("events/stream pushes live room messages via watch with correlation ID, heartbeat, transient error recovery, terminal revocation, and cancellation", async () => {
    const t = newBackend();
    const { admin, teamId, key, generalId, agentMemberId } = await setupAgent(t);
    const hub = createLiveWatchHub(t, key);
    const conn = await connectModern(hub.client, { watch: hub.watch, minHeartbeatMs: 30 });

    // Open push stream with short heartbeat for test
    const stream = conn.request("events/stream", {
      name: "room.message.addressed",
      cursor: null,
      heartbeatMs: 40,
    });

    const active = await conn.waitForNotification(
      (n) =>
        n.method === "notifications/events/active" &&
        (n.params._meta as Record<string, unknown>)?.["io.modelcontextprotocol/subscriptionId"] === stream.id,
    );
    expect(active.params.truncated).toBe(false);
    expect(active.params.heartbeatMs).toBe(40);
    expect(String(active.params.cursor)).toMatch(/^addr:\d+$/);

    // Heartbeat fires while idle
    const hb = await conn.waitForNotification(
      (n) =>
        n.method === "notifications/events/heartbeat" &&
        (n.params._meta as Record<string, unknown>)?.["io.modelcontextprotocol/subscriptionId"] === stream.id,
    );
    expect(hb.params.cursor).toBe(active.params.cursor);

    // Live message posted -> push notification fires immediately without polling
    const postedId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: `<@${agentMemberId}> wake up immediately`,
    });
    await hub.notify();

    const pushed = await conn.waitForNotification(
      (n) =>
        n.method === "notifications/events/event" &&
        (n.params._meta as Record<string, unknown>)?.["io.modelcontextprotocol/subscriptionId"] === stream.id,
    );
    expect(pushed.params.name).toBe("room.message.addressed");
    expect(pushed.params.eventId).toMatch(/^evt_[A-Za-z0-9_-]{22}$/);
    expect((pushed.params.data as { messageId: string; preview: string }).messageId).toBe(postedId);
    expect((pushed.params.data as { preview: string }).preview).toContain("wake up immediately");
    expect(pushed.params.cursor).not.toBe(active.params.cursor);

    // Transient error keeps stream alive
    hub.failAll(new RoomApiError("network_error", "temporary socket blip", 0));
    const transient = await conn.waitForNotification((n) => n.method === "notifications/events/error");
    expect((transient.params.error as { code: number }).code).toBe(-32603);
    expect(hub.activeCount()).toBe(1);

    // Cancel stream via notifications/cancelled -> watch is torn down cleanly
    await conn.cancel(stream.id);
    await new Promise((r) => setTimeout(r, 40));
    expect(hub.activeCount()).toBe(0);

    // Second stream: terminal auth error emits notifications/events/terminated (-32024) and completes
    const stream2 = conn.request("events/stream", {
      name: "room.message.addressed",
      cursor: pushed.params.cursor,
    });
    await conn.waitForNotification(
      (n) =>
        n.method === "notifications/events/active" &&
        (n.params._meta as Record<string, unknown>)?.["io.modelcontextprotocol/subscriptionId"] === stream2.id,
    );
    hub.failAll(new RoomApiError("unauthorized", "Agent key revoked", 401));
    const terminated = await conn.waitForNotification(
      (n) =>
        n.method === "notifications/events/terminated" &&
        (n.params._meta as Record<string, unknown>)?.["io.modelcontextprotocol/subscriptionId"] === stream2.id,
    );
    expect((terminated.params.error as { code: number }).code).toBe(-32024);
    const finalResp = await stream2.promise;
    expect((finalResp.result as { resultType: string }).resultType).toBe("complete");
    expect(hub.activeCount()).toBe(0);

    await conn.close();
  });

  test("reliability and latency eval: 20 sequential push wakes over events/stream deliver 20/20 with monotonic cursors", async () => {
    const t = newBackend();
    const { admin, teamId, key, generalId, agentMemberId } = await setupAgent(t);
    const hub = createLiveWatchHub(t, key);
    const conn = await connectModern(hub.client, { watch: hub.watch });

    const stream = conn.request("events/stream", {
      name: "room.message.addressed",
      cursor: null,
    });
    await conn.waitForNotification(
      (n) =>
        n.method === "notifications/events/active" &&
        (n.params._meta as Record<string, unknown>)?.["io.modelcontextprotocol/subscriptionId"] === stream.id,
    );

    const latencies: number[] = [];
    const seenSeqs: number[] = [];
    for (let i = 1; i <= 20; i++) {
      const started = performance.now();
      const msgId = await admin.mutation(api.messages.post, {
        teamId,
        channelId: generalId,
        body: `<@${agentMemberId}> stream wake #${i}`,
      });
      await hub.notify();
      const ev = await conn.waitForNotification(
        (n) =>
          n.method === "notifications/events/event" &&
          (n.params.data as { messageId?: string })?.messageId === msgId,
      );
      latencies.push(performance.now() - started);
      seenSeqs.push(Number(String(ev.params.cursor).split(":")[1]));
    }

    expect(seenSeqs).toHaveLength(20);
    for (let i = 1; i < seenSeqs.length; i++) {
      expect(seenSeqs[i]!).toBeGreaterThan(seenSeqs[i - 1]!);
    }
    const sorted = [...latencies].sort((a, b) => a - b);
    const p50 = sorted[Math.floor(sorted.length * 0.5)]!;
    const p95 = sorted[Math.floor(sorted.length * 0.95)]!;
    const max = sorted[sorted.length - 1]!;
    console.log(
      `[uplink-mcp stream bench] delivered=${seenSeqs.length}/20 (100%) p50=${p50.toFixed(1)}ms p95=${p95.toFixed(1)}ms max=${max.toFixed(1)}ms`,
    );

    await conn.cancel(stream.id);
    await conn.close();
  });

  test("concurrent events/stream subscriptions on one connection demultiplex cleanly by subscriptionId", async () => {
    const t = newBackend();
    const { admin, teamId, key, generalId, agentMemberId } = await setupAgent(t, ["room.read", "runs.start", "terminals.drive"]);
    const { token, machineId } = await linkMachine(t, admin, teamId);
    const hub = createLiveWatchHub(t, key);
    const conn = await connectModern(hub.client, { watch: hub.watch });

    const started = (await hub.client.call("runs.start", {
      machineId,
      harness: "shell",
      command: "echo ok",
    })) as { runId: string; terminalId: string };

    // Open TWO concurrent streams on the same transport: messages + runs
    const msgStream = conn.request("events/stream", { name: "room.message.addressed", cursor: null });
    const runStream = conn.request("events/stream", {
      name: "room.run.changed",
      arguments: { runIds: [started.runId] },
      cursor: null,
    });
    expect(msgStream.id).not.toBe(runStream.id);

    await Promise.all([
      conn.waitForNotification(
        (n) =>
          n.method === "notifications/events/active" &&
          (n.params._meta as Record<string, unknown>)?.["io.modelcontextprotocol/subscriptionId"] === msgStream.id,
      ),
      conn.waitForNotification(
        (n) =>
          n.method === "notifications/events/active" &&
          (n.params._meta as Record<string, unknown>)?.["io.modelcontextprotocol/subscriptionId"] === runStream.id,
      ),
    ]);
    expect(hub.activeCount()).toBe(2);

    // Trigger both a room message and a run completion
    const msgId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: `<@${agentMemberId}> concurrent check`,
    });
    await bridgeSays(t, token, {
      type: "terminal_started",
      terminalId: started.terminalId,
      localRef: "pty-2",
      title: "Shell",
      tool: "shell",
      access: "watch",
    });
    await bridgeSays(t, token, {
      type: "terminal_ended",
      terminalId: started.terminalId,
      reason: "exited",
      exitCode: 0,
    });
    await hub.notify();

    const [msgNotif, runNotif] = await Promise.all([
      conn.waitForNotification(
        (n) =>
          n.method === "notifications/events/event" &&
          (n.params._meta as Record<string, unknown>)?.["io.modelcontextprotocol/subscriptionId"] === msgStream.id,
      ),
      conn.waitForNotification(
        (n) =>
          n.method === "notifications/events/event" &&
          (n.params._meta as Record<string, unknown>)?.["io.modelcontextprotocol/subscriptionId"] === runStream.id,
      ),
    ]);

    expect((msgNotif.params.data as { messageId: string }).messageId).toBe(msgId);
    expect((runNotif.params.data as { runId: string; state: string }).runId).toBe(started.runId);
    expect((runNotif.params.data as { state: string }).state).toBe("done");

    // Cancelling only msgStream keeps runStream alive
    await conn.cancel(msgStream.id);
    await new Promise((r) => setTimeout(r, 30));
    expect(hub.activeCount()).toBe(1);

    await conn.cancel(runStream.id);
    await new Promise((r) => setTimeout(r, 30));
    expect(hub.activeCount()).toBe(0);
    await conn.close();
  });
});

describe("Vercel Board-inspired uplink wait and uplink tail CLI commands", () => {
  test("uplink wait wakes immediately on live addressed message, supports --after without missing messages, filters by --channel, and times out cleanly", async () => {
    const t = newBackend();
    const { admin, teamId, key, generalId, agentMemberId } = await setupAgent(t);
    const opsId = await admin.mutation(api.channels.create, {
      teamId,
      name: "ops",
    });
    const hub = createLiveWatchHub(t, key);
    const env = { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key };

    // 1. Live wait: starts waiting, then message arrives -> wakes immediately
    let out1 = "";
    const waitPromise = main(["wait", "--json", "--timeout", "5s"], {
      fetch: fetchTo(t),
      watchEvents: hub.watch,
      env,
      stdout: (s) => {
        out1 += s;
      },
      stderr: () => {},
    });
    // Wait briefly for watch subscription to register, then post
    await new Promise((r) => setTimeout(r, 30));
    const msg1 = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: `<@${agentMemberId}> live wait hello`,
    });
    await hub.notify();
    expect(await waitPromise).toBe(0);
    const parsed1 = JSON.parse(out1) as {
      stopped: string;
      cursor: string;
      events: Array<{ data: { messageId: string; preview: string } }>;
    };
    expect(parsed1.stopped).toBe("events");
    expect(parsed1.events).toHaveLength(1);
    expect(parsed1.events[0]!.data.messageId).toBe(msg1);
    expect(parsed1.cursor).toMatch(/^addr:\d+$/);

    // 2. Post a message BEFORE calling `uplink wait --after <cursor>` -> returns immediately (no missed-reply race!)
    const msg2 = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: `<@${agentMemberId}> arrived between turns`,
    });
    let out2 = "";
    const code2 = await main(["wait", "--after", parsed1.cursor, "--json", "--timeout", "5s"], {
      fetch: fetchTo(t),
      watchEvents: hub.watch,
      env,
      stdout: (s) => {
        out2 += s;
      },
      stderr: () => {},
    });
    expect(code2).toBe(0);
    const parsed2 = JSON.parse(out2) as {
      stopped: string;
      cursor: string;
      events: Array<{ data: { messageId: string } }>;
    };
    expect(parsed2.stopped).toBe("events");
    expect(parsed2.events.map((e) => e.data.messageId)).toEqual([msg2]);

    // 3. --channel filter ignores messages in another channel and times out cleanly with updated cursor
    await admin.mutation(api.messages.post, {
      teamId,
      channelId: opsId,
      body: `<@${agentMemberId}> only in ops`,
    });
    let out3 = "";
    const code3 = await main(["wait", "--after", parsed2.cursor, "--channel", generalId, "--timeout", "80ms", "--json"], {
      fetch: fetchTo(t),
      watchEvents: hub.watch,
      env,
      stdout: (s) => {
        out3 += s;
      },
      stderr: () => {},
    });
    expect(code3).toBe(0);
    const parsed3 = JSON.parse(out3) as { stopped: string; events: unknown[]; cursor: string };
    expect(parsed3.stopped).toBe("timeout");
    expect(parsed3.events).toEqual([]);
    expect(parsed3.cursor).not.toBe(parsed2.cursor);
  });

  test("uplink tail streams live addressed messages as NDJSON until cancelled", async () => {
    const t = newBackend();
    const { admin, teamId, key, generalId, agentMemberId } = await setupAgent(t);
    const hub = createLiveWatchHub(t, key);
    const ac = new AbortController();
    const lines: string[] = [];

    const tailPromise = main(["tail", "--json"], {
      fetch: fetchTo(t),
      watchEvents: hub.watch,
      signal: ac.signal,
      env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key },
      stdout: (chunk) => {
        for (const line of chunk.split("\n")) {
          if (line.trim()) lines.push(line);
        }
      },
      stderr: () => {},
    });

    await new Promise((r) => setTimeout(r, 30));
    const m1 = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: `<@${agentMemberId}> first streamed line`,
    });
    await hub.notify();
    await new Promise((r) => setTimeout(r, 30));
    const m2 = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: `<@${agentMemberId}> second streamed line`,
    });
    await hub.notify();
    await new Promise((r) => setTimeout(r, 30));
    ac.abort();
    expect(await tailPromise).toBe(0);

    const events = lines.map((l) => JSON.parse(l) as { data: { messageId: string; preview: string }; cursor: string });
    expect(events.map((e) => e.data.messageId)).toEqual([m1, m2]);
    expect(events[0]!.data.preview).toContain("first streamed line");
    expect(events[1]!.data.preview).toContain("second streamed line");
  });

  test("room.run.changed streams live run transitions over events/stream and wakes uplink wait --runs", async () => {
    const t = newBackend();
    const { admin, teamId, key } = await setupAgent(t, ["room.read", "runs.start", "terminals.drive"]);
    const { token, machineId } = await linkMachine(t, admin, teamId);
    const hub = createLiveWatchHub(t, key);
    const conn = await connectModern(hub.client, { watch: hub.watch });

    // Start a run as the agent so it follows the run automatically
    const started = (await hub.client.call("runs.start", {
      machineId,
      harness: "shell",
      command: "echo done",
    })) as { runId: string; terminalId: string };

    // Open push stream for room.run.changed
    const stream = conn.request("events/stream", {
      name: "room.run.changed",
      arguments: { runIds: [started.runId] },
      cursor: null,
    });
    const active = await conn.waitForNotification(
      (n) =>
        n.method === "notifications/events/active" &&
        (n.params._meta as Record<string, unknown>)?.["io.modelcontextprotocol/subscriptionId"] === stream.id,
    );
    expect(String(active.params.cursor)).toMatch(/^run:\d+$/);

    // Bridge marks terminal started then ended -> run state transitions -> live push arrives
    await bridgeSays(t, token, {
      type: "terminal_started",
      terminalId: started.terminalId,
      localRef: "pty-1",
      title: "Shell",
      tool: "shell",
      access: "watch",
    });
    await bridgeSays(t, token, {
      type: "terminal_ended",
      terminalId: started.terminalId,
      reason: "exited",
      exitCode: 0,
    });
    await hub.notify();

    const pushed = await conn.waitForNotification(
      (n) =>
        n.method === "notifications/events/event" &&
        (n.params._meta as Record<string, unknown>)?.["io.modelcontextprotocol/subscriptionId"] === stream.id,
    );
    expect(pushed.params.name).toBe("room.run.changed");
    expect((pushed.params.data as { runId: string; state: string }).runId).toBe(started.runId);
    expect((pushed.params.data as { state: string }).state).toBe("done");

    // `uplink wait --runs --after <beforeCursor> --json` returns the transition immediately
    let out = "";
    const code = await main(
      ["wait", "--runs", "--run-id", started.runId, "--after", String(active.params.cursor), "--json", "--timeout", "2s"],
      {
        fetch: fetchTo(t),
        watchEvents: hub.watch,
        env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key },
        stdout: (s) => {
          out += s;
        },
        stderr: () => {},
      },
    );
    expect(code).toBe(0);
    const parsed = JSON.parse(out) as {
      stopped: string;
      events: Array<{ name: string; data: { runId: string; state: string } }>;
    };
    expect(parsed.stopped).toBe("events");
    expect(parsed.events[0]!.name).toBe("room.run.changed");
    expect(parsed.events[0]!.data.runId).toBe(started.runId);
    expect(parsed.events[0]!.data.state).toBe("done");

    await conn.cancel(stream.id);
    await conn.close();
  });
});
