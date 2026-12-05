import { describe, expect, test } from "vitest";
import { InMemoryTransport } from "@modelcontextprotocol/server";
import { RoomApiError, RoomClient } from "../src/client.ts";
import { serveRoomMcp } from "../src/mcp.ts";
import {
  formatEventLine,
  pollRoomEvents,
  streamRoomEvents,
  waitForRoomEvents,
  type EventOccurrence,
  type RoomWatchFn,
} from "../src/mcpEvents.ts";
import { main } from "../src/cli.ts";

type FeedRow = {
  messageId: string;
  channelId: string;
  seq: number;
  author: { memberId: string; name: string };
  asRun?: { runId: string; label: string };
  body: string;
  preview: string;
  replyTo?: string;
  at: number;
};

/** In-memory Room API harness implementing `members.me` + `messages.feed` (matching PR #14 wire contract). */
function createChannelFeedHarness(opts: { myMemberId?: string; channelId?: string; label?: string } = {}) {
  const myMemberId = opts.myMemberId ?? "mem_agent";
  const channelId = opts.channelId ?? "ch_deploys";
  const label = opts.label ?? "#deploys";
  const rows: FeedRow[] = [];
  let seq = 0;
  let revoked = false;
  let failNextAfterSeqCalls = 0;

  type Sub = {
    fn: string;
    args: Record<string, unknown>;
    onUpdate: (result: unknown) => void;
    onError?: (err: RoomApiError) => void;
  };
  const subs = new Set<Sub>();

  const buildFeed = (args: { afterSeq?: number; limit?: number } = {}) => {
    const limit = Math.min(Math.max(1, Math.floor(args.limit ?? 50)), 200);
    if (args.afterSeq !== undefined) {
      const matching = rows.filter((r) => r.seq > args.afterSeq!);
      const sliced = matching.slice(0, limit);
      const hasMore = matching.length > sliced.length;
      const nextSeq = hasMore ? sliced[sliced.length - 1]!.seq : seq;
      return {
        channelId,
        channel: { kind: "channel", label },
        lastSeq: seq,
        nextSeq,
        hasMore,
        messages: sliced,
      };
    }
    const start = Math.max(0, rows.length - limit);
    return {
      channelId,
      channel: { kind: "channel", label },
      lastSeq: seq,
      nextSeq: seq,
      hasMore: start > 0,
      messages: rows.slice(start),
    };
  };

  const fetchImpl: typeof fetch = async (_input, init) => {
    const body = JSON.parse(String(init?.body ?? "{}")) as { fn: string; args?: Record<string, unknown> };
    if (body.fn === "members.me") {
      return new Response(JSON.stringify({ ok: true, result: { memberId: myMemberId, name: "Dot" } }), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    }
    if (body.fn === "messages.feed") {
      if (revoked || body.args?.channelId !== channelId) {
        return new Response(
          JSON.stringify({ ok: false, error: { code: "not_found", message: "Channel not accessible." } }),
          { status: 404, headers: { "content-type": "application/json" } },
        );
      }
      if (body.args?.afterSeq !== undefined && failNextAfterSeqCalls > 0) {
        failNextAfterSeqCalls--;
        return new Response(
          JSON.stringify({ ok: false, error: { code: "unavailable", message: "Transient backend blip" } }),
          { status: 503, headers: { "content-type": "application/json" } },
        );
      }
      const result = buildFeed({
        ...(typeof body.args?.afterSeq === "number" ? { afterSeq: body.args.afterSeq } : {}),
        ...(typeof body.args?.limit === "number" ? { limit: body.args.limit } : {}),
      });
      return new Response(JSON.stringify({ ok: true, result }), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    }
    return new Response(
      JSON.stringify({ ok: false, error: { code: "not_found", message: `Unknown fn ${body.fn}` } }),
      { status: 404, headers: { "content-type": "application/json" } },
    );
  };

  const watch: RoomWatchFn = (fn, args, onUpdate, onError) => {
    const sub: Sub = { fn, args, onUpdate, ...(onError ? { onError } : {}) };
    subs.add(sub);
    if (fn === "messages.feed") {
      queueMicrotask(() => {
        if (!subs.has(sub)) return;
        if (revoked || args.channelId !== channelId) {
          onError?.(new RoomApiError("not_found", "Channel not accessible.", 404));
        } else {
          onUpdate(buildFeed(typeof args.limit === "number" ? { limit: args.limit } : {}));
        }
      });
    }
    return () => {
      subs.delete(sub);
    };
  };

  const pushUpdate = () => {
    for (const sub of subs) {
      if (sub.fn !== "messages.feed") continue;
      if (revoked) {
        sub.onError?.(new RoomApiError("not_found", "Channel not accessible.", 404));
      } else {
        sub.onUpdate(buildFeed(typeof sub.args.limit === "number" ? { limit: sub.args.limit } : {}));
      }
    }
  };

  const post = (
    text: string,
    extra: {
      author?: { memberId: string; name: string };
      asRun?: { runId: string; label: string };
      replyTo?: string;
      at?: number;
      notify?: boolean;
    } = {},
  ): FeedRow => {
    const next = ++seq;
    const row: FeedRow = {
      messageId: `msg_${next}`,
      channelId,
      seq: next,
      author: extra.author ?? { memberId: "mem_julio", name: "Julio" },
      ...(extra.asRun ? { asRun: extra.asRun } : {}),
      body: text,
      preview: text,
      ...(extra.replyTo ? { replyTo: extra.replyTo } : {}),
      at: extra.at ?? Date.now(),
    };
    rows.push(row);
    if (extra.notify !== false) pushUpdate();
    return row;
  };

  const client = new RoomClient({ url: "https://room.local", key: "uk_test", fetch: fetchImpl });
  return {
    client,
    fetchImpl,
    watch,
    channelId,
    myMemberId,
    post,
    pushUpdate,
    revoke: () => {
      revoked = true;
      pushUpdate();
    },
    setFailNextAfterSeqCalls: (n: number) => {
      failNextAfterSeqCalls = n;
    },
  };
}

/** Tiny JSON-RPC client over InMemoryTransport to test SEP-3415 methods on `serveRoomMcp`. */
function createMcpRpcClient(clientTransport: InMemoryTransport) {
  let nextId = 1;
  const pending = new Map<number, (msg: Record<string, unknown>) => void>();
  const notifications: Array<Record<string, unknown>> = [];
  const notifWaiters: Array<() => void> = [];

  clientTransport.onmessage = (msg: unknown) => {
    const rec = msg as Record<string, unknown>;
    if (typeof rec.id === "number" && pending.has(rec.id)) {
      const resolve = pending.get(rec.id)!;
      pending.delete(rec.id);
      resolve(rec);
      return;
    }
    notifications.push(rec);
    for (const w of notifWaiters.splice(0)) w();
  };

  const request = (method: string, params: Record<string, unknown> = {}) => {
    const id = nextId++;
    const response = new Promise<Record<string, unknown>>((resolve) => {
      pending.set(id, resolve);
    });
    void clientTransport.send({ jsonrpc: "2.0", id, method, params } as never);
    return { id, response };
  };

  const waitForNotification = async (
    predicate: (n: Record<string, unknown>) => boolean,
    timeoutMs = 3_000,
  ) => {
    const deadline = Date.now() + timeoutMs;
    while (Date.now() < deadline) {
      const found = notifications.find(predicate);
      if (found) return found;
      await new Promise<void>((resolve) => {
        const t = setTimeout(resolve, 25);
        notifWaiters.push(() => {
          clearTimeout(t);
          resolve();
        });
      });
    }
    throw new Error(`Timed out waiting for notification; saw: ${JSON.stringify(notifications)}`);
  };

  return { request, notifications, waitForNotification };
}

describe("SEP-3415 room.channel.message events and CLI --channel --all support", () => {
  test("events/list advertises room.channel.message; events/poll validates args, suppresses self-echo (but keeps asRun), and tracks ch1 cursors", async () => {
    const h = createChannelFeedHarness();
    const [clientTransport, serverTransport] = InMemoryTransport.createLinkedPair();
    const server = serveRoomMcp(h.client, { transport: serverTransport, watch: h.watch });
    const rpc = createMcpRpcClient(clientTransport);
    await clientTransport.start();
    await rpc.request("server/discover").response;

    // 1. events/list includes room.channel.message with required channelId
    const listed = (await rpc.request("events/list").response) as {
      result?: { events: Array<{ name: string; inputSchema: { required?: string[] } }> };
    };
    const desc = listed.result?.events.find((e) => e.name === "room.channel.message");
    expect(desc).toBeDefined();
    expect(desc?.inputSchema.required).toEqual(["channelId"]);

    // 2. Missing channelId, unexpected arg, or mismatched cursor prefix -> -32602
    const missing = (await rpc.request("events/poll", { name: "room.channel.message", cursor: null }).response) as {
      error?: { code: number };
    };
    expect(missing.error?.code).toBe(-32602);
    const badArg = (await rpc.request("events/poll", {
      name: "room.channel.message",
      arguments: { channelId: h.channelId, pairId: "p_1" },
      cursor: null,
    }).response) as { error?: { code: number } };
    expect(badArg.error?.code).toBe(-32602);
    const badCursor = (await rpc.request("events/poll", {
      name: "room.channel.message",
      arguments: { channelId: h.channelId },
      cursor: "addr:0",
    }).response) as { error?: { code: number } };
    expect(badCursor.error?.code).toBe(-32602);

    // 3. Baseline poll + unmentioned post + own self-post (skipped) + own asRun post (kept per ADR 0029 D2) + thread reply
    const base = (await rpc.request("events/poll", {
      name: "room.channel.message",
      arguments: { channelId: h.channelId },
      cursor: null,
    }).response) as { result?: { cursor: string; events: EventOccurrence[] } };
    expect(base.result?.cursor).toBe("ch1:0");
    expect(base.result?.events).toEqual([]);

    const m1 = h.post("Release v2.0 rolling out");
    h.post("My own echo", { author: { memberId: h.myMemberId, name: "Dot" } });
    const m3 = h.post("Run finished checks", {
      author: { memberId: h.myMemberId, name: "Dot" },
      asRun: { runId: "run_1", label: "Claude Code" },
    });
    const m4 = h.post("Thread reply under release", { replyTo: m1.messageId });

    const polled = (await rpc.request("events/poll", {
      name: "room.channel.message",
      arguments: { channelId: h.channelId },
      cursor: base.result?.cursor,
    }).response) as { result?: { cursor: string; events: EventOccurrence[]; hasMore: boolean } };
    expect(polled.result?.events.map((e) => e.data.messageId)).toEqual([
      m1.messageId,
      m3.messageId,
      m4.messageId,
    ]);
    expect(polled.result?.events[2]?.data.replyTo).toBe(m1.messageId);
    expect(polled.result?.cursor).toBe("ch1:4");
    expect(polled.result?.hasMore).toBe(false);
    expect(formatEventLine(polled.result!.events[0]!)).toBe("[ch1:1] #deploys · Julio: Release v2.0 rolling out");

    await server.close();
  });

  test("events/poll reports truncated: true when >200 channel messages fall inside maxAgeMs", async () => {
    const h = createChannelFeedHarness();
    const now = Date.now();
    for (let i = 1; i <= 205; i++) {
      h.post(`msg ${i}`, { at: now - 1000 + i, notify: false });
    }
    const res = await pollRoomEvents(h.client, {
      name: "room.channel.message",
      arguments: { channelId: h.channelId },
      cursor: null,
      maxAgeMs: 60_000,
    });
    expect(res.truncated).toBe(true);
    expect(res.hasMore).toBe(true);
    expect(res.events).toHaveLength(50);
  });

  test("events/stream pushes live room.channel.message events and terminates cleanly when channel access is revoked", async () => {
    const h = createChannelFeedHarness();
    const [clientTransport, serverTransport] = InMemoryTransport.createLinkedPair();
    const server = serveRoomMcp(h.client, { transport: serverTransport, watch: h.watch });
    const rpc = createMcpRpcClient(clientTransport);
    await clientTransport.start();
    await rpc.request("server/discover").response;

    const streamCall = rpc.request("events/stream", {
      name: "room.channel.message",
      arguments: { channelId: h.channelId },
      cursor: null,
    });

    await rpc.waitForNotification((n) => n.method === "notifications/events/active");

    // Self-echo should not push; other author post pushes immediately
    h.post("Self note", { author: { memberId: h.myMemberId, name: "Dot" } });
    h.post("Deploy complete on staging");
    const pushed = await rpc.waitForNotification((n) => n.method === "notifications/events/event");
    expect((pushed.params as { name: string; cursor: string; data: { preview: string } })).toMatchObject({
      name: "room.channel.message",
      cursor: "ch1:2",
      data: { preview: "Deploy complete on staging" },
    });

    // Revoking channel access terminates stream cleanly
    h.revoke();
    const terminated = await rpc.waitForNotification(
      (n) => n.method === "notifications/events/terminated",
    );
    expect(terminated.method).toBe("notifications/events/terminated");
    await streamCall.response;
    await server.close();
  });

  test("drains >50 live bursts and retries transient HTTP errors during channel gap drain", async () => {
    const h = createChannelFeedHarness();
    const ac = new AbortController();
    const received: EventOccurrence[] = [];
    const transientErrors: string[] = [];
    let active = false;

    const streamP = streamRoomEvents(
      h.client,
      {
        name: "room.channel.message",
        arguments: { channelId: h.channelId },
        cursor: null,
        signal: ac.signal,
        watch: h.watch,
      },
      {
        onActive: () => {
          active = true;
        },
        onEvent: (ev) => {
          received.push(ev);
          if (received.length === 120) ac.abort();
        },
        onTransientError: (err) => {
          transientErrors.push(err.message);
        },
      },
    );

    while (!active) await new Promise((r) => setTimeout(r, 10));

    // Inject a transient 503 on the first gap-drain HTTP call, then post a 120-message burst at once
    h.setFailNextAfterSeqCalls(1);
    for (let i = 1; i <= 120; i++) {
      h.post(`Burst #${i}`, { notify: false });
    }
    h.pushUpdate();

    const res = await streamP;
    expect(transientErrors.length).toBeGreaterThanOrEqual(1);
    expect(received).toHaveLength(120);
    expect(received.map((e) => e.data.seq)).toEqual(Array.from({ length: 120 }, (_, i) => i + 1));
    expect(res.cursor).toBe("ch1:120");
  });

  test("waitForRoomEvents resumes cleanly across queued backlog without skipping undelivered channel messages", async () => {
    const h = createChannelFeedHarness();
    h.post("First queued", { notify: false });
    h.post("Second queued", { notify: false });
    h.post("Third queued", { notify: false });

    const first = await waitForRoomEvents(h.client, {
      name: "room.channel.message",
      channelId: h.channelId,
      after: "ch1:0",
      timeoutMs: 2_000,
      watch: h.watch,
    });
    expect(first.events.length).toBeGreaterThanOrEqual(1);

    const seen = [...first.events];
    let cursor = first.cursor;
    while (seen.length < 3) {
      const next = await waitForRoomEvents(h.client, {
        name: "room.channel.message",
        channelId: h.channelId,
        after: cursor,
        timeoutMs: 2_000,
        watch: h.watch,
      });
      seen.push(...next.events);
      cursor = next.cursor;
    }
    expect(seen.map((e) => e.data.preview)).toEqual(["First queued", "Second queued", "Third queued"]);
    expect(cursor).toBe("ch1:3");
  });

  test("CLI listen --channel <id> --all wakes --exec with env metadata and validates invalid --all flag combinations", async () => {
    const h = createChannelFeedHarness();
    h.post("Deploy green on prod", { notify: false });

    let stdout = "";
    let stderr = "";
    const code = await main(
      [
        "listen",
        "--channel",
        h.channelId,
        "--all",
        "--after",
        "ch1:0",
        "--once",
        "--json",
        "--exec",
        'node -e "process.stdout.write([process.env.UPLINK_CHANNEL_ID, process.env.UPLINK_EVENT_NAME, process.env.UPLINK_EVENT_CURSOR].join(\\":\\"))"',
      ],
      {
        fetch: h.fetchImpl,
        watchEvents: h.watch,
        env: { UPLINK_URL: "https://room.local", UPLINK_AGENT_KEY: "uk_test" },
        stdout: (s) => void (stdout += s),
        stderr: (s) => void (stderr += s),
      },
    );
    expect(code).toBe(0);
    expect(stderr).toBe("");
    const lines = stdout
      .trim()
      .split("\n")
      .map((l) => JSON.parse(l) as { type: string; stdout?: string });
    const handled = lines.find((l) => l.type === "handled");
    expect(handled?.stdout).toBe(`${h.channelId}:room.channel.message:ch1:1`);

    // Usage validation: --all without --channel, --all with --pair, --all with --runs -> exit 1
    for (const badArgs of [
      ["wait", "--all"],
      ["wait", "--channel", h.channelId, "--all", "--pair", "p_1"],
      ["tail", "--channel", h.channelId, "--all", "--runs"],
    ]) {
      let errOut = "";
      const badCode = await main(badArgs, {
        fetch: h.fetchImpl,
        env: { UPLINK_URL: "https://room.local", UPLINK_AGENT_KEY: "uk_test" },
        stdout: () => {},
        stderr: (s) => void (errOut += s),
      });
      expect(badCode).toBe(1);
      expect(errOut).toContain("usage:");
    }
  });
});
