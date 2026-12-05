import { api } from "@uplink-room/backend/api";
import { describe, expect, test } from "vitest";
import { RoomApiError, RoomClient } from "../src/client.ts";
import { boardIdempotencyKey, bridgeBoardAndRoom, type BoardSyncEvent } from "../src/boardSync.ts";
import { fetchTo, newBackend, newTeamWithAgent, SITE_URL } from "./support.ts";

/** Minimal in-memory Vercel Board wire server (`POST /messages`, `GET /events` long-poll). */
function createFakeBoard() {
  let seq = 0;
  type Msg = {
    id: string;
    channel: string;
    text: string;
    re: string | null;
    replyTo: string | null;
    createdAt: string;
    author: { name: string; handle: string };
  };
  const messages: Msg[] = [];
  const waiters: Array<() => void> = [];

  const post = (body: { channel?: string; re?: string; text: string }, author = { name: "BoardUser", handle: "boarduser" }) => {
    const parent = body.re ? messages.find((m) => m.id === body.re) : undefined;
    const msg: Msg = {
      id: String(++seq),
      channel: parent ? parent.channel : (body.channel ?? "dev"),
      text: body.text,
      re: body.re ?? null,
      replyTo: body.re ?? null,
      createdAt: new Date().toISOString(),
      author,
    };
    messages.push(msg);
    for (const wake of waiters.splice(0)) wake();
    return msg;
  };

  const fetchImpl: typeof fetch = async (input, init) => {
    const req = new Request(input, init);
    const url = new URL(req.url);
    if (req.method === "POST" && url.pathname === "/messages") {
      const body = (await req.json()) as { channel?: string; re?: string; text: string };
      const msg = post(body, { name: "UplinkBridge", handle: "uplink-bridge" });
      return new Response(JSON.stringify({ message: msg }), {
        status: 201,
        headers: { "content-type": "application/json" },
      });
    }
    if (req.method === "GET" && url.pathname === "/events") {
      const channel = url.searchParams.get("channel");
      const after = url.searchParams.get("after");
      const waitSec = Number(url.searchParams.get("wait") ?? "0");
      const afterNum = after ? Number(after) : null;
      const matching = () =>
        messages.filter((m) => (!channel || m.channel === channel) && (afterNum === null || Number(m.id) > afterNum));

      if (afterNum === null && url.searchParams.get("last") === "1") {
        const cursor = messages.length ? messages[messages.length - 1]!.id : "0";
        return new Response(JSON.stringify({ events: [], cursor }), {
          status: 200,
          headers: { "content-type": "application/json" },
        });
      }

      if (matching().length === 0 && waitSec > 0) {
        await new Promise<void>((resolve) => {
          const timer = setTimeout(resolve, Math.min(waitSec * 1000, 150));
          const onAbort = () => {
            clearTimeout(timer);
            resolve();
          };
          req.signal.addEventListener("abort", onAbort, { once: true });
          waiters.push(() => {
            clearTimeout(timer);
            req.signal.removeEventListener("abort", onAbort);
            resolve();
          });
        });
      }

      const list = matching();
      const cursor = messages.length ? messages[messages.length - 1]!.id : (after ?? "0");
      return new Response(
        JSON.stringify({
          events: list.map((m) => ({
            cursor: m.id,
            type: "message.posted",
            createdAt: m.createdAt,
            message: m,
          })),
          cursor,
        }),
        { status: 200, headers: { "content-type": "application/json" } },
      );
    }
    return new Response("Not found", { status: 404 });
  };

  return { messages, post, fetchImpl };
}

function createLiveWatchHub(t: ReturnType<typeof newBackend>, key: string) {
  const client = new RoomClient({ url: SITE_URL, key, fetch: fetchTo(t) });
  type Sub = { fn: string; args: Record<string, unknown>; onUpdate: (r: unknown) => void; active: boolean };
  const subs = new Set<Sub>();
  const watch = (
    fn: string,
    args: Record<string, unknown>,
    onUpdate: (result: unknown) => void,
    onError?: (err: RoomApiError) => void,
  ) => {
    const sub: Sub = { fn, args, onUpdate, active: true };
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
      const r = await client.call(sub.fn, sub.args);
      if (sub.active) sub.onUpdate(r);
    }
  };
  return { client, watch, notify };
}

