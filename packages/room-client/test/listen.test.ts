import { api } from "@uplink-room/backend/api";
import { InMemoryTransport } from "@modelcontextprotocol/server";
import { describe, expect, test } from "vitest";
import { main } from "../src/cli.ts";
import { RoomApiError, RoomClient } from "../src/client.ts";
import { serveRoomMcp } from "../src/mcp.ts";
import { openMcpEventStream, runWakeExec } from "../src/mcpEventClient.ts";
import { fetchTo, newBackend, newTeamWithAgent, SITE_URL } from "./support.ts";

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
        sub.onError?.(err instanceof RoomApiError ? err : new RoomApiError("watch_failed", String(err), 0));
      });
    return () => {
      sub.active = false;
      subs.delete(sub);
    };
  };
  const notify = async () => {
    for (const sub of Array.from(subs)) {
      if (!sub.active) continue;
      const res = await client.call(sub.fn, sub.args);
      if (sub.active) sub.onUpdate(res);
    }
  };
  return { client, watch, notify, activeCount: () => subs.size };
}

describe("SEP-3415 stdio event client and uplink listen CLI", () => {
  test("openMcpEventStream negotiates 2026-07-28 against serveRoomMcp and receives live pushed events with clean cancel", async () => {
    const t = newBackend();
    const { admin, teamId, key, generalId } = await newTeamWithAgent(t);
    const hub = createLiveWatchHub(t, key);
    const me = (await hub.client.call("members.me")) as { memberId: string };

    const [serverSide, clientSide] = InMemoryTransport.createLinkedPair();
    const serverHandle = serveRoomMcp(hub.client, { transport: serverSide, watch: hub.watch });
    const ac = new AbortController();
    const received: Array<{ eventId: string; cursor: string; data: Record<string, unknown> }> = [];
    let activeCursor = "";
    let resolveActive: (() => void) | undefined;
    let resolveEvent: (() => void) | undefined;
    const activeReady = new Promise<void>((r) => {
      resolveActive = r;
    });
    const eventReady = new Promise<void>((r) => {
      resolveEvent = r;
    });

    const runPromise = openMcpEventStream({
      transport: clientSide,
      name: "room.message.addressed",
      signal: ac.signal,
      onActive: ({ cursor }) => {
        activeCursor = cursor ?? "";
        resolveActive?.();
      },
      onEvent: (ev) => {
        received.push(ev);
        resolveEvent?.();
      },
    });

    await activeReady;
    expect(activeCursor).toMatch(/^addr:\d+$/);

    const msgId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: `<@${me.memberId}> wake via openMcpEventStream`,
    });
    await hub.notify();
    await eventReady;

    expect(received).toHaveLength(1);
    expect(received[0]!.eventId).toMatch(/^evt_[A-Za-z0-9_-]{22}$/);
    expect(received[0]!.data.messageId).toBe(msgId);
    expect(received[0]!.cursor).not.toBe(activeCursor);

    ac.abort();
    const result = await runPromise;
    expect(result.cursor).toBe(received[0]!.cursor);
    await new Promise((r) => setTimeout(r, 30));
    expect(hub.activeCount()).toBe(0);
    await serverHandle.close();
  });

  test("uplink listen --exec runs a handler sequentially on each live event and exits cleanly with --once", async () => {
    const t = newBackend();
    const { admin, teamId, key, generalId } = await newTeamWithAgent(t);
    const hub = createLiveWatchHub(t, key);
    const me = (await hub.client.call("members.me")) as { memberId: string };

    const lines: string[] = [];
    const cmd = `${JSON.stringify(process.execPath)} -e "const ev = JSON.parse(process.env.UPLINK_EVENT_JSON); process.stdout.write('WOKE:' + ev.data.messageId + ':' + process.env.UPLINK_EVENT_CURSOR + '\\n')"`;

    const listenPromise = main(["listen", "--exec", cmd, "--once", "--json"], {
      fetch: fetchTo(t),
      watchEvents: hub.watch,
      env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key },
      stdout: (chunk) => {
        for (const line of chunk.split("\n")) {
          if (line.trim()) lines.push(line);
        }
      },
      stderr: () => {},
    });

    await new Promise((r) => setTimeout(r, 40));
    const msgId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: `<@${me.memberId}> trigger listen exec`,
    });
    await hub.notify();

    expect(await listenPromise).toBe(0);
    const records = lines.map((l) => JSON.parse(l) as { type: string; event?: { data: { messageId: string }; cursor: string }; exitCode?: number; stdout?: string });
    const woke = records.find((r) => r.type === "handled");
    expect(woke?.exitCode).toBe(0);
    expect(woke?.event?.data.messageId).toBe(msgId);
    expect(woke?.stdout?.trim()).toBe(`WOKE:${msgId}:${woke?.event?.cursor}`);
  });

  test("runWakeExec tolerates commands that close stdin immediately without emitting uncaught EPIPE", async () => {
    const res = await runWakeExec(
      `${JSON.stringify(process.execPath)} -e "process.exit(0)"`,
      {
        eventId: "evt_0123456789abcdef012345",
        name: "room.message.addressed",
        timestamp: new Date().toISOString(),
        data: { messageId: "m1", channelId: "c1", preview: "x".repeat(4096) },
        cursor: "addr:1",
      },
    );
    expect(res.exitCode).toBe(0);
  });

  test("openMcpEventStream aborts cleanly during a stalled server/discover handshake and closes transport", async () => {
    let closed = false;
    const stalledTransport = {
      async start() {},
      async send() {},
      async close() {
        closed = true;
      },
    };
    const ac = new AbortController();
    const p = openMcpEventStream({
      transport: stalledTransport,
      name: "room.message.addressed",
      cursor: "addr:5",
      signal: ac.signal,
      onEvent: () => {},
    });
    await new Promise((r) => setTimeout(r, 20));
    ac.abort();
    const res = await p;
    expect(res.cursor).toBe("addr:5");
    expect(closed).toBe(true);
  });

  test("openMcpEventStream returns the last handled cursor when aborted with queued events still pending", async () => {
    const [serverSide, clientSide] = InMemoryTransport.createLinkedPair();
    serverSide.onmessage = (raw) => {
      const msg = raw as { id?: number; method?: string };
      if (msg.method === "server/discover" && msg.id !== undefined) {
        void serverSide.send({
          jsonrpc: "2.0",
          id: msg.id,
          result: { capabilities: { extensions: { "io.modelcontextprotocol/events": {} } } },
        });
      } else if (msg.method === "events/stream" && msg.id !== undefined) {
        const meta = { "io.modelcontextprotocol/subscriptionId": msg.id };
        void serverSide.send({
          jsonrpc: "2.0",
          method: "notifications/events/active",
          params: { cursor: "addr:0", truncated: false, _meta: meta },
        });
        for (const seq of [1, 2, 3]) {
          void serverSide.send({
            jsonrpc: "2.0",
            method: "notifications/events/event",
            params: {
              eventId: `evt_test_${seq}`,
              name: "room.message.addressed",
              timestamp: new Date().toISOString(),
              data: { seq },
              cursor: `addr:${seq}`,
              _meta: meta,
            },
          });
        }
      }
    };
    await serverSide.start();

    const ac = new AbortController();
    const handled: string[] = [];
    const res = await openMcpEventStream({
      transport: clientSide,
      name: "room.message.addressed",
      signal: ac.signal,
      onEvent: async (ev) => {
        handled.push(ev.cursor);
        // Simulate async work so addr:2 and addr:3 arrive and queue before aborting.
        await new Promise((r) => setTimeout(r, 25));
        ac.abort();
      },
    });
    expect(handled).toEqual(["addr:1"]);
    expect(res.cursor).toBe("addr:1");
    await serverSide.close();
  });
});
