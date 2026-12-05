import { api } from "@uplink-room/backend/api";
import { InMemoryTransport, type JSONRPCMessage } from "@modelcontextprotocol/server";
import { describe, expect, test } from "vitest";
import { main } from "../src/cli.ts";
import { RoomApiError, RoomClient } from "../src/client.ts";
import { serveRoomMcp } from "../src/mcp.ts";
import { formatEventLine, streamRoomEvents, type EventOccurrence } from "../src/mcpEvents.ts";
import { fetchTo, newBackend, newTeamWithAgent, SITE_URL } from "./support.ts";

const MODERN_META = {
  "io.modelcontextprotocol/protocolVersion": "2026-07-28",
  "io.modelcontextprotocol/clientInfo": { name: "task-events-test", version: "1.0.0" },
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
        if (sub.active) {
          onError?.(e instanceof RoomApiError ? e : new RoomApiError("watch_failed", String(e), 0));
        }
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
        if (sub.active) {
          sub.onError?.(e instanceof RoomApiError ? e : new RoomApiError("watch_failed", String(e), 0));
        }
      }
    }
  };
  return { client, watch, notify };
}

function createRpcClient(transport: InMemoryTransport) {
  let nextId = 1;
  const pending = new Map<number, (msg: Record<string, unknown>) => void>();
  const notifications: Array<{ method: string; params: Record<string, unknown> }> = [];
  const waiters: Array<() => void> = [];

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
    if ("method" in msg && typeof msg.method === "string") {
      notifications.push({
        method: msg.method,
        params: (msg.params ?? {}) as Record<string, unknown>,
      });
      for (const w of waiters.splice(0)) w();
    }
  };

  const request = (method: string, params: Record<string, unknown> = {}) => {
    const id = nextId++;
    const response = new Promise<Record<string, unknown>>((resolve) => {
      pending.set(id, resolve);
    });
    void transport.send({
      jsonrpc: "2.0",
      id,
      method,
      params: { ...params, _meta: MODERN_META },
    } as JSONRPCMessage);
    return { id, response };
  };

  const cancel = (requestId: number) => {
    void transport.send({
      jsonrpc: "2.0",
      method: "notifications/cancelled",
      params: { requestId },
    } as JSONRPCMessage);
  };

  const waitForNotification = async (
    pred: (n: { method: string; params: Record<string, unknown> }) => boolean,
    timeoutMs = 5_000,
  ) => {
    const deadline = Date.now() + timeoutMs;
    while (Date.now() < deadline) {
      const found = notifications.find(pred);
      if (found) return found;
      await new Promise<void>((resolve) => {
        const timer = setTimeout(resolve, 20);
        waiters.push(() => {
          clearTimeout(timer);
          resolve();
        });
      });
    }
    throw new Error(`Timed out waiting for notification; saw ${notifications.length}`);
  };

  return { request, cancel, notifications, waitForNotification };
}

async function waitFor(pred: () => boolean, timeoutMs = 5_000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (pred()) return;
    await new Promise((r) => setTimeout(r, 15));
  }
  throw new Error("Timed out waiting for condition");
}

