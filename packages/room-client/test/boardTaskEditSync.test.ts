import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { api } from "@uplink-room/backend/api";
import { describe, expect, test } from "vitest";
import { bridgeBoardAndRoom, type BoardTaskSyncEvent } from "../src/boardSync.ts";
import {
  formatUplinkTaskTextForBoard,
  replaceBoardTaskBodyPreservingFooter,
  stripBoardStatusFooter,
  upsertBoardStatusFooter,
} from "../src/boardTaskSync.ts";
import { RoomClient } from "../src/client.ts";
import type { RoomWatchFn } from "../src/mcpEvents.ts";
import { fetchTo, linkMachine, newBackend, newTeamWithAgent, SITE_URL } from "./support.ts";

function createFakeEditableTaskBoard() {
  let msgSeq = 0;
  let evSeq = 0;
  const BRIDGE_ACTOR = "local:user:bridge";
  const ALICE_ACTOR = "local:user:alice";

  type Msg = {
    id: string;
    channel: string;
    text: string;
    re: string | null;
    createdAt: string;
    author: { id: string; name: string; handle: string };
    task?: { state: string; needs: string[] };
  };
  type Ev = {
    cursor: string;
    type: string;
    payload?: Record<string, unknown>;
    message?: Msg;
    actor?: { id: string; name: string; handle: string };
  };

  const messages: Msg[] = [];
  const byClientId = new Map<string, Msg>();
  const events: Ev[] = [];
  const waiters: Array<() => void> = [];
  let patchCalls = 0;
  let failNextPatchStatus: number | null = null;

  const wake = () => {
    for (const fn of waiters.splice(0)) fn();
  };

  const pushEvent = (
    type: string,
    message: Msg,
    payload?: Record<string, unknown>,
    actor = message.author,
  ) => {
    const ev: Ev = {
      cursor: String(++evSeq),
      type,
      ...(payload ? { payload } : {}),
      message: structuredClone(message),
      actor,
    };
    events.push(ev);
    wake();
    return ev;
  };

  const createTask = (
    body: { channel?: string; text: string; needs?: string[]; id?: string },
    author = { id: ALICE_ACTOR, name: "Alice", handle: "alice" },
  ) => {
    if (body.id && byClientId.has(body.id)) return byClientId.get(body.id)!;
    const needs = [...(body.needs ?? [])];
    const msg: Msg = {
      id: String(++msgSeq),
      channel: body.channel ?? "dev",
      text: body.text,
      re: null,
      createdAt: new Date().toISOString(),
      author,
      task: { state: needs.length > 0 ? "waiting" : "ready", needs },
    };
    messages.push(msg);
    if (body.id) byClientId.set(body.id, msg);
    pushEvent("message.posted", msg, { id: msg.id, by: { actor: author.id, name: author.name } }, author);
    pushEvent("task.created", msg, { id: msg.id, needs, by: { actor: author.id, name: author.name } }, author);
    return msg;
  };

  const editMessage = (
    id: string,
    text: string,
    actor = { id: ALICE_ACTOR, name: "Alice", handle: "alice" },
  ) => {
    const msg = messages.find((m) => m.id === id);
    if (!msg) throw new Error(`Unknown board message ${id}`);
    msg.text = text;
    pushEvent(
      "message.edited",
      msg,
      { id: msg.id, text, by: { actor: actor.id, name: actor.name, handle: actor.handle } },
      actor,
    );
    return msg;
  };

  const claimTask = (id: string, actor = { id: "local:user:worker", name: "Worker", handle: "worker" }) => {
    const msg = messages.find((m) => m.id === id);
    if (!msg?.task) throw new Error(`Unknown board task ${id}`);
    msg.task.state = "claimed";
    pushEvent("task.claimed", msg, { id, epoch: 1, by: actor }, actor);
    return msg;
  };

  const fetchImpl: typeof fetch = async (input, init) => {
    const req = new Request(input, init);
    const url = new URL(req.url);

    if (req.method === "GET" && url.pathname === "/me") {
      return Response.json({ actor: { id: BRIDGE_ACTOR, name: "Bridge", handle: "bridge" } });
    }
    if (req.method === "POST" && url.pathname === "/tasks") {
      const body = (await req.json()) as { channel?: string; text: string; needs?: string[]; id?: string };
      const msg = createTask(body, { id: BRIDGE_ACTOR, name: "Bridge", handle: "bridge" });
      return Response.json({ task: msg, id: msg.id }, { status: 201 });
    }
    if (req.method === "POST" && url.pathname === "/messages") {
      const body = (await req.json()) as { channel?: string; re?: string; text: string };
      const parent = body.re ? messages.find((m) => m.id === body.re) : undefined;
      const msg: Msg = {
        id: String(++msgSeq),
        channel: parent ? parent.channel : (body.channel ?? "dev"),
        text: body.text,
        re: body.re ?? null,
        createdAt: new Date().toISOString(),
        author: { id: BRIDGE_ACTOR, name: "Bridge", handle: "bridge" },
      };
      messages.push(msg);
      pushEvent("message.posted", msg, { id: msg.id, by: { actor: BRIDGE_ACTOR } }, msg.author);
      return Response.json({ message: msg, id: msg.id }, { status: 201 });
    }
    const editMatch = /^\/messages\/([^/]+)\/edit$/.exec(url.pathname);
    if (req.method === "POST" && editMatch) {
      patchCalls++;
      if (failNextPatchStatus !== null) {
        const status = failNextPatchStatus;
        failNextPatchStatus = null;
        return new Response(`injected ${status}`, { status });
      }
      const id = decodeURIComponent(editMatch[1]!);
      const msg = messages.find((m) => m.id === id);
      if (!msg) return new Response("not found", { status: 404 });
      if (msg.author.id !== BRIDGE_ACTOR) {
        return Response.json({ error: "only the author can edit a message" }, { status: 403 });
      }
      const body = (await req.json()) as { text: string };
      editMessage(id, body.text, { id: BRIDGE_ACTOR, name: "Bridge", handle: "bridge" });
      return Response.json({ ok: true });
    }
    const getMatch = /^\/messages\/([^/]+)$/.exec(url.pathname);
    if (req.method === "GET" && getMatch) {
      const id = decodeURIComponent(getMatch[1]!);
      const msg = messages.find((m) => m.id === id);
      if (!msg) return new Response("not found", { status: 404 });
      return Response.json({ message: msg, replies: messages.filter((m) => m.re === id) });
    }
    const postById = /^\/posts\/([^/]+)$/.exec(url.pathname);
    if (req.method === "GET" && postById) {
      const msg = byClientId.get(decodeURIComponent(postById[1]!));
      if (!msg) return new Response("not found", { status: 404 });
      return Response.json({ message: msg, id: msg.id });
    }
    if (req.method === "GET" && url.pathname === "/events") {
      const after = url.searchParams.get("after");
      const waitSec = Number(url.searchParams.get("wait") ?? "0");
      if (!after) {
        return Response.json({ events: [], cursor: String(evSeq) });
      }
      const afterNum = Number(after);
      let unseen = events.filter((e) => Number(e.cursor) > afterNum);
      if (unseen.length === 0 && waitSec > 0) {
        await new Promise<void>((resolve) => {
          const timer = setTimeout(resolve, Math.min(waitSec * 1000, 100));
          const wakeMe = () => {
            clearTimeout(timer);
            resolve();
          };
          waiters.push(wakeMe);
          req.signal.addEventListener("abort", wakeMe, { once: true });
        });
        unseen = events.filter((e) => Number(e.cursor) > afterNum);
      }
      return Response.json({
        events: unseen,
        cursor: unseen.length ? unseen[unseen.length - 1]!.cursor : after,
      });
    }
    return new Response(`Unhandled ${req.method} ${url.pathname}`, { status: 404 });
  };

  return {
    messages,
    createTask,
    editMessage,
    claimTask,
    fetch: fetchImpl,
    getPatchCalls: () => patchCalls,
    failNextPatch: (status: number) => {
      failNextPatchStatus = status;
    },
  };
}

