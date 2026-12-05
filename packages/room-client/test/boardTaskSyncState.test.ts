import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { api } from "@uplink-room/backend/api";
import { afterEach, describe, expect, test } from "vitest";
import { RoomApiError, RoomClient } from "../src/client.ts";
import {
  bridgeBoardAndRoom,
  uplinkTaskBoardClientId,
  type BoardTaskSyncEvent,
} from "../src/boardSync.ts";
import { loadBoardSyncState, type PersistedBoardSyncState } from "../src/boardSyncState.ts";
import { upsertBoardStatusFooter } from "../src/boardTaskSync.ts";
import { fetchTo, newBackend, newTeamWithAgent, SITE_URL } from "./support.ts";

const tempDirs: string[] = [];
afterEach(async () => {
  while (tempDirs.length) {
    await rm(tempDirs.pop()!, { recursive: true, force: true });
  }
});

async function makeTempStateFile(): Promise<string> {
  const dir = await mkdtemp(join(tmpdir(), "uplink-board-task-state-"));
  tempDirs.push(dir);
  return join(dir, "state.json");
}

function createFakeTaskBoard() {
  let msgSeq = 0;
  let evSeq = 0;
  type TaskState = {
    state: string;
    needs: string[];
    result?: string | null;
    reason?: string | null;
  };
  type Msg = {
    id: string;
    channel: string;
    text: string;
    re: string | null;
    replyTo: string | null;
    createdAt: string;
    author: { name: string; handle: string };
    task?: TaskState;
  };
  type Ev = {
    cursor: string;
    type: string;
    payload?: Record<string, unknown>;
    message?: Msg;
    actor?: { name: string; handle: string };
  };

  const messages: Msg[] = [];
  const byClientId = new Map<string, Msg>();
  const events: Ev[] = [];
  const waiters: Array<() => void> = [];

  const wake = () => {
    for (const fn of waiters.splice(0)) fn();
  };

  const pushEvent = (
    type: string,
    message: Msg,
    payload?: Record<string, unknown>,
    actor?: { name: string; handle: string },
  ) => {
    const ev: Ev = {
      cursor: String(++evSeq),
      type,
      ...(payload ? { payload } : {}),
      message: structuredClone(message),
      ...(actor ? { actor } : {}),
    };
    events.push(ev);
    wake();
    return ev;
  };

  const postMessage = (
    body: { channel?: string; re?: string; text: string },
    author = { name: "BoardUser", handle: "boarduser" },
  ) => {
    const parent = body.re ? messages.find((m) => m.id === body.re) : undefined;
    const msg: Msg = {
      id: String(++msgSeq),
      channel: parent ? parent.channel : (body.channel ?? "dev"),
      text: body.text,
      re: body.re ?? null,
      replyTo: body.re ?? null,
      createdAt: new Date().toISOString(),
      author,
    };
    messages.push(msg);
    pushEvent("message.posted", msg, { id: msg.id }, author);
    return msg;
  };

  const createTask = (
    body: { channel?: string; text: string; needs?: string[]; id?: string; state?: string },
    author = { name: "BoardUser", handle: "boarduser" },
  ) => {
    if (body.id && byClientId.has(body.id)) {
      return byClientId.get(body.id)!;
    }
    const needs = [...(body.needs ?? [])];
    const msg: Msg = {
      id: String(++msgSeq),
      channel: body.channel ?? "dev",
      text: body.text,
      re: null,
      replyTo: null,
      createdAt: new Date().toISOString(),
      author,
      task: { state: body.state ?? (needs.length > 0 ? "waiting" : "ready"), needs },
    };
    messages.push(msg);
    if (body.id) byClientId.set(body.id, msg);
    pushEvent("message.posted", msg, { id: msg.id }, author);
    pushEvent("task.created", msg, { id: msg.id, needs, by: author }, author);
    return msg;
  };

  const transitionTask = (
    id: string,
    type: string,
    state: string,
    extra: { result?: string; reason?: string } = {},
    actor = { name: "Worker", handle: "worker" },
  ) => {
    const msg = messages.find((m) => m.id === id);
    if (!msg?.task) throw new Error(`Unknown task ${id}`);
    msg.task.state = state;
    if (extra.result !== undefined) msg.task.result = extra.result;
    if (extra.reason !== undefined) msg.task.reason = extra.reason;
    pushEvent(type, msg, { id, ...extra, by: actor }, actor);
    return msg;
  };

  const needsPostCalls: Array<{ id: string; needs: string[] }> = [];
  const setNeeds = (id: string, needs: string[], actor = { name: "Worker", handle: "worker" }) => {
    const msg = messages.find((m) => m.id === id);
    if (!msg?.task) throw new Error(`Unknown task ${id}`);
    msg.task.needs = [...needs];
    pushEvent("task.needs_changed", msg, { id, needs: msg.task.needs }, actor);
    return msg;
  };

  const fetchImpl: typeof fetch = async (input, init) => {
    const req = new Request(input, init);
    const url = new URL(req.url);

    if (req.method === "GET" && url.pathname === "/me") {
      return new Response(JSON.stringify({ actor: "bridge" }), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    }

    if (req.method === "POST" && url.pathname === "/messages") {
      const body = (await req.json()) as { channel?: string; re?: string; text: string };
      const msg = postMessage(body, { name: "bridge", handle: "bridge" });
      return new Response(JSON.stringify({ message: msg }), {
        status: 201,
        headers: { "content-type": "application/json" },
      });
    }

    if (req.method === "POST" && url.pathname === "/tasks") {
      const body = (await req.json()) as { channel?: string; text: string; needs?: string[]; id?: string };
      const msg = createTask(body, { name: "bridge", handle: "bridge" });
      return new Response(JSON.stringify({ task: msg }), {
        status: 201,
        headers: { "content-type": "application/json" },
      });
    }

    const needsMatch = /^\/tasks\/([^/]+)\/needs$/.exec(url.pathname);
    if (req.method === "POST" && needsMatch) {
      const id = decodeURIComponent(needsMatch[1]!);
      const body = (await req.json()) as { needs: string[] };
      const msg = messages.find((m) => m.id === id);
      if (!msg?.task) return new Response("Not found", { status: 404 });
      msg.task.needs = [...body.needs];
      needsPostCalls.push({ id, needs: [...body.needs] });
      pushEvent("task.needs_changed", msg, { id, needs: msg.task.needs }, { name: "bridge", handle: "bridge" });
      return new Response(JSON.stringify({ task: msg }), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    }

    const postMatch = /^\/posts\/([^/]+)$/.exec(url.pathname);
    if (req.method === "GET" && postMatch) {
      const clientId = decodeURIComponent(postMatch[1]!);
      const found = byClientId.get(clientId);
      if (!found) return new Response("Not found", { status: 404 });
      return new Response(JSON.stringify({ message: found, task: found }), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    }

    const msgMatch = /^\/messages\/([^/]+)$/.exec(url.pathname);
    if (req.method === "GET" && msgMatch) {
      const id = decodeURIComponent(msgMatch[1]!);
      const found = messages.find((m) => m.id === id);
      if (!found) return new Response("Not found", { status: 404 });
      return new Response(JSON.stringify({ message: found }), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    }

    if (req.method === "GET" && url.pathname === "/events") {
      const channel = url.searchParams.get("channel") ?? "dev";
      const last = url.searchParams.get("last");
      const after = Number(url.searchParams.get("after") ?? "0");
      const wait = Number(url.searchParams.get("wait") ?? "0");
      const channelEvents = () =>
        events.filter((e) => !e.message?.channel || e.message.channel === channel);

      if (last) {
        const list = channelEvents();
        const sliced = list.slice(-Number(last));
        const cur = list.length ? list[list.length - 1]!.cursor : "0";
        return new Response(JSON.stringify({ events: sliced, cursor: cur }), {
          status: 200,
          headers: { "content-type": "application/json" },
        });
      }

      const pending = () => channelEvents().filter((e) => Number(e.cursor) > after);
      if (pending().length === 0 && wait > 0) {
        await new Promise<void>((resolve) => {
          const timer = setTimeout(() => {
            init?.signal?.removeEventListener("abort", onAbort);
            resolve();
          }, Math.min(wait * 1000, 150));
          const onAbort = () => {
            clearTimeout(timer);
            resolve();
          };
          init?.signal?.addEventListener("abort", onAbort, { once: true });
          waiters.push(() => {
            clearTimeout(timer);
            init?.signal?.removeEventListener("abort", onAbort);
            resolve();
          });
        });
      }
      const list = pending();
      const cur = list.length ? list[list.length - 1]!.cursor : String(after);
      return new Response(JSON.stringify({ events: list, cursor: cur }), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    }

    return new Response(`Unhandled ${req.method} ${url.pathname}`, { status: 404 });
  };

  return { messages, events, needsPostCalls, createTask, transitionTask, setNeeds, postMessage, fetchImpl };
}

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
      const res = await client.call(sub.fn, sub.args);
      if (sub.active) sub.onUpdate(res);
    }
  };
  return { client, watch, notify };
}

async function waitUntil(pred: () => boolean, timeoutMs = 4_000): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (pred()) return;
    await new Promise((r) => setTimeout(r, 15));
  }
  throw new Error("waitUntil timed out");
}