describe("SEP-3415 room.task.changed events and CLI --tasks support", () => {
  test("events/list advertises push-only room.task.changed, events/poll returns -32026, and events/stream pushes DAG lifecycle transitions", async () => {
    const t = newBackend();
    const { teamId, admin, key } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
      "work.manage",
    ]);
    const hub = createLiveWatchHub(t, key);

    // Pre-existing baseline task must NOT be emitted on initial cursor: null stream.
    await admin.mutation(api.tasks.create, { teamId, title: "Pre-existing baseline task" });

    const [clientTransport, serverTransport] = InMemoryTransport.createLinkedPair();
    const mcp = serveRoomMcp(hub.client, {
      transport: serverTransport,
      watch: hub.watch,
    });
    const rpc = createRpcClient(clientTransport);
    await clientTransport.start();
    await rpc.request("server/discover").response;

    // 1. events/list includes room.task.changed with push-only delivery
    const listed = (await rpc.request("events/list").response) as {
      result?: { events: Array<{ name: string; delivery: string[] }> };
    };
    const desc = listed.result?.events.find((e) => e.name === "room.task.changed");
    expect(desc).toBeDefined();
    expect(desc?.delivery).toEqual(["push"]);

    // 2. events/poll rejects push-only room.task.changed with -32026 Unsupported
    const polled = (await rpc.request("events/poll", {
      name: "room.task.changed",
      cursor: null,
    }).response) as { error?: { code: number } };
    expect(polled.error?.code).toBe(-32026);

    // 3. Invalid arguments rejected with -32602 InvalidParams
    const badArgs = (await rpc.request("events/stream", {
      name: "room.task.changed",
      arguments: { readyOnly: "yes" },
      cursor: null,
    }).response) as { error?: { code: number } };
    expect(badArgs.error?.code).toBe(-32602);

    // 4. Open live SEP-3415 stream and verify full DAG lifecycle:
    //    created (ready) -> created (blocked) -> closed (prereq) + ready (dependent) -> reopened -> closed again!
    const streamReq = rpc.request("events/stream", {
      name: "room.task.changed",
      arguments: {},
      cursor: null,
    });
    const active = await rpc.waitForNotification((n) => n.method === "notifications/events/active");
    expect(active.params.cursor).toBe("task:0");
    expect(active.params.truncated).toBe(false);

    const tA = await admin.mutation(api.tasks.create, { teamId, title: "Build API" });
    const tB = await admin.mutation(api.tasks.create, {
      teamId,
      title: "Deploy UI",
      needs: [tA],
    });
    await hub.notify();

    await rpc.waitForNotification(
      (n) =>
        n.method === "notifications/events/event" &&
        (n.params.data as { taskId?: string })?.taskId === tB,
    );
    const createdEvents = rpc.notifications
      .filter((n) => n.method === "notifications/events/event")
      .map((n) => n.params);
    expect(createdEvents).toHaveLength(2);
    expect(createdEvents[0]).toMatchObject({
      name: "room.task.changed",
      cursor: "task:1",
      data: { taskId: tA, change: "created", ready: true, openNeedIds: [] },
    });
    expect(createdEvents[1]).toMatchObject({
      name: "room.task.changed",
      cursor: "task:2",
      data: { taskId: tB, change: "created", ready: false, openNeedIds: [tA] },
    });

    // Closing tA emits BOTH tA closed AND tB ready!
    await t.run(async (ctx) => {
      await ctx.db.patch(tA, { closedAt: Date.now() });
    });
    await hub.notify();
    await rpc.waitForNotification(
      (n) =>
        n.method === "notifications/events/event" &&
        (n.params.data as { taskId?: string; change?: string })?.taskId === tB &&
        (n.params.data as { change?: string })?.change === "ready",
    );

    // Reopen tA and close tA a second time -> unique eventIds, never dropped by seenIds!
    await t.run(async (ctx) => {
      await ctx.db.patch(tA, { closedAt: undefined });
    });
    await hub.notify();
    await rpc.waitForNotification(
      (n) =>
        n.method === "notifications/events/event" &&
        (n.params.data as { taskId?: string; change?: string })?.taskId === tA &&
        (n.params.data as { change?: string })?.change === "reopened",
    );

    await t.run(async (ctx) => {
      await ctx.db.patch(tA, { closedAt: Date.now() });
    });
    await hub.notify();
    await waitFor(
      () =>
        rpc.notifications.filter(
          (n) =>
            n.method === "notifications/events/event" &&
            (n.params.data as { taskId?: string; change?: string })?.taskId === tA &&
            (n.params.data as { change?: string })?.change === "closed",
        ).length === 2,
    );

    const closedAEvents = rpc.notifications
      .filter(
        (n) =>
          n.method === "notifications/events/event" &&
          (n.params.data as { taskId?: string; change?: string })?.taskId === tA &&
          (n.params.data as { change?: string })?.change === "closed",
      )
      .map((n) => n.params.eventId);
    expect(closedAEvents[0]).not.toBe(closedAEvents[1]);

    rpc.cancel(streamReq.id);
    await mcp.close();
  });

  test("supports readyOnly, projectId scoping, non-null cursor truncation signal, and never marks private tasks ready", async () => {
    const t = newBackend();
    const { teamId, admin, key } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
      "work.manage",
    ]);
    const hub = createLiveWatchHub(t, key);

    const p1 = await admin.mutation(api.projects.create, { teamId, name: "Project Alpha" });
    const p2 = await admin.mutation(api.projects.create, { teamId, name: "Project Beta" });
    const privCh = await admin.mutation(api.channels.createPrivate, {
      teamId,
      name: "secret-ops",
      memberIds: [],
    });

    const ac = new AbortController();
    let activeInfo: { cursor: string; truncated: boolean } | undefined;
    const seen: EventOccurrence[] = [];

    // Pass non-null cursor + projectId + readyOnly -> signals truncated: true and monotonic cursors from task:5!
    const running = streamRoomEvents(
      hub.client,
      {
        name: "room.task.changed",
        arguments: { projectId: p1, readyOnly: true },
        cursor: "task:5",
        signal: ac.signal,
        watch: hub.watch,
      },
      {
        onActive: (info) => {
          activeInfo = info;
        },
        onEvent: (ev) => {
          seen.push(ev);
        },
      },
    );

    await waitFor(() => activeInfo !== undefined);
    expect(activeInfo).toEqual({ cursor: "task:5", truncated: true });

    // Task in p2 -> ignored (wrong project)
    await admin.mutation(api.tasks.create, { teamId, projectId: p2, title: "Other project task" });
    // Private task in p1 (directChannelId = privCh that agent is NOT in) -> private: true, ready: false -> ignored!
    const privTask = await admin.mutation(api.tasks.create, {
      teamId,
      projectId: p1,
      title: "Secret task",
    });
    await t.run(async (ctx) => {
      await ctx.db.patch(privTask, { directChannelId: privCh });
    });
    // Blocked task B depending on prerequisite A in p1:
    // A is ready (emits), B is blocked (suppressed by readyOnly).
    const tA = await admin.mutation(api.tasks.create, {
      teamId,
      projectId: p1,
      title: "Alpha Prereq A",
    });
    const tB = await admin.mutation(api.tasks.create, {
      teamId,
      projectId: p1,
      title: "Alpha Dependent B",
      needs: [tA],
    });
    await hub.notify();
    await waitFor(() => seen.length === 1);
    expect(seen[0]).toMatchObject({
      cursor: "task:6",
      data: { taskId: tA, change: "created", ready: true, projectId: p1 },
    });

    // Editing blocked B's title does NOT wake readyOnly.
    await admin.mutation(api.tasks.update, { teamId, taskId: tB, title: "Alpha Dependent B (edited)" });
    await hub.notify();
    await new Promise((r) => setTimeout(r, 40));
    expect(seen).toHaveLength(1);

    // Closing A wakes ONLY B (`change: "ready"`), NOT A's `"closed"` event!
    await t.run(async (ctx) => {
      await ctx.db.patch(tA, { closedAt: Date.now() });
    });
    await hub.notify();
    await waitFor(() => seen.length === 2);
    expect(seen[1]).toMatchObject({
      cursor: "task:7",
      data: { taskId: tB, change: "ready", ready: true, openNeedIds: [] },
    });
    expect(formatEventLine(seen[1]!)).toContain("(ready)");
    expect(formatEventLine(seen[1]!)).toContain("Alpha Dependent B (edited)");

    ac.abort();
    await running;
  });

  test("CLI wait --tasks --ready and listen --tasks --ready --exec wake on DAG unblocking and reject invalid flag combinations", async () => {
    const t = newBackend();
    const { teamId, admin, key } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
      "work.manage",
    ]);
    const hub = createLiveWatchHub(t, key);

    const tPrereq = await admin.mutation(api.tasks.create, { teamId, title: "Run migrations" });
    const tBlocked = await admin.mutation(api.tasks.create, {
      teamId,
      title: "Smoke test release",
      needs: [tPrereq],
    });

    // 1. CLI wait --tasks --ready wakes immediately when tPrereq closes!
    let waitOut = "";
    const waitPromise = main(["wait", "--tasks", "--ready", "--timeout", "5s", "--json"], {
      env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key },
      fetch: fetchTo(t),
      watchEvents: hub.watch,
      stdout: (s) => {
        waitOut += s;
      },
      stderr: () => {},
    });

    await new Promise((r) => setTimeout(r, 80));
    await t.run(async (ctx) => {
      await ctx.db.patch(tPrereq, { closedAt: Date.now() });
    });
    await hub.notify();

    expect(await waitPromise).toBe(0);
    const parsedWait = JSON.parse(waitOut.trim()) as {
      stopped: string;
      events: EventOccurrence[];
    };
    expect(parsedWait.stopped).toBe("events");
    expect(parsedWait.events).toHaveLength(1);
    expect(parsedWait.events[0]!.data).toMatchObject({
      taskId: tBlocked,
      change: "ready",
      ready: true,
    });

    // 2. CLI listen --tasks --ready --once --exec runs handler with UPLINK_EVENT_JSON
    let listenOut = "";
    const execCmd = `${JSON.stringify(process.execPath)} -e "const ev = JSON.parse(process.env.UPLINK_EVENT_JSON); console.log('WAKE:' + ev.data.change + ':' + ev.data.title)"`;
    const listenPromise = main(["listen", "--tasks", "--ready", "--once", "--exec", execCmd, "--json"], {
      env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key },
      fetch: fetchTo(t),
      watchEvents: hub.watch,
      stdout: (s) => {
        listenOut += s;
      },
      stderr: () => {},
    });

    await new Promise((r) => setTimeout(r, 80));
    await admin.mutation(api.tasks.create, { teamId, title: "Publish changelog" });
    await hub.notify();

    expect(await listenPromise).toBe(0);
    const lines = listenOut
      .trim()
      .split("\n")
      .map((l) => JSON.parse(l) as { type: string; stdout?: string });
    const handled = lines.find((l) => l.type === "handled");
    expect(handled?.stdout?.trim()).toBe("WAKE:created:Publish changelog");

    // 3. Invalid flag combinations rejected with exit code 1
    for (const badArgs of [
      ["wait", "--ready"],
      ["wait", "--project", "p1"],
      ["wait", "--tasks", "--after", "task:1"],
      ["wait", "--tasks", "--after-message", "m1"],
      ["wait", "--tasks", "--channel", "c1"],
      ["wait", "--tasks", "--runs"],
      ["wait", "--tasks", "--pair", "p1"],
    ]) {
      let errText = "";
      const code = await main(badArgs, {
        env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key },
        stdout: () => {},
        stderr: (s) => {
          errText += s;
        },
      });
      expect(code, `expected failure for ${badArgs.join(" ")}`).toBe(1);
      expect(errText.length).toBeGreaterThan(0);
    }
  });

  test("accounts for channel-redacted prerequisites via authoritative backend readiness and batches sibling readiness transitions in wait", async () => {
    const t = newBackend();
    const { teamId, admin, key } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
      "work.manage",
    ]);

    // --- Part 1: channel-limited agent key (ADR 0049) ---
    const pAllowed = await admin.mutation(api.projects.create, { teamId, name: "Allowed Proj" });
    const pHidden = await admin.mutation(api.projects.create, { teamId, name: "Hidden Proj" });
    const projects = await admin.query(api.projects.list, { teamId });
    const allowedChId = projects.find((p) => p.projectId === pAllowed)!.channelId;

    const scopedAgentId = await admin.mutation(api.agents.add, {
      teamId,
      name: "Scoped Worker",
      connection: "http",
    });
    const { keyId: scopedKeyId, secret: scopedKey } = await admin.mutation(api.agents.createKey, {
      teamId,
      agentId: scopedAgentId,
      name: "scoped",
      scopes: ["room.read", "messages.post"],
    });
    await admin.mutation(api.agents.setKeyChannels, {
      teamId,
      keyId: scopedKeyId,
      channelIds: [allowedChId],
    });
    const scopedHub = createLiveWatchHub(t, scopedKey);

    const ac = new AbortController();
    const readyEvents: EventOccurrence[] = [];
    let streamActive = false;
    const stream = streamRoomEvents(
      scopedHub.client,
      {
        name: "room.task.changed",
        arguments: { projectId: pAllowed, readyOnly: true },
        cursor: null,
        signal: ac.signal,
        watch: scopedHub.watch,
      },
      {
        onActive: () => {
          streamActive = true;
        },
        onEvent: (ev) => {
          readyEvents.push(ev);
        },
      },
    );
    await waitFor(() => streamActive);

    // Task in Hidden Proj (outside scopedKey's channels) blocks a task in Allowed Proj!
    const tHiddenPrereq = await admin.mutation(api.tasks.create, {
      teamId,
      projectId: pHidden,
      title: "Secret prerequisite in Hidden Proj",
    });
    const tAllowedDep = await admin.mutation(api.tasks.create, {
      teamId,
      projectId: pAllowed,
      title: "Allowed task blocked by hidden prerequisite",
      needs: [tHiddenPrereq],
    });
    await scopedHub.notify();

    // Scoped key sees empty visible `needs`, YET backend `ready` is false -> MUST NOT wake readyOnly!
    const scopedBoard = (await scopedHub.client.call("tasks.board", {
      projectId: pAllowed,
      includeClosed: true,
    })) as Array<{ taskId: string; needs: unknown[]; ready: boolean }>;
    const depCard = scopedBoard.find((c) => c.taskId === tAllowedDep)!;
    expect(depCard.needs).toEqual([]);
    expect(depCard.ready).toBe(false);
    await new Promise((r) => setTimeout(r, 50));
    expect(readyEvents).toHaveLength(0);

    // Closing the hidden prerequisite flips authoritative `ready` to true -> wakes readyOnly without leaking hidden ID!
    await t.run(async (ctx) => {
      await ctx.db.patch(tHiddenPrereq, { closedAt: Date.now() });
    });
    await scopedHub.notify();
    await waitFor(() => readyEvents.length === 1);
    expect(readyEvents[0]!.data).toMatchObject({
      taskId: tAllowedDep,
      change: "ready",
      ready: true,
      openNeedIds: [],
    });
    ac.abort();
    await stream;

    // --- Part 2: sibling readiness batching in `uplink wait --tasks --ready` ---
    const hub = createLiveWatchHub(t, key);
    const tRoot = await admin.mutation(api.tasks.create, { teamId, title: "Shared root prereq" });
    const tSib1 = await admin.mutation(api.tasks.create, {
      teamId,
      title: "Sibling dependent 1",
      needs: [tRoot],
    });
    const tSib2 = await admin.mutation(api.tasks.create, {
      teamId,
      title: "Sibling dependent 2",
      needs: [tRoot],
    });

    let waitOut = "";
    const waitPromise = main(["wait", "--tasks", "--ready", "--timeout", "5s", "--json"], {
      env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key },
      fetch: fetchTo(t),
      watchEvents: hub.watch,
      stdout: (s) => {
        waitOut += s;
      },
      stderr: () => {},
    });

    await new Promise((r) => setTimeout(r, 80));
    await t.run(async (ctx) => {
      await ctx.db.patch(tRoot, { closedAt: Date.now() });
    });
    await hub.notify();

    expect(await waitPromise).toBe(0);
    const parsed = JSON.parse(waitOut.trim()) as {
      stopped: string;
      events: EventOccurrence[];
    };
    expect(parsed.stopped).toBe("events");
    expect(parsed.events.map((e) => e.data.taskId).sort()).toEqual([tSib1, tSib2].sort());
    expect(parsed.events.every((e) => e.data.change === "ready" && e.data.ready === true)).toBe(true);
  });
});
