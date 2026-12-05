import { api } from "@uplink-room/backend/api";
import { writeFile } from "node:fs/promises";
import { join } from "node:path";
import { describe, expect, test } from "vitest";
import { bridgeBoardAndRoom, type BoardSyncEvent } from "../src/boardSync.ts";
import {
  BOARD_SYNC_STATE_VERSION,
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
      const matching = events.filter(
        (e) => Number(e.cursor) > after && (!e.message || e.message.channel === channel),
      );
      if (matching.length === 0) {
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
      seenBoardIds: ["b0", "b1", "b2", "b3"],
      seenUplinkIds: ["u0", "u1", "u2", "u3"],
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

    // Pruning to maxRecords = 2 drops deleted b1 first while preserving active b2 and b3!
    const pruned = pruneBoardSyncState(sample, { maxRecords: 2, maxSeenIds: 3 });
    expect(pruned.records.map((r) => r.boardMessageId)).toEqual(["b2", "b3"]);
    expect(pruned.seenBoardIds).toContain("b2");
    expect(pruned.seenBoardIds).toContain("b3");
    expect(pruned.seenBoardIds).toHaveLength(3);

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
});