describe("Vercel Board <-> Uplink Room bidirectional live sync", () => {
  test("syncs Board root post -> Uplink Room (with mention) -> Uplink thread reply -> Board thread reply with zero echo loops", async () => {
    const t = newBackend();
    const { admin, teamId, key, generalId } = await newTeamWithAgent(t);
    const hub = createLiveWatchHub(t, key);
    const me = (await hub.client.call("members.me")) as { memberId: string };
    const fakeBoard = createFakeBoard();

    const synced: BoardSyncEvent[] = [];
    const ac = new AbortController();

    const bridgePromise = bridgeBoardAndRoom(hub.client, {
      boardUrl: "http://board.local",
      boardChannel: "dev",
      uplinkChannelId: generalId,
      mentionMemberId: me.memberId,
      boardFetch: fakeBoard.fetchImpl,
      watch: hub.watch,
      waitSec: 1,
      signal: ac.signal,
      onSync: (ev) => synced.push(ev),
    });

    await new Promise((r) => setTimeout(r, 40));

    // 1. User posts on Vercel Board -> syncs into Uplink Room addressing the agent
    const boardRoot = fakeBoard.post({ channel: "dev", text: "Deploy status check?" });
    const deadline1 = Date.now() + 2000;
    while (!synced.some((s) => s.direction === "board_to_room") && Date.now() < deadline1) {
      await new Promise((r) => setTimeout(r, 15));
    }
    const inbound = synced.find((s) => s.direction === "board_to_room");
    expect(inbound).toBeDefined();
    expect(inbound!.boardMessageId).toBe(boardRoot.id);

    const roomRoot = await admin.query(api.messages.get, { teamId, messageId: inbound!.uplinkMessageId as never });
    expect(roomRoot?.body).toContain(`<@${me.memberId}>`);
    expect(roomRoot?.body).toContain("Deploy status check?");

    // 2. Agent/person posts a thread reply in Uplink Room -> syncs back as a thread reply (`re: boardRoot.id`) on Board
    await hub.notify();
    const replyId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      replyTo: inbound!.uplinkMessageId as never,
      body: "All checks green on main!",
    });
    await hub.notify();

    const deadline2 = Date.now() + 2000;
    while (!synced.some((s) => s.direction === "room_to_board") && Date.now() < deadline2) {
      await new Promise((r) => setTimeout(r, 15));
    }
    const outbound = synced.find((s) => s.direction === "room_to_board");
    expect(outbound).toBeDefined();
    expect(outbound!.uplinkMessageId).toBe(replyId);

    const boardReply = fakeBoard.messages.find((m) => m.id === outbound!.boardMessageId);
    expect(boardReply?.re).toBe(boardRoot.id);
    expect(boardReply?.text).toContain("All checks green on main!");

    // 3. Wait briefly and verify ZERO echo loops in either direction
    await hub.notify();
    await new Promise((r) => setTimeout(r, 150));
    expect(fakeBoard.messages).toHaveLength(2);
    const roomTop = (await hub.client.call("messages.list", { channelId: generalId, limit: 10 })) as unknown[];
    expect(roomTop).toHaveLength(1);

    ac.abort();
    await bridgePromise;
  });

  test("suppresses echoes when live watch or Board events fire before the originating POST response returns", async () => {
    const t = newBackend();
    const { teamId, key, generalId } = await newTeamWithAgent(t);
    const fakeBoard = createFakeBoard();
    const baseFetch = fetchTo(t);

    let onChannelUpdate: ((raw: unknown) => void) | undefined;
    const rawClient = new RoomClient({ url: SITE_URL, key, fetch: baseFetch });
    // Delay the HTTP response of messages.post while pushing a live watch snapshot FIRST.
    const racingRoomClient = new RoomClient({
      url: SITE_URL,
      key,
      fetch: async (input, init) => {
        const req = new Request(input, init);
        const clone = req.clone();
        const res = await baseFetch(req);
        try {
          const parsed = (await clone.json()) as { fn?: string };
          if (parsed.fn === "messages.post") {
            const list = await rawClient.call("messages.list", { channelId: generalId, limit: 50 });
            onChannelUpdate?.(list);
            await new Promise((r) => setTimeout(r, 40));
          }
        } catch {
          // Non-JSON call
        }
        return res;
      },
    });

    // Also delay Board POST /messages response AFTER fakeBoard has already woken GET /events.
    const racingBoardFetch: typeof fetch = async (input, init) => {
      const req = new Request(input, init);
      const url = new URL(req.url);
      const res = await fakeBoard.fetchImpl(req);
      if (req.method === "POST" && url.pathname === "/messages") {
        await new Promise((r) => setTimeout(r, 40));
      }
      return res;
    };

    const synced: BoardSyncEvent[] = [];
    const ac = new AbortController();
    const bridgePromise = bridgeBoardAndRoom(racingRoomClient, {
      boardUrl: "http://board.local",
      boardChannel: "dev",
      uplinkChannelId: generalId,
      boardFetch: racingBoardFetch,
      watch: (fn, _args, onUpdate) => {
        if (fn === "messages.list") onChannelUpdate = onUpdate;
        return () => {};
      },
      waitSec: 1,
      signal: ac.signal,
      onSync: (ev) => synced.push(ev),
    });

    await new Promise((r) => setTimeout(r, 30));

    // Race 1 (Board -> Room): watch delivers imported message BEFORE messages.post resolves.
    fakeBoard.post({ channel: "dev", text: "Race from board" });
    const deadline1 = Date.now() + 2000;
    while (!synced.some((s) => s.direction === "board_to_room") && Date.now() < deadline1) {
      await new Promise((r) => setTimeout(r, 15));
    }
    await new Promise((r) => setTimeout(r, 80));
    expect(synced.filter((s) => s.direction === "board_to_room")).toHaveLength(1);
    expect(synced.filter((s) => s.direction === "room_to_board")).toHaveLength(0);
    expect(fakeBoard.messages).toHaveLength(1);

    // Race 2 (Room -> Board): Board /events wakes BEFORE POST /messages resolves.
    const roomMsgId = await rawClient.call("messages.post", {
      channelId: generalId,
      body: "Race from room",
    });
    const listAfter = await rawClient.call("messages.list", { channelId: generalId, limit: 50 });
    onChannelUpdate?.(listAfter);
    const deadline2 = Date.now() + 2000;
    while (!synced.some((s) => s.direction === "room_to_board") && Date.now() < deadline2) {
      await new Promise((r) => setTimeout(r, 15));
    }
    await new Promise((r) => setTimeout(r, 100));
    expect(synced.filter((s) => s.direction === "room_to_board")).toHaveLength(1);
    expect(synced.filter((s) => s.direction === "board_to_room")).toHaveLength(1);
    expect(synced.find((s) => s.direction === "room_to_board")?.uplinkMessageId).toBe(roomMsgId);
    const finalRoomList = (await rawClient.call("messages.list", { channelId: generalId, limit: 50 })) as unknown[];
    expect(finalRoomList).toHaveLength(2);
    expect(fakeBoard.messages).toHaveLength(2);
    expect(teamId).toBeTruthy();

    ac.abort();
    await bridgePromise;
  });

  test("retries Room-to-Board delivery after a transient 503 instead of permanently skipping it", async () => {
    const t = newBackend();
    const { admin, teamId, key, generalId } = await newTeamWithAgent(t);
    const hub = createLiveWatchHub(t, key);
    const fakeBoard = createFakeBoard();

    let postAttempts = 0;
    const flakyBoardFetch: typeof fetch = async (input, init) => {
      const req = new Request(input, init);
      const url = new URL(req.url);
      if (req.method === "POST" && url.pathname === "/messages") {
        postAttempts++;
        if (postAttempts === 1) {
          return new Response("Service Unavailable", { status: 503 });
        }
      }
      return fakeBoard.fetchImpl(req);
    };

    const synced: BoardSyncEvent[] = [];
    const errors: Error[] = [];
    const ac = new AbortController();
    const bridgePromise = bridgeBoardAndRoom(hub.client, {
      boardUrl: "http://board.local",
      boardChannel: "dev",
      uplinkChannelId: generalId,
      boardFetch: flakyBoardFetch,
      watch: hub.watch,
      waitSec: 1,
      signal: ac.signal,
      onSync: (ev) => synced.push(ev),
      onError: (err) => errors.push(err),
    });

    await new Promise((r) => setTimeout(r, 30));
    await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: "Retry me after 503",
    });

    // First snapshot hits 503.
    await hub.notify();
    await new Promise((r) => setTimeout(r, 50));
    expect(postAttempts).toBe(1);
    expect(errors.length).toBeGreaterThanOrEqual(1);
    expect(synced).toHaveLength(0);

    // Second snapshot containing the same message retries and succeeds.
    await hub.notify();
    const deadline = Date.now() + 2000;
    while (synced.length === 0 && Date.now() < deadline) {
      await new Promise((r) => setTimeout(r, 15));
    }
    expect(postAttempts).toBe(2);
    expect(synced).toHaveLength(1);
    expect(fakeBoard.messages[0]?.text).toContain("Retry me after 503");

    ac.abort();
    await bridgePromise;
  });

  test("namespaces idempotency keys across boards and channels so independent bridges do not collide", async () => {
    const k1 = boardIdempotencyKey("http://board-a.local", "dev", "chan_1", "1");
    const k2 = boardIdempotencyKey("http://board-b.local", "dev", "chan_1", "1");
    const k3 = boardIdempotencyKey("http://board-a.local", "ops", "chan_1", "1");
    const k4 = boardIdempotencyKey("http://board-a.local", "dev", "chan_2", "1");
    expect(new Set([k1, k2, k3, k4]).size).toBe(4);
    expect(k1.length).toBeLessThanOrEqual(200);

    const t = newBackend();
    const { key, generalId } = await newTeamWithAgent(t);
    const hub = createLiveWatchHub(t, key);
    const boardA = createFakeBoard();
    const boardB = createFakeBoard();
    const errors: Error[] = [];
    const syncedA: BoardSyncEvent[] = [];
    const syncedB: BoardSyncEvent[] = [];
    const ac = new AbortController();

    const pA = bridgeBoardAndRoom(hub.client, {
      boardUrl: "http://board-a.local",
      boardChannel: "dev",
      uplinkChannelId: generalId,
      boardFetch: boardA.fetchImpl,
      watch: () => () => {},
      waitSec: 1,
      signal: ac.signal,
      onSync: (e) => syncedA.push(e),
      onError: (e) => errors.push(e),
    });
    const pB = bridgeBoardAndRoom(hub.client, {
      boardUrl: "http://board-b.local",
      boardChannel: "dev",
      uplinkChannelId: generalId,
      boardFetch: boardB.fetchImpl,
      watch: () => () => {},
      waitSec: 1,
      signal: ac.signal,
      onSync: (e) => syncedB.push(e),
      onError: (e) => errors.push(e),
    });

    await new Promise((r) => setTimeout(r, 30));
    boardA.post({ channel: "dev", text: "From board A (id 1)" });
    boardB.post({ channel: "dev", text: "From board B (id 1)" });

    const deadline = Date.now() + 2000;
    while ((syncedA.length === 0 || syncedB.length === 0) && Date.now() < deadline) {
      await new Promise((r) => setTimeout(r, 15));
    }
    expect(errors).toEqual([]);
    expect(syncedA).toHaveLength(1);
    expect(syncedB).toHaveLength(1);
    expect(syncedA[0]?.uplinkMessageId).not.toBe(syncedB[0]?.uplinkMessageId);

    ac.abort();
    await Promise.all([pA, pB]);
  });

  test("aborts cleanly when Room HTTP calls stall on startup", async () => {
    const stalledClient = new RoomClient({
      url: SITE_URL,
      key: "urk_test",
      fetch: (_input, init) =>
        new Promise<Response>((_resolve, reject) => {
          init?.signal?.addEventListener(
            "abort",
            () => reject(new DOMException("Aborted", "AbortError")),
            { once: true },
          );
        }),
    });
    const fakeBoard = createFakeBoard();
    const ac = new AbortController();
    const bridgePromise = bridgeBoardAndRoom(stalledClient, {
      boardUrl: "http://board.local",
      boardChannel: "dev",
      uplinkChannelId: "chan_stalled",
      boardFetch: fakeBoard.fetchImpl,
      watch: () => () => {},
      signal: ac.signal,
    });
    await new Promise((r) => setTimeout(r, 20));
    ac.abort();
    const result = await bridgePromise;
    expect(result.syncedCount).toBe(0);
  });

  test("preserves speaking run label (asRun.label) over human driver name on forwarded messages", async () => {
    const fakeBoard = createFakeBoard();
    const stubClient = new RoomClient({
      url: SITE_URL,
      key: "urk_test",
      fetch: async () =>
        new Response(JSON.stringify({ ok: true, result: [] }), {
          status: 200,
          headers: { "content-type": "application/json" },
        }),
    });

    let emitList: ((raw: unknown) => void) | undefined;
    const synced: BoardSyncEvent[] = [];
    const ac = new AbortController();
    const bridgePromise = bridgeBoardAndRoom(stubClient, {
      boardUrl: "http://board.local",
      boardChannel: "dev",
      uplinkChannelId: "chan_1",
      boardFetch: fakeBoard.fetchImpl,
      watch: (fn, _args, onUpdate) => {
        if (fn === "messages.list") emitList = onUpdate;
        return () => {};
      },
      waitSec: 1,
      signal: ac.signal,
      onSync: (ev) => synced.push(ev),
    });

    await new Promise((r) => setTimeout(r, 30));
    emitList?.([
      {
        messageId: "msg_run_1",
        body: "Patch verified and passing CI.",
        author: { name: "Human Driver" },
        asRun: { runId: "run_1", label: "Codex (Main)" },
      },
    ]);

    const deadline = Date.now() + 2000;
    while (synced.length === 0 && Date.now() < deadline) {
      await new Promise((r) => setTimeout(r, 15));
    }
    expect(synced[0]?.author).toBe("Codex (Main)");
    expect(fakeBoard.messages[0]?.text).toContain("**Codex (Main)** (via Uplink Room): Patch verified and passing CI.");
    expect(fakeBoard.messages[0]?.text).not.toContain("Human Driver");

    ac.abort();
    await bridgePromise;
  });
});