describe("durable --state-file persistence for bridge-board --tasks", () => {
  test("catches up offline Room DAG tasks in topological order and offline Board tasks across restart without leaking historical tasks or duplicates", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
      "work.manage",
    ]);
    const hub = createLiveWatchHub(t, key);
    const board = createFakeTaskBoard();
    const stateFile = await makeTempStateFile();

    // Historical pre-bridge Room task (MUST NEVER leak to Board across restarts!)
    await admin.mutation(api.tasks.create, { teamId, title: "Historical pre-bridge task" });

    // --- Run 1 ---
    const ac1 = new AbortController();
    let ready1 = false;
    const synced1: BoardTaskSyncEvent[] = [];
    const run1 = bridgeBoardAndRoom(hub.client, {
      boardUrl: "http://board.test",
      boardChannel: "dev",
      boardFetch: board.fetchImpl,
      uplinkChannelId: generalId,
      syncTasks: true,
      stateFile,
      watch: hub.watch,
      signal: ac1.signal,
      onReady: () => {
        ready1 = true;
      },
      onTaskSync: (ev) => synced1.push(ev),
    });
    await waitUntil(() => ready1);

    // Create one live Room task during Run 1
    const rLive = await admin.mutation(api.tasks.create, { teamId, title: "Live task R1" });
    await hub.notify();
    await waitUntil(() => synced1.some((e) => e.uplinkTaskId === rLive && e.action === "created"));

    ac1.abort();
    await run1;

    // Confirm durable state captured R1 and the historical task
    const saved1 = JSON.parse(await readFile(stateFile, "utf8")) as PersistedBoardSyncState;
    expect(saved1.tasks?.mappings.map((m) => m.uplinkTaskId)).toEqual([rLive]);
    expect(saved1.tasks?.historicalUplinkTaskIds).toHaveLength(1);

    // --- While OFFLINE ---
    // 1) Offline Room DAG: prerequisite + dependent created in Uplink Room
    const rOffPrereq = await admin.mutation(api.tasks.create, { teamId, title: "Offline prereq" });
    const rOffDep = await admin.mutation(api.tasks.create, {
      teamId,
      title: "Offline dependent",
      needs: [rOffPrereq],
    });
    // 2) Offline Board task created in Vercel Board
    const bOffTask = board.createTask({ channel: "dev", text: "Offline Board task" });

    // --- Run 2 (restart from --state-file) ---
    const ac2 = new AbortController();
    let ready2 = false;
    const synced2: BoardTaskSyncEvent[] = [];
    const run2 = bridgeBoardAndRoom(hub.client, {
      boardUrl: "http://board.test",
      boardChannel: "dev",
      boardFetch: board.fetchImpl,
      uplinkChannelId: generalId,
      syncTasks: true,
      stateFile,
      watch: hub.watch,
      signal: ac2.signal,
      onReady: () => {
        ready2 = true;
      },
      onTaskSync: (ev) => synced2.push(ev),
    });
    await waitUntil(() => ready2);
    ac2.abort();
    await run2;

    // All offline work caught up on restart BEFORE onReady, with zero duplicates and zero historical leaks!
    const boardTasks = board.messages.filter((m) => m.task);
    expect(boardTasks.map((m) => m.text)).toEqual([
      "Live task R1",
      "Offline Board task",
      "Offline prereq",
      "Offline dependent",
    ]);
    const bPrereq = boardTasks.find((m) => m.text === "Offline prereq")!;
    const bDep = boardTasks.find((m) => m.text === "Offline dependent")!;
    expect(bDep.task?.needs).toEqual([bPrereq.id]);

    const roomTasks = await admin.query(api.tasks.board, { teamId, includeClosed: true });
    expect(roomTasks.filter((r) => r.title === "Offline Board task")).toHaveLength(1);
    expect(roomTasks.filter((r) => r.title === "Live task R1")).toHaveLength(1);
    expect(synced2.some((e) => e.boardTaskId === bOffTask.id && e.direction === "board_to_room")).toBe(true);
    expect(synced2.some((e) => e.uplinkTaskId === rOffDep && e.direction === "room_to_board")).toBe(true);
  });

  test("syncs offline closure of a markerless Room-origin task and preserves Board mapping even if Room description footer was stripped", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
      "work.manage",
    ]);
    const hub = createLiveWatchHub(t, key);
    const board = createFakeTaskBoard();
    const stateFile = await makeTempStateFile();

    // --- Run 1 ---
    const ac1 = new AbortController();
    let ready1 = false;
    const synced1: BoardTaskSyncEvent[] = [];
    const run1 = bridgeBoardAndRoom(hub.client, {
      boardUrl: "http://board.test",
      boardChannel: "dev",
      boardFetch: board.fetchImpl,
      uplinkChannelId: generalId,
      syncTasks: true,
      stateFile,
      watch: hub.watch,
      signal: ac1.signal,
      onReady: () => {
        ready1 = true;
      },
      onTaskSync: (ev) => synced1.push(ev),
    });
    await waitUntil(() => ready1);

    const rOrigin = await admin.mutation(api.tasks.create, { teamId, title: "Room-origin task" });
    await hub.notify();
    await waitUntil(() => synced1.some((e) => e.uplinkTaskId === rOrigin && e.action === "created"));
    const bForROrigin = synced1.find((e) => e.uplinkTaskId === rOrigin)!.boardTaskId;

    const bOrigin = board.createTask({ channel: "dev", text: "Board-origin task" });
    await waitUntil(() => synced1.some((e) => e.boardTaskId === bOrigin.id && e.action === "created"));
    const uForBOrigin = synced1.find((e) => e.boardTaskId === bOrigin.id)!.uplinkTaskId;

    ac1.abort();
    await run1;

    // --- While OFFLINE ---
    // 1) Close the markerless Room-origin task
    await t.run(async (ctx) => {
      await ctx.db.patch(rOrigin, { closedAt: Date.now() });
    });
    // 2) Strip the [Vercel Board ...] provenance marker from the Board-origin task in Room, AND complete it on Board!
    await admin.mutation(api.tasks.update, {
      teamId,
      taskId: uForBOrigin as never,
      description: "Manually rewritten notes without provenance marker",
    });
    board.transitionTask(bOrigin.id, "task.completed", "completed", { result: "Done offline" });

    // --- Run 2 ---
    const ac2 = new AbortController();
    let ready2 = false;
    const synced2: BoardTaskSyncEvent[] = [];
    const run2 = bridgeBoardAndRoom(hub.client, {
      boardUrl: "http://board.test",
      boardChannel: "dev",
      boardFetch: board.fetchImpl,
      uplinkChannelId: generalId,
      syncTasks: true,
      stateFile,
      watch: hub.watch,
      signal: ac2.signal,
      onReady: () => {
        ready2 = true;
      },
      onTaskSync: (ev) => synced2.push(ev),
    });
    await waitUntil(() => ready2);
    ac2.abort();
    await run2;

    // Markerless Room-origin task closure posted status reply to Board!
    const closeReplies = board.messages.filter(
      (m) => m.re === bForROrigin && m.text.includes("**closed**"),
    );
    expect(closeReplies).toHaveLength(1);
    expect(synced2.some((e) => e.uplinkTaskId === rOrigin && e.state === "closed")).toBe(true);

    // Stripped-marker Board-origin task STILL mapped via persisted state and received Board completion status!
    const refreshedU = await admin.query(api.tasks.get, { teamId, taskId: uForBOrigin as never });
    expect(refreshedU.description).toContain("Manually rewritten notes without provenance marker");
    expect(refreshedU.description).toContain("Board status: completed");
  });

  test("recovers crashed pre-flush Room->Board and Board->Room creates on restart with zero duplicates", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
      "work.manage",
    ]);
    const hub = createLiveWatchHub(t, key);
    const board = createFakeTaskBoard();
    const stateFile = await makeTempStateFile();

    // Run 1 establishes clean initial state file at cursor "0"
    const ac1 = new AbortController();
    let ready1 = false;
    const run1 = bridgeBoardAndRoom(hub.client, {
      boardUrl: "http://board.test",
      boardChannel: "dev",
      boardFetch: board.fetchImpl,
      uplinkChannelId: generalId,
      syncTasks: true,
      stateFile,
      watch: hub.watch,
      signal: ac1.signal,
      onReady: () => {
        ready1 = true;
      },
    });
    await waitUntil(() => ready1);
    ac1.abort();
    await run1;

    // Simulate crash right AFTER remote commits but BEFORE state file flush:
    // 1) Room->Board crash: Room task exists AND Board already committed POST /tasks with deterministic clientId
    const rCrash = await admin.mutation(api.tasks.create, { teamId, title: "Crashed Room->Board task" });
    const bCrash = board.createTask({
      channel: "dev",
      text: "Crashed Room->Board task",
      id: uplinkTaskBoardClientId("http://board.test", "dev", undefined, rCrash),
    });
    // Followed by Board completing bCrash before restart
    board.transitionTask(bCrash.id, "task.completed", "completed", { result: "Finished" });

    // 2) Board->Room crash: Board task exists AND Room already committed tasks.create with provenance footer
    const bInCrash = board.createTask({ channel: "dev", text: "Crashed Board->Room task" });
    await admin.mutation(api.tasks.create, {
      teamId,
      title: "Crashed Board->Room task",
      description: upsertBoardStatusFooter("", "http://board.test", "dev", bInCrash.id, "ready"),
    });

    // Restart with the PRE-CRASH state file (still at cursor "0", empty mappings)
    const ac2 = new AbortController();
    let ready2 = false;
    const run2 = bridgeBoardAndRoom(hub.client, {
      boardUrl: "http://board.test",
      boardChannel: "dev",
      boardFetch: board.fetchImpl,
      uplinkChannelId: generalId,
      syncTasks: true,
      stateFile,
      watch: hub.watch,
      signal: ac2.signal,
      onReady: () => {
        ready2 = true;
      },
    });
    await waitUntil(() => ready2);
    ac2.abort();
    await run2;

    // ZERO duplicate tasks in Room or Board, AND bCrash's offline completion updated rCrash!
    const boardTasks = board.messages.filter((m) => m.task);
    expect(boardTasks.filter((m) => m.text === "Crashed Room->Board task")).toHaveLength(1);
    expect(boardTasks.filter((m) => m.text === "Crashed Board->Room task")).toHaveLength(1);

    const roomTasks = await admin.query(api.tasks.board, { teamId, includeClosed: true });
    expect(roomTasks.filter((r) => r.title === "Crashed Room->Board task")).toHaveLength(1);
    expect(roomTasks.filter((r) => r.title === "Crashed Board->Room task")).toHaveLength(1);

    const updatedRCrash = await admin.query(api.tasks.get, { teamId, taskId: rCrash });
    expect(updatedRCrash.description).toContain("Board status: completed");
  });

  test("enforces projectId scope check on reload and preserves persisted tasks when running without --tasks", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
      "work.manage",
    ]);
    const projectA = await admin.mutation(api.projects.create, { teamId, name: "Alpha" });
    const projectB = await admin.mutation(api.projects.create, { teamId, name: "Beta" });
    const hub = createLiveWatchHub(t, key);
    const board = createFakeTaskBoard();
    const stateFile = await makeTempStateFile();

    // Run 1 with --tasks --project projectA
    const ac1 = new AbortController();
    let ready1 = false;
    const run1 = bridgeBoardAndRoom(hub.client, {
      boardUrl: "http://board.test",
      boardChannel: "dev",
      boardFetch: board.fetchImpl,
      uplinkChannelId: generalId,
      syncTasks: true,
      projectId: projectA,
      stateFile,
      watch: hub.watch,
      signal: ac1.signal,
      onReady: () => {
        ready1 = true;
      },
    });
    await waitUntil(() => ready1);
    ac1.abort();
    await run1;

    // Reloading with projectB MUST fail with a clear project scope mismatch!
    await expect(
      loadBoardSyncState(stateFile, {
        boardBase: "http://board.test",
        boardChannel: "dev",
        uplinkChannelId: generalId,
        syncTasks: true,
        projectId: projectB,
      }),
    ).rejects.toThrow(/task sync belongs to project/);

    // Running WITHOUT --tasks preserves the existing `tasks` snapshot untouched!
    const ac2 = new AbortController();
    let ready2 = false;
    const run2 = bridgeBoardAndRoom(hub.client, {
      boardUrl: "http://board.test",
      boardChannel: "dev",
      boardFetch: board.fetchImpl,
      uplinkChannelId: generalId,
      syncTasks: false,
      stateFile,
      watch: hub.watch,
      signal: ac2.signal,
      onReady: () => {
        ready2 = true;
      },
    });
    await waitUntil(() => ready2);
    ac2.abort();
    await run2;

    const afterNoTasks = JSON.parse(await readFile(stateFile, "utf8")) as PersistedBoardSyncState;
    expect(afterNoTasks.tasks?.projectId).toBe(projectA);

    // Backwards compatibility: state file written without `tasks` field upgrades cleanly when `--tasks` is enabled!
    const stripped = { ...afterNoTasks };
    delete stripped.tasks;
    await writeFile(stateFile, JSON.stringify(stripped), "utf8");
    const loadedUpgraded = await loadBoardSyncState(stateFile, {
      boardBase: "http://board.test",
      boardChannel: "dev",
      uplinkChannelId: generalId,
      syncTasks: true,
      projectId: projectB,
    });
    expect(loadedUpgraded?.tasks).toBeUndefined();
  });

  test("replays Board task completions skipped during a temporary --no-tasks run, preserves offline Room closure on crashed inbound creates, and adopts uncheckpointed historical promotions without duplicates", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
      "work.manage",
    ]);
    const hub = createLiveWatchHub(t, key);
    const board = createFakeTaskBoard();
    const stateFile = await makeTempStateFile();

    // Historical pre-bridge Room task (will later simulate an uncheckpointed promotion crash!)
    const hPromoted = await admin.mutation(api.tasks.create, {
      teamId,
      title: "Historical promoted prerequisite",
    });

    // --- Run 1 (with --tasks): bridge a 2-step Board DAG (bPre -> bDep) ---
    const ac1 = new AbortController();
    let ready1 = false;
    const synced1: BoardTaskSyncEvent[] = [];
    const run1 = bridgeBoardAndRoom(hub.client, {
      boardUrl: "http://board.test",
      boardChannel: "dev",
      boardFetch: board.fetchImpl,
      uplinkChannelId: generalId,
      syncTasks: true,
      stateFile,
      watch: hub.watch,
      signal: ac1.signal,
      onReady: () => {
        ready1 = true;
      },
      onTaskSync: (ev) => synced1.push(ev),
    });
    await waitUntil(() => ready1);

    const bPre = board.createTask({ channel: "dev", text: "Board prereq P1" });
    await waitUntil(() => synced1.some((e) => e.boardTaskId === bPre.id));
    const bDep = board.createTask({ channel: "dev", text: "Board dependent D1", needs: [bPre.id] });
    await waitUntil(() => synced1.some((e) => e.boardTaskId === bDep.id));
    const uDep = synced1.find((e) => e.boardTaskId === bDep.id)!.uplinkTaskId;
    const uPre = synced1.find((e) => e.boardTaskId === bPre.id)!.uplinkTaskId;

    // Confirm uDep initially depends on uPre
    const depBefore = await admin.query(api.tasks.get, { teamId, taskId: uDep as never });
    expect(depBefore.needs?.map((n) => n.taskId)).toEqual([uPre]);

    ac1.abort();
    await run1;

    // --- Run 2 (WITHOUT --tasks!): bPre completes on Board + a chat message arrives so boardCursor advances past task.completed ---
    const ac2 = new AbortController();
    let ready2 = false;
    let chatSynced = false;
    const run2 = bridgeBoardAndRoom(hub.client, {
      boardUrl: "http://board.test",
      boardChannel: "dev",
      boardFetch: board.fetchImpl,
      uplinkChannelId: generalId,
      syncTasks: false,
      stateFile,
      watch: hub.watch,
      signal: ac2.signal,
      onReady: () => {
        ready2 = true;
      },
      onSync: (ev) => {
        if (ev.text.includes("Chat message advancing boardCursor")) chatSynced = true;
      },
    });
    await waitUntil(() => ready2);

    board.transitionTask(bPre.id, "task.completed", "completed", { result: "Done while --tasks off" });
    board.postMessage({ channel: "dev", text: "Chat message advancing boardCursor past task.completed" });
    await waitUntil(() => chatSynced);
    ac2.abort();
    await run2;

    const afterNoTasks = JSON.parse(await readFile(stateFile, "utf8")) as PersistedBoardSyncState;
    expect(afterNoTasks.tasks?.taskBoardCursor).toBeDefined();
    expect(afterNoTasks.boardCursor).not.toBe(afterNoTasks.tasks?.taskBoardCursor);

    // Also simulate BEFORE Run 3 (after Run 2's boardCursor):
    // 1) Crashed inbound Board->Room task creation that was THEN closed in Room while offline!
    const bClosedCrash = board.createTask({ channel: "dev", text: "Inbound crash then closed in Room" });
    const uClosedCrash = await admin.mutation(api.tasks.create, {
      teamId,
      title: "Inbound crash then closed in Room",
      description: upsertBoardStatusFooter("", "http://board.test", "dev", bClosedCrash.id, "ready"),
    });
    await t.run(async (ctx) => {
      await ctx.db.patch(uClosedCrash, { closedAt: Date.now() });
    });

    // 2) Uncheckpointed historical Room task promotion: hPromoted is STILL in historicalUplinkTaskIds,
    //    yet POST /tasks already committed on Board with its deterministic clientId!
    board.createTask({
      channel: "dev",
      text: "Historical promoted prerequisite",
      id: uplinkTaskBoardClientId("http://board.test", "dev", undefined, hPromoted),
    });

    // --- Run 3 (re-enable --tasks!): ---
    const ac3 = new AbortController();
    let ready3 = false;
    const run3 = bridgeBoardAndRoom(hub.client, {
      boardUrl: "http://board.test",
      boardChannel: "dev",
      boardFetch: board.fetchImpl,
      uplinkChannelId: generalId,
      syncTasks: true,
      stateFile,
      watch: hub.watch,
      signal: ac3.signal,
      onReady: () => {
        ready3 = true;
      },
    });
    await waitUntil(() => ready3);
    ac3.abort();
    await run3;

    // 1. Deferred Board completion of bPre replayed from taskBoardCursor and unblocked uDep in Room!
    const depAfter = await admin.query(api.tasks.get, { teamId, taskId: uDep as never });
    expect(depAfter.needs ?? []).toEqual([]);

    // 2. Offline Room closure on crashed inbound task posted **closed** reply to Board!
    expect(
      board.messages.filter((m) => m.re === bClosedCrash.id && m.text.includes("**closed**")),
    ).toHaveLength(1);

    // 3. Uncheckpointed historical promotion adopted without duplicating hPromoted in Room!
    const allRoomTasks = await admin.query(api.tasks.board, { teamId, includeClosed: true });
    expect(allRoomTasks.filter((r) => r.title === "Historical promoted prerequisite")).toHaveLength(1);
    expect(allRoomTasks.filter((r) => r.title === "Inbound crash then closed in Room")).toHaveLength(1);
  });

  test("reconciles offline Room needs edits on adopted inbound creates and offline column moves on adopted outbound creates", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
      "work.manage",
    ]);
    const hub = createLiveWatchHub(t, key);
    const board = createFakeTaskBoard();
    const stateFile = await makeTempStateFile();

    // Run 1: map one prereq task P1 and save clean state file
    const ac1 = new AbortController();
    let ready1 = false;
    const synced1: BoardTaskSyncEvent[] = [];
    const run1 = bridgeBoardAndRoom(hub.client, {
      boardUrl: "http://board.test",
      boardChannel: "dev",
      boardFetch: board.fetchImpl,
      uplinkChannelId: generalId,
      syncTasks: true,
      stateFile,
      watch: hub.watch,
      signal: ac1.signal,
      onReady: () => {
        ready1 = true;
      },
      onTaskSync: (ev) => synced1.push(ev),
    });
    await waitUntil(() => ready1);

    const uPrereq = await admin.mutation(api.tasks.create, { teamId, title: "Mapped Prereq" });
    await hub.notify();
    await waitUntil(() => synced1.some((e) => e.uplinkTaskId === uPrereq));
    const bPrereqId = synced1.find((e) => e.uplinkTaskId === uPrereq)!.boardTaskId;

    ac1.abort();
    await run1;

    // Simulate two uncheckpointed crashes followed by offline Room edits:
    // 1) Inbound Board->Room crash where Board has needs=[] yet Room added `needs: [uPrereq]` while offline!
    const bInNeeds = board.createTask({ channel: "dev", text: "Inbound crash with offline Room need" });
    await admin.mutation(api.tasks.create, {
      teamId,
      title: "Inbound crash with offline Room need",
      description: upsertBoardStatusFooter("", "http://board.test", "dev", bInNeeds.id, "ready"),
      needs: [uPrereq],
    });

    // 2) Outbound Room->Board crash where open Room task moved to `working` (via a run) while offline!
    const uOutMoved = await admin.mutation(api.tasks.create, {
      teamId,
      title: "Outbound crash then moved to working",
    });
    const bOutMoved = board.createTask({
      channel: "dev",
      text: "Outbound crash then moved to working",
      id: uplinkTaskBoardClientId("http://board.test", "dev", undefined, uOutMoved),
    });
    const me = (await hub.client.call("members.me")) as { memberId: string };
    await t.run(async (ctx) => {
      await ctx.db.insert("runs", {
        teamId,
        taskId: uOutMoved,
        harness: "codex",
        state: "working",
        stateChangedAt: Date.now(),
        startedBy: me.memberId as never,
      });
    });

    // Run 2: restart from pre-crash state file
    const ac2 = new AbortController();
    let ready2 = false;
    const run2 = bridgeBoardAndRoom(hub.client, {
      boardUrl: "http://board.test",
      boardChannel: "dev",
      boardFetch: board.fetchImpl,
      uplinkChannelId: generalId,
      syncTasks: true,
      stateFile,
      watch: hub.watch,
      signal: ac2.signal,
      onReady: () => {
        ready2 = true;
      },
    });
    await waitUntil(() => ready2);
    ac2.abort();
    await run2;

    // 1. Offline Room `needs: [uPrereq]` synced to Board task `bInNeeds`!
    expect(board.messages.find((m) => m.id === bInNeeds.id)?.task?.needs).toEqual([bPrereqId]);
    // 2. Offline Room column move (`working`) posted to Board thread `bOutMoved`!
    expect(
      board.messages.filter((m) => m.re === bOutMoved.id && m.text.includes("**working**")),
    ).toHaveLength(1);
  });

  test("applies pending offline Board task.needs_changed to adopted inbound and outbound tasks before startLive", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
      "work.manage",
    ]);
    const hub = createLiveWatchHub(t, key);
    const board = createFakeTaskBoard();
    const stateFile = await makeTempStateFile();

    // Run 1: map prerequisite task P1 and persist clean state file
    const ac1 = new AbortController();
    let ready1 = false;
    const synced1: BoardTaskSyncEvent[] = [];
    const run1 = bridgeBoardAndRoom(hub.client, {
      boardUrl: "http://board.test",
      boardChannel: "dev",
      boardFetch: board.fetchImpl,
      uplinkChannelId: generalId,
      syncTasks: true,
      stateFile,
      watch: hub.watch,
      signal: ac1.signal,
      onReady: () => {
        ready1 = true;
      },
      onTaskSync: (ev) => synced1.push(ev),
    });
    await waitUntil(() => ready1);

    const uPrereq = await admin.mutation(api.tasks.create, { teamId, title: "Prereq P1" });
    await hub.notify();
    await waitUntil(() => synced1.some((e) => e.uplinkTaskId === uPrereq));
    const bPrereqId = synced1.find((e) => e.uplinkTaskId === uPrereq)!.boardTaskId;

    ac1.abort();
    await run1;

    // Simulate uncheckpointed crashes for BOTH inbound and outbound creates, followed by offline
    // Board `task.needs_changed` adding `bPrereqId` while Room still has `needs: []`!
    const bIn = board.createTask({ channel: "dev", text: "Inbound adopted task" });
    const uIn = await admin.mutation(api.tasks.create, {
      teamId,
      title: "Inbound adopted task",
      description: upsertBoardStatusFooter("", "http://board.test", "dev", bIn.id, "ready"),
    });
    board.setNeeds(bIn.id, [bPrereqId]);

    const uOut = await admin.mutation(api.tasks.create, {
      teamId,
      title: "Outbound adopted task",
    });
    const bOut = board.createTask({
      channel: "dev",
      text: "Outbound adopted task",
      id: uplinkTaskBoardClientId("http://board.test", "dev", undefined, uOut),
    });
    board.setNeeds(bOut.id, [bPrereqId]);

    // Run 2: restart from pre-crash state file
    const ac2 = new AbortController();
    let ready2 = false;
    const run2 = bridgeBoardAndRoom(hub.client, {
      boardUrl: "http://board.test",
      boardChannel: "dev",
      boardFetch: board.fetchImpl,
      uplinkChannelId: generalId,
      syncTasks: true,
      stateFile,
      watch: hub.watch,
      signal: ac2.signal,
      onReady: () => {
        ready2 = true;
      },
    });
    await waitUntil(() => ready2);
    ac2.abort();
    await run2;

    // Both adopted tasks received Board's offline dependency in Room without overwriting Board!
    const uInAfter = await admin.query(api.tasks.get, { teamId, taskId: uIn as never });
    const uOutAfter = await admin.query(api.tasks.get, { teamId, taskId: uOut as never });
    expect((uInAfter.needs ?? []).map((n) => n.taskId)).toEqual([uPrereq]);
    expect((uOutAfter.needs ?? []).map((n) => n.taskId)).toEqual([uPrereq]);
    expect(board.messages.find((m) => m.id === bIn.id)?.task?.needs).toEqual([bPrereqId]);
    expect(board.messages.find((m) => m.id === bOut.id)?.task?.needs).toEqual([bPrereqId]);
    expect(board.needsPostCalls).toEqual([]);
  });

  test("persists adopted-task needsReconcile marker across a crash between restore() and Board replay", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
      "work.manage",
    ]);
    const hub = createLiveWatchHub(t, key);
    const board = createFakeTaskBoard();
    const stateFile = await makeTempStateFile();

    // Run 1: map prerequisite task P1 and persist clean state file
    const ac1 = new AbortController();
    let ready1 = false;
    const synced1: BoardTaskSyncEvent[] = [];
    const run1 = bridgeBoardAndRoom(hub.client, {
      boardUrl: "http://board.test",
      boardChannel: "dev",
      boardFetch: board.fetchImpl,
      uplinkChannelId: generalId,
      syncTasks: true,
      stateFile,
      watch: hub.watch,
      signal: ac1.signal,
      onReady: () => {
        ready1 = true;
      },
      onTaskSync: (ev) => synced1.push(ev),
    });
    await waitUntil(() => ready1);

    const uPrereq = await admin.mutation(api.tasks.create, { teamId, title: "Prereq P2" });
    await hub.notify();
    await waitUntil(() => synced1.some((e) => e.uplinkTaskId === uPrereq));
    const bPrereqId = synced1.find((e) => e.uplinkTaskId === uPrereq)!.boardTaskId;

    ac1.abort();
    await run1;

    // Uncheckpointed inbound create + offline Board `task.needs_changed` adding `bPrereqId`
    const bIn = board.createTask({ channel: "dev", text: "Adopted then crashed before replay" });
    const uIn = await admin.mutation(api.tasks.create, {
      teamId,
      title: "Adopted then crashed before replay",
      description: upsertBoardStatusFooter("", "http://board.test", "dev", bIn.id, "ready"),
    });
    board.setNeeds(bIn.id, [bPrereqId]);

    // Run 2: abort immediately as soon as `/events` replay is requested (right after restore() adopted & checkpointed!)
    const ac2 = new AbortController();
    const crashBeforeReplayFetch: typeof fetch = async (input, init) => {
      const req = new Request(input, init);
      const url = new URL(req.url);
      if (req.method === "GET" && url.pathname === "/events") {
        ac2.abort();
        throw new DOMException("Aborted before replay", "AbortError");
      }
      return await board.fetchImpl(input, init);
    };
    await bridgeBoardAndRoom(hub.client, {
      boardUrl: "http://board.test",
      boardChannel: "dev",
      boardFetch: crashBeforeReplayFetch,
      uplinkChannelId: generalId,
      syncTasks: true,
      stateFile,
      watch: hub.watch,
      signal: ac2.signal,
    });

    // Intermediate checkpoint persisted the adopted mapping WITH `needsReconcile: true`!
    const midState = JSON.parse(await readFile(stateFile, "utf8")) as PersistedBoardSyncState;
    const midMapping = midState.tasks?.mappings.find((m) => m.boardTaskId === bIn.id);
    expect(midMapping?.needsReconcile).toBe(true);

    // Run 3: restart from that intermediate checkpoint -> replays `task.needs_changed`, updates Room, clears marker, zero Board overwrites!
    const ac3 = new AbortController();
    let ready3 = false;
    const run3 = bridgeBoardAndRoom(hub.client, {
      boardUrl: "http://board.test",
      boardChannel: "dev",
      boardFetch: board.fetchImpl,
      uplinkChannelId: generalId,
      syncTasks: true,
      stateFile,
      watch: hub.watch,
      signal: ac3.signal,
      onReady: () => {
        ready3 = true;
      },
    });
    await waitUntil(() => ready3);
    ac3.abort();
    await run3;

    const uInAfter = await admin.query(api.tasks.get, { teamId, taskId: uIn as never });
    expect((uInAfter.needs ?? []).map((n) => n.taskId)).toEqual([uPrereq]);
    expect(board.messages.find((m) => m.id === bIn.id)?.task?.needs).toEqual([bPrereqId]);
    expect(board.needsPostCalls).toEqual([]);

    const finalState = JSON.parse(await readFile(stateFile, "utf8")) as PersistedBoardSyncState;
    const finalMapping = finalState.tasks?.mappings.find((m) => m.boardTaskId === bIn.id);
    expect(finalMapping?.needsReconcile).toBeUndefined();
  });
});
