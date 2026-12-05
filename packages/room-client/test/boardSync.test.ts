import { api } from "@uplink-room/backend/api";
import { describe, expect, test } from "vitest";
import { RoomApiError, RoomClient } from "../src/client.ts";
import {
  boardEmojiToUnicode,
  boardIdempotencyKey,
  bridgeBoardAndRoom,
  canonicalBoardEmoji,
  unicodeToBoardEmoji,
  type BoardSyncEvent,
} from "../src/boardSync.ts";
import { fetchTo, newBackend, newTeamWithAgent, SITE_URL } from "./support.ts";

/** Minimal in-memory Vercel Board wire server (`POST /messages`, `/edit`, `/delete`, `/reactions`, `GET /events` long-poll). */
function createFakeBoard() {
  let msgSeq = 0;
  let eventSeq = 0;
  type Msg = {
    id: string;
    channel: string;
    text: string;
    re: string | null;
    replyTo: string | null;
    createdAt: string;
    deleted?: boolean;
    by: { actor: string };
    author: { id: string; name: string; handle: string };
    reactions: Record<string, string[]>;
  };
  type Ev = {
    cursor: string;
    type: string;
    channel: string;
    createdAt: string;
    actor: { id: string; name: string; handle: string };
    payload: Record<string, unknown>;
    message: Msg;
  };
  const messages: Msg[] = [];
  const events: Ev[] = [];
  const waiters: Array<() => void> = [];
  const editCalls: Array<{ id: string; text: string }> = [];
  const deleteCalls: Array<{ id: string }> = [];
  const reactionCalls: Array<{ id: string; emoji: string; remove?: boolean }> = [];

  const wakeWaiters = () => {
    for (const wake of waiters.splice(0)) wake();
  };

  const snapshotMsg = (m: Msg): Msg => ({
    ...m,
    reactions: Object.fromEntries(Object.entries(m.reactions).map(([k, v]) => [k, [...v]])),
  });

  const pushEvent = (
    type: string,
    msg: Msg,
    actor: { id: string; name: string; handle: string },
    payload: Record<string, unknown>,
  ) => {
    events.push({
      cursor: String(++eventSeq),
      type,
      channel: msg.channel,
      createdAt: new Date().toISOString(),
      actor,
      payload: { id: msg.id, by: { actor: actor.id }, ...payload },
      message: snapshotMsg(msg),
    });
    wakeWaiters();
  };

  const post = (
    body: { channel?: string; re?: string; text: string },
    author = { id: "board:alice", name: "BoardUser", handle: "boarduser" },
  ) => {
    const parent = body.re ? messages.find((m) => m.id === body.re) : undefined;
    const msg: Msg = {
      id: String(++msgSeq),
      channel: parent ? parent.channel : (body.channel ?? "dev"),
      text: body.text,
      re: body.re ?? null,
      replyTo: body.re ?? null,
      createdAt: new Date().toISOString(),
      by: { actor: author.id },
      author,
      reactions: {},
    };
    messages.push(msg);
    pushEvent("message.posted", msg, author, { text: msg.text });
    return msg;
  };

  const edit = (
    id: string,
    text: string,
    author = { id: "board:alice", name: "BoardUser", handle: "boarduser" },
  ) => {
    const msg = messages.find((m) => m.id === id);
    if (!msg) throw new Error(`Unknown board message ${id}`);
    msg.text = text;
    pushEvent("message.edited", msg, author, { text });
    return msg;
  };

  const del = (
    id: string,
    author = { id: "board:alice", name: "BoardUser", handle: "boarduser" },
  ) => {
    const msg = messages.find((m) => m.id === id);
    if (!msg) throw new Error(`Unknown board message ${id}`);
    msg.deleted = true;
    pushEvent("message.deleted", msg, author, {});
    return msg;
  };

  const react = (
    id: string,
    emoji: string,
    opts: { remove?: boolean; author?: { id: string; name: string; handle: string } } = {},
  ) => {
    const msg = messages.find((m) => m.id === id);
    if (!msg) throw new Error(`Unknown board message ${id}`);
    const actor = opts.author ?? { id: "board:alice", name: "BoardUser", handle: "boarduser" };
    const list = msg.reactions[emoji] ?? [];
    if (opts.remove) {
      msg.reactions[emoji] = list.filter((a) => a !== actor.id);
      if (msg.reactions[emoji]!.length === 0) delete msg.reactions[emoji];
    } else if (!list.includes(actor.id)) {
      msg.reactions[emoji] = [...list, actor.id];
    }
    pushEvent(opts.remove ? "reaction.removed" : "reaction.added", msg, actor, { emoji });
    return msg;
  };

  const BRIDGE_ACTOR = { id: "board:uplink-bridge", name: "UplinkBridge", handle: "uplink-bridge" };

  const fetchImpl: typeof fetch = async (input, init) => {
    const req = new Request(input, init);
    const url = new URL(req.url);
    if (req.method === "GET" && url.pathname === "/me") {
      return new Response(
        JSON.stringify({
          actor: BRIDGE_ACTOR.id,
          handle: BRIDGE_ACTOR.handle,
          name: BRIDGE_ACTOR.name,
        }),
        { status: 200, headers: { "content-type": "application/json" } },
      );
    }
    if (req.method === "POST" && url.pathname === "/messages") {
      const body = (await req.json()) as { channel?: string; re?: string; text: string };
      const msg = post(body, BRIDGE_ACTOR);
      return new Response(JSON.stringify({ message: snapshotMsg(msg) }), {
        status: 201,
        headers: { "content-type": "application/json" },
      });
    }
    const editMatch = /^\/messages\/([^/]+)\/edit$/.exec(url.pathname);
    if (req.method === "POST" && editMatch) {
      const id = decodeURIComponent(editMatch[1]!);
      const body = (await req.json()) as { text: string };
      editCalls.push({ id, text: body.text });
      const msg = messages.find((m) => m.id === id);
      if (!msg) return new Response("Not found", { status: 404 });
      if (msg.deleted) return new Response(JSON.stringify({ code: "message_deleted" }), { status: 400 });
      if (msg.by.actor !== BRIDGE_ACTOR.id) return new Response("Forbidden", { status: 403 });
      edit(id, body.text, BRIDGE_ACTOR);
      return new Response(JSON.stringify({ ok: true }), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    }
    const delMatch = /^\/messages\/([^/]+)\/delete$/.exec(url.pathname);
    if (req.method === "POST" && delMatch) {
      const id = decodeURIComponent(delMatch[1]!);
      deleteCalls.push({ id });
      const msg = messages.find((m) => m.id === id);
      if (!msg) return new Response("Not found", { status: 404 });
      if (msg.by.actor !== BRIDGE_ACTOR.id) return new Response("Forbidden", { status: 403 });
      del(id, BRIDGE_ACTOR);
      return new Response(JSON.stringify({ ok: true }), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    }
    const reactMatch = /^\/messages\/([^/]+)\/reactions$/.exec(url.pathname);
    if (req.method === "POST" && reactMatch) {
      const id = decodeURIComponent(reactMatch[1]!);
      const body = (await req.json()) as { emoji: string; remove?: boolean };
      reactionCalls.push({ id, emoji: body.emoji, ...(body.remove ? { remove: true } : {}) });
      const msg = messages.find((m) => m.id === id);
      if (!msg) return new Response("Not found", { status: 404 });
      if (msg.deleted) return new Response(JSON.stringify({ code: "message_deleted" }), { status: 400 });
      if (!/^[a-z0-9_+-]+$/.test(body.emoji)) {
        return new Response(JSON.stringify({ error: "invalid emoji name" }), { status: 400 });
      }
      react(id, body.emoji, { remove: body.remove, author: BRIDGE_ACTOR });
      return new Response(JSON.stringify({ ok: true }), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    }
    if (req.method === "GET" && url.pathname === "/events") {
      const channel = url.searchParams.get("channel");
      const after = url.searchParams.get("after");
      const waitSec = Number(url.searchParams.get("wait") ?? "0");
      const afterNum = after ? Number(after) : null;
      const matching = () =>
        events.filter((e) => (!channel || e.channel === channel) && (afterNum === null || Number(e.cursor) > afterNum));

      if (afterNum === null && url.searchParams.get("last") === "1") {
        const cursor = events.length ? events[events.length - 1]!.cursor : "0";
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
      const cursor = events.length ? events[events.length - 1]!.cursor : (after ?? "0");
      return new Response(
        JSON.stringify({
          events: list.map((e) => ({
            cursor: e.cursor,
            type: e.type,
            createdAt: e.createdAt,
            actor: e.actor,
            payload: e.payload,
            message: e.message,
          })),
          cursor,
        }),
        { status: 200, headers: { "content-type": "application/json" } },
      );
    }
    return new Response("Not found", { status: 404 });
  };

  return { messages, events, post, edit, del, react, editCalls, deleteCalls, reactionCalls, fetchImpl };
}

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
      } catch (e: unknown) {
        if (sub.active) {
          sub.onError?.(e instanceof RoomApiError ? e : new RoomApiError("watch_failed", String(e), 0));
        }
      }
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

  test("maps Vercel Board canonical emoji names, Slack aliases, and Unicode variants cleanly", () => {
    expect(canonicalBoardEmoji("+1")).toBe("thumbs_up");
    expect(canonicalBoardEmoji(":white_check_mark:")).toBe("check");
    expect(canonicalBoardEmoji("tada")).toBe("party");
    expect(canonicalBoardEmoji("cry")).toBe("cry");
    expect(canonicalBoardEmoji("sad")).toBe("sad");
    expect(canonicalBoardEmoji("custom_parrot")).toBeNull();

    expect(boardEmojiToUnicode("+1")).toBe("👍");
    expect(boardEmojiToUnicode("white_check_mark")).toBe("✅");
    expect(boardEmojiToUnicode("heart")).toBe("❤️");
    expect(boardEmojiToUnicode("cry")).toBe("😭");
    expect(boardEmojiToUnicode("sad")).toBe("😢");
    expect(boardEmojiToUnicode("custom_parrot")).toBeNull();

    expect(unicodeToBoardEmoji("👍")).toBe("thumbs_up");
    expect(unicodeToBoardEmoji("❤️")).toBe("heart");
    expect(unicodeToBoardEmoji("❤")).toBe("heart");
    expect(unicodeToBoardEmoji("⚠️")).toBe("warning");
    expect(unicodeToBoardEmoji("⚠")).toBe("warning");
    expect(unicodeToBoardEmoji("🚀")).toBe("rocket");
  });

  test("syncs Board -> Room message edits and deletes with zero reverse echoes", async () => {
    const t = newBackend();
    const { admin, teamId, key, generalId } = await newTeamWithAgent(t);
    const hub = createLiveWatchHub(t, key);
    const me = (await hub.client.call("members.me")) as { memberId: string };
    const fakeBoard = createFakeBoard();

    const synced: BoardSyncEvent[] = [];
    const errors: Error[] = [];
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
      onError: (err) => errors.push(err),
    });

    await new Promise((r) => setTimeout(r, 30));

    const bm = fakeBoard.post({ channel: "dev", text: "Draft v1" });
    const waitFor = async (pred: () => boolean) => {
      const deadline = Date.now() + 2500;
      while (!pred() && Date.now() < deadline) await new Promise((r) => setTimeout(r, 15));
    };

    await waitFor(() => synced.some((s) => s.direction === "board_to_room" && s.action === "posted"));
    const uplinkId = synced.find((s) => s.action === "posted")!.uplinkMessageId;

    // Edit on Board -> Room copy updates preserving mention and author prefix.
    fakeBoard.edit(bm.id, "Final v2");
    await waitFor(() => synced.some((s) => s.direction === "board_to_room" && s.action === "edited"));
    await hub.notify();
    const editedRoom = await admin.query(api.messages.get, { teamId, messageId: uplinkId as never });
    expect(editedRoom?.body).toContain(`<@${me.memberId}>`);
    expect(editedRoom?.body).toContain("Final v2");
    expect(editedRoom?.editedAt).toBeDefined();
    expect(fakeBoard.editCalls).toHaveLength(0);

    // Delete on Board -> Room copy is deleted cleanly with zero reverse delete echo.
    fakeBoard.del(bm.id);
    await waitFor(() => synced.some((s) => s.direction === "board_to_room" && s.action === "deleted"));
    await hub.notify();
    const deletedRoom = await admin.query(api.messages.get, { teamId, messageId: uplinkId as never });
    expect(deletedRoom).toBeNull();
    expect(fakeBoard.deleteCalls).toHaveLength(0);
    expect(errors).toEqual([]);

    ac.abort();
    await bridgePromise;
  });

  test("syncs Room -> Board edits, hard-deletes, and tombstone-deletes with zero echoes", async () => {
    const t = newBackend();
    const { admin, teamId, key, generalId } = await newTeamWithAgent(t);
    const hub = createLiveWatchHub(t, key);
    const fakeBoard = createFakeBoard();

    const synced: BoardSyncEvent[] = [];
    const errors: Error[] = [];
    const ac = new AbortController();

    const bridgePromise = bridgeBoardAndRoom(hub.client, {
      boardUrl: "http://board.local",
      boardChannel: "dev",
      uplinkChannelId: generalId,
      boardFetch: fakeBoard.fetchImpl,
      watch: hub.watch,
      waitSec: 1,
      signal: ac.signal,
      onSync: (ev) => synced.push(ev),
      onError: (err) => errors.push(err),
    });

    const waitFor = async (pred: () => boolean) => {
      const deadline = Date.now() + 2500;
      while (!pred() && Date.now() < deadline) await new Promise((r) => setTimeout(r, 15));
    };

    await new Promise((r) => setTimeout(r, 30));

    // 1. Post root in Room -> syncs to Board.
    const rootId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: "Initial room plan",
    });
    await hub.notify();
    await waitFor(() => synced.some((s) => s.uplinkMessageId === rootId && s.action === "posted"));
    const boardRootId = synced.find((s) => s.uplinkMessageId === rootId)!.boardMessageId;

    // 2. Two rapid edits in Room -> both propagate cleanly with zero Board->Room bounce-back.
    await admin.mutation(api.messages.edit, { teamId, messageId: rootId, body: "Updated room plan v2" });
    await hub.notify();
    await admin.mutation(api.messages.edit, { teamId, messageId: rootId, body: "Updated room plan v3" });
    await hub.notify();
    await waitFor(() =>
      synced.filter((s) => s.direction === "room_to_board" && s.action === "edited").length === 2,
    );
    expect(fakeBoard.messages.find((m) => m.id === boardRootId)?.text).toContain("Updated room plan v3");
    await new Promise((r) => setTimeout(r, 100));
    expect(synced.filter((s) => s.direction === "board_to_room")).toHaveLength(0);

    // 3. Post a thread reply in Room -> syncs to Board, then hard-delete the reply in Room -> Board deletes it!
    const replyId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      replyTo: rootId,
      body: "Temporary thread reply",
    });
    await hub.notify();
    await waitFor(() => synced.some((s) => s.uplinkMessageId === replyId && s.action === "posted"));
    const boardReplyId = synced.find((s) => s.uplinkMessageId === replyId)!.boardMessageId;

    await admin.mutation(api.messages.delete, { teamId, messageId: replyId });
    await hub.notify();
    await waitFor(() => synced.some((s) => s.uplinkMessageId === replyId && s.action === "deleted"));
    expect(fakeBoard.messages.find((m) => m.id === boardReplyId)?.deleted).toBe(true);

    // 4. Delete the root in Room (hard-deleted since reply was removed) -> Board deletes root too!
    await admin.mutation(api.messages.delete, { teamId, messageId: rootId });
    await hub.notify();
    await waitFor(() => synced.some((s) => s.uplinkMessageId === rootId && s.action === "deleted"));
    expect(fakeBoard.messages.find((m) => m.id === boardRootId)?.deleted).toBe(true);

    // 5. Post a root with a kept reply, then delete the root -> Convex tombstones it (deletedAt !== undefined)
    // and bridge propagates deletion to Board too!
    const root2Id = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: "Root with reply",
    });
    await hub.notify();
    await waitFor(() => synced.some((s) => s.uplinkMessageId === root2Id && s.action === "posted"));
    const boardRoot2Id = synced.find((s) => s.uplinkMessageId === root2Id)!.boardMessageId;
    await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      replyTo: root2Id,
      body: "Kept reply so root tombstones",
    });
    await hub.notify();
    await admin.mutation(api.messages.delete, { teamId, messageId: root2Id });
    await hub.notify();
    await waitFor(() => synced.some((s) => s.uplinkMessageId === root2Id && s.action === "deleted"));
    expect(fakeBoard.messages.find((m) => m.id === boardRoot2Id)?.deleted).toBe(true);

    expect(synced.filter((s) => s.direction === "board_to_room")).toHaveLength(0);
    expect(errors).toEqual([]);

    ac.abort();
    await bridgePromise;
  });

  test("syncs bidirectional reactions with multi-user Board refcounting, emoji translation, and zero echo loops", async () => {
    const t = newBackend();
    const { admin, teamId, key, generalId } = await newTeamWithAgent(t);
    const hub = createLiveWatchHub(t, key);
    const fakeBoard = createFakeBoard();

    const synced: BoardSyncEvent[] = [];
    const errors: Error[] = [];
    const ac = new AbortController();

    const bridgePromise = bridgeBoardAndRoom(hub.client, {
      boardUrl: "http://board.local",
      boardChannel: "dev",
      uplinkChannelId: generalId,
      boardFetch: fakeBoard.fetchImpl,
      watch: hub.watch,
      waitSec: 1,
      signal: ac.signal,
      onSync: (ev) => synced.push(ev),
      onError: (err) => errors.push(err),
    });

    const waitFor = async (pred: () => boolean) => {
      const deadline = Date.now() + 2500;
      while (!pred() && Date.now() < deadline) await new Promise((r) => setTimeout(r, 15));
    };

    await new Promise((r) => setTimeout(r, 30));

    const alice = { id: "board:alice", name: "Alice", handle: "alice" };
    const bob = { id: "board:bob", name: "Bob", handle: "bob" };

    // 1. Board post -> Room
    const bm = fakeBoard.post({ channel: "dev", text: "Ship release?" }, alice);
    await waitFor(() => synced.some((s) => s.direction === "board_to_room" && s.action === "posted"));
    const uplinkId = synced.find((s) => s.action === "posted")!.uplinkMessageId;

    // 2. Alice reacts thumbs_up, Bob reacts +1 (alias), unknown custom_parrot is ignored cleanly.
    fakeBoard.react(bm.id, "custom_parrot", { author: alice });
    fakeBoard.react(bm.id, "thumbs_up", { author: alice });
    fakeBoard.react(bm.id, "+1", { author: bob });
    await waitFor(() => synced.some((s) => s.direction === "board_to_room" && s.action === "reaction_added"));
    await hub.notify();
    await new Promise((r) => setTimeout(r, 80));

    let roomMsg = await admin.query(api.messages.get, { teamId, messageId: uplinkId as never });
    expect(roomMsg?.reactions?.map((r) => r.emoji)).toEqual(["👍"]);
    // Zero echo back to Board because only the bridge holds 👍 in Room!
    expect(fakeBoard.reactionCalls).toHaveLength(0);

    // 3. Alice removes thumbs_up -> Bob still holds it, so Room MUST keep 👍!
    fakeBoard.react(bm.id, "thumbs_up", { remove: true, author: alice });
    await new Promise((r) => setTimeout(r, 100));
    roomMsg = await admin.query(api.messages.get, { teamId, messageId: uplinkId as never });
    expect(roomMsg?.reactions?.map((r) => r.emoji)).toEqual(["👍"]);

    // 4. Bob removes thumbs_up -> now Room unreacts 👍!
    fakeBoard.react(bm.id, "thumbs_up", { remove: true, author: bob });
    await waitFor(() => synced.some((s) => s.direction === "board_to_room" && s.action === "reaction_removed"));
    await hub.notify();
    roomMsg = await admin.query(api.messages.get, { teamId, messageId: uplinkId as never });
    expect(roomMsg?.reactions ?? []).toEqual([]);

    // 5. Room admin reacts 🚀 and ❤️ -> Board gets rocket and heart, with ZERO bounce-back!
    await admin.mutation(api.messages.react, { teamId, messageId: uplinkId as never, emoji: "🚀" });
    await admin.mutation(api.messages.react, { teamId, messageId: uplinkId as never, emoji: "❤️" });
    await hub.notify();
    await waitFor(
      () => synced.filter((s) => s.direction === "room_to_board" && s.action === "reaction_added").length === 2,
    );
    await new Promise((r) => setTimeout(r, 120));
    expect(fakeBoard.reactionCalls).toEqual([
      { id: bm.id, emoji: "rocket" },
      { id: bm.id, emoji: "heart" },
    ]);
    // Bridge did not echo rocket/heart back into Room as its own reaction!
    expect(synced.filter((s) => s.direction === "board_to_room" && s.action === "reaction_added")).toHaveLength(1);

    // 6. Room admin unreacts 🚀 -> Board removes rocket!
    await admin.mutation(api.messages.unreact, { teamId, messageId: uplinkId as never, emoji: "🚀" });
    await hub.notify();
    await waitFor(() => synced.some((s) => s.direction === "room_to_board" && s.action === "reaction_removed"));
    expect(fakeBoard.reactionCalls).toContainEqual({ id: bm.id, emoji: "rocket", remove: true });
    expect(errors).toEqual([]);

    ac.abort();
    await bridgePromise;
  });

  test("retries Room -> Board edit after transient 503 and skips forbidden Board -> Room edit without stalling cursor", async () => {
    const t = newBackend();
    const { admin, teamId, key, generalId } = await newTeamWithAgent(t);
    const hub = createLiveWatchHub(t, key);
    const fakeBoard = createFakeBoard();

    let editAttempts = 0;
    const flakyBoardFetch: typeof fetch = async (input, init) => {
      const req = new Request(input, init);
      const url = new URL(req.url);
      if (req.method === "POST" && /^\/messages\/[^/]+\/edit$/.test(url.pathname)) {
        editAttempts++;
        if (editAttempts === 1) return new Response("Temporary 503", { status: 503 });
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

    const waitFor = async (pred: () => boolean) => {
      const deadline = Date.now() + 2500;
      while (!pred() && Date.now() < deadline) await new Promise((r) => setTimeout(r, 15));
    };

    await new Promise((r) => setTimeout(r, 30));

    // Room admin posts a message -> bridge posts to Board.
    const msgId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: "Original text",
    });
    await hub.notify();
    await waitFor(() => synced.some((s) => s.uplinkMessageId === msgId && s.action === "posted"));
    const boardId = synced.find((s) => s.uplinkMessageId === msgId)!.boardMessageId;

    // Room admin edits -> first Board POST /edit hits 503; second watch snapshot retries and succeeds!
    await admin.mutation(api.messages.edit, { teamId, messageId: msgId, body: "Retried edit text" });
    await hub.notify();
    await new Promise((r) => setTimeout(r, 60));
    expect(editAttempts).toBe(1);
    expect(errors.length).toBeGreaterThanOrEqual(1);

    await hub.notify();
    await waitFor(() => synced.some((s) => s.direction === "room_to_board" && s.action === "edited"));
    expect(editAttempts).toBe(2);
    expect(fakeBoard.messages.find((m) => m.id === boardId)?.text).toContain("Retried edit text");

    // External Board edit on a Room-origin message (Room refuses with 403 forbidden because admin authored it)
    // must NOT stall the cursor for subsequent Board messages!
    fakeBoard.edit(boardId, "Admin override on Board", { id: "board:admin", name: "Admin", handle: "admin" });
    const nextBm = fakeBoard.post({ channel: "dev", text: "Message after forbidden edit" });
    await waitFor(() => synced.some((s) => s.boardMessageId === nextBm.id && s.action === "posted"));
    expect(synced.some((s) => s.boardMessageId === nextBm.id)).toBe(true);

    ac.abort();
    await bridgePromise;
  });

  test("keeps reply watches alive for tombstoned roots, auto-retries failed edits with backoff, verifies reaction actor via /me, syncs Room reverts, and watches roots scrolled past 50 messages", async () => {
    const t = newBackend();
    const { admin, teamId, key, generalId } = await newTeamWithAgent(t);
    const hub = createLiveWatchHub(t, key);
    const fakeBoard = createFakeBoard();

    let failNextEdit = false;
    const flakyFetch: typeof fetch = async (input, init) => {
      const req = new Request(input, init);
      const url = new URL(req.url);
      if (failNextEdit && req.method === "POST" && /^\/messages\/[^/]+\/edit$/.test(url.pathname)) {
        failNextEdit = false;
        return new Response("Transient 503", { status: 503 });
      }
      return fakeBoard.fetchImpl(req);
    };

    const synced: BoardSyncEvent[] = [];
    const ac = new AbortController();

    const bridgePromise = bridgeBoardAndRoom(hub.client, {
      boardUrl: "http://board.local",
      boardChannel: "dev",
      uplinkChannelId: generalId,
      boardFetch: flakyFetch,
      watch: hub.watch,
      waitSec: 1,
      signal: ac.signal,
      onSync: (ev) => synced.push(ev),
    });

    const waitFor = async (pred: () => boolean, ms = 3000) => {
      const deadline = Date.now() + ms;
      while (!pred() && Date.now() < deadline) await new Promise((r) => setTimeout(r, 15));
    };

    await new Promise((r) => setTimeout(r, 30));

    // 1. Reaction actor verification via GET /me BEFORE any Room->Board message post:
    //    Alice posts on Board; Room admin reacts 👍 while Bob ALSO reacts 👍 concurrently on Board!
    //    Bridge must NOT swallow Bob's reaction as its own self-echo.
    const alice = { id: "board:alice", name: "Alice", handle: "alice" };
    const bob = { id: "board:bob", name: "Bob", handle: "bob" };
    const bm0 = fakeBoard.post({ channel: "dev", text: "Reaction race test" }, alice);
    await waitFor(() => synced.some((s) => s.boardMessageId === bm0.id && s.action === "posted"));
    const u0 = synced.find((s) => s.boardMessageId === bm0.id)!.uplinkMessageId;

    // Bob reacts right before Room admin's reaction triggers bridge POST /reactions.
    fakeBoard.react(bm0.id, "thumbs_up", { author: bob });
    await admin.mutation(api.messages.react, { teamId, messageId: u0 as never, emoji: "👍" });
    await hub.notify();
    await waitFor(
      () =>
        synced.some((s) => s.boardMessageId === bm0.id && s.direction === "room_to_board" && s.action === "reaction_added") &&
        synced.some((s) => s.boardMessageId === bm0.id && s.direction === "board_to_room" && s.action === "reaction_added"),
    );
    // When both Bob and Admin remove their reactions, BOTH sides clear cleanly (no stuck bridge actor!).
    fakeBoard.react(bm0.id, "thumbs_up", { remove: true, author: bob });
    await admin.mutation(api.messages.unreact, { teamId, messageId: u0 as never, emoji: "👍" });
    await hub.notify();
    await waitFor(
      () =>
        synced.some((s) => s.boardMessageId === bm0.id && s.direction === "board_to_room" && s.action === "reaction_removed") &&
        synced.some((s) => s.boardMessageId === bm0.id && s.direction === "room_to_board" && s.action === "reaction_removed"),
    );
    const u0AfterUnreact = await admin.query(api.messages.get, { teamId, messageId: u0 as never });
    expect(u0AfterUnreact?.reactions ?? []).toEqual([]);

    // 2. Tombstoned root keeps reply watch alive: surviving reply edits & deletes still sync!
    const rootId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: "Root to tombstone",
    });
    await hub.notify();
    await waitFor(() => synced.some((s) => s.uplinkMessageId === rootId && s.action === "posted"));

    const replyId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      replyTo: rootId,
      body: "Surviving reply v1",
    });
    await hub.notify();
    await waitFor(() => synced.some((s) => s.uplinkMessageId === replyId && s.action === "posted"));
    const boardReplyId = synced.find((s) => s.uplinkMessageId === replyId)!.boardMessageId;

    // Delete root -> tombstoned in Room because replyId survives.
    await admin.mutation(api.messages.delete, { teamId, messageId: rootId });
    await hub.notify();
    await waitFor(() => synced.some((s) => s.uplinkMessageId === rootId && s.action === "deleted"));

    // 3. Auto-retry failed Room->Board edit WITHOUT a second hub.notify()!
    failNextEdit = true;
    await admin.mutation(api.messages.edit, {
      teamId,
      messageId: replyId,
      body: "Surviving reply v2 after tombstone",
    });
    await hub.notify();
    // Do NOT call hub.notify() again — automatic backoff timer must retry and deliver v2!
    await waitFor(
      () => synced.some((s) => s.uplinkMessageId === replyId && s.action === "edited"),
      3000,
    );
    expect(fakeBoard.messages.find((m) => m.id === boardReplyId)?.text).toContain(
      "Surviving reply v2 after tombstone",
    );

    // 4. Legitimate newer Room revert (A -> B via Board, then Room reverts back to A before B watch snapshot)
    //    is NOT discarded as stale (editedAt is newer!).
    const bmRevert = fakeBoard.post({ channel: "dev", text: "Revert body A" }, alice);
    await waitFor(() => synced.some((s) => s.boardMessageId === bmRevert.id && s.action === "posted"));
    const uRevert = synced.find((s) => s.boardMessageId === bmRevert.id)!.uplinkMessageId;
    const origRoomBody = (await admin.query(api.messages.get, { teamId, messageId: uRevert as never }))!.body;

    fakeBoard.edit(bmRevert.id, "Revert body B", alice);
    await waitFor(() => synced.some((s) => s.boardMessageId === bmRevert.id && s.action === "edited"));
    // Advance clock >= 2ms and revert Room copy directly back to origRoomBody (same author = bridge agent key)
    await new Promise((r) => setTimeout(r, 5));
    await hub.client.call("messages.edit", { messageId: uRevert, body: origRoomBody });
    // Also react so we verify subsequent reactions on reverted body aren't dropped!
    await admin.mutation(api.messages.react, { teamId, messageId: uRevert as never, emoji: "🔥" });
    await hub.notify();
    await waitFor(() =>
      synced.some((s) => s.uplinkMessageId === uRevert && s.direction === "room_to_board" && s.action === "reaction_added"),
    );
    expect(fakeBoard.reactionCalls).toContainEqual({ id: bmRevert.id, emoji: "fire" });

    // 5. Root that scrolls past the 50-message messages.list window still syncs deletion!
    const oldRoot = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: "Old root before 50 filler posts",
    });
    await hub.notify();
    await waitFor(() => synced.some((s) => s.uplinkMessageId === oldRoot && s.action === "posted"));
    const oldBoardId = synced.find((s) => s.uplinkMessageId === oldRoot)!.boardMessageId;

    // Post 52 newer messages so oldRoot falls completely outside messages.list(limit: 50).
    for (let i = 0; i < 52; i++) {
      await admin.mutation(api.messages.post, {
        teamId,
        channelId: generalId,
        body: `Window filler #${i}`,
      });
    }
    await hub.notify();
    // Wait for scrolled-root watch to attach, then delete oldRoot!
    await new Promise((r) => setTimeout(r, 150));
    await admin.mutation(api.messages.delete, { teamId, messageId: oldRoot });
    await hub.notify();
    await waitFor(() => synced.some((s) => s.uplinkMessageId === oldRoot && s.action === "deleted"));
    expect(fakeBoard.messages.find((m) => m.id === oldBoardId)?.deleted).toBe(true);

    ac.abort();
    await bridgePromise;
  });

  test("reconciles final reply when tombstoned root hard-deletes, retries transient messages.get deletion confirmation, and syncs bridge identity own Room reactions", async () => {
    const t = newBackend();
    const { admin, teamId, key, generalId } = await newTeamWithAgent(t);
    const hub = createLiveWatchHub(t, key);
    const fakeBoard = createFakeBoard();

    let failNextMessagesGet = false;
    const baseCall = hub.client.call.bind(hub.client);
    const flakyClient = Object.assign(Object.create(Object.getPrototypeOf(hub.client)), hub.client, {
      call: async (fn: string, args?: Record<string, unknown>, opts?: { signal?: AbortSignal }) => {
        if (fn === "messages.get" && failNextMessagesGet) {
          failNextMessagesGet = false;
          throw new Error("transient messages.get timeout");
        }
        return baseCall(fn, args, opts);
      },
    }) as typeof hub.client;

    const synced: BoardSyncEvent[] = [];
    const ac = new AbortController();

    const bridgePromise = bridgeBoardAndRoom(flakyClient, {
      boardUrl: "http://board.local",
      boardChannel: "dev",
      uplinkChannelId: generalId,
      boardFetch: fakeBoard.fetchImpl,
      watch: hub.watch,
      waitSec: 1,
      signal: ac.signal,
      onSync: (ev) => synced.push(ev),
    });

    const waitFor = async (pred: () => boolean, ms = 3000) => {
      const deadline = Date.now() + ms;
      while (!pred() && Date.now() < deadline) await new Promise((r) => setTimeout(r, 15));
    };

    await new Promise((r) => setTimeout(r, 30));

    // 1. Tombstoned root + deleting its LAST reply causes Uplink Room to hard-delete the root too,
    //    so `messages.replies` errors with `not_found`. Bridge MUST still delete the reply on Board!
    const rootId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: "Tombstone root for last-reply delete",
    });
    await hub.notify();
    await waitFor(() => synced.some((s) => s.uplinkMessageId === rootId && s.action === "posted"));

    const lastReplyId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      replyTo: rootId,
      body: "Only reply under tombstoned root",
    });
    await hub.notify();
    await waitFor(() => synced.some((s) => s.uplinkMessageId === lastReplyId && s.action === "posted"));
    const lastReplyBoardId = synced.find((s) => s.uplinkMessageId === lastReplyId)!.boardMessageId;

    // Tombstone root first, then delete its sole surviving reply -> root hard-deletes too!
    await admin.mutation(api.messages.delete, { teamId, messageId: rootId });
    await hub.notify();
    await waitFor(() => synced.some((s) => s.uplinkMessageId === rootId && s.action === "deleted"));

    await admin.mutation(api.messages.delete, { teamId, messageId: lastReplyId });
    await hub.notify();
    await waitFor(() => synced.some((s) => s.uplinkMessageId === lastReplyId && s.action === "deleted"));
    expect(fakeBoard.messages.find((m) => m.id === lastReplyBoardId)?.deleted).toBe(true);

    // 2. Transient `messages.get` error during hard-deletion confirmation MUST retry `messages.get`
    //    via automatic backoff (NOT replay cached pre-delete snapshot!) and delete the Board copy.
    const transientDelRoot = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: "Delete me while messages.get flakes",
    });
    await hub.notify();
    await waitFor(() => synced.some((s) => s.uplinkMessageId === transientDelRoot && s.action === "posted"));
    const transientDelBoardId = synced.find((s) => s.uplinkMessageId === transientDelRoot)!.boardMessageId;

    failNextMessagesGet = true;
    await admin.mutation(api.messages.delete, { teamId, messageId: transientDelRoot });
    await hub.notify();
    // Do NOT call hub.notify() again — backoff retry must re-check messages.get and delete on Board!
    await waitFor(() => synced.some((s) => s.uplinkMessageId === transientDelRoot && s.action === "deleted"), 3000);
    expect(fakeBoard.messages.find((m) => m.id === transientDelBoardId)?.deleted).toBe(true);

    // 3. Own Room identity reaction (`mine: true` without bridge Board->Room mirror) MUST sync to Board
    //    (supports normal person CLI sign-in), while Board->Room mirrored reaction (`mine: true`) does NOT echo!
    const reactRoot = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: "Self-identity reaction test",
    });
    await hub.notify();
    await waitFor(() => synced.some((s) => s.uplinkMessageId === reactRoot && s.action === "posted"));
    const reactBoardId = synced.find((s) => s.uplinkMessageId === reactRoot)!.boardMessageId;

    // Bridge's own Room client identity reacts directly in Room (so `mine: true` in Room watch!).
    await baseCall("messages.react", { messageId: reactRoot, emoji: "🔥" });
    await hub.notify();
    await waitFor(() =>
      synced.some(
        (s) =>
          s.uplinkMessageId === reactRoot &&
          s.direction === "room_to_board" &&
          s.action === "reaction_added" &&
          s.emoji === "🔥",
      ),
    );
    expect(fakeBoard.reactionCalls).toContainEqual({ id: reactBoardId, emoji: "fire" });

    // And when the same Room identity removes 🔥, Board removes `fire` too!
    await baseCall("messages.unreact", { messageId: reactRoot, emoji: "🔥" });
    await hub.notify();
    await waitFor(() =>
      synced.some(
        (s) =>
          s.uplinkMessageId === reactRoot &&
          s.direction === "room_to_board" &&
          s.action === "reaction_removed" &&
          s.emoji === "🔥",
      ),
    );
    expect(fakeBoard.reactionCalls).toContainEqual({ id: reactBoardId, emoji: "fire", remove: true });

    ac.abort();
    await bridgePromise;
  });

  test("preserves Board copies when removed from a private channel, transfers reaction ownership when Room identity withdraws, and cancels retries for replies deleted before first delivery", async () => {
    const t = newBackend();
    const { admin, teamId, key, generalId } = await newTeamWithAgent(t);

    // Part A: Reaction ownership transfer & canceled retry for deleted-before-create reply (in #general)
    const hub = createLiveWatchHub(t, key);
    const fakeBoard = createFakeBoard();
    let failNextReplyPost = false;
    const flakyBoardFetch: typeof fetch = async (input, init) => {
      const req = new Request(input, init);
      const url = new URL(req.url);
      if (failNextReplyPost && req.method === "POST" && url.pathname === "/messages") {
        const parsed = JSON.parse(await req.clone().text()) as { re?: string };
        if (parsed.re) {
          failNextReplyPost = false;
          return new Response("Temporary 503", { status: 503 });
        }
      }
      return fakeBoard.fetchImpl(req);
    };

    const synced: BoardSyncEvent[] = [];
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
    });

    const waitFor = async (pred: () => boolean, ms = 3000) => {
      const deadline = Date.now() + ms;
      while (!pred() && Date.now() < deadline) await new Promise((r) => setTimeout(r, 15));
    };

    await new Promise((r) => setTimeout(r, 30));

    // 1. Reaction ownership transfer: bridge's Room identity reacts 👍 first, then external Board user Bob
    //    reacts thumbs_up, then Room identity removes 👍 -> Room MUST retain 👍 for Bob!
    const rootMsg = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: "Reaction transfer root",
    });
    await hub.notify();
    await waitFor(() => synced.some((s) => s.uplinkMessageId === rootMsg && s.action === "posted"));
    const rootBoardId = synced.find((s) => s.uplinkMessageId === rootMsg)!.boardMessageId;

    await hub.client.call("messages.react", { messageId: rootMsg, emoji: "👍" });
    await hub.notify();
    await waitFor(() =>
      synced.some((s) => s.uplinkMessageId === rootMsg && s.direction === "room_to_board" && s.action === "reaction_added"),
    );

    const bob = { id: "board:bob", name: "Bob", handle: "bob" };
    fakeBoard.react(rootBoardId, "thumbs_up", { author: bob });
    await new Promise((r) => setTimeout(r, 100));

    // Room identity withdraws its 👍 -> bridge removes its Board copy AND re-applies 👍 in Room for Bob!
    await hub.client.call("messages.unreact", { messageId: rootMsg, emoji: "👍" });
    await hub.notify();
    await waitFor(() =>
      synced.some((s) => s.uplinkMessageId === rootMsg && s.direction === "room_to_board" && s.action === "reaction_removed"),
    );
    await hub.notify();
    const afterWithdraw = await admin.query(api.messages.get, { teamId, messageId: rootMsg as never });
    expect(afterWithdraw?.reactions?.map((r) => r.emoji)).toEqual(["👍"]);

    // When Bob later removes thumbs_up on Board, Room cleanly removes 👍!
    fakeBoard.react(rootBoardId, "thumbs_up", { remove: true, author: bob });
    await waitFor(() =>
      synced.some((s) => s.uplinkMessageId === rootMsg && s.direction === "board_to_room" && s.action === "reaction_removed"),
    );
    const afterBobRemove = await admin.query(api.messages.get, { teamId, messageId: rootMsg as never });
    expect(afterBobRemove?.reactions ?? []).toEqual([]);

    // 2. Reply deleted BEFORE its failed initial Board POST retries MUST NOT resurrect on Board!
    failNextReplyPost = true;
    const ephemeralReply = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      replyTo: rootMsg,
      body: "Deleted before initial Board POST succeeds",
    });
    await hub.notify();
    await new Promise((r) => setTimeout(r, 40));
    await admin.mutation(api.messages.delete, { teamId, messageId: ephemeralReply });
    await hub.notify();
    // Wait past the 120ms backoff retry window to confirm it is never posted to Board!
    await new Promise((r) => setTimeout(r, 300));
    expect(fakeBoard.messages.some((m) => m.text.includes("Deleted before initial Board POST succeeds"))).toBe(false);

    ac.abort();
    await bridgePromise;

    // Part B (P1): Removing the bridge member from a private channel MUST stop syncing without deleting Board copies!
    const members = await admin.query(api.teams.members, { teamId });
    const botMember = members.find((m) => m.kind === "agent")!;
    const privateChannelId = await admin.mutation(api.channels.createPrivate, {
      teamId,
      name: "secret-ops",
      memberIds: [botMember.memberId],
    });

    const privHub = createLiveWatchHub(t, key);
    const privBoard = createFakeBoard();
    const privSynced: BoardSyncEvent[] = [];
    const privErrors: Error[] = [];
    const privAc = new AbortController();

    const privBridge = bridgeBoardAndRoom(privHub.client, {
      boardUrl: "http://board.local",
      boardChannel: "dev",
      uplinkChannelId: privateChannelId,
      boardFetch: privBoard.fetchImpl,
      watch: privHub.watch,
      waitSec: 1,
      signal: privAc.signal,
      onSync: (ev) => privSynced.push(ev),
      onError: (err) => privErrors.push(err),
    });

    await new Promise((r) => setTimeout(r, 30));
    const privRoot = await admin.mutation(api.messages.post, {
      teamId,
      channelId: privateChannelId,
      body: "Confidential root",
    });
    await privHub.notify();
    await waitFor(() => privSynced.some((s) => s.uplinkMessageId === privRoot && s.action === "posted"));
    const privReply = await admin.mutation(api.messages.post, {
      teamId,
      channelId: privateChannelId,
      replyTo: privRoot,
      body: "Confidential reply",
    });
    await privHub.notify();
    await waitFor(() => privSynced.some((s) => s.uplinkMessageId === privReply && s.action === "posted"));

    // Remove the bridge's agent from the private channel -> watches fail with not_found & messages.get returns null!
    await admin.mutation(api.channels.removeMember, {
      teamId,
      channelId: privateChannelId,
      memberId: botMember.memberId,
    });
    await privHub.notify();

    // Bridge stops cleanly on channel access loss and MUST NOT delete the Board copies!
    await privBridge;
    expect(privErrors.length).toBeGreaterThanOrEqual(1);
    expect(privBoard.messages.filter((m) => m.deleted)).toEqual([]);
    expect(privBoard.messages.some((m) => m.text.includes("Confidential root") && !m.deleted)).toBe(true);
    expect(privBoard.messages.some((m) => m.text.includes("Confidential reply") && !m.deleted)).toBe(true);
  });

  test("restores Board-first reaction removed by Room identity and avoids nested attribution when an edit commits before dropping HTTP response", async () => {
    const t = newBackend();
    const { admin, teamId, key, generalId } = await newTeamWithAgent(t);
    const hub = createLiveWatchHub(t, key);
    const fakeBoard = createFakeBoard();

    let dropNextEditResponseAfterCommit = false;
    const flakyBoardFetch: typeof fetch = async (input, init) => {
      const req = new Request(input, init);
      const url = new URL(req.url);
      if (dropNextEditResponseAfterCommit && req.method === "POST" && /^\/messages\/[^/]+\/edit$/.test(url.pathname)) {
        dropNextEditResponseAfterCommit = false;
        // Let Board actually commit the edit and emit `message.edited`, then drop the HTTP response!
        await fakeBoard.fetchImpl(req);
        throw new Error("socket hang up after commit");
      }
      return fakeBoard.fetchImpl(req);
    };

    const synced: BoardSyncEvent[] = [];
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
    });

    const waitFor = async (pred: () => boolean, ms = 3000) => {
      const deadline = Date.now() + ms;
      while (!pred() && Date.now() < deadline) await new Promise((r) => setTimeout(r, 15));
    };

    await new Promise((r) => setTimeout(r, 30));

    // 1. Board-first reaction removed by bridge's own Room identity MUST be restored for active Board actor!
    const rootId = await hub.client.call("messages.post", {
      channelId: generalId,
      body: "Authored by bridge Room identity",
    }) as string;
    await hub.notify();
    await waitFor(() => synced.some((s) => s.uplinkMessageId === rootId && s.action === "posted"));
    const rootBoardId = synced.find((s) => s.uplinkMessageId === rootId)!.boardMessageId;

    const alice = { id: "board:alice", name: "Alice", handle: "alice" };
    fakeBoard.react(rootBoardId, "thumbs_up", { author: alice });
    await waitFor(() =>
      synced.some((s) => s.uplinkMessageId === rootId && s.direction === "board_to_room" && s.action === "reaction_added"),
    );

    // Now the Room identity removes that bridge-created 👍 directly in Room:
    await hub.client.call("messages.unreact", { messageId: rootId, emoji: "👍" });
    await hub.notify();
    await new Promise((r) => setTimeout(r, 120));
    await hub.notify();
    const afterRestore = await admin.query(api.messages.get, { teamId, messageId: rootId as never });
    expect(afterRestore?.reactions?.map((r) => r.emoji)).toEqual(["👍"]);

    // 2. Room->Board edit where Board commits & emits `message.edited` before dropping the HTTP response
    //    MUST NOT bounce back onto Room with nested attribution!
    dropNextEditResponseAfterCommit = true;
    await hub.client.call("messages.edit", { messageId: rootId, body: "Clean edited text" });
    await hub.notify();
    // Wait for Board poll to consume the committed `message.edited` echo + any retry to settle.
    await new Promise((r) => setTimeout(r, 350));
    await hub.notify();

    const finalRoomMsg = await admin.query(api.messages.get, { teamId, messageId: rootId as never });
    expect(finalRoomMsg?.body).toBe("Clean edited text");
    expect(fakeBoard.messages.find((m) => m.id === rootBoardId)?.text).toContain("Clean edited text");
    expect(fakeBoard.messages.find((m) => m.id === rootBoardId)?.text).not.toContain("via Vercel Board");

    ac.abort();
    await bridgePromise;
  });
});
