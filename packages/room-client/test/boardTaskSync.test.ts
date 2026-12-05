import { api } from "@uplink-room/backend/api";
import { describe, expect, test } from "vitest";
import { RoomApiError, RoomClient } from "../src/client.ts";
import {
  boardTaskIdempotencyKey,
  bridgeBoardAndRoom,
  type BoardSyncEvent,
  type BoardTaskSyncEvent,
} from "../src/boardSync.ts";
import { main } from "../src/cli.ts";
import { fetchTo, newBackend, newTeamWithAgent, SITE_URL } from "./support.ts";

/** Wire-accurate in-memory Vercel Board server supporting messages AND tasks (`POST /tasks`, `/tasks/:id/needs`, `GET /events`). */
function createFakeTaskBoard() {
  let msgSeq = 0;
  let evSeq = 0;
  type TaskState = {
    state: string;
    needs: string[];
    result?: string | null;
    reason?: string | null;
    blocked?: { kind?: string; reason?: string } | null;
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
  const events: Ev[] = [];
  const waiters: Array<() => void> = [];
  let failNextPostTasks = 0;
  let postTasksStatusOverride: number | null = null;
  let postTasksCalls = 0;
  let needsStatusOverride: number | null = null;
  let needsPostCalls = 0;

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
    body: { channel?: string; text: string; needs?: string[] },
    author = { name: "BoardUser", handle: "boarduser" },
  ) => {
    const needs = [...(body.needs ?? [])];
    const msg: Msg = {
      id: String(++msgSeq),
      channel: body.channel ?? "dev",
      text: body.text,
      re: null,
      replyTo: null,
      createdAt: new Date().toISOString(),
      author,
      task: { state: needs.length > 0 ? "waiting" : "ready", needs },
    };
    messages.push(msg);
    pushEvent("message.posted", msg, { id: msg.id }, author);
    pushEvent("task.created", msg, { id: msg.id, needs, by: author }, author);
    return msg;
  };

  const updateTaskNeeds = (id: string, needs: string[], actor = { name: "BoardUser", handle: "boarduser" }) => {
    const msg = messages.find((m) => m.id === id);
    if (!msg?.task) throw new Error(`Unknown task ${id}`);
    msg.task.needs = [...needs];
    pushEvent("task.needs_changed", msg, { id, needs }, actor);
    return msg;
  };

  const transitionTask = (
    id: string,
    type: string,
    state: string,
    extra: { result?: string; reason?: string; kind?: string } = {},
    actor = { name: "Worker", handle: "worker" },
  ) => {
    const msg = messages.find((m) => m.id === id);
    if (!msg?.task) throw new Error(`Unknown task ${id}`);
    msg.task.state = state;
    if (extra.result !== undefined) msg.task.result = extra.result;
    if (extra.reason !== undefined) msg.task.reason = extra.reason;
    if (type === "task.blocked") {
      msg.task.blocked = { ...(extra.kind ? { kind: extra.kind } : {}), ...(extra.reason ? { reason: extra.reason } : {}) };
    } else if (type === "task.unblocked") {
      msg.task.blocked = null;
    }
    pushEvent(type, msg, { id, ...extra, by: actor }, actor);
    return msg;
  };

  const fetchImpl: typeof fetch = async (input, init) => {
    const req = new Request(input, init);
    const url = new URL(req.url);

    if (req.method === "POST" && url.pathname === "/messages") {
      const body = (await req.json()) as { channel?: string; re?: string; text: string };
      const msg = postMessage(body, { name: "UplinkBridge", handle: "uplink-bridge" });
      return new Response(JSON.stringify({ message: msg }), {
        status: 201,
        headers: { "content-type": "application/json" },
      });
    }

    if (req.method === "POST" && url.pathname === "/tasks") {
      postTasksCalls++;
      if (postTasksStatusOverride !== null) {
        return new Response("bad_request", { status: postTasksStatusOverride });
      }
      if (failNextPostTasks > 0) {
        failNextPostTasks--;
        return new Response("temporary outage", { status: 503 });
      }
      const body = (await req.json()) as { channel?: string; text: string; needs?: string[] };
      const task = createTask(body, { name: "UplinkBridge", handle: "uplink-bridge" });
      return new Response(JSON.stringify({ task }), {
        status: 201,
        headers: { "content-type": "application/json" },
      });
    }

    const needsMatch = /^\/tasks\/([^/]+)\/needs$/.exec(url.pathname);
    if (req.method === "POST" && needsMatch) {
      needsPostCalls++;
      if (needsStatusOverride !== null) {
        return new Response("task_claimed", { status: needsStatusOverride });
      }
      const id = decodeURIComponent(needsMatch[1]!);
      const body = (await req.json()) as { needs: string[] };
      const task = updateTaskNeeds(id, body.needs ?? [], { name: "UplinkBridge", handle: "uplink-bridge" });
      return new Response(JSON.stringify({ task }), {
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
        events.filter(
          (e) =>
            (!channel || e.message?.channel === channel) &&
            (afterNum === null || Number(e.cursor) > afterNum),
        );

      if (afterNum === null && url.searchParams.get("last") === "1") {
        const cursor = events.length ? events[events.length - 1]!.cursor : "0";
        return new Response(JSON.stringify({ events: [], cursor }), {
          status: 200,
          headers: { "content-type": "application/json" },
        });
      }

      let found = matching();
      if (found.length === 0 && waitSec > 0) {
        await new Promise<void>((resolve) => {
          const timer = setTimeout(resolve, Math.min(waitSec * 1000, 150));
          const onWake = () => {
            clearTimeout(timer);
            resolve();
          };
          waiters.push(onWake);
          req.signal.addEventListener("abort", onWake, { once: true });
        });
        found = matching();
      }
      const cursor = found.length ? found[found.length - 1]!.cursor : (after ?? "0");
      return new Response(JSON.stringify({ events: found, cursor }), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    }

    return new Response("not found", { status: 404 });
  };

  return {
    fetchImpl,
    messages,
    events,
    createTask,
    updateTaskNeeds,
    transitionTask,
    setFailNextPostTasks: (n: number) => {
      failNextPostTasks = n;
    },
    setPostTasksStatusOverride: (status: number | null) => {
      postTasksStatusOverride = status;
    },
    getPostTasksCalls: () => postTasksCalls,
    setNeedsStatusOverride: (status: number | null) => {
      needsStatusOverride = status;
    },
    getNeedsPostCalls: () => needsPostCalls,
  };
}

/** Reactive RoomClient.watch test harness supporting `messages.list`, `messages.replies`, and `tasks.board`. */
function createReactiveWatch(client: RoomClient) {
  const subs = new Set<{ fn: string; args: Record<string, unknown>; onUpdate: (r: unknown) => void }>();
  const watch = (
    fn: string,
    args: Record<string, unknown>,
    onUpdate: (result: unknown) => void,
    _onError?: (err: RoomApiError) => void,
  ) => {
    const entry = { fn, args, onUpdate };
    subs.add(entry);
    void client.call(fn, args).then((r) => onUpdate(r));
    return () => {
      subs.delete(entry);
    };
  };
  const notifyAll = async () => {
    for (const sub of subs) {
      const res = await client.call(sub.fn, sub.args);
      sub.onUpdate(res);
    }
  };
  const pushStaleTasksSnapshot = (snapshot: unknown) => {
    for (const sub of subs) {
      if (sub.fn === "tasks.board") sub.onUpdate(snapshot);
    }
  };
  return { watch, notifyAll, pushStaleTasksSnapshot };
}

async function waitForCondition(pred: () => boolean, timeoutMs = 4_000): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (pred()) return;
    await new Promise((r) => setTimeout(r, 15));
  }
  throw new Error("Timed out waiting for condition");
}

describe("Vercel Board <-> Uplink Room bidirectional task sync", () => {
  test("boardTaskIdempotencyKey is bounded and scoped by board URL, channel, project, and task ID", () => {
    const a = boardTaskIdempotencyKey("https://a.example", "work", "proj_1", "42");
    const b = boardTaskIdempotencyKey("https://b.example", "work", "proj_1", "42");
    const c = boardTaskIdempotencyKey("https://a.example", "work", "proj_2", "42");
    const d = boardTaskIdempotencyKey("https://a.example", "work", undefined, "42");
    expect(a.length).toBeLessThanOrEqual(200);
    expect(new Set([a, b, c, d]).size).toBe(4);
  });

  test("syncs Board -> Room and Room -> Board DAG tasks (with needs + status transitions) with zero echo loops", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
      "work.manage",
    ]);
    const channelId = generalId;

    // Pre-existing Uplink Room task should be baselined and NOT mirrored to Board.
    await admin.mutation(api.tasks.create, { teamId, title: "Historical pre-bridge task" });

    const client = new RoomClient({ url: SITE_URL, key, fetch: fetchTo(t) });
    const board = createFakeTaskBoard();
    const reactive = createReactiveWatch(client);
    const ac = new AbortController();
    const syncedMsgs: BoardSyncEvent[] = [];
    const syncedTasks: BoardTaskSyncEvent[] = [];
    const errors: Error[] = [];
    let ready = false;

    const run = bridgeBoardAndRoom(client, {
      boardUrl: "http://board.local",
      boardChannel: "work",
      uplinkChannelId: channelId,
      syncTasks: true,
      waitSec: 1,
      signal: ac.signal,
      boardFetch: board.fetchImpl,
      watch: reactive.watch,
      onReady: () => {
        ready = true;
      },
      onSync: (ev) => syncedMsgs.push(ev),
      onTaskSync: (ev) => syncedTasks.push(ev),
      onError: (e) => errors.push(e),
    });

    await waitForCondition(() => ready);

    // 1. Board -> Room: create Task 1 and dependent Task 2 (needs: [Task 1])
    const bTask1 = board.createTask({ channel: "work", text: "Fix CVE-123\nPatch auth middleware" });
    await waitForCondition(() => syncedTasks.some((e) => e.boardTaskId === bTask1.id && e.action === "created"));
    const uTask1Id = syncedTasks.find((e) => e.boardTaskId === bTask1.id)!.uplinkTaskId;

    const bTask2 = board.createTask({ channel: "work", text: "Review CVE-123 fix", needs: [bTask1.id] });
    await waitForCondition(() => syncedTasks.some((e) => e.boardTaskId === bTask2.id && e.action === "created"));
    const uTask2Id = syncedTasks.find((e) => e.boardTaskId === bTask2.id)!.uplinkTaskId;

    // Verify Uplink Room task 2 has real DAG dependency on Uplink Room task 1
    const cardsAfterBoard = await admin.query(api.tasks.board, { teamId });
    const card2 = cardsAfterBoard.find((c) => c.taskId === uTask2Id)!;
    expect(card2.title).toBe("Review CVE-123 fix");
    expect(card2.needs?.map((n) => n.taskId)).toEqual([uTask1Id]);

    // 2. Board lifecycle transitions (claimed -> blocked -> completed) update Uplink Room task description cleanly
    board.transitionTask(bTask1.id, "task.claimed", "claimed");
    board.transitionTask(bTask1.id, "task.blocked", "blocked", {
      kind: "awaiting_approval",
      reason: "Approve prod rollout?",
    });
    board.transitionTask(bTask1.id, "task.completed", "completed", { result: "Merged PR #99" });
    await waitForCondition(
      () =>
        syncedTasks.filter((e) => e.boardTaskId === bTask1.id && e.action === "state_changed")
          .length >= 3,
    );

    const card1After = (await admin.query(api.tasks.board, { teamId })).find(
      (c) => c.taskId === uTask1Id,
    )!;
    expect(card1After.description).toContain("Board status: completed by Worker — Merged PR #99");
    // Footer replaced cleanly, not appended multiple times
    expect(card1After.description?.match(/Board status:/g)?.length).toBe(1);

    // 3. Room -> Board: create a 2-task DAG in Uplink Room (Task 3 -> Task 4)
    const uTask3 = await admin.mutation(api.tasks.create, {
      teamId,
      title: "Build release artifacts",
      description: "Run pnpm build",
    });
    const uTask4 = await admin.mutation(api.tasks.create, {
      teamId,
      title: "Publish release",
      needs: [uTask3],
    });
    await reactive.notifyAll();

    await waitForCondition(
      () =>
        syncedTasks.some((e) => e.uplinkTaskId === uTask3 && e.direction === "room_to_board") &&
        syncedTasks.some((e) => e.uplinkTaskId === uTask4 && e.direction === "room_to_board"),
    );

    const bTask3Id = syncedTasks.find((e) => e.uplinkTaskId === uTask3)!.boardTaskId;
    const bTask4Id = syncedTasks.find((e) => e.uplinkTaskId === uTask4)!.boardTaskId;
    const boardTask4 = board.messages.find((m) => m.id === bTask4Id)!;
    expect(boardTask4.text).toBe("Publish release");
    expect(boardTask4.task?.needs).toEqual([bTask3Id]);

    // 4. Updating `needs` in Uplink Room propagates POST /tasks/:id/needs to Board without reverse ping-pong!
    await admin.mutation(api.tasks.update, {
      teamId,
      taskId: uTask4,
      needs: [uTask3, uTask1Id as never],
    });
    await reactive.notifyAll();
    await waitForCondition(() =>
      syncedTasks.some(
        (e) =>
          e.uplinkTaskId === uTask4 &&
          e.direction === "room_to_board" &&
          e.action === "needs_changed",
      ),
    );
    expect(board.messages.find((m) => m.id === bTask4Id)!.task?.needs).toEqual([bTask3Id, bTask1.id]);

    // Settle for a beat to confirm ZERO echo loops (no duplicate tasks, no echoed messages for Room-originated tasks)
    await reactive.notifyAll();
    await new Promise((r) => setTimeout(r, 120));
    ac.abort();
    await run;

    expect(errors).toEqual([]);
    // Exactly 5 tasks in Uplink Room: 1 historical + 2 from Board + 2 created in Room
    const finalUplinkTasks = await admin.query(api.tasks.board, { teamId });
    expect(finalUplinkTasks).toHaveLength(5);
    // Exactly 4 tasks on Board: 2 created on Board + 2 synced from Room (historical task NOT mirrored!)
    expect(board.messages.filter((m) => m.task !== undefined)).toHaveLength(4);
    // Only the 2 Board-originated task root messages synced to Uplink Room channel (Room-originated tasks did NOT echo back!)
    expect(syncedMsgs.filter((m) => m.direction === "board_to_room")).toHaveLength(2);
    // No reverse `needs_changed` echo back to Room for uTask4
    expect(
      syncedTasks.filter(
        (e) =>
          e.uplinkTaskId === uTask4 &&
          e.direction === "board_to_room" &&
          e.action === "needs_changed",
      ),
    ).toHaveLength(0);
  });

  test("retries transient 503 on POST /tasks and stops retrying permanent 409 on POST /tasks/:id/needs", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
      "work.manage",
    ]);
    const client = new RoomClient({ url: SITE_URL, key, fetch: fetchTo(t) });
    const board = createFakeTaskBoard();
    const reactive = createReactiveWatch(client);
    const ac = new AbortController();
    const syncedTasks: BoardTaskSyncEvent[] = [];
    const errors: Error[] = [];
    let ready = false;

    const run = bridgeBoardAndRoom(client, {
      boardUrl: "http://board.local",
      boardChannel: "work",
      uplinkChannelId: generalId,
      syncTasks: true,
      waitSec: 1,
      signal: ac.signal,
      boardFetch: board.fetchImpl,
      watch: reactive.watch,
      onReady: () => {
        ready = true;
      },
      onTaskSync: (ev) => syncedTasks.push(ev),
      onError: (e) => errors.push(e),
    });

    await waitForCondition(() => ready);

    // Fail first POST /tasks with 503 on a 2-task DAG (t1 -> t2):
    // t2 MUST be deferred (not published without t1), and backoff retry MUST recover automatically WITHOUT another notifyAll()!
    board.setFailNextPostTasks(1);
    const t1 = await admin.mutation(api.tasks.create, { teamId, title: "Prerequisite task" });
    const t2 = await admin.mutation(api.tasks.create, {
      teamId,
      title: "Dependent task",
      needs: [t1],
    });
    await reactive.notifyAll();
    await waitForCondition(() => errors.some((e) => e.message.includes("HTTP 503")));
    // Dependent t2 was NOT prematurely published to Board without t1!
    expect(board.messages.filter((m) => m.task !== undefined)).toHaveLength(0);

    // Without any further Room mutations or manual notifyAll(), automatic retry creates t1 then t2 with needs: [boardT1]!
    await waitForCondition(
      () =>
        syncedTasks.some((e) => e.uplinkTaskId === t1 && e.action === "created") &&
        syncedTasks.some((e) => e.uplinkTaskId === t2 && e.action === "created"),
    );
    const boardT1 = syncedTasks.find((e) => e.uplinkTaskId === t1)!.boardTaskId;
    const boardT2 = syncedTasks.find((e) => e.uplinkTaskId === t2)!.boardTaskId;
    expect(board.messages.find((m) => m.id === boardT2)!.task?.needs).toEqual([boardT1]);

    // Permanent 409 on POST /tasks/:id/needs doesn't loop across snapshots
    const t3 = await admin.mutation(api.tasks.create, { teamId, title: "Target task" });
    await reactive.notifyAll();
    await waitForCondition(() => syncedTasks.some((e) => e.uplinkTaskId === t3));

    board.setNeedsStatusOverride(409);
    await admin.mutation(api.tasks.update, { teamId, taskId: t3, needs: [t1] });
    await reactive.notifyAll();
    await waitForCondition(() => errors.some((e) => e.message.includes("HTTP 409")));
    const callsAfterFirst409 = board.getNeedsPostCalls();
    expect(callsAfterFirst409).toBe(1);

    // Additional watch snapshots should NOT re-fire the permanently rejected 409 needs update
    await reactive.notifyAll();
    await reactive.notifyAll();
    await new Promise((r) => setTimeout(r, 80));
    expect(board.getNeedsPostCalls()).toBe(1);

    ac.abort();
    await run;
  });

  test("preserves user-edited Room descriptions on Board status updates and rejects stale snapshots after Board dependency edits", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
      "work.manage",
    ]);
    const client = new RoomClient({ url: SITE_URL, key, fetch: fetchTo(t) });
    const board = createFakeTaskBoard();
    const reactive = createReactiveWatch(client);
    const ac = new AbortController();
    const syncedTasks: BoardTaskSyncEvent[] = [];
    const errors: Error[] = [];
    let ready = false;

    const run = bridgeBoardAndRoom(client, {
      boardUrl: "http://board.local",
      boardChannel: "work",
      uplinkChannelId: generalId,
      syncTasks: true,
      waitSec: 1,
      signal: ac.signal,
      boardFetch: board.fetchImpl,
      watch: reactive.watch,
      onReady: () => {
        ready = true;
      },
      onTaskSync: (ev) => syncedTasks.push(ev),
      onError: (e) => errors.push(e),
    });

    await waitForCondition(() => ready);

    const bA = board.createTask({ channel: "work", text: "Task A\nInitial spec" });
    const bB = board.createTask({ channel: "work", text: "Task B\nIndependent initially" });
    await waitForCondition(
      () =>
        syncedTasks.some((e) => e.boardTaskId === bA.id && e.action === "created") &&
        syncedTasks.some((e) => e.boardTaskId === bB.id && e.action === "created"),
    );
    const uA = syncedTasks.find((e) => e.boardTaskId === bA.id)!.uplinkTaskId;
    const uB = syncedTasks.find((e) => e.boardTaskId === bB.id)!.uplinkTaskId;

    // 1. User edits Task A's description in Uplink Room -> subsequent Board lifecycle updates MUST preserve user notes!
    const beforeEdit = (await admin.query(api.tasks.board, { teamId })).find((c) => c.taskId === uA)!;
    await admin.mutation(api.tasks.update, {
      teamId,
      taskId: uA as never,
      description: `${beforeEdit.description}\n\nInvestigation note: root cause in parser.ts:42`,
    });
    board.transitionTask(bA.id, "task.claimed", "claimed");
    board.transitionTask(bA.id, "task.completed", "completed", {
      result: "Patched parser ($& and $1 preserved literally)",
    });
    await waitForCondition(() =>
      syncedTasks.some((e) => e.boardTaskId === bA.id && e.state === "completed"),
    );
    const afterStatus = (await admin.query(api.tasks.board, { teamId })).find((c) => c.taskId === uA)!;
    expect(afterStatus.description).toContain("Investigation note: root cause in parser.ts:42");
    expect(afterStatus.description).toContain(
      "Board status: completed by Worker — Patched parser ($& and $1 preserved literally)",
    );
    expect(afterStatus.description?.match(/Board status:/g)?.length).toBe(1);

    // 2. Capture stale Room tasks.board snapshot where Task B still has needs=[]
    const staleSnapshot = await client.call("tasks.board", { includeClosed: true });

    // Apply Board -> Room dependency edit: B now needs [A]
    board.updateTaskNeeds(bB.id, [bA.id]);
    await waitForCondition(() =>
      syncedTasks.some(
        (e) => e.boardTaskId === bB.id && e.direction === "board_to_room" && e.action === "needs_changed",
      ),
    );

    // Deliver the stale pre-write snapshot showing B with needs=[] -> MUST NOT undo Board's [A] dependency!
    reactive.pushStaleTasksSnapshot(staleSnapshot);
    await new Promise((r) => setTimeout(r, 120));

    expect(board.getNeedsPostCalls()).toBe(0);
    expect(board.messages.find((m) => m.id === bB.id)!.task?.needs).toEqual([bA.id]);
    const liveB = (await admin.query(api.tasks.board, { teamId })).find((c) => c.taskId === uB)!;
    expect(liveB.needs?.map((n) => n.taskId)).toEqual([uA]);
    expect(errors).toEqual([]);

    ac.abort();
    await run;
  });

  test("promotes unfinished historical prerequisites on demand and stops retrying permanent 400 POST /tasks rejections", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
      "work.manage",
    ]);
    // Unfinished historical task present BEFORE the bridge starts
    const historicalId = await admin.mutation(api.tasks.create, {
      teamId,
      title: "Historical unfinished prerequisite",
    });

    const client = new RoomClient({ url: SITE_URL, key, fetch: fetchTo(t) });
    const board = createFakeTaskBoard();
    const reactive = createReactiveWatch(client);
    const ac = new AbortController();
    const syncedTasks: BoardTaskSyncEvent[] = [];
    const errors: Error[] = [];
    let ready = false;

    const run = bridgeBoardAndRoom(client, {
      boardUrl: "http://board.local",
      boardChannel: "work",
      uplinkChannelId: generalId,
      syncTasks: true,
      waitSec: 1,
      signal: ac.signal,
      boardFetch: board.fetchImpl,
      watch: reactive.watch,
      onReady: () => {
        ready = true;
      },
      onTaskSync: (ev) => syncedTasks.push(ev),
      onError: (e) => errors.push(e),
    });

    await waitForCondition(() => ready);
    // Historical task is NOT synced on its own
    expect(board.messages.filter((m) => m.task !== undefined)).toHaveLength(0);

    // Creating a new task that depends on the unfinished historical task promotes the historical
    // prerequisite first so the dependent is published with its full DAG `needs`.
    const dependentId = await admin.mutation(api.tasks.create, {
      teamId,
      title: "Depends on historical",
      needs: [historicalId],
    });
    await reactive.notifyAll();
    await waitForCondition(
      () =>
        syncedTasks.some((e) => e.uplinkTaskId === historicalId && e.action === "created") &&
        syncedTasks.some((e) => e.uplinkTaskId === dependentId && e.action === "created"),
    );
    const boardHist = syncedTasks.find((e) => e.uplinkTaskId === historicalId)!.boardTaskId;
    const boardDep = syncedTasks.find((e) => e.uplinkTaskId === dependentId)!.boardTaskId;
    expect(board.messages.find((m) => m.id === boardDep)!.task?.needs).toEqual([boardHist]);

    // Permanent 400 on POST /tasks is reported once and NOT retried automatically
    const callsBefore = board.getPostTasksCalls();
    board.setPostTasksStatusOverride(400);
    await admin.mutation(api.tasks.create, { teamId, title: "Rejected by Board 400" });
    await reactive.notifyAll();
    await waitForCondition(() => errors.some((e) => e.message.includes("HTTP 400")));
    await new Promise((r) => setTimeout(r, 250));
    expect(board.getPostTasksCalls()).toBe(callsBefore + 1);

    ac.abort();
    await run;
  });

  test("CLI bridge-board rejects --project without --tasks", async () => {
    let stderr = "";
    const code = await main(
      [
        "bridge-board",
        "--board-url",
        "http://127.0.0.1:4100",
        "--board-channel",
        "work",
        "--channel",
        "ch_1",
        "--project",
        "proj_1",
      ],
      {
        env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: "uk_test" },
        stdout: () => {},
        stderr: (chunk: string) => {
          stderr += chunk;
        },
      },
    );
    expect(code).toBe(1);
    expect(stderr).toContain("--project requires --tasks");
  });
});
