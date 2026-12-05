import { api } from "@uplink-room/backend/api";
import { writeFile } from "node:fs/promises";
import { join } from "node:path";
import { describe, expect, test } from "vitest";
import { bridgeBoardAndRoom, type BoardSyncEvent } from "../src/boardSync.ts";
import {
  BOARD_SYNC_STATE_VERSION,
  createBoardSyncStateWriter,
  loadBoardSyncState,
  pruneBoardSyncState,
  saveBoardSyncStateAtomic,
  type PersistedBoardSyncState,
} from "../src/boardSyncState.ts";
import { RoomApiError, RoomClient } from "../src/client.ts";
import type { RoomWatchFn } from "../src/mcpEvents.ts";
import { SITE_URL, fetchTo, listed, newBackend, newTeamWithAgent, tempDir } from "./support.ts";

/** Minimal in-memory Vercel Board server supporting messages, edits, deletes, reactions, and cursor polling. */
function createRestartableFakeBoard() {
  let seq = 0;
  const messages: Array<{
    id: string;
    channel: string;
    text: string;
    re?: string;
    deleted?: boolean;
    by?: { actor: string };
    author?: { id: string; name: string; handle: string };
  }> = [];
  const events: Array<{
    cursor: string;
    type: string;
    actor?: { id: string; name: string; handle: string };
    payload?: Record<string, unknown>;
    message?: (typeof messages)[number];
  }> = [];
  const reactionCalls: Array<{ id: string; emoji: string; remove?: boolean }> = [];
  const bridgeActor = { id: "board:bridge", name: "Bridge", handle: "bridge" };

  const post = (
    input: { channel?: string; re?: string; text: string },
    author = { id: "board:alice", name: "Alice", handle: "alice" },
  ) => {
    seq++;
    const parent = input.re ? messages.find((m) => m.id === input.re) : undefined;
    const msg = {
      id: `bm_${seq}`,
      channel: input.channel ?? parent?.channel ?? "dev",
      text: input.text,
      ...(input.re ? { re: input.re } : {}),
      by: { actor: author.id },
      author,
    };
    messages.push(msg);
    events.push({ cursor: String(seq), type: "message.posted", actor: author, message: msg });
    return msg;
  };

  const edit = (id: string, text: string, author = { id: "board:alice", name: "Alice", handle: "alice" }) => {
    const msg = messages.find((m) => m.id === id);
    if (!msg || msg.deleted) return false;
    seq++;
    msg.text = text;
    events.push({
      cursor: String(seq),
      type: "message.edited",
      actor: author,
      payload: { id, text, by: { actor: author.id } },
      message: { ...msg },
    });
    return true;
  };

  const del = (id: string, author = { id: "board:alice", name: "Alice", handle: "alice" }) => {
    const msg = messages.find((m) => m.id === id);
    if (!msg) return false;
    seq++;
    msg.deleted = true;
    events.push({
      cursor: String(seq),
      type: "message.deleted",
      actor: author,
      payload: { id, by: { actor: author.id } },
    });
    return true;
  };

  const react = (
    id: string,
    emoji: string,
    opts: { remove?: boolean; author?: { id: string; name: string; handle: string } } = {},
  ) => {
    const author = opts.author ?? { id: "board:alice", name: "Alice", handle: "alice" };
    seq++;
    events.push({
      cursor: String(seq),
      type: opts.remove ? "reaction.removed" : "reaction.added",
      actor: author,
      payload: { id, emoji, by: { actor: author.id } },
    });
  };

  const fetchImpl: typeof fetch = async (input, init) => {
    const req = new Request(input, init);
    const url = new URL(req.url);

    if (req.method === "GET" && url.pathname === "/me") {
      return new Response(JSON.stringify({ actor: bridgeActor.id }), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    }

    if (req.method === "GET" && url.pathname === "/events") {
      const channel = url.searchParams.get("channel") ?? "dev";
      const last = url.searchParams.get("last");
      if (last) {
        const recent = events.filter((e) => !e.message || e.message.channel === channel).slice(-Number(last));
        return new Response(JSON.stringify({ events: recent, cursor: String(seq) }), {
          status: 200,
          headers: { "content-type": "application/json" },
        });
      }
      const after = Number(url.searchParams.get("after") ?? "0");
      const wait = Number(url.searchParams.get("wait") ?? "0");
      const matching = events.filter(
        (e) => Number(e.cursor) > after && (!e.message || e.message.channel === channel),
      );
      if (matching.length === 0 && wait > 0) {
        await new Promise((r) => setTimeout(r, 20));
      }
      const fresh = events.filter(
        (e) => Number(e.cursor) > after && (!e.message || e.message.channel === channel),
      );
      return new Response(JSON.stringify({ events: fresh, cursor: String(seq) }), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    }

    if (req.method === "POST" && url.pathname === "/messages") {
      const body = (await req.json()) as { channel?: string; re?: string; text: string };
      const msg = post(body, bridgeActor);
      return new Response(JSON.stringify({ message: msg }), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    }

    const editMatch = /^\/messages\/([^/]+)\/edit$/.exec(url.pathname);
    if (req.method === "POST" && editMatch) {
      const body = (await req.json()) as { text: string };
      edit(decodeURIComponent(editMatch[1]!), body.text, bridgeActor);
      return new Response(JSON.stringify({ ok: true }), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    }

    const delMatch = /^\/messages\/([^/]+)\/delete$/.exec(url.pathname);
    if (req.method === "POST" && delMatch) {
      del(decodeURIComponent(delMatch[1]!), bridgeActor);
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
      react(id, body.emoji, { ...(body.remove ? { remove: true } : {}), author: bridgeActor });
      return new Response(JSON.stringify({ ok: true }), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    }

    return new Response("Not found", { status: 404 });
  };

  return { messages, events, reactionCalls, post, edit, del, react, fetchImpl };
}

function createWatchHub(t: ReturnType<typeof newBackend>, key: string) {
  const client = new RoomClient({ url: SITE_URL, key, fetch: fetchTo(t) });
  const subs = new Set<{
    fn: string;
    args: Record<string, unknown>;
    onUpdate: (result: unknown) => void;
    onError?: (err: RoomApiError) => void;
  }>();
  const watch: RoomWatchFn = (fn, args, onUpdate, onError) => {
    const entry = { fn, args, onUpdate, ...(onError ? { onError } : {}) };
    subs.add(entry);
    void client
      .call(fn, args)
      .then((res) => {
        if (subs.has(entry)) onUpdate(res);
      })
      .catch((err) => {
        if (subs.has(entry)) onError?.(err as RoomApiError);
      });
    return () => {
      subs.delete(entry);
    };
  };
  const notify = async () => {
    for (const entry of Array.from(subs)) {
      if (!subs.has(entry)) continue;
      try {
        const res = await client.call(entry.fn, entry.args);
        if (subs.has(entry)) entry.onUpdate(res);
      } catch (err) {
        if (subs.has(entry)) entry.onError?.(err as RoomApiError);
      }
    }
  };
  return { client, watch, notify };
}

describe("boardSyncState persistence", () => {
  test("validates scope, corrupt JSON, version mismatches, and prunes oldest deleted records first", async () => {
    const dir = await tempDir("board-state-unit-");
    const statePath = join(dir, "nested", "bridge-state.json");
    const scope = {
      boardBase: "http://board.local",
      boardChannel: "dev",
      uplinkChannelId: "ch_1",
    };

    expect(await loadBoardSyncState(statePath, scope)).toBeNull();

    const sample: PersistedBoardSyncState = {
      version: BOARD_SYNC_STATE_VERSION,
      ...scope,
      boardCursor: "42",
      bridgeBoardActor: "board:bridge",
      knownExternalBoardActors: ["board:alice"],
      roomBaselineAt: 1000,
      roomHighWaterAt: 2000,
      roomHighWaterId: "u3",
      baselineUplinkIds: ["u0"],
      evictedUplinkIds: [],
      seenBoardIds: ["b0", "b1", "b2", "b3"],
      seenUplinkIds: ["u0", "u1", "u2", "u3"],
      pendingBoardSelfEdits: [["b2|**Julio** (via Uplink Room): active 1", 1]],
      ambiguousSelfEdits: [],
      pendingBoardSelfReactions: [],
      ambiguousSelfReactions: [],
      pendingRoomCreates: [],
      pendingBoardCreates: [],
      records: [
        {
          boardMessageId: "b1",
          uplinkMessageId: "u1",
          hasEditedInRoom: false,
          origin: "board",
          author: "Alice",
          lastRoomBody: "old deleted",
          lastBoardText: "old deleted",
          deleted: true,
          hardDeleted: true,
          boardToRoomReactions: [],
          roomToBoardReactions: [],
          userOwnedRoomReactions: [],
          boardActorsByEmoji: [],
        },
        {
          boardMessageId: "b2",
          uplinkMessageId: "u2",
          hasEditedInRoom: false,
          origin: "room",
          author: "Julio",
          lastRoomBody: "active 1",
          lastBoardText: "**Julio** (via Uplink Room): active 1",
          deleted: false,
          boardToRoomReactions: ["thumbs_up"],
          roomToBoardReactions: ["rocket"],
          userOwnedRoomReactions: [],
          boardActorsByEmoji: [["thumbs_up", ["board:alice"]]],
        },
        {
          boardMessageId: "b3",
          uplinkMessageId: "u3",
          hasEditedInRoom: true,
          lastObservedRoomEditedAt: 123456,
          origin: "board",
          author: "Alice",
          lastRoomBody: "active 2",
          lastBoardText: "active 2",
          deleted: false,
          boardToRoomReactions: [],
          roomToBoardReactions: [],
          userOwnedRoomReactions: [],
          boardActorsByEmoji: [],
        },
      ],
      updatedAt: "2026-12-05T10:00:00.000Z",
    };

    // Pruning to maxRecords = 2 drops deleted b1 first while preserving active b2, b3, and baselineUplinkIds!
    const pruned = pruneBoardSyncState(sample, { maxRecords: 2, maxSeenIds: 2 });
    expect(pruned.records.map((r) => r.boardMessageId)).toEqual(["b2", "b3"]);
    expect(pruned.seenBoardIds).toEqual(["b2", "b3"]);
    expect(pruned.seenUplinkIds).toEqual(["u2", "u3"]);
    expect(pruned.baselineUplinkIds).toEqual(["u0"]);
    expect(pruned.evictedUplinkIds).toEqual(["u1"]);
    expect(pruned.roomBaselineAt).toBe(1000);
    expect(pruned.pendingBoardSelfEdits).toEqual([["b2|**Julio** (via Uplink Room): active 1", 1]]);

    await saveBoardSyncStateAtomic(statePath, sample);
    const loaded = await loadBoardSyncState(statePath, scope);
    expect(loaded).toEqual(sample);

    // Scope mismatch throws without clobbering the file
    await expect(
      loadBoardSyncState(statePath, { ...scope, boardChannel: "other" }),
    ).rejects.toThrow(/Use a separate --state-file/);

    // Malformed JSON and wrong version throw clearly
    const badJsonPath = join(dir, "bad.json");
    await writeFile(badJsonPath, "{not-json", "utf8");
    await expect(loadBoardSyncState(badJsonPath, scope)).rejects.toThrow(/not valid JSON/);

    const badVerPath = join(dir, "bad-ver.json");
    await writeFile(badVerPath, JSON.stringify({ ...sample, version: 99 }), "utf8");
    await expect(loadBoardSyncState(badVerPath, scope)).rejects.toThrow(/Unsupported bridge state file version/);
  });

  test("catches up offline posts, edits, replies, and reactions across bridge restart with zero duplicates", async () => {
    const dir = await tempDir("board-state-restart-");
    const stateFile = join(dir, "dev-bridge.json");

    const t = newBackend();
    const { admin, teamId, key, generalId } = await newTeamWithAgent(t);
    const fakeBoard = createRestartableFakeBoard();

    // Historical pre-bridge message in Room (must NEVER be reposted on session 1 OR session 2!)
    const preBridgeRoomId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: "Pre-bridge historical message",
    });

    const waitFor = async (pred: () => boolean, ms = 3000) => {
      const deadline = Date.now() + ms;
      while (!pred() && Date.now() < deadline) await new Promise((r) => setTimeout(r, 15));
    };

    // === SESSION 1 ===
    const hub1 = createWatchHub(t, key);
    const synced1: BoardSyncEvent[] = [];
    const ac1 = new AbortController();
    let ready1 = false;
    const p1 = bridgeBoardAndRoom(hub1.client, {
      boardUrl: "http://board.local",
      boardChannel: "dev",
      uplinkChannelId: generalId,
      stateFile,
      boardFetch: fakeBoard.fetchImpl,
      watch: hub1.watch,
      waitSec: 1,
      signal: ac1.signal,
      onReady: () => {
        ready1 = true;
      },
      onSync: (ev) => synced1.push(ev),
    });

    await waitFor(() => ready1);

    // Bridge 1 Board root -> Room, and 1 Room root -> Board
    const b1 = fakeBoard.post({ channel: "dev", text: "Board root v1" });
    await waitFor(() => synced1.some((s) => s.boardMessageId === b1.id && s.action === "posted"));
    const u1 = synced1.find((s) => s.boardMessageId === b1.id)!.uplinkMessageId;

    const u2 = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: "Room root v1",
    });
    await hub1.notify();
    await waitFor(() => synced1.some((s) => s.uplinkMessageId === u2 && s.action === "posted"));
    const b2 = synced1.find((s) => s.uplinkMessageId === u2)!.boardMessageId;

    // Stop session 1 cleanly (flushes stateFile atomically)
    ac1.abort();
    await p1;

    // === OFFLINE WINDOW (bridge is down!) ===
    // 1. Offline Room edit on pre-restart u2
    await admin.mutation(api.messages.edit, {
      teamId,
      messageId: u2,
      body: "Room root v2 edited offline",
    });
    // 2. Offline Room reaction on pre-restart u1
    await admin.mutation(api.messages.react, {
      teamId,
      messageId: u1 as never,
      emoji: "🚀",
    });
    // 3. Offline brand-new Room message u3
    const u3 = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: "Posted in Room while offline",
    });
    // 4. Offline Board edit on pre-restart b1
    fakeBoard.edit(b1.id, "Board root v2 edited offline");
    // 5. Offline Board reply b4 under pre-restart b2 (must thread under u2!)
    const b4 = fakeBoard.post({ re: b2, text: "Board reply while offline" });
    // 6. Offline brand-new Board post b3
    const b3 = fakeBoard.post({ channel: "dev", text: "Posted on Board while offline" });

    // === SESSION 2 (restarts from stateFile!) ===
    const hub2 = createWatchHub(t, key);
    const synced2: BoardSyncEvent[] = [];
    const errors2: Error[] = [];
    const ac2 = new AbortController();
    const p2 = bridgeBoardAndRoom(hub2.client, {
      boardUrl: "http://board.local",
      boardChannel: "dev",
      uplinkChannelId: generalId,
      stateFile,
      boardFetch: fakeBoard.fetchImpl,
      watch: hub2.watch,
      waitSec: 1,
      signal: ac2.signal,
      onSync: (ev) => synced2.push(ev),
      onError: (err) => errors2.push(err),
    });

    // Wait for offline Board edit on b1 to land in Room, then notify watch (as Convex WebSocket does after a mutation).
    await waitFor(() => synced2.some((s) => s.boardMessageId === b1.id && s.action === "edited"), 3000);
    await hub2.notify();

    await waitFor(
      () =>
        synced2.some((s) => s.uplinkMessageId === u2 && s.action === "edited") &&
        synced2.some((s) => s.uplinkMessageId === u1 && s.action === "reaction_added") &&
        synced2.some((s) => s.uplinkMessageId === u3 && s.action === "posted") &&
        synced2.some((s) => s.boardMessageId === b1.id && s.action === "edited") &&
        synced2.some((s) => s.boardMessageId === b4.id && s.action === "posted") &&
        synced2.some((s) => s.boardMessageId === b3.id && s.action === "posted"),
      4000,
    );

    // Pre-bridge historical message was NEVER posted to Board; pre-restart messages were NOT duplicated!
    expect(fakeBoard.messages.some((m) => m.text.includes("Pre-bridge historical message"))).toBe(false);
    expect(synced2.some((s) => s.uplinkMessageId === preBridgeRoomId)).toBe(false);
    expect(fakeBoard.messages.filter((m) => m.text.includes("Room root"))).toHaveLength(1);
    expect(fakeBoard.messages.find((m) => m.id === b2)?.text).toContain("Room root v2 edited offline");
    expect(fakeBoard.messages.some((m) => m.text.includes("Posted in Room while offline"))).toBe(true);
    expect(fakeBoard.reactionCalls).toContainEqual({ id: b1.id, emoji: "rocket" });

    // Offline Board edit, offline Board post, and threaded offline Board reply all landed in Room!
    const u1After = await admin.query(api.messages.get, { teamId, messageId: u1 as never });
    expect(u1After?.body).toContain("Board root v2 edited offline");

    const u2Replies = await admin.query(api.messages.replies, { teamId, messageId: u2 });
    expect(u2Replies.some((r) => r.body.includes("Board reply while offline"))).toBe(true);

    const channelMsgs = listed(await admin.query(api.messages.list, { teamId, channelId: generalId }));
    expect(channelMsgs.some((m) => m.body.includes("Posted on Board while offline"))).toBe(true);
    expect(errors2).toEqual([]);

    ac2.abort();
    await p2;
  });

  test("preserves outstanding self-edit echo tracking across restarts without double-attribution", async () => {
    const dir = await tempDir("board-state-self-edit-");
    const stateFile = join(dir, "self-edit-bridge.json");

    const t = newBackend();
    const { admin, teamId, key, generalId } = await newTeamWithAgent(t);
    const fakeBoard = createRestartableFakeBoard();

    const waitFor = async (pred: () => boolean, ms = 3000) => {
      const deadline = Date.now() + ms;
      while (!pred() && Date.now() < deadline) await new Promise((r) => setTimeout(r, 15));
    };

    // Gate Board /events long-poll so we can forward two Room edits and stop cleanly BEFORE their
    // Board `message.edited` echoes are polled.
    let blockEventsPoll = false;
    let pollBlocked = false;
    const gatedFetch: typeof fetch = async (input, init) => {
      const req = new Request(input, init);
      const url = new URL(req.url);
      if (req.method === "GET" && url.pathname === "/events" && url.searchParams.has("after") && blockEventsPoll) {
        pollBlocked = true;
        await new Promise<void>((resolve) => {
          const timer = setTimeout(resolve, 2500);
          req.signal.addEventListener(
            "abort",
            () => {
              clearTimeout(timer);
              resolve();
            },
            { once: true },
          );
        });
        if (req.signal.aborted) throw new DOMException("Aborted", "AbortError");
      }
      return fakeBoard.fetchImpl(input, init);
    };

    // === SESSION 1 ===
    const hub1 = createWatchHub(t, key);
    const synced1: BoardSyncEvent[] = [];
    const ac1 = new AbortController();
    let ready1 = false;
    const p1 = bridgeBoardAndRoom(hub1.client, {
      boardUrl: "http://board.local",
      boardChannel: "dev",
      uplinkChannelId: generalId,
      stateFile,
      boardFetch: gatedFetch,
      watch: hub1.watch,
      waitSec: 1,
      signal: ac1.signal,
      onReady: () => {
        ready1 = true;
      },
      onSync: (ev) => synced1.push(ev),
    });

    await waitFor(() => ready1);

    // Bridge identity itself posts the Room message (so Room messages.edit would succeed if the
    // bridge mistakenly treated an older Board echo as an external edit!).
    const u1 = (await hub1.client.call("messages.post", {
      channelId: generalId,
      body: "Original bridge-authored message",
    })) as string;
    await hub1.notify();
    await waitFor(() => synced1.some((s) => s.uplinkMessageId === u1 && s.action === "posted"));

    // Pause Board /events polling (waiting until the current poll enters the gate), then perform
    // TWO Room edits before shutting down cleanly.
    blockEventsPoll = true;
    await waitFor(() => pollBlocked);
    await hub1.client.call("messages.edit", { messageId: u1, body: "Edit v2" });
    await hub1.notify();
    await waitFor(() => synced1.some((s) => s.uplinkMessageId === u1 && s.action === "edited" && s.text === "Edit v2"));

    await hub1.client.call("messages.edit", { messageId: u1, body: "Edit v3" });
    await hub1.notify();
    await waitFor(() => synced1.some((s) => s.uplinkMessageId === u1 && s.action === "edited" && s.text === "Edit v3"));

    ac1.abort();
    await p1;

    // Confirm both pending self-edit counters were persisted to disk.
    const saved = await loadBoardSyncState(stateFile, {
      boardBase: "http://board.local",
      boardChannel: "dev",
      uplinkChannelId: generalId,
    });
    expect(saved?.pendingBoardSelfEdits.length).toBeGreaterThanOrEqual(2);

    // === SESSION 2: unblock Board /events so both historical `message.edited` echoes replay ===
    blockEventsPoll = false;
    const sentinel = fakeBoard.post({ channel: "dev", text: "Post-restart sentinel" });
    const hub2 = createWatchHub(t, key);
    const synced2: BoardSyncEvent[] = [];
    const errors2: Error[] = [];
    const ac2 = new AbortController();
    const p2 = bridgeBoardAndRoom(hub2.client, {
      boardUrl: "http://board.local",
      boardChannel: "dev",
      uplinkChannelId: generalId,
      stateFile,
      boardFetch: fakeBoard.fetchImpl,
      watch: hub2.watch,
      waitSec: 1,
      signal: ac2.signal,
      onSync: (ev) => synced2.push(ev),
      onError: (err) => errors2.push(err),
    });

    await waitFor(() => synced2.some((s) => s.boardMessageId === sentinel.id && s.action === "posted"), 3000);
    ac2.abort();
    await p2;

    // The Room message MUST remain "Edit v3" with ZERO nested attribution or external edit events!
    const roomMsg = await admin.query(api.messages.get, { teamId, messageId: u1 as never });
    expect(roomMsg?.body).toBe("Edit v3");
    expect(synced2.some((s) => s.direction === "board_to_room" && s.action === "edited")).toBe(false);
    expect(errors2).toEqual([]);
  });

  test("paginates >50 offline Room messages (and their replies) in order on restart", async () => {
    const dir = await tempDir("board-state-paginate-");
    const stateFile = join(dir, "paginate-bridge.json");

    const t = newBackend();
    const { admin, teamId, key, generalId } = await newTeamWithAgent(t);
    const fakeBoard = createRestartableFakeBoard();

    const waitFor = async (pred: () => boolean, ms = 5000) => {
      const deadline = Date.now() + ms;
      while (!pred() && Date.now() < deadline) await new Promise((r) => setTimeout(r, 20));
    };

    // Historical message before Session 1 starts (must never be synced even across pagination).
    await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: "Historical pre-bridge root",
    });

    // === SESSION 1: establish clean baseline and stop ===
    const hub1 = createWatchHub(t, key);
    const ac1 = new AbortController();
    let ready1 = false;
    const p1 = bridgeBoardAndRoom(hub1.client, {
      boardUrl: "http://board.local",
      boardChannel: "dev",
      uplinkChannelId: generalId,
      stateFile,
      boardFetch: fakeBoard.fetchImpl,
      watch: hub1.watch,
      waitSec: 1,
      signal: ac1.signal,
      onReady: () => {
        ready1 = true;
      },
    });
    await waitFor(() => ready1);
    ac1.abort();
    await p1;

    // === OFFLINE WINDOW: post 60 top-level Room messages + a reply under the OLDEST (#01) ===
    const offlineIds: string[] = [];
    for (let i = 1; i <= 60; i++) {
      const id = await admin.mutation(api.messages.post, {
        teamId,
        channelId: generalId,
        body: `Offline msg ${String(i).padStart(2, "0")}`,
      });
      offlineIds.push(id);
    }
    const oldestOfflineId = offlineIds[0]!;
    await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      replyTo: oldestOfflineId as never,
      body: "Reply under oldest offline msg",
    });

    // === SESSION 2: restarts and paginates all 60 offline messages + reply ===
    const hub2 = createWatchHub(t, key);
    const synced2: BoardSyncEvent[] = [];
    const errors2: Error[] = [];
    const ac2 = new AbortController();
    const p2 = bridgeBoardAndRoom(hub2.client, {
      boardUrl: "http://board.local",
      boardChannel: "dev",
      uplinkChannelId: generalId,
      stateFile,
      boardFetch: fakeBoard.fetchImpl,
      watch: hub2.watch,
      waitSec: 1,
      signal: ac2.signal,
      onSync: (ev) => synced2.push(ev),
      onError: (err) => errors2.push(err),
    });

    await waitFor(
      () =>
        fakeBoard.messages.filter((m) => m.text.includes("Offline msg ")).length === 60 &&
        fakeBoard.messages.some((m) => m.text.includes("Reply under oldest offline msg")),
      6000,
    );
    ac2.abort();
    await p2;

    const topLevelSynced = fakeBoard.messages.filter((m) => !m.re);
    expect(topLevelSynced).toHaveLength(60);
    expect(topLevelSynced[0]?.text).toContain("Offline msg 01");
    expect(topLevelSynced[59]?.text).toContain("Offline msg 60");
    expect(fakeBoard.messages.some((m) => m.text.includes("Historical pre-bridge root"))).toBe(false);

    const oldestBoardId = topLevelSynced[0]!.id;
    const replyOnBoard = fakeBoard.messages.find((m) => m.text.includes("Reply under oldest offline msg"));
    expect(replyOnBoard?.re).toBe(oldestBoardId);
    expect(errors2).toEqual([]);
  });

  test("retains pre-bridge baseline suppression even after seenUplinkIds pruning evicts historical IDs", async () => {
    const dir = await tempDir("board-state-baseline-");
    const stateFile = join(dir, "baseline-bridge.json");

    const t = newBackend();
    const { admin, teamId, key, generalId } = await newTeamWithAgent(t);
    const fakeBoard = createRestartableFakeBoard();

    const waitFor = async (pred: () => boolean, ms = 3000) => {
      const deadline = Date.now() + ms;
      while (!pred() && Date.now() < deadline) await new Promise((r) => setTimeout(r, 15));
    };

    const preBridgeId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: "Ancient pre-bridge message",
    });

    // Session 1 saves baselineUplinkIds + roomBaselineAt
    const hub1 = createWatchHub(t, key);
    const ac1 = new AbortController();
    let ready1 = false;
    const p1 = bridgeBoardAndRoom(hub1.client, {
      boardUrl: "http://board.local",
      boardChannel: "dev",
      uplinkChannelId: generalId,
      stateFile,
      boardFetch: fakeBoard.fetchImpl,
      watch: hub1.watch,
      waitSec: 1,
      signal: ac1.signal,
      onReady: () => {
        ready1 = true;
      },
    });
    await waitFor(() => ready1);
    ac1.abort();
    await p1;

    // Simulate >5,000 bridged replies evicting preBridgeId from seenUplinkIds during pruning!
    const scope = { boardBase: "http://board.local", boardChannel: "dev", uplinkChannelId: generalId };
    const state = (await loadBoardSyncState(stateFile, scope))!;
    state.seenUplinkIds = Array.from({ length: 5_100 }, (_, i) => `synthetic_reply_${i}`);
    await saveBoardSyncStateAtomic(stateFile, state);
    const pruned = (await loadBoardSyncState(stateFile, scope))!;
    expect(pruned.seenUplinkIds).not.toContain(preBridgeId);
    expect(pruned.baselineUplinkIds).toContain(preBridgeId);

    // Post a new post-bridge message while offline, then restart Session 2!
    const postBridgeId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: "Post-bridge fresh message",
    });

    const hub2 = createWatchHub(t, key);
    const synced2: BoardSyncEvent[] = [];
    const ac2 = new AbortController();
    const p2 = bridgeBoardAndRoom(hub2.client, {
      boardUrl: "http://board.local",
      boardChannel: "dev",
      uplinkChannelId: generalId,
      stateFile,
      boardFetch: fakeBoard.fetchImpl,
      watch: hub2.watch,
      waitSec: 1,
      signal: ac2.signal,
      onSync: (ev) => synced2.push(ev),
    });

    await waitFor(() => synced2.some((s) => s.uplinkMessageId === postBridgeId && s.action === "posted"));
    ac2.abort();
    await p2;

    expect(fakeBoard.messages.some((m) => m.text.includes("Ancient pre-bridge message"))).toBe(false);
    expect(fakeBoard.messages.some((m) => m.text.includes("Post-bridge fresh message"))).toBe(true);
  });

  test("recovers crash between Board POST /messages commit and state checkpoint without duplicate or echo", async () => {
    const dir = await tempDir("board-state-wal-");
    const stateFile = join(dir, "wal-bridge.json");

    const t = newBackend();
    const { admin, teamId, key, generalId } = await newTeamWithAgent(t);
    const fakeBoard = createRestartableFakeBoard();

    const waitFor = async (pred: () => boolean, ms = 3000) => {
      const deadline = Date.now() + ms;
      while (!pred() && Date.now() < deadline) await new Promise((r) => setTimeout(r, 15));
    };

    // === SESSION 1: simulate crash right after Board commits POST /messages, before response returns ===
    const hub1 = createWatchHub(t, key);
    const ac1 = new AbortController();
    let ready1 = false;
    let crashedOnce = false;
    const crashOnPostFetch: typeof fetch = async (input, init) => {
      const req = new Request(input, init);
      const url = new URL(req.url);
      if (req.method === "POST" && url.pathname === "/messages" && !crashedOnce) {
        crashedOnce = true;
        // Board commits the message, then the bridge process dies before reading the HTTP response!
        await fakeBoard.fetchImpl(input, init);
        ac1.abort();
        throw new Error("Simulated abrupt disconnect after Board commit");
      }
      return fakeBoard.fetchImpl(input, init);
    };

    const p1 = bridgeBoardAndRoom(hub1.client, {
      boardUrl: "http://board.local",
      boardChannel: "dev",
      uplinkChannelId: generalId,
      stateFile,
      boardFetch: crashOnPostFetch,
      watch: hub1.watch,
      waitSec: 1,
      signal: ac1.signal,
      onReady: () => {
        ready1 = true;
      },
    });
    await waitFor(() => ready1);

    const crashMsgId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: "Crash-window message",
    });
    await hub1.notify();
    await p1;

    // Verify Board already committed 1 copy, while disk state holds the WAL entry (not yet in records).
    expect(fakeBoard.messages.filter((m) => m.text.includes("Crash-window message"))).toHaveLength(1);
    const scope = { boardBase: "http://board.local", boardChannel: "dev", uplinkChannelId: generalId };
    const diskState = (await loadBoardSyncState(stateFile, scope))!;
    expect(diskState.records).toHaveLength(0);
    expect(diskState.pendingRoomCreates.map((p) => p.uplinkMessageId)).toEqual([crashMsgId]);

    // === SESSION 2: restarts, reconciles WAL against Board /events, and adopts the committed copy ===
    const sentinel = fakeBoard.post({ channel: "dev", text: "After-crash sentinel" });
    const hub2 = createWatchHub(t, key);
    const synced2: BoardSyncEvent[] = [];
    const errors2: Error[] = [];
    const ac2 = new AbortController();
    const p2 = bridgeBoardAndRoom(hub2.client, {
      boardUrl: "http://board.local",
      boardChannel: "dev",
      uplinkChannelId: generalId,
      stateFile,
      boardFetch: fakeBoard.fetchImpl,
      watch: hub2.watch,
      waitSec: 1,
      signal: ac2.signal,
      onSync: (ev) => synced2.push(ev),
      onError: (err) => errors2.push(err),
    });

    // Wait for Board poll to advance past both the committed message and the sentinel.
    await waitFor(() => synced2.some((s) => s.boardMessageId === sentinel.id && s.action === "posted"), 3000);

    // Edit the adopted Room message to prove the reconciled mapping is fully live!
    await admin.mutation(api.messages.edit, {
      teamId,
      messageId: crashMsgId,
      body: "Crash-window message edited after recovery",
    });
    await hub2.notify();
    await waitFor(() => synced2.some((s) => s.uplinkMessageId === crashMsgId && s.action === "edited"), 3000);

    ac2.abort();
    await p2;

    // Zero duplicate Board posts AND zero echo back into Room!
    expect(fakeBoard.messages.filter((m) => m.text.includes("Crash-window message"))).toHaveLength(1);
    expect(fakeBoard.messages[0]?.text).toContain("Crash-window message edited after recovery");
    const roomMsgs = listed(await admin.query(api.messages.list, { teamId, channelId: generalId }));
    expect(roomMsgs.filter((m) => m.body.includes("Crash-window message"))).toHaveLength(1);
    expect(errors2).toEqual([]);
  });

  test("recovers crashed inbound Board->Room create before outbound Room catch-up without echoing back to Board", async () => {
    const dir = await tempDir("board-state-inbound-crash-");
    const stateFile = join(dir, "inbound-crash-bridge.json");

    const t = newBackend();
    const { admin, teamId, key, generalId } = await newTeamWithAgent(t);
    const fakeBoard = createRestartableFakeBoard();

    const waitFor = async (pred: () => boolean, ms = 3000) => {
      const deadline = Date.now() + ms;
      while (!pred() && Date.now() < deadline) await new Promise((r) => setTimeout(r, 15));
    };

    // Session 1 establishes clean baseline and stops.
    const hub1 = createWatchHub(t, key);
    const ac1 = new AbortController();
    let ready1 = false;
    const p1 = bridgeBoardAndRoom(hub1.client, {
      boardUrl: "http://board.local",
      boardChannel: "dev",
      uplinkChannelId: generalId,
      stateFile,
      boardFetch: fakeBoard.fetchImpl,
      watch: hub1.watch,
      waitSec: 1,
      signal: ac1.signal,
      onReady: () => {
        ready1 = true;
      },
    });
    await waitFor(() => ready1);
    ac1.abort();
    await p1;

    // Simulate a crash RIGHT AFTER Room committed an inbound Board message (with idempotencyKey),
    // BEFORE Session 1 could checkpoint the mapping or advance boardCursor on disk!
    const inboundBoard = fakeBoard.post({ channel: "dev", text: "Inbound crash-window hello" });
    const { boardIdempotencyKey } = await import("../src/boardSync.ts");
    const idemKey = boardIdempotencyKey("http://board.local", "dev", generalId, inboundBoard.id);
    const committedRoomId = (await hub1.client.call("messages.post", {
      channelId: generalId,
      body: `**Alice** (via Vercel Board #dev): ${inboundBoard.text}`,
      idempotencyKey: idemKey,
    })) as string;

    // Verify disk state still has boardCursor="0" and 0 records (simulating pre-checkpoint crash).
    const scope = { boardBase: "http://board.local", boardChannel: "dev", uplinkChannelId: generalId };
    const beforeRestart = (await loadBoardSyncState(stateFile, scope))!;
    expect(beforeRestart.boardCursor).toBe("0");
    expect(beforeRestart.records).toHaveLength(0);

    // Session 2 restarts: MUST drain/recover inbound Board event via idempotencyKey BEFORE Room
    // catch-up inspects committedRoomId, so committedRoomId is NEVER echoed back to Board!
    const hub2 = createWatchHub(t, key);
    const synced2: BoardSyncEvent[] = [];
    const errors2: Error[] = [];
    const ac2 = new AbortController();
    let ready2 = false;
    const p2 = bridgeBoardAndRoom(hub2.client, {
      boardUrl: "http://board.local",
      boardChannel: "dev",
      uplinkChannelId: generalId,
      stateFile,
      boardFetch: fakeBoard.fetchImpl,
      watch: hub2.watch,
      waitSec: 1,
      signal: ac2.signal,
      onReady: () => {
        ready2 = true;
      },
      onSync: (ev) => synced2.push(ev),
      onError: (err) => errors2.push(err),
    });

    await waitFor(() => ready2, 3000);
    await hub2.notify();
    await new Promise((r) => setTimeout(r, 120));
    ac2.abort();
    await p2;

    // Exactly 1 Board message (the original from Alice; NO echoed copy from Bridge!)
    expect(fakeBoard.messages).toHaveLength(1);
    expect(fakeBoard.messages[0]?.id).toBe(inboundBoard.id);
    // Exactly 1 Room message (reused via idempotencyKey; NO duplicate!)
    const roomMsgs = listed(await admin.query(api.messages.list, { teamId, channelId: generalId }));
    expect(roomMsgs.map((m) => m.messageId)).toEqual([committedRoomId]);
    expect(errors2).toEqual([]);
  });

  test("propagates persistence failures from flush() and aborts WAL writes before mutating Board", async () => {
    const dir = await tempDir("board-state-flush-err-");
    // Place a regular file where a directory is needed so atomic save fails with ENOTDIR/EEXIST.
    const blockerFile = join(dir, "not-a-dir");
    await writeFile(blockerFile, "x", "utf8");
    const impossibleStateFile = join(blockerFile, "state.json");

    const sample: PersistedBoardSyncState = {
      version: BOARD_SYNC_STATE_VERSION,
      boardBase: "http://board.local",
      boardChannel: "dev",
      uplinkChannelId: "ch_1",
      boardCursor: "0",
      knownExternalBoardActors: [],
      baselineUplinkIds: [],
      evictedUplinkIds: [],
      seenBoardIds: [],
      seenUplinkIds: [],
      pendingBoardSelfEdits: [],
      ambiguousSelfEdits: [],
      pendingBoardSelfReactions: [],
      ambiguousSelfReactions: [],
      pendingRoomCreates: [],
      pendingBoardCreates: [],
      records: [],
      updatedAt: "2026-12-05T10:00:00.000Z",
    };

    const reported: Error[] = [];
    const writer = createBoardSyncStateWriter(impossibleStateFile, () => sample, (e) => reported.push(e));
    await expect(writer.flush()).rejects.toThrow();
    expect(reported.length).toBeGreaterThanOrEqual(1);
  });

  test("checkpoints consumed self-edit counter together with its advanced cursor and paginates past 100 pages", async () => {
    const dir = await tempDir("board-state-cursor-pages-");
    const stateFile = join(dir, "pages-bridge.json");
    const fakeBoard = createRestartableFakeBoard();

    // Seed a restored state with 105 offline paginated Room messages (1 per page -> 105 pages > 100!)
    // plus an unconsumed self-edit counter at cursor "0" while Board already holds the self-edit at cursor "2".
    const b1 = fakeBoard.post({ channel: "dev", text: "**Bridge** (via Uplink Room): v1" }, {
      id: "board:bridge",
      name: "Bridge",
      handle: "bridge",
    });
    const editText = "**Bridge** (via Uplink Room): v2";
    fakeBoard.edit(b1.id, editText, { id: "board:bridge", name: "Bridge", handle: "bridge" });

    const scope = { boardBase: "http://board.local", boardChannel: "dev", uplinkChannelId: "ch_mock" };
    await saveBoardSyncStateAtomic(stateFile, {
      version: BOARD_SYNC_STATE_VERSION,
      ...scope,
      boardCursor: "1", // After post (1), BEFORE self-edit echo (2)
      bridgeBoardActor: "board:bridge",
      knownExternalBoardActors: [],
      roomBaselineAt: 1000,
      roomHighWaterAt: 1000,
      roomHighWaterId: "u_root",
      baselineUplinkIds: [],
      evictedUplinkIds: [],
      seenBoardIds: [b1.id],
      seenUplinkIds: ["u_root"],
      pendingBoardSelfEdits: [[`${b1.id}|${editText}`, 1]],
      ambiguousSelfEdits: [],
      pendingBoardSelfReactions: [],
      ambiguousSelfReactions: [],
      pendingRoomCreates: [],
      pendingBoardCreates: [],
      records: [
        {
          boardMessageId: b1.id,
          uplinkMessageId: "u_root",
          postedAt: 1000,
          hasEditedInRoom: false,
          origin: "room",
          author: "Bridge",
          lastRoomBody: "v2",
          lastBoardText: editText,
          deleted: false,
          boardToRoomReactions: [],
          roomToBoardReactions: [],
          userOwnedRoomReactions: [],
          boardActorsByEmoji: [],
        },
      ],
      updatedAt: "2026-12-05T10:00:00.000Z",
    });

    // Synthetic 105-page newest-first Room client (1 message per page)
    const totalOffline = 105;
    const allNewestFirst = Array.from({ length: totalOffline }, (_, idx) => {
      const num = totalOffline - idx;
      return {
        messageId: `u_off_${num}`,
        body: `Page msg ${num}`,
        postedAt: 1000 + num,
        author: { name: "Alice" },
      };
    });
    const mockClient = {
      call: async (fn: string, args: Record<string, unknown>) => {
        if (fn === "messages.list") {
          const cur = args.cursor === null || args.cursor === undefined ? 0 : Number(args.cursor);
          const item = allNewestFirst[cur];
          const next = cur + 1;
          return {
            page: item ? [item] : [],
            continueCursor: String(next),
            isDone: next >= allNewestFirst.length,
          };
        }
        return null;
      },
      watch: () => () => {},
    } as unknown as RoomClient;

    const ac = new AbortController();
    let readyCursor = "";
    const p = bridgeBoardAndRoom(mockClient, {
      boardUrl: "http://board.local",
      boardChannel: "dev",
      uplinkChannelId: "ch_mock",
      stateFile,
      boardFetch: fakeBoard.fetchImpl,
      watch: () => () => {},
      waitSec: 1,
      signal: ac.signal,
      onReady: ({ boardCursor }) => {
        readyCursor = boardCursor;
        ac.abort();
      },
    });
    await p;

    // Self-edit echo (cursor 2) was consumed AND saved with boardCursor >= 2 and 0 remaining counters!
    expect(Number(readyCursor)).toBeGreaterThanOrEqual(2);
    const afterState = (await loadBoardSyncState(stateFile, scope))!;
    expect(Number(afterState.boardCursor)).toBeGreaterThanOrEqual(2);
    expect(afterState.pendingBoardSelfEdits).toEqual([]);

    // ALL 105 offline messages across 105 pages (> 100!) caught up in exact oldest-first order!
    const syncedOffline = fakeBoard.messages.filter((m) => m.text.includes("Page msg "));
    expect(syncedOffline).toHaveLength(105);
    expect(syncedOffline[0]?.text).toContain("Page msg 1");
    expect(syncedOffline[104]?.text).toContain("Page msg 105");
  });

  test("retains active root mappings over replies and suppresses evicted roots when pruning", () => {
    const scope = { boardBase: "http://board.local", boardChannel: "dev", uplinkChannelId: "ch_1" };
    const mkRec = (boardMessageId: string, uplinkMessageId: string, opts: { parent?: string; postedAt?: number } = {}) => ({
      boardMessageId,
      uplinkMessageId,
      ...(opts.parent ? { uplinkParentId: opts.parent } : {}),
      ...(opts.postedAt !== undefined ? { postedAt: opts.postedAt } : {}),
      hasEditedInRoom: false,
      origin: "room" as const,
      author: "Alice",
      lastRoomBody: uplinkMessageId,
      lastBoardText: uplinkMessageId,
      deleted: false,
      boardToRoomReactions: [],
      roomToBoardReactions: [],
      userOwnedRoomReactions: [],
      boardActorsByEmoji: [],
    });

    // Case 1: 1 active root + 4 active replies pruned to maxRecords=3 MUST retain the root + 2 newest replies!
    const busyThread: PersistedBoardSyncState = {
      version: BOARD_SYNC_STATE_VERSION,
      ...scope,
      boardCursor: "10",
      knownExternalBoardActors: [],
      roomBaselineAt: 1000,
      baselineUplinkIds: ["u_hist"],
      evictedUplinkIds: [],
      seenBoardIds: ["b_root", "b_r1", "b_r2", "b_r3", "b_r4"],
      seenUplinkIds: ["u_root", "u_r1", "u_r2", "u_r3", "u_r4"],
      pendingBoardSelfEdits: [],
      ambiguousSelfEdits: [],
      pendingBoardSelfReactions: [],
      ambiguousSelfReactions: [],
      pendingRoomCreates: [],
      pendingBoardCreates: [],
      records: [
        mkRec("b_root", "u_root", { postedAt: 2000 }),
        mkRec("b_r1", "u_r1", { parent: "u_root", postedAt: 2001 }),
        mkRec("b_r2", "u_r2", { parent: "u_root", postedAt: 2002 }),
        mkRec("b_r3", "u_r3", { parent: "u_root", postedAt: 2003 }),
        mkRec("b_r4", "u_r4", { parent: "u_root", postedAt: 2004 }),
      ],
      updatedAt: "2026-12-05T10:00:00.000Z",
    };
    const prunedThread = pruneBoardSyncState(busyThread, { maxRecords: 3, maxSeenIds: 3 });
    expect(prunedThread.records.map((r) => r.uplinkMessageId)).toEqual(["u_root", "u_r3", "u_r4"]);
    expect(prunedThread.seenUplinkIds).toContain("u_root");
    // Evicted replies u_r1 and u_r2 MUST stay suppressed in evictedUplinkIds without moving roomBaselineAt!
    expect(prunedThread.evictedUplinkIds).toEqual(expect.arrayContaining(["u_r1", "u_r2"]));
    expect(prunedThread.roomBaselineAt).toBe(1000);

    // Case 2: 4 active roots pruned to maxRecords=2 retains 2 newest roots and suppresses evicted
    // roots by exact ID in evictedUplinkIds WITHOUT advancing roomBaselineAt past undelivered messages!
    const manyRoots: PersistedBoardSyncState = {
      ...busyThread,
      records: [
        mkRec("b1", "u1", { postedAt: 2001 }),
        mkRec("b2", "u2", { postedAt: 2002 }),
        mkRec("b3", "u3", { postedAt: 2003 }),
        mkRec("b4", "u4", { postedAt: 2004 }),
      ],
      seenBoardIds: ["b1", "b2", "b3", "b4"],
      seenUplinkIds: ["u1", "u2", "u3", "u4"],
    };
    const prunedRoots = pruneBoardSyncState(manyRoots, { maxRecords: 2, maxSeenIds: 2 });
    expect(prunedRoots.records.map((r) => r.uplinkMessageId)).toEqual(["u3", "u4"]);
    expect(prunedRoots.roomBaselineAt).toBe(1000);
    expect(prunedRoots.evictedUplinkIds).toEqual(expect.arrayContaining(["u1", "u2"]));

    // Case 3: Tombstoned (deleted, non-hardDeleted) root with surviving active replies MUST be
    // retained ahead of replies so restart re-attaches messages.replies watch for the thread!
    const tombstonedThread: PersistedBoardSyncState = {
      ...busyThread,
      records: [
        { ...mkRec("b_tomb", "u_tomb", { postedAt: 2000 }), deleted: true },
        mkRec("b_r1", "u_r1", { parent: "u_tomb", postedAt: 2001 }),
        mkRec("b_r2", "u_r2", { parent: "u_tomb", postedAt: 2002 }),
        mkRec("b_r3", "u_r3", { parent: "u_tomb", postedAt: 2003 }),
        mkRec("b_r4", "u_r4", { parent: "u_tomb", postedAt: 2004 }),
      ],
      seenBoardIds: ["b_tomb", "b_r1", "b_r2", "b_r3", "b_r4"],
      seenUplinkIds: ["u_tomb", "u_r1", "u_r2", "u_r3", "u_r4"],
    };
    const prunedTomb = pruneBoardSyncState(tombstonedThread, { maxRecords: 3, maxSeenIds: 3 });
    expect(prunedTomb.records.map((r) => r.uplinkMessageId)).toEqual(["u_tomb", "u_r3", "u_r4"]);
    expect(prunedTomb.evictedUplinkIds).toEqual(expect.arrayContaining(["u_r1", "u_r2"]));
  });

  test("suppresses evicted thread replies on restart while still delivering older undelivered roots", async () => {
    const dir = await tempDir("board-state-evicted-reply-");
    const stateFile = join(dir, "evicted-reply.json");
    const fakeBoard = createRestartableFakeBoard();
    const scope = { boardBase: "http://board.local", boardChannel: "dev", uplinkChannelId: "ch_mock" };

    // Root u_root (2000) is retained; its oldest reply u_r1 (2001) and another bridged root u_evicted (2005)
    // were evicted into evictedUplinkIds. Meanwhile, an older post-bridge root u_failed (2002, > roomBaselineAt=1000)
    // failed before restart and is NOT in evictedUplinkIds or records!
    await saveBoardSyncStateAtomic(stateFile, {
      version: BOARD_SYNC_STATE_VERSION,
      ...scope,
      boardCursor: "0",
      knownExternalBoardActors: [],
      roomBaselineAt: 1000,
      roomHighWaterAt: 2000,
      baselineUplinkIds: ["u_hist"],
      evictedUplinkIds: ["u_r1", "u_evicted"],
      seenBoardIds: ["b_root"],
      seenUplinkIds: ["u_root"],
      pendingBoardSelfEdits: [],
      ambiguousSelfEdits: [],
      pendingBoardSelfReactions: [],
      ambiguousSelfReactions: [],
      pendingRoomCreates: [],
      pendingBoardCreates: [],
      records: [
        {
          boardMessageId: "b_root",
          uplinkMessageId: "u_root",
          postedAt: 2000,
          hasEditedInRoom: false,
          origin: "room",
          author: "Alice",
          lastRoomBody: "Root msg",
          lastBoardText: "**Alice** (via Uplink Room): Root msg",
          deleted: false,
          boardToRoomReactions: [],
          roomToBoardReactions: [],
          userOwnedRoomReactions: [],
          boardActorsByEmoji: [],
        },
      ],
      updatedAt: "2026-12-05T10:00:00.000Z",
    });

    const channelList = [
      { messageId: "u_hist", body: "Historical", postedAt: 900, author: { name: "Alice" } },
      { messageId: "u_root", body: "Root msg", postedAt: 2000, author: { name: "Alice" } },
      { messageId: "u_failed", body: "Previously failed root", postedAt: 2002, author: { name: "Alice" } },
      { messageId: "u_evicted", body: "Already bridged evicted root", postedAt: 2005, author: { name: "Alice" } },
    ];
    const repliesList = [
      { messageId: "u_r1", replyTo: "u_root", body: "Evicted old reply", postedAt: 2001, author: { name: "Alice" } },
      { messageId: "u_r_new", replyTo: "u_root", body: "Brand new offline reply", postedAt: 2010, author: { name: "Alice" } },
    ];

    const mockClient = {
      call: async (fn: string, args: Record<string, unknown>) => {
        if (fn === "messages.list") {
          if (args.cursor !== undefined) {
            return { page: [...channelList].reverse(), continueCursor: "", isDone: true };
          }
          return channelList;
        }
        if (fn === "messages.replies") return repliesList;
        return null;
      },
      watch: (fn: string, _args: Record<string, unknown>, onUpdate: (v: unknown) => void) => {
        if (fn === "messages.list") queueMicrotask(() => onUpdate(channelList));
        if (fn === "messages.replies") queueMicrotask(() => onUpdate(repliesList));
        return () => {};
      },
    } as unknown as RoomClient;

    const ac = new AbortController();
    const synced: BoardSyncEvent[] = [];
    const p = bridgeBoardAndRoom(mockClient, {
      boardUrl: "http://board.local",
      boardChannel: "dev",
      uplinkChannelId: "ch_mock",
      stateFile,
      boardFetch: fakeBoard.fetchImpl,
      watch: mockClient.watch as unknown as RoomWatchFn,
      waitSec: 1,
      signal: ac.signal,
      onSync: (ev) => synced.push(ev),
    });

    const deadline = Date.now() + 3000;
    while (
      !(
        synced.some((e) => e.uplinkMessageId === "u_failed" && e.action === "posted") &&
        synced.some((e) => e.uplinkMessageId === "u_r_new" && e.action === "posted")
      ) &&
      Date.now() < deadline
    ) {
      await new Promise((r) => setTimeout(r, 15));
    }
    await new Promise((r) => setTimeout(r, 80));
    ac.abort();
    await p;

    // Evicted reply u_r1, evicted root u_evicted, and historical u_hist MUST NOT be posted to Board!
    // Undelivered earlier root u_failed AND brand-new reply u_r_new MUST be posted once!
    expect(fakeBoard.messages.some((m) => m.text.includes("Evicted old reply"))).toBe(false);
    expect(fakeBoard.messages.some((m) => m.text.includes("Already bridged evicted root"))).toBe(false);
    expect(fakeBoard.messages.some((m) => m.text.includes("Historical"))).toBe(false);
    expect(fakeBoard.messages.filter((m) => m.text.includes("Previously failed root"))).toHaveLength(1);
    const newReply = fakeBoard.messages.find((m) => m.text.includes("Brand new offline reply"));
    expect(newReply?.re).toBe("b_root");
  });

  test("recovers crashed inbound Board->Room create via WAL even after 24h idempotencyKey expiry", async () => {
    const dir = await tempDir("board-state-inbound-wal-");
    const stateFile = join(dir, "inbound-wal-bridge.json");
    const fakeBoard = createRestartableFakeBoard();

    // Board message b1 already exists at cursor 1; simulate Room already having committed u_existing
    // right before crash AND >24h elapsing so idempotencyKey no longer deduplicates on messages.post!
    const b1 = fakeBoard.post({ channel: "dev", text: "Inbound beyond 24h" });
    const expectedRoomBody = "**Alice** (via Vercel Board #dev): Inbound beyond 24h";
    const scope = { boardBase: "http://board.local", boardChannel: "dev", uplinkChannelId: "ch_mock" };

    await saveBoardSyncStateAtomic(stateFile, {
      version: BOARD_SYNC_STATE_VERSION,
      ...scope,
      boardCursor: "0",
      knownExternalBoardActors: [],
      roomBaselineAt: 1000,
      roomHighWaterAt: 1000,
      baselineUplinkIds: [],
      evictedUplinkIds: [],
      seenBoardIds: [],
      seenUplinkIds: [],
      pendingBoardSelfEdits: [],
      ambiguousSelfEdits: [],
      pendingBoardSelfReactions: [],
      ambiguousSelfReactions: [],
      pendingRoomCreates: [],
      pendingBoardCreates: [
        {
          boardMessageId: b1.id,
          author: "Alice",
          boardText: b1.text,
          roomBody: expectedRoomBody,
          cursor: "1",
        },
      ],
      records: [],
      updatedAt: "2026-12-05T10:00:00.000Z",
    });

    const roomMessages = [
      { messageId: "u_existing", body: expectedRoomBody, postedAt: 1500, author: { name: "Bridge" } },
    ];
    let roomPostCalls = 0;
    const mockClient = {
      call: async (fn: string, args: Record<string, unknown>) => {
        if (fn === "messages.list") {
          if (args.cursor !== undefined) {
            return { page: [...roomMessages].reverse(), continueCursor: "", isDone: true };
          }
          return roomMessages;
        }
        if (fn === "messages.post") {
          // Simulate expired idempotency cache (>24h): calling messages.post WOULD create a duplicate!
          roomPostCalls++;
          const dupId = `u_dup_${roomPostCalls}`;
          roomMessages.push({ messageId: dupId, body: String(args.body), postedAt: 2000, author: { name: "Bridge" } });
          return dupId;
        }
        return null;
      },
      watch: () => () => {},
    } as unknown as RoomClient;

    const ac = new AbortController();
    const errors: Error[] = [];
    const p = bridgeBoardAndRoom(mockClient, {
      boardUrl: "http://board.local",
      boardChannel: "dev",
      uplinkChannelId: "ch_mock",
      stateFile,
      boardFetch: fakeBoard.fetchImpl,
      watch: () => () => {},
      waitSec: 1,
      signal: ac.signal,
      onReady: () => ac.abort(),
      onError: (e) => errors.push(e),
    });
    await p;

    // WAL reconciliation adopted u_existing without calling messages.post AND without echoing to Board!
    expect(roomPostCalls).toBe(0);
    expect(roomMessages).toHaveLength(1);
    expect(fakeBoard.messages).toHaveLength(1);
    const saved = (await loadBoardSyncState(stateFile, scope))!;
    expect(saved.pendingBoardCreates).toEqual([]);
    expect(saved.records.map((r) => [r.boardMessageId, r.uplinkMessageId])).toEqual([[b1.id, "u_existing"]]);
    expect(errors).toEqual([]);
  });
});
