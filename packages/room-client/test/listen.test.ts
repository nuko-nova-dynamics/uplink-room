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

  test("openMcpEventStream rejects invalid transport/connect/reconnect combinations", async () => {
    const [, clientSide] = InMemoryTransport.createLinkedPair();
    const ac = new AbortController();
    await expect(
      openMcpEventStream({
        transport: clientSide,
        reconnect: true,
        name: "room.message.addressed",
        signal: ac.signal,
        onEvent: () => {},
      }),
    ).rejects.toThrow(/reconnect requires connect or command/i);

    await expect(
      openMcpEventStream({
        transport: clientSide,
        connect: () => clientSide,
        name: "room.message.addressed",
        signal: ac.signal,
        onEvent: () => {},
      }),
    ).rejects.toThrow(/either transport or connect/i);
  });

  test("openMcpEventStream reconnects after unexpected server disconnect, resumes from handled cursor, and delivers downtime events", async () => {
    const t = newBackend();
    const { admin, teamId, key, generalId } = await newTeamWithAgent(t);
    const hub = createLiveWatchHub(t, key);
    const me = (await hub.client.call("members.me")) as { memberId: string };

    const servers: Array<ReturnType<typeof serveRoomMcp>> = [];
    const reconnects: Array<{ attempt: number; cursor: string | null; delayMs: number }> = [];
    const received: Array<{ eventId: string; cursor: string; messageId: string }> = [];
    const ac = new AbortController();

    let resolveFirst!: () => void;
    let resolveSecond!: () => void;
    const firstDone = new Promise<void>((r) => {
      resolveFirst = r;
    });
    const secondDone = new Promise<void>((r) => {
      resolveSecond = r;
    });

    let activeCount = 0;
    let resolveFirstActive!: () => void;
    const firstActive = new Promise<void>((r) => {
      resolveFirstActive = r;
    });

    const streamPromise = openMcpEventStream({
      connect: () => {
        const [serverSide, clientSide] = InMemoryTransport.createLinkedPair();
        servers.push(serveRoomMcp(hub.client, { transport: serverSide, watch: hub.watch }));
        return clientSide;
      },
      reconnect: true,
      retryBaseMs: 15,
      maxRetryMs: 60,
      name: "room.message.addressed",
      signal: ac.signal,
      onActive: () => {
        activeCount++;
        if (activeCount === 1) resolveFirstActive();
      },
      onReconnect: ({ attempt, cursor, delayMs }) => {
        reconnects.push({ attempt, cursor, delayMs });
      },
      onEvent: (ev) => {
        received.push({
          eventId: ev.eventId,
          cursor: ev.cursor,
          messageId: String(ev.data.messageId),
        });
        if (received.length === 1) resolveFirst();
        if (received.length === 2) resolveSecond();
      },
    });

    await firstActive;
    const msg1 = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: `<@${me.memberId}> before disconnect`,
    });
    await hub.notify();
    await firstDone;

    // Simulate an unexpected server crash / stdio pipe drop, then post while offline.
    await servers[0]!.close();
    const msg2 = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: `<@${me.memberId}> posted during downtime`,
    });

    await secondDone;
    ac.abort();
    const res = await streamPromise;

    expect(servers).toHaveLength(2);
    expect(reconnects).toHaveLength(1);
    expect(reconnects[0]!.attempt).toBe(1);
    expect(reconnects[0]!.cursor).toBe(received[0]!.cursor);
    expect(received.map((r) => r.messageId)).toEqual([msg1, msg2]);
    expect(res.cursor).toBe(received[1]!.cursor);

    for (const s of servers) await s.close();
  });

  test("heartbeat watchdog rejects stalled stream when reconnect is false and stays alive while heartbeats arrive", async () => {
    const [serverSide, clientSide] = InMemoryTransport.createLinkedPair();
    let hbCount = 0;
    let timer: ReturnType<typeof setInterval> | undefined;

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
          params: { cursor: "addr:0", truncated: false, heartbeatMs: 25, _meta: meta },
        });
        // Emit 2 heartbeats (resetting the 50ms watchdog), then go silent to simulate a wedged peer.
        timer = setInterval(() => {
          hbCount++;
          if (hbCount <= 2) {
            void serverSide.send({
              jsonrpc: "2.0",
              method: "notifications/events/heartbeat",
              params: { cursor: "addr:0", _meta: meta },
            });
          } else if (timer) {
            clearInterval(timer);
            timer = undefined;
          }
        }, 20);
      }
    };
    await serverSide.start();

    const ac = new AbortController();
    try {
      await expect(
        openMcpEventStream({
          transport: clientSide,
          name: "room.message.addressed",
          heartbeatMissedLimit: 2,
          signal: ac.signal,
          onEvent: () => {},
        }),
      ).rejects.toThrow(/stalled: missed 2 heartbeats/i);
      expect(hbCount).toBeGreaterThanOrEqual(2);
    } finally {
      if (timer) clearInterval(timer);
      await serverSide.close();
    }
  });

  test("heartbeat watchdog triggers reconnect, resumes from cursor, and deduplicates overlapping eventIds", async () => {
    const seenStreamCursors: Array<string | null> = [];
    const reconnects: Array<{ attempt: number; cursor: string | null; message: string }> = [];
    const handled: string[] = [];
    const servers: InMemoryTransport[] = [];
    const ac = new AbortController();

    const res = await openMcpEventStream({
      connect: ({ attempt }) => {
        const [serverSide, clientSide] = InMemoryTransport.createLinkedPair();
        servers.push(serverSide);
        serverSide.onmessage = (raw) => {
          const msg = raw as { id?: number; method?: string; params?: { cursor?: string | null } };
          if (msg.method === "server/discover" && msg.id !== undefined) {
            void serverSide.send({
              jsonrpc: "2.0",
              id: msg.id,
              result: { capabilities: { extensions: { "io.modelcontextprotocol/events": {} } } },
            });
          } else if (msg.method === "events/stream" && msg.id !== undefined) {
            const meta = { "io.modelcontextprotocol/subscriptionId": msg.id };
            seenStreamCursors.push(msg.params?.cursor ?? null);
            void serverSide.send({
              jsonrpc: "2.0",
              method: "notifications/events/active",
              params: {
                cursor: msg.params?.cursor ?? "addr:0",
                truncated: false,
                heartbeatMs: 25,
                _meta: meta,
              },
            });
            if (attempt === 1) {
              // Deliver event 1, then never send heartbeats so watchdog fires after 50ms.
              void serverSide.send({
                jsonrpc: "2.0",
                method: "notifications/events/event",
                params: {
                  eventId: "evt_boundary_1",
                  name: "room.message.addressed",
                  timestamp: new Date().toISOString(),
                  data: { seq: 1 },
                  cursor: "addr:1",
                  _meta: meta,
                },
              });
            } else {
              // Simulate inclusive boundary replay of evt_boundary_1 followed by fresh evt_boundary_2.
              void serverSide.send({
                jsonrpc: "2.0",
                method: "notifications/events/event",
                params: {
                  eventId: "evt_boundary_1",
                  name: "room.message.addressed",
                  timestamp: new Date().toISOString(),
                  data: { seq: 1 },
                  cursor: "addr:1",
                  _meta: meta,
                },
              });
              void serverSide.send({
                jsonrpc: "2.0",
                method: "notifications/events/event",
                params: {
                  eventId: "evt_boundary_2",
                  name: "room.message.addressed",
                  timestamp: new Date().toISOString(),
                  data: { seq: 2 },
                  cursor: "addr:2",
                  _meta: meta,
                },
              });
            }
          }
        };
        void serverSide.start();
        return clientSide;
      },
      reconnect: true,
      heartbeatMissedLimit: 2,
      retryBaseMs: 10,
      maxRetryMs: 40,
      name: "room.message.addressed",
      signal: ac.signal,
      onReconnect: ({ attempt, cursor, error }) => {
        reconnects.push({ attempt, cursor, message: error.message });
      },
      onEvent: (ev) => {
        handled.push(ev.eventId);
        if (ev.eventId === "evt_boundary_2") ac.abort();
      },
    });

    expect(seenStreamCursors).toEqual([null, "addr:1"]);
    expect(reconnects).toHaveLength(1);
    expect(reconnects[0]!.cursor).toBe("addr:1");
    expect(reconnects[0]!.message).toMatch(/missed 2 heartbeats/i);
    expect(handled).toEqual(["evt_boundary_1", "evt_boundary_2"]);
    expect(res.cursor).toBe("addr:2");
    for (const s of servers) await s.close();
  });

  test("terminal SEP-3415 errors and handler exceptions never trigger reconnect", async () => {
    const cases: Array<{
      label: string;
      mode: "terminated" | "forbidden" | "not_found" | "unsupported" | "invalid_params" | "no_capability" | "handler";
      match: RegExp;
    }> = [
      { label: "terminated notification", mode: "terminated", match: /Subscription terminated \(-32024\)/ },
      { label: "events/stream -32024", mode: "forbidden", match: /events\/stream error \(-32024\)/ },
      { label: "events/stream -32023", mode: "not_found", match: /events\/stream error \(-32023\)/ },
      { label: "events/stream -32026", mode: "unsupported", match: /events\/stream error \(-32026\)/ },
      { label: "events/stream -32602", mode: "invalid_params", match: /events\/stream error \(-32602\)/ },
      { label: "missing capability", mode: "no_capability", match: /did not advertise/ },
      { label: "onEvent exception", mode: "handler", match: /handler boom/ },
    ];

    for (const c of cases) {
      let connectCalls = 0;
      let reconnectCalls = 0;
      const handled: string[] = [];
      const ac = new AbortController();
      const servers: InMemoryTransport[] = [];

      await expect(
        openMcpEventStream({
          connect: () => {
            connectCalls++;
            const [serverSide, clientSide] = InMemoryTransport.createLinkedPair();
            servers.push(serverSide);
            serverSide.onmessage = (raw) => {
              const msg = raw as { id?: number; method?: string };
              if (msg.method === "server/discover" && msg.id !== undefined) {
                void serverSide.send({
                  jsonrpc: "2.0",
                  id: msg.id,
                  result: {
                    capabilities:
                      c.mode === "no_capability"
                        ? {}
                        : { extensions: { "io.modelcontextprotocol/events": {} } },
                  },
                });
              } else if (msg.method === "events/stream" && msg.id !== undefined) {
                const meta = { "io.modelcontextprotocol/subscriptionId": msg.id };
                if (c.mode === "terminated") {
                  void serverSide.send({
                    jsonrpc: "2.0",
                    method: "notifications/events/terminated",
                    params: { error: { code: -32024, message: "Key revoked" }, _meta: meta },
                  });
                } else if (c.mode === "handler") {
                  void serverSide.send({
                    jsonrpc: "2.0",
                    method: "notifications/events/active",
                    params: { cursor: "addr:0", truncated: false, _meta: meta },
                  });
                  for (const seq of [1, 2]) {
                    void serverSide.send({
                      jsonrpc: "2.0",
                      method: "notifications/events/event",
                      params: {
                        eventId: `evt_h_${seq}`,
                        name: "room.message.addressed",
                        timestamp: new Date().toISOString(),
                        data: { seq },
                        cursor: `addr:${seq}`,
                        _meta: meta,
                      },
                    });
                  }
                } else if (c.mode !== "no_capability") {
                  const codeMap = {
                    forbidden: -32024,
                    not_found: -32023,
                    unsupported: -32026,
                    invalid_params: -32602,
                  } as const;
                  void serverSide.send({
                    jsonrpc: "2.0",
                    id: msg.id,
                    error: { code: codeMap[c.mode], message: c.label },
                  });
                }
              }
            };
            void serverSide.start();
            return clientSide;
          },
          reconnect: true,
          retryBaseMs: 5,
          maxRetryMs: 20,
          name: "room.message.addressed",
          signal: ac.signal,
          onReconnect: () => {
            reconnectCalls++;
          },
          onEvent: (ev) => {
            handled.push(ev.eventId);
            if (c.mode === "handler") throw new Error("handler boom");
          },
        }),
      ).rejects.toThrow(c.match);

      expect(connectCalls, c.label).toBe(1);
      expect(reconnectCalls, c.label).toBe(0);
      if (c.mode === "handler") {
        // Second queued event must not execute after the first handler threw.
        expect(handled).toEqual(["evt_h_1"]);
      }
      for (const s of servers) await s.close();
    }
  });

  test("transient connect and -32603 errors use exponential backoff and respect maxReconnectAttempts", async () => {
    const delays: number[] = [];
    const ac = new AbortController();
    const servers: InMemoryTransport[] = [];

    const res = await openMcpEventStream({
      connect: ({ attempt }) => {
        if (attempt === 1) {
          throw new Error("ECONNREFUSED temporary");
        }
        const [serverSide, clientSide] = InMemoryTransport.createLinkedPair();
        servers.push(serverSide);
        serverSide.onmessage = (raw) => {
          const msg = raw as { id?: number; method?: string };
          if (msg.method === "server/discover" && msg.id !== undefined) {
            void serverSide.send({
              jsonrpc: "2.0",
              id: msg.id,
              result: { capabilities: { extensions: { "io.modelcontextprotocol/events": {} } } },
            });
          } else if (msg.method === "events/stream" && msg.id !== undefined) {
            if (attempt === 2) {
              void serverSide.send({
                jsonrpc: "2.0",
                id: msg.id,
                error: { code: -32603, message: "transient backend error" },
              });
              return;
            }
            const meta = { "io.modelcontextprotocol/subscriptionId": msg.id };
            void serverSide.send({
              jsonrpc: "2.0",
              method: "notifications/events/active",
              params: { cursor: "addr:0", truncated: false, _meta: meta },
            });
            void serverSide.send({
              jsonrpc: "2.0",
              method: "notifications/events/event",
              params: {
                eventId: "evt_recovered",
                name: "room.message.addressed",
                timestamp: new Date().toISOString(),
                data: { ok: true },
                cursor: "addr:7",
                _meta: meta,
              },
            });
          }
        };
        void serverSide.start();
        return clientSide;
      },
      reconnect: true,
      retryBaseMs: 10,
      maxRetryMs: 40,
      name: "room.message.addressed",
      signal: ac.signal,
      onReconnect: ({ delayMs }) => {
        delays.push(delayMs);
      },
      onEvent: () => {
        ac.abort();
      },
    });

    expect(delays).toEqual([10, 20]);
    expect(res.cursor).toBe("addr:7");
    for (const s of servers) await s.close();

    // Also verify maxReconnectAttempts bounds consecutive failures.
    let attempts = 0;
    const ac2 = new AbortController();
    await expect(
      openMcpEventStream({
        connect: () => {
          attempts++;
          throw new Error("still down");
        },
        reconnect: true,
        retryBaseMs: 5,
        maxRetryMs: 10,
        maxReconnectAttempts: 2,
        name: "room.message.addressed",
        signal: ac2.signal,
        onEvent: () => {},
      }),
    ).rejects.toThrow("still down");
    expect(attempts).toBe(3); // 1 initial attempt + 2 reconnect attempts
  });

  test("aborting during reconnect backoff exits immediately and preserves handledCursor", async () => {
    const ac = new AbortController();
    const servers: InMemoryTransport[] = [];
    const started = Date.now();

    const res = await openMcpEventStream({
      connect: () => {
        const [serverSide, clientSide] = InMemoryTransport.createLinkedPair();
        servers.push(serverSide);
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
            void serverSide.send({
              jsonrpc: "2.0",
              method: "notifications/events/event",
              params: {
                eventId: "evt_before_sleep",
                name: "room.message.addressed",
                timestamp: new Date().toISOString(),
                data: { seq: 1 },
                cursor: "addr:9",
                _meta: meta,
              },
            });
            // Drop transport right after pushing the event.
            setTimeout(() => {
              void serverSide.close();
            }, 15);
          }
        };
        void serverSide.start();
        return clientSide;
      },
      reconnect: true,
      retryBaseMs: 60_000,
      maxRetryMs: 60_000,
      name: "room.message.addressed",
      signal: ac.signal,
      onReconnect: () => {
        setTimeout(() => ac.abort(), 10);
      },
      onEvent: () => {},
    });

    expect(Date.now() - started).toBeLessThan(2_000);
    expect(res.cursor).toBe("addr:9");
    for (const s of servers) await s.close();
  });

  test("server that crashes immediately after notifications/events/active still backs off and respects maxReconnectAttempts", async () => {
    const delays: number[] = [];
    const servers: InMemoryTransport[] = [];
    const ac = new AbortController();

    await expect(
      openMcpEventStream({
        connect: () => {
          const [serverSide, clientSide] = InMemoryTransport.createLinkedPair();
          servers.push(serverSide);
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
              // Close immediately without delivering events to simulate a crash-looping server.
              void serverSide.close();
            }
          };
          void serverSide.start();
          return clientSide;
        },
        reconnect: true,
        retryBaseMs: 10,
        maxRetryMs: 40,
        maxReconnectAttempts: 2,
        name: "room.message.addressed",
        signal: ac.signal,
        onReconnect: ({ delayMs }) => {
          delays.push(delayMs);
        },
        onEvent: () => {},
      }),
    ).rejects.toThrow(/closed unexpectedly/i);

    expect(delays).toEqual([10, 20]);
    expect(servers).toHaveLength(3);
    for (const s of servers) await s.close();
  });

  test("spawned stdio command auto-reconnects after subprocess crash and resumes from handled cursor", async () => {
    // Tiny inline SEP-3415 stdio server: first spawn (cursor null) emits addr:1 and exits(1);
    // second spawn (cursor addr:1) emits addr:2 and waits until cancelled.
    const fakeStdioServer = `
      const readline = require("node:readline");
      const rl = readline.createInterface({ input: process.stdin });
      rl.on("line", (line) => {
        const msg = JSON.parse(line);
        if (msg.method === "server/discover") {
          process.stdout.write(JSON.stringify({
            jsonrpc: "2.0",
            id: msg.id,
            result: { capabilities: { extensions: { "io.modelcontextprotocol/events": {} } } },
          }) + "\\n");
        } else if (msg.method === "events/stream") {
          const meta = { "io.modelcontextprotocol/subscriptionId": msg.id };
          const cursor = msg.params && msg.params.cursor;
          process.stdout.write(JSON.stringify({
            jsonrpc: "2.0",
            method: "notifications/events/active",
            params: { cursor: cursor || "addr:0", truncated: false, _meta: meta },
          }) + "\\n");
          if (!cursor) {
            process.stdout.write(JSON.stringify({
              jsonrpc: "2.0",
              method: "notifications/events/event",
              params: {
                eventId: "evt_stdio_1",
                name: "room.message.addressed",
                timestamp: new Date().toISOString(),
                data: { step: 1 },
                cursor: "addr:1",
                _meta: meta,
              },
            }) + "\\n");
            setTimeout(() => process.exit(1), 20);
          } else {
            process.stdout.write(JSON.stringify({
              jsonrpc: "2.0",
              method: "notifications/events/event",
              params: {
                eventId: "evt_stdio_2",
                name: "room.message.addressed",
                timestamp: new Date().toISOString(),
                data: { step: 2, resumedFrom: cursor },
                cursor: "addr:2",
                _meta: meta,
              },
            }) + "\\n");
          }
        }
      });
    `;

    const ac = new AbortController();
    const events: Array<{ eventId: string; cursor: string; resumedFrom?: unknown }> = [];
    const reconnects: Array<{ attempt: number; cursor: string | null }> = [];

    const res = await openMcpEventStream({
      command: process.execPath,
      args: ["-e", fakeStdioServer],
      reconnect: true,
      retryBaseMs: 15,
      maxRetryMs: 60,
      name: "room.message.addressed",
      signal: ac.signal,
      onReconnect: ({ attempt, cursor }) => {
        reconnects.push({ attempt, cursor });
      },
      onEvent: (ev) => {
        events.push({ eventId: ev.eventId, cursor: ev.cursor, resumedFrom: ev.data.resumedFrom });
        if (events.length === 2) ac.abort();
      },
    });

    expect(reconnects).toEqual([{ attempt: 1, cursor: "addr:1" }]);
    expect(events).toEqual([
      { eventId: "evt_stdio_1", cursor: "addr:1", resumedFrom: undefined },
      { eventId: "evt_stdio_2", cursor: "addr:2", resumedFrom: "addr:1" },
    ]);
    expect(res.cursor).toBe("addr:2");
  });

  test("transport error during pending server/discover unblocks immediately and reconnects when enabled", async () => {
    // 1. reconnect: false -> rejects promptly with the transport error instead of hanging.
    const failingDiscoverTransport = {
      onmessage: undefined as ((msg: unknown) => void) | undefined,
      onerror: undefined as ((err: Error) => void) | undefined,
      onclose: undefined as (() => void) | undefined,
      async start() {},
      async send() {
        setTimeout(() => {
          failingDiscoverTransport.onerror?.(new Error("EPIPE during discover"));
          failingDiscoverTransport.onclose?.();
        }, 10);
      },
      async close() {},
    };
    const ac1 = new AbortController();
    await expect(
      openMcpEventStream({
        transport: failingDiscoverTransport as never,
        name: "room.message.addressed",
        signal: ac1.signal,
        onEvent: () => {},
      }),
    ).rejects.toThrow("EPIPE during discover");

    // 2. reconnect: true -> unblocks attempt 1, cleans up, reconnects on attempt 2, and delivers event.
    const servers: InMemoryTransport[] = [];
    const reconnects: Array<{ attempt: number; message: string }> = [];
    const ac2 = new AbortController();
    let closedFirst = false;

    const res = await openMcpEventStream({
      connect: ({ attempt }) => {
        if (attempt === 1) {
          const flaky = {
            onmessage: undefined as ((msg: unknown) => void) | undefined,
            onerror: undefined as ((err: Error) => void) | undefined,
            onclose: undefined as (() => void) | undefined,
            async start() {},
            async send() {
              setTimeout(() => {
                flaky.onerror?.(new Error("discover socket reset"));
                flaky.onclose?.();
              }, 10);
            },
            async close() {
              closedFirst = true;
            },
          };
          return flaky as never;
        }
        const [serverSide, clientSide] = InMemoryTransport.createLinkedPair();
        servers.push(serverSide);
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
            void serverSide.send({
              jsonrpc: "2.0",
              method: "notifications/events/event",
              params: {
                eventId: "evt_after_discover_err",
                name: "room.message.addressed",
                timestamp: new Date().toISOString(),
                data: { recovered: true },
                cursor: "addr:12",
                _meta: meta,
              },
            });
          }
        };
        void serverSide.start();
        return clientSide;
      },
      reconnect: true,
      retryBaseMs: 10,
      maxRetryMs: 40,
      name: "room.message.addressed",
      signal: ac2.signal,
      onReconnect: ({ attempt, error }) => {
        reconnects.push({ attempt, message: error.message });
      },
      onEvent: () => {
        ac2.abort();
      },
    });

    expect(closedFirst).toBe(true);
    expect(reconnects).toEqual([{ attempt: 1, message: "discover socket reset" }]);
    expect(res.cursor).toBe("addr:12");
    for (const s of servers) await s.close();
  });

  test("preserves existing handledCursor when connection drops after active watermark before backlog replay", async () => {
    const requestedCursors: Array<string | null> = [];
    const reconnectCursors: Array<string | null> = [];
    const handled: string[] = [];
    const servers: InMemoryTransport[] = [];
    const ac = new AbortController();

    const res = await openMcpEventStream({
      connect: ({ attempt }) => {
        const [serverSide, clientSide] = InMemoryTransport.createLinkedPair();
        servers.push(serverSide);
        serverSide.onmessage = (raw) => {
          const msg = raw as { id?: number; method?: string; params?: { cursor?: string | null } };
          if (msg.method === "server/discover" && msg.id !== undefined) {
            void serverSide.send({
              jsonrpc: "2.0",
              id: msg.id,
              result: { capabilities: { extensions: { "io.modelcontextprotocol/events": {} } } },
            });
          } else if (msg.method === "events/stream" && msg.id !== undefined) {
            const meta = { "io.modelcontextprotocol/subscriptionId": msg.id };
            requestedCursors.push(msg.params?.cursor ?? null);
            // Match streamRoomEvents(): announce final backlog watermark ("addr:3") in active
            // BEFORE emitting replayed events addr:2 and addr:3.
            void serverSide.send({
              jsonrpc: "2.0",
              method: "notifications/events/active",
              params: { cursor: "addr:3", truncated: false, _meta: meta },
            });
            if (attempt === 1) {
              // Drop immediately after active, before replayed events 2 and 3 arrive.
              void serverSide.close();
              return;
            }
            // Attempt 2 must resume from addr:1 (not addr:3) and receive both backlog events.
            if (msg.params?.cursor === "addr:1") {
              for (const seq of [2, 3]) {
                void serverSide.send({
                  jsonrpc: "2.0",
                  method: "notifications/events/event",
                  params: {
                    eventId: `evt_backlog_${seq}`,
                    name: "room.message.addressed",
                    timestamp: new Date().toISOString(),
                    data: { seq },
                    cursor: `addr:${seq}`,
                    _meta: meta,
                  },
                });
              }
            }
          }
        };
        void serverSide.start();
        return clientSide;
      },
      cursor: "addr:1",
      reconnect: true,
      retryBaseMs: 10,
      maxRetryMs: 40,
      name: "room.message.addressed",
      signal: ac.signal,
      onReconnect: ({ cursor }) => {
        reconnectCursors.push(cursor);
      },
      onEvent: (ev) => {
        handled.push(ev.cursor);
        if (ev.cursor === "addr:3") ac.abort();
      },
    });

    expect(requestedCursors).toEqual(["addr:1", "addr:1"]);
    expect(reconnectCursors).toEqual(["addr:1"]);
    expect(handled).toEqual(["addr:2", "addr:3"]);
    expect(res.cursor).toBe("addr:3");
    for (const s of servers) await s.close();
  });
});