function createWatchHub(t: ReturnType<typeof newBackend>, key: string) {
  const client = new RoomClient({ url: SITE_URL, key, fetch: fetchTo(t) });
  const subs = new Set<{ fn: string; args: Record<string, unknown>; onUpdate: (v: unknown) => void }>();
  const watch: RoomWatchFn = (fn, args, onUpdate) => {
    const entry = { fn, args, onUpdate };
    subs.add(entry);
    void client
      .call(fn, args)
      .then((v) => {
        if (subs.has(entry)) onUpdate(v);
      })
      .catch(() => {});
    return () => {
      subs.delete(entry);
    };
  };
  const notify = async () => {
    for (const entry of Array.from(subs)) {
      const v = await client.call(entry.fn, entry.args).catch(() => undefined);
      if (v !== undefined && subs.has(entry)) entry.onUpdate(v);
    }
  };
  return { client, watch, notify };
}

const waitFor = async (pred: () => boolean | Promise<boolean>, label: string, ms = 6_000) => {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    if (await pred()) return;
    await new Promise((r) => setTimeout(r, 20));
  }
  throw new Error(`Timed out waiting for ${label}`);
};

describe("bidirectional Vercel Board <-> Uplink Room task title & description edit sync", () => {
  test("pure footer strip/replace/format helpers preserve user notes, cross-channel provenance, and status", () => {
    const base = "http://127.0.0.1:4100/";
    const withStatus = upsertBoardStatusFooter(
      "Ship v1\nBoard status: user note stays\nDetails here",
      base,
      "dev",
      "7",
      "claimed by Worker",
    );
    expect(stripBoardStatusFooter(withStatus, base, "dev", "7")).toBe(
      "Ship v1\nBoard status: user note stays\nDetails here",
    );

    // Replacing Board body preserves existing `Board status: claimed by Worker` footer!
    const replaced = replaceBoardTaskBodyPreservingFooter(
      withStatus,
      "Ship v2\nNew details",
      base,
      "dev",
      "7",
      "ready",
    );
    expect(replaced).toContain("Ship v2\nNew details");
    expect(replaced).toContain("Board status: claimed by Worker");
    expect(replaced).not.toContain("Ship v1");

    // Formatting Board-origin task does NOT duplicate the title line and strips the footer!
    expect(
      formatUplinkTaskTextForBoard(
        { title: "Ship v2", description: replaced },
        base,
        "dev",
        "7",
      ),
    ).toBe("Ship v2\nNew details");

    // Formatting Room-origin task with status footer strips footer and preserves title + user description!
    const roomWithFooter = upsertBoardStatusFooter("Run migrations", base, "dev", "9", "claimed by Alice");
    expect(
      formatUplinkTaskTextForBoard(
        { title: "Deploy API", description: roomWithFooter },
        base,
        "dev",
        "9",
      ),
    ).toBe("Deploy API\n\nRun migrations");

    // Cross-channel provenance marker is preserved when replacing body!
    const crossChannel = upsertBoardStatusFooter("Prereq body", base, "other-ch", "12", "ready");
    const replacedCross = replaceBoardTaskBodyPreservingFooter(
      crossChannel,
      "Prereq v2",
      base,
      "dev",
      "12",
      "open",
    );
    expect(replacedCross).toContain("#other-ch task 12]");
    expect(replacedCross).toContain("Board status: ready");
  });

  test("syncs Board -> Room task edits preserving status footer, Room -> Board POST /messages/:id/edit with 429 retry, and 403 thread fallback with zero echoes", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
      "work.manage",
    ]);
    const hub = createWatchHub(t, key);
    const board = createFakeEditableTaskBoard();
    const taskEvents: BoardTaskSyncEvent[] = [];
    const errors: Error[] = [];
    const ac = new AbortController();

    let markReady!: () => void;
    const ready = new Promise<void>((r) => {
      markReady = r;
    });
    const bridgePromise = bridgeBoardAndRoom(hub.client, {
      boardUrl: "http://127.0.0.1:4100",
      boardChannel: "dev",
      uplinkChannelId: generalId,
      syncTasks: true,
      boardFetch: board.fetch,
      watch: hub.watch,
      signal: ac.signal,
      onReady: () => markReady(),
      onTaskSync: (ev) => taskEvents.push(ev),
      onError: (err) => errors.push(err),
    });

    await ready;

    // 1. Board -> Room: Alice creates task, Worker claims it, Alice edits text -> Room updates title + body, keeps status!
    const bTask = board.createTask({ channel: "dev", text: "Ship v1\nInitial checklist" });
    await waitFor(
      () => taskEvents.some((e) => e.action === "created" && e.boardTaskId === bTask.id),
      "Board->Room task create",
    );
    const createdB2R = taskEvents.find((e) => e.action === "created" && e.boardTaskId === bTask.id)!;
    board.claimTask(bTask.id);
    await waitFor(
      () => taskEvents.some((e) => e.action === "state_changed" && e.boardTaskId === bTask.id),
      "Board->Room task claim",
    );

    const patchesBeforeAliceEdit = board.getPatchCalls();
    board.editMessage(bTask.id, "Ship v2\nUpdated checklist + rollback plan");
    await waitFor(
      () =>
        taskEvents.some(
          (e) =>
            e.direction === "board_to_room" &&
            e.action === "edited" &&
            e.boardTaskId === bTask.id,
        ),
      "Board->Room task edit",
    );
    await hub.notify();
    await new Promise((r) => setTimeout(r, 80));

    const roomAliceTask = (await hub.client.call("tasks.get", {
      taskId: createdB2R.uplinkTaskId,
    })) as { title: string; description?: string };
    expect(roomAliceTask.title).toBe("Ship v2");
    expect(roomAliceTask.description).toContain("Ship v2\nUpdated checklist + rollback plan");
    expect(roomAliceTask.description).toContain("Board status: claimed by Worker");
    // Zero echo PATCH back to Board!
    expect(board.getPatchCalls()).toBe(patchesBeforeAliceEdit);

    // 2. Room -> Board: Room creates task -> bridge owns Board copy -> Board claim appends footer (0 PATCH echo!)
    //    -> Room edits title & description with transient 429 -> retries and PATCHes Board cleanly without footer!
    const roomTaskId = await admin.mutation(api.tasks.create, {
      teamId,
      title: "Deploy API",
      description: "Run DB migrations",
    });
    await hub.notify();
    await waitFor(
      () => taskEvents.some((e) => e.action === "created" && e.uplinkTaskId === roomTaskId),
      "Room->Board task create",
    );
    const createdR2B = taskEvents.find((e) => e.action === "created" && e.uplinkTaskId === roomTaskId)!;
    board.claimTask(createdR2B.boardTaskId);
    await waitFor(
      () => taskEvents.some((e) => e.action === "state_changed" && e.boardTaskId === createdR2B.boardTaskId),
      "Room-origin task claim footer",
    );
    await hub.notify();
    await new Promise((r) => setTimeout(r, 60));
    // Claiming appended `[Vercel Board ...]\nBoard status: claimed by Worker` in Room -> must NOT trigger PATCH!
    expect(board.getPatchCalls()).toBe(patchesBeforeAliceEdit);

    // Now edit the Room-origin task (injecting one HTTP 429 to verify retry backoff!)
    const currentRoomTask = (await hub.client.call("tasks.get", { taskId: roomTaskId })) as {
      description?: string;
    };
    const editedDesc = currentRoomTask.description!.replace("Run DB migrations", "Run DB migrations + smoke test");
    board.failNextPatch(429);
    await admin.mutation(api.tasks.update, {
      teamId,
      taskId: roomTaskId,
      title: "Deploy API v2",
      description: editedDesc,
    });
    await hub.notify();

    await waitFor(
      () =>
        taskEvents.some(
          (e) =>
            e.direction === "room_to_board" &&
            e.action === "edited" &&
            e.uplinkTaskId === roomTaskId,
        ),
      "Room->Board task PATCH after 429 retry",
    );
    await new Promise((r) => setTimeout(r, 100));
    const boardApiTask = board.messages.find((m) => m.id === createdR2B.boardTaskId)!;
    expect(boardApiTask.text).toBe("Deploy API v2\n\nRun DB migrations + smoke test");
    expect(boardApiTask.text).not.toContain("[Vercel Board");
    // No echo back into Room!
    expect(
      taskEvents.filter((e) => e.direction === "board_to_room" && e.action === "edited" && e.uplinkTaskId === roomTaskId),
    ).toEqual([]);

    // 3. Room -> Board edit on Alice's Board-origin task -> 403 non-author PATCH falls back cleanly to thread reply note!
    await admin.mutation(api.tasks.update, {
      teamId,
      taskId: createdB2R.uplinkTaskId as never,
      title: "Ship v2.1",
      description: roomAliceTask.description!.replace("Ship v2", "Ship v2.1"),
    });
    await hub.notify();
    await waitFor(
      () =>
        taskEvents.some(
          (e) =>
            e.direction === "room_to_board" &&
            e.action === "edited" &&
            e.uplinkTaskId === createdB2R.uplinkTaskId,
        ),
      "Room->Board 403 fallback thread note",
    );
    const aliceReplies = board.messages.filter((m) => m.re === bTask.id);
    expect(aliceReplies.some((r) => r.text.includes("Uplink Room task updated: **Ship v2.1**"))).toBe(true);

    ac.abort();
    await bridgePromise;
    await hub.client.close();
    expect(errors.filter((e) => !e.message.includes("429"))).toEqual([]);
  });

  test("catches up offline Room and Board task edits across --state-file restart without duplicates or echoes", async () => {
    const dir = await mkdtemp(join(tmpdir(), "uplink-board-task-edit-state-"));
    try {
      const stateFile = join(dir, "bridge-state.json");
      const t = newBackend();
      const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
        "room.read",
        "messages.post",
        "work.manage",
      ]);
      const hub = createWatchHub(t, key);
      const board = createFakeEditableTaskBoard();

      // Run 1: create 1 Room-origin task and 1 Board-origin task, flush state, and shut down.
      const events1: BoardTaskSyncEvent[] = [];
      const ac1 = new AbortController();
      let markReady1!: () => void;
      const ready1 = new Promise<void>((r) => {
        markReady1 = r;
      });
      const p1 = bridgeBoardAndRoom(hub.client, {
        boardUrl: "http://127.0.0.1:4100",
        boardChannel: "dev",
        uplinkChannelId: generalId,
        syncTasks: true,
        stateFile,
        boardFetch: board.fetch,
        watch: hub.watch,
        signal: ac1.signal,
        onReady: () => markReady1(),
        onTaskSync: (ev) => events1.push(ev),
      });
      await ready1;

      const roomTaskId = await admin.mutation(api.tasks.create, {
        teamId,
        title: "Offline Room Task v1",
        description: "v1 body",
      });
      await hub.notify();
      const boardTask = board.createTask({ channel: "dev", text: "Offline Board Task v1\nv1 notes" });
      await waitFor(
        () =>
          events1.some((e) => e.action === "created" && e.uplinkTaskId === roomTaskId) &&
          events1.some((e) => e.action === "created" && e.boardTaskId === boardTask.id),
        "Run 1 both tasks bridged",
      );
      const createdRoom = events1.find((e) => e.action === "created" && e.uplinkTaskId === roomTaskId)!;
      const createdBoard = events1.find((e) => e.action === "created" && e.boardTaskId === boardTask.id)!;

      ac1.abort();
      await p1;

      // While bridge is OFFLINE, edit BOTH tasks on their respective origin sides!
      await admin.mutation(api.tasks.update, {
        teamId,
        taskId: roomTaskId,
        title: "Offline Room Task v2",
        description: "v2 body edited offline",
      });
      board.editMessage(boardTask.id, "Offline Board Task v2\nv2 notes edited offline");

      // Run 2: restart bridge from `--state-file` -> both offline edits propagate cleanly!
      const events2: BoardTaskSyncEvent[] = [];
      const ac2 = new AbortController();
      const p2 = bridgeBoardAndRoom(hub.client, {
        boardUrl: "http://127.0.0.1:4100",
        boardChannel: "dev",
        uplinkChannelId: generalId,
        syncTasks: true,
        stateFile,
        boardFetch: board.fetch,
        watch: hub.watch,
        signal: ac2.signal,
        onTaskSync: (ev) => events2.push(ev),
      });

      await waitFor(
        () =>
          events2.some((e) => e.direction === "room_to_board" && e.action === "edited" && e.uplinkTaskId === roomTaskId) &&
          events2.some((e) => e.direction === "board_to_room" && e.action === "edited" && e.boardTaskId === boardTask.id),
        "Run 2 offline edits synced in both directions",
      );

      expect(board.messages.find((m) => m.id === createdRoom.boardTaskId)?.text).toBe(
        "Offline Room Task v2\n\nv2 body edited offline",
      );
      const updatedRoomCopy = (await hub.client.call("tasks.get", {
        taskId: createdBoard.uplinkTaskId,
      })) as { title: string; description?: string };
      expect(updatedRoomCopy.title).toBe("Offline Board Task v2");
      expect(updatedRoomCopy.description).toContain("Offline Board Task v2\nv2 notes edited offline");
      expect(events2.filter((e) => e.action === "created")).toEqual([]);

      ac2.abort();
      await p2;
      await hub.client.close();
    } finally {
      await rm(dir, { recursive: true, force: true });
    }
  });

  test("syncs metadata edits made before/after Room task closure and detects offline edits on adopted pre-flush tasks", async () => {
    const dir = await mkdtemp(join(tmpdir(), "uplink-board-task-edit-edge-"));
    try {
      const stateFile = join(dir, "edge-state.json");
      const t = newBackend();
      const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
        "room.read",
        "messages.post",
        "work.manage",
        "runs.start",
        "terminals.drive",
      ]);
      const { machineId } = await linkMachine(t, admin, teamId);
      const hub = createWatchHub(t, key);
      const board = createFakeEditableTaskBoard();

      // Run 1: create Room-origin task + Board-origin task and flush state.
      const events1: BoardTaskSyncEvent[] = [];
      const ac1 = new AbortController();
      let markReady1!: () => void;
      const ready1 = new Promise<void>((r) => {
        markReady1 = r;
      });
      const p1 = bridgeBoardAndRoom(hub.client, {
        boardUrl: "http://127.0.0.1:4100",
        boardChannel: "dev",
        uplinkChannelId: generalId,
        syncTasks: true,
        stateFile,
        boardFetch: board.fetch,
        watch: hub.watch,
        signal: ac1.signal,
        onReady: () => markReady1(),
        onTaskSync: (ev) => events1.push(ev),
      });
      await ready1;

      const roomTaskId = await admin.mutation(api.tasks.create, {
        teamId,
        title: "Close With Edit v1",
        description: "initial body",
      });
      await hub.notify();
      const boardTask = board.createTask({ channel: "dev", text: "Adopted Task v1\noriginal board body" });
      await waitFor(
        () =>
          events1.some((e) => e.action === "created" && e.uplinkTaskId === roomTaskId) &&
          events1.some((e) => e.action === "created" && e.boardTaskId === boardTask.id),
        "Run 1 tasks synced",
      );
      const createdRoom = events1.find((e) => e.action === "created" && e.uplinkTaskId === roomTaskId)!;
      const createdBoard = events1.find((e) => e.action === "created" && e.boardTaskId === boardTask.id)!;

      ac1.abort();
      await p1;

      // Simulate pre-flush crash for `boardTask` by stripping its mapping & seen IDs from stateFile
      // (while leaving its Room task with the `[Vercel Board ...]` provenance footer intact).
      const persisted = JSON.parse(await readFile(stateFile, "utf8")) as {
        tasks: {
          mappings: Array<{ boardTaskId: string; uplinkTaskId: string }>;
          seenBoardTaskIds: string[];
          seenUplinkTaskIds: string[];
        };
      };
      persisted.tasks.mappings = persisted.tasks.mappings.filter((m) => m.boardTaskId !== boardTask.id);
      persisted.tasks.seenBoardTaskIds = persisted.tasks.seenBoardTaskIds.filter((id) => id !== boardTask.id);
      persisted.tasks.seenUplinkTaskIds = persisted.tasks.seenUplinkTaskIds.filter(
        (id) => id !== createdBoard.uplinkTaskId,
      );
      await writeFile(stateFile, `${JSON.stringify(persisted, null, 2)}\n`, "utf8");

      // While offline:
      // (a) Edit AND close `roomTaskId` before restart -> metadata edit MUST still sync alongside closure!
      await admin.mutation(api.tasks.update, {
        teamId,
        taskId: roomTaskId,
        title: "Close With Edit v2",
        description: "final body before close",
      });
      const { runId } = await admin.mutation(api.runs.start, {
        teamId,
        taskId: roomTaskId,
        machineId: machineId as never,
        harness: "shell",
      });
      await admin.mutation(api.tasks.keepRun, { teamId, taskId: roomTaskId, runId });

      // (b) Edit the uncheckpointed adopted Room task while offline -> restart MUST detect divergence from live Board text!
      const adoptedRoomBefore = (await hub.client.call("tasks.get", {
        taskId: createdBoard.uplinkTaskId,
      })) as { description?: string };
      await admin.mutation(api.tasks.update, {
        teamId,
        taskId: createdBoard.uplinkTaskId as never,
        title: "Adopted Task v2",
        description: adoptedRoomBefore.description!.replace("Adopted Task v1", "Adopted Task v2"),
      });

      // Run 2: restart bridge from stateFile!
      const events2: BoardTaskSyncEvent[] = [];
      const ac2 = new AbortController();
      const p2 = bridgeBoardAndRoom(hub.client, {
        boardUrl: "http://127.0.0.1:4100",
        boardChannel: "dev",
        uplinkChannelId: generalId,
        syncTasks: true,
        stateFile,
        boardFetch: board.fetch,
        watch: hub.watch,
        signal: ac2.signal,
        onTaskSync: (ev) => events2.push(ev),
      });

      await waitFor(
        () =>
          events2.some((e) => e.direction === "room_to_board" && e.action === "edited" && e.uplinkTaskId === roomTaskId) &&
          events2.some(
            (e) => e.direction === "room_to_board" && e.action === "edited" && e.uplinkTaskId === createdBoard.uplinkTaskId,
          ),
        "Run 2 closed-task edit and adopted-task offline edit synced",
      );

      expect(board.messages.find((m) => m.id === createdRoom.boardTaskId)?.text).toBe(
        "Close With Edit v2\n\nfinal body before close",
      );
      const adoptedReplies = board.messages.filter((m) => m.re === boardTask.id);
      expect(adoptedReplies.some((r) => r.text.includes("Uplink Room task updated: **Adopted Task v2**"))).toBe(true);

      // (c) Edit the ALREADY-CLOSED Room task while live -> MUST also sync to Board!
      await admin.mutation(api.tasks.update, {
        teamId,
        taskId: roomTaskId,
        title: "Close With Edit v3",
        description: "post-close addendum",
      });
      await hub.notify();
      await waitFor(
        () => board.messages.find((m) => m.id === createdRoom.boardTaskId)?.text === "Close With Edit v3\n\npost-close addendum",
        "Post-close live edit synced to Board",
      );

      ac2.abort();
      await p2;
      await hub.client.close();
    } finally {
      await rm(dir, { recursive: true, force: true });
    }
  });
});
