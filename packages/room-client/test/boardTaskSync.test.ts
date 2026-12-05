import { api } from "@uplink-room/backend/api";
import { describe, expect, test } from "vitest";
import { RoomApiError, RoomClient } from "../src/client.ts";
import {
  boardTaskIdempotencyKey,
  bridgeBoardAndRoom,
  type BoardSyncEvent,
  type BoardTaskSyncEvent,
} from "../src/boardSync.ts";
import { extractBoardTaskLink, upsertBoardStatusFooter } from "../src/boardTaskSync.ts";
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
  const byClientId = new Map<string, Msg>();
  const events: Ev[] = [];
  const waiters: Array<() => void> = [];
  let failNextPostTasks = 0;
  let dropAfterCommitNextPostTasks = 0;
  let nextPostTasksStatus: number | null = null;
  let postTasksStatusOverride: number | null = null;
  let postTasksCalls = 0;
  let nextNeedsStatus: number | null = null;
  let needsStatusOverride: number | null = null;
  let needsPostCalls = 0;
  let nextPostMessageStatus: number | null = null;
  let postMessagesCalls = 0;
  const messageReadStatusOverrides = new Map<string, number>();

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
      postMessagesCalls++;
      if (nextPostMessageStatus !== null) {
        const status = nextPostMessageStatus;
        nextPostMessageStatus = null;
        return new Response("rate_limited", { status });
      }
      const body = (await req.json()) as { channel?: string; re?: string; text: string };
      const msg = postMessage(body, { name: "UplinkBridge", handle: "uplink-bridge" });
      return new Response(JSON.stringify({ message: msg }), {
        status: 201,
        headers: { "content-type": "application/json" },
      });
    }

    const getMsgMatch = /^\/messages\/([^/]+)$/.exec(url.pathname);
    if (req.method === "GET" && getMsgMatch) {
      const id = decodeURIComponent(getMsgMatch[1]!);
      const forcedStatus = messageReadStatusOverrides.get(id);
      if (forcedStatus !== undefined) {
        return new Response("error", { status: forcedStatus });
      }
      const msg = messages.find((m) => m.id === id);
      if (!msg) return new Response("message_not_found", { status: 404 });
      return new Response(
        JSON.stringify({ message: structuredClone(msg), replies: [], cursor: String(evSeq) }),
        {
          status: 200,
          headers: { "content-type": "application/json" },
        },
      );
    }

    const editMsgMatch = /^\/messages\/([^/]+)\/edit$/.exec(url.pathname);
    if (req.method === "POST" && editMsgMatch) {
      const id = decodeURIComponent(editMsgMatch[1]!);
      const msg = messages.find((m) => m.id === id);
      if (!msg) return new Response("message_not_found", { status: 404 });
      if (msg.author.handle !== "uplink-bridge") {
        return new Response(JSON.stringify({ error: "only the author can edit a message" }), {
          status: 403,
          headers: { "content-type": "application/json" },
        });
      }
      const body = (await req.json()) as { text: string };
      msg.text = body.text;
      pushEvent("message.edited", msg, { id: msg.id, text: body.text, by: msg.author }, msg.author);
      return new Response(JSON.stringify({ ok: true }), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    }

    const getPostMatch = /^\/posts\/([^/]+)$/.exec(url.pathname);
    if (req.method === "GET" && getPostMatch) {
      const clientId = decodeURIComponent(getPostMatch[1]!);
      const found = byClientId.get(clientId);
      if (!found) return new Response("post_not_found", { status: 404 });
      return new Response(JSON.stringify({ message: structuredClone(found) }), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    }

    if (req.method === "GET" && url.pathname === "/tasks") {
      const ch = url.searchParams.get("channel");
      const needFilter = url.searchParams.get("needs");
      const stateFilter = url.searchParams.get("state") ?? "open";
      const matched = messages.filter((m) => {
        if (!m.task) return false;
        if (ch && m.channel !== ch) return false;
        if (needFilter && !m.task.needs.includes(needFilter)) return false;
        if (stateFilter === "open") {
          return m.task.state !== "completed" && m.task.state !== "failed" && m.task.state !== "canceled";
        }
        if (stateFilter !== "all") return m.task.state === stateFilter;
        return true;
      });
      return new Response(
        JSON.stringify({
          tasks: matched.map((m) => ({ message: structuredClone(m), replies: 0, last: null })),
          cursor: String(evSeq),
        }),
        { status: 200, headers: { "content-type": "application/json" } },
      );
    }

    if (req.method === "POST" && url.pathname === "/tasks") {
      postTasksCalls++;
      if (postTasksStatusOverride !== null) {
        return new Response("bad_request", { status: postTasksStatusOverride });
      }
      if (nextPostTasksStatus !== null) {
        const status = nextPostTasksStatus;
        nextPostTasksStatus = null;
        return new Response("transient_status", { status });
      }
      if (failNextPostTasks > 0) {
        failNextPostTasks--;
        return new Response("temporary outage", { status: 503 });
      }
      const body = (await req.json()) as {
        channel?: string;
        text: string;
        needs?: string[];
        id?: string;
      };
      const task = createTask(body, { name: "UplinkBridge", handle: "uplink-bridge" });
      if (dropAfterCommitNextPostTasks > 0) {
        dropAfterCommitNextPostTasks--;
        throw new Error("socket hang up after commit");
      }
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
      if (nextNeedsStatus !== null) {
        const status = nextNeedsStatus;
        nextNeedsStatus = null;
        return new Response("rate_limited", { status });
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
    setDropAfterCommitNextPostTasks: (n: number) => {
      dropAfterCommitNextPostTasks = n;
    },
    setNextPostTasksStatus: (status: number | null) => {
      nextPostTasksStatus = status;
    },
    setPostTasksStatusOverride: (status: number | null) => {
      postTasksStatusOverride = status;
    },
    getPostTasksCalls: () => postTasksCalls,
    setNextNeedsStatus: (status: number | null) => {
      nextNeedsStatus = status;
    },
    setNeedsStatusOverride: (status: number | null) => {
      needsStatusOverride = status;
    },
    getNeedsPostCalls: () => needsPostCalls,
    setNextPostMessageStatus: (status: number | null) => {
      nextPostMessageStatus = status;
    },
    getPostMessagesCalls: () => postMessagesCalls,
    setMessageReadStatusOverride: (id: string, status: number | null) => {
      if (status === null) messageReadStatusOverrides.delete(id);
      else messageReadStatusOverrides.set(id, status);
    },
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
    // Completing bTask1 on Board releases uTask2's dependency in Uplink Room so Room's queue can start it!
    await waitForCondition(() =>
      syncedTasks.some(
        (e) =>
          e.uplinkTaskId === uTask2Id &&
          e.direction === "board_to_room" &&
          e.action === "needs_changed",
      ),
    );
    const card2After = (await admin.query(api.tasks.board, { teamId })).find(
      (c) => c.taskId === uTask2Id,
    )!;
    expect(card2After.needs ?? []).toEqual([]);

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
      needs: [uTask3, uTask2Id as never],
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
    expect(board.messages.find((m) => m.id === bTask4Id)!.task?.needs).toEqual([bTask3Id, bTask2.id]);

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
    const bC = board.createTask({ channel: "work", text: "Task C\nOpen prerequisite" });
    await waitForCondition(
      () =>
        syncedTasks.some((e) => e.boardTaskId === bA.id && e.action === "created") &&
        syncedTasks.some((e) => e.boardTaskId === bB.id && e.action === "created") &&
        syncedTasks.some((e) => e.boardTaskId === bC.id && e.action === "created"),
    );
    const uA = syncedTasks.find((e) => e.boardTaskId === bA.id)!.uplinkTaskId;
    const uB = syncedTasks.find((e) => e.boardTaskId === bB.id)!.uplinkTaskId;
    const uC = syncedTasks.find((e) => e.boardTaskId === bC.id)!.uplinkTaskId;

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

    // Apply Board -> Room dependency edit: B now needs open task [C]
    board.updateTaskNeeds(bB.id, [bC.id]);
    await waitForCondition(() =>
      syncedTasks.some(
        (e) => e.boardTaskId === bB.id && e.direction === "board_to_room" && e.action === "needs_changed",
      ),
    );

    // Deliver the stale pre-write snapshot showing B with needs=[] -> MUST NOT undo Board's [C] dependency!
    reactive.pushStaleTasksSnapshot(staleSnapshot);
    await new Promise((r) => setTimeout(r, 120));

    expect(board.getNeedsPostCalls()).toBe(0);
    expect(board.messages.find((m) => m.id === bB.id)!.task?.needs).toEqual([bC.id]);
    const liveB = (await admin.query(api.tasks.board, { teamId })).find((c) => c.taskId === uB)!;
    expect(liveB.needs?.map((n) => n.taskId)).toEqual([uC]);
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

  test("imports unfinished pre-bridge Board prerequisites on demand (transitively) and refuses weakened DAGs on 404", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
      "work.manage",
    ]);
    const client = new RoomClient({ url: SITE_URL, key, fetch: fetchTo(t) });
    const board = createFakeTaskBoard();

    // Historical Board tasks created BEFORE bridge startup:
    // bHistRoot (ready) -> bHistMid (waiting on bHistRoot), plus bHistDone (completed) and bHistLate (ready).
    const bHistRoot = board.createTask({ channel: "work", text: "Historical root prerequisite" });
    const bHistMid = board.createTask({
      channel: "work",
      text: "Historical mid prerequisite",
      needs: [bHistRoot.id],
    });
    const bHistDone = board.createTask({
      channel: "work",
      text: "Historical already completed",
      state: "completed",
    });
    const bHistLate = board.createTask({ channel: "work", text: "Historical late prerequisite" });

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
    // Startup skips historical Board tasks eagerly.
    expect(await admin.query(api.tasks.board, { teamId })).toHaveLength(0);

    // New Board task depends on unfinished historical mid (which needs historical root) + completed historical done.
    const bDep = board.createTask({
      channel: "work",
      text: "New Board dependent",
      needs: [bHistMid.id, bHistDone.id],
    });
    await waitForCondition(() =>
      syncedTasks.some((e) => e.boardTaskId === bDep.id && e.action === "created"),
    );

    const roomBoard = await admin.query(api.tasks.board, { teamId });
    // Exactly 3 tasks imported: bHistRoot, bHistMid, bDep (bHistDone was already completed and skipped!)
    expect(roomBoard).toHaveLength(3);
    const uHistRoot = syncedTasks.find((e) => e.boardTaskId === bHistRoot.id)!.uplinkTaskId;
    const uHistMid = syncedTasks.find((e) => e.boardTaskId === bHistMid.id)!.uplinkTaskId;
    const uDep = syncedTasks.find((e) => e.boardTaskId === bDep.id)!.uplinkTaskId;
    expect(roomBoard.find((c) => c.taskId === uHistMid)!.needs?.map((n) => n.taskId)).toEqual([
      uHistRoot,
    ]);
    expect(roomBoard.find((c) => c.taskId === uDep)!.needs?.map((n) => n.taskId)).toEqual([
      uHistMid,
    ]);

    // `task.needs_changed` adding another unfinished historical Board prerequisite imports it too!
    board.updateTaskNeeds(bDep.id, [bHistMid.id, bHistLate.id]);
    await waitForCondition(() =>
      syncedTasks.some(
        (e) =>
          e.boardTaskId === bDep.id &&
          e.direction === "board_to_room" &&
          e.action === "needs_changed",
      ),
    );
    const uHistLate = syncedTasks.find((e) => e.boardTaskId === bHistLate.id)!.uplinkTaskId;
    const updatedDep = (await admin.query(api.tasks.board, { teamId })).find(
      (c) => c.taskId === uDep,
    )!;
    expect(updatedDep.needs?.map((n) => n.taskId)).toEqual([uHistMid, uHistLate]);
    expect(errors).toEqual([]);

    // Unreadable/404 prerequisite: dependent is NOT imported with a weakened (empty) DAG!
    board.setMessageReadStatusOverride("9999", 404);
    const bBlocked = board.createTask({
      channel: "work",
      text: "Depends on unreadable prerequisite",
      needs: ["9999"],
    });
    await waitForCondition(() => errors.some((e) => e.message.includes("HTTP 404")));
    await new Promise((r) => setTimeout(r, 80));
    expect(syncedTasks.some((e) => e.boardTaskId === bBlocked.id)).toBe(false);
    expect(await admin.query(api.tasks.board, { teamId })).toHaveLength(4);

    ac.abort();
    await run;
  });

  test("reconciles ambiguous POST /tasks connection drops via GET /posts/:id without duplicating tasks or echoing messages", async () => {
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
    const syncedMsgs: BoardSyncEvent[] = [];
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
      onSync: (ev) => syncedMsgs.push(ev),
      onTaskSync: (ev) => syncedTasks.push(ev),
      onError: (e) => errors.push(e),
    });

    await waitForCondition(() => ready);

    // Board commits the POST /tasks (and emits message.posted + task.created), then drops the socket!
    board.setDropAfterCommitNextPostTasks(1);
    const uAmbiguous = await admin.mutation(api.tasks.create, {
      teamId,
      title: "Ambiguous commit task",
    });
    const uChild = await admin.mutation(api.tasks.create, {
      teamId,
      title: "Child waiting on ambiguous task",
      needs: [uAmbiguous],
    });
    await reactive.notifyAll();

    // Both tasks must reconcile cleanly: uAmbiguous bound via GET /posts/:id, uChild published with needs: [bAmbiguous]!
    await waitForCondition(
      () =>
        syncedTasks.some((e) => e.uplinkTaskId === uAmbiguous && e.action === "created") &&
        syncedTasks.some((e) => e.uplinkTaskId === uChild && e.action === "created"),
    );
    await new Promise((r) => setTimeout(r, 120));

    const bAmbiguous = syncedTasks.find((e) => e.uplinkTaskId === uAmbiguous)!.boardTaskId;
    const bChild = syncedTasks.find((e) => e.uplinkTaskId === uChild)!.boardTaskId;
    expect(board.messages.filter((m) => m.task !== undefined)).toHaveLength(2);
    expect(board.messages.find((m) => m.id === bChild)!.task?.needs).toEqual([bAmbiguous]);
    // No reverse-import duplicate Room task and no echoed channel message!
    expect(await admin.query(api.tasks.board, { teamId })).toHaveLength(2);
    expect(syncedMsgs.filter((m) => m.direction === "board_to_room")).toHaveLength(0);
    // POST /tasks was only called twice total (1 dropped-after-commit for uAmbiguous + 1 for uChild; reconciled via GET /posts/:id!)
    expect(board.getPostTasksCalls()).toBe(2);
    expect(errors.some((e) => e.message.includes("socket hang up after commit"))).toBe(true);

    ac.abort();
    await run;
  });

  test("excludes satisfied Room prerequisites from Board needs and refreshes existing Board dependents when prerequisites close", async () => {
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

    const uPre = await admin.mutation(api.tasks.create, { teamId, title: "Room prerequisite" });
    const uExistingDep = await admin.mutation(api.tasks.create, {
      teamId,
      title: "Existing dependent",
      needs: [uPre],
    });
    await reactive.notifyAll();
    await waitForCondition(
      () =>
        syncedTasks.some((e) => e.uplinkTaskId === uPre && e.action === "created") &&
        syncedTasks.some((e) => e.uplinkTaskId === uExistingDep && e.action === "created"),
    );
    const bPre = syncedTasks.find((e) => e.uplinkTaskId === uPre)!.boardTaskId;
    const bExistingDep = syncedTasks.find((e) => e.uplinkTaskId === uExistingDep)!.boardTaskId;
    expect(board.messages.find((m) => m.id === bExistingDep)!.task?.needs).toEqual([bPre]);

    // Close uPre in Uplink Room while bPre stays open on Board.
    await t.run(async (ctx) => {
      await ctx.db.patch(uPre, { closedAt: Date.now() });
    });
    await reactive.notifyAll();

    // 1. bPre receives the closed status reply AND bExistingDep automatically drops satisfied [bPre] from Board needs!
    await waitForCondition(
      () =>
        syncedTasks.some((e) => e.uplinkTaskId === uPre && e.state === "closed") &&
        syncedTasks.some(
          (e) =>
            e.uplinkTaskId === uExistingDep &&
            e.direction === "room_to_board" &&
            e.action === "needs_changed",
        ),
    );
    expect(board.messages.find((m) => m.id === bExistingDep)!.task?.needs).toEqual([]);

    // 2. A brand-new dependent created after uPre closed is published to Board with empty needs (ready immediately)!
    const uNewDep = await admin.mutation(api.tasks.create, {
      teamId,
      title: "New dependent after close",
      needs: [uPre],
    });
    await reactive.notifyAll();
    await waitForCondition(() =>
      syncedTasks.some((e) => e.uplinkTaskId === uNewDep && e.action === "created"),
    );
    const bNewDep = syncedTasks.find((e) => e.uplinkTaskId === uNewDep)!.boardTaskId;
    expect(board.messages.find((m) => m.id === bNewDep)!.task?.needs).toEqual([]);
    expect(errors).toEqual([]);

    ac.abort();
    await run;
  });

  test("retries HTTP 429 rate-limited writes with backoff across task create, needs update, and status reply", async () => {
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

    // 1. HTTP 429 on POST /tasks retries automatically and still publishes dependent uRate2 after uRate1 lands!
    board.setNextPostTasksStatus(429);
    const uRate1 = await admin.mutation(api.tasks.create, { teamId, title: "Rate limited task 1" });
    const uRate2 = await admin.mutation(api.tasks.create, {
      teamId,
      title: "Rate limited dependent 2",
      needs: [uRate1],
    });
    await reactive.notifyAll();
    await waitForCondition(
      () =>
        syncedTasks.some((e) => e.uplinkTaskId === uRate1 && e.action === "created") &&
        syncedTasks.some((e) => e.uplinkTaskId === uRate2 && e.action === "created"),
    );
    const bRate1 = syncedTasks.find((e) => e.uplinkTaskId === uRate1)!.boardTaskId;
    const bRate2 = syncedTasks.find((e) => e.uplinkTaskId === uRate2)!.boardTaskId;
    expect(board.messages.find((m) => m.id === bRate2)!.task?.needs).toEqual([bRate1]);

    // 2. HTTP 429 on POST /tasks/:id/needs retries automatically without another notifyAll()!
    board.setNextNeedsStatus(429);
    await admin.mutation(api.tasks.update, { teamId, taskId: uRate2, needs: null });
    await reactive.notifyAll();
    await waitForCondition(() =>
      syncedTasks.some(
        (e) =>
          e.uplinkTaskId === uRate2 &&
          e.direction === "room_to_board" &&
          e.action === "needs_changed",
      ),
    );
    expect(board.messages.find((m) => m.id === bRate2)!.task?.needs).toEqual([]);

    // 3. HTTP 429 on POST /messages (status reply) retries automatically without another notifyAll()!
    board.setNextPostMessageStatus(429);
    await t.run(async (ctx) => {
      await ctx.db.patch(uRate1, { closedAt: Date.now() });
    });
    await reactive.notifyAll();
    await waitForCondition(() =>
      syncedTasks.some((e) => e.uplinkTaskId === uRate1 && e.state === "closed"),
    );
    expect(errors.filter((e) => e.message.includes("HTTP 429")).length).toBe(3);

    ac.abort();
    await run;
  });

  test("releases Room dependents when a Board prerequisite completes and omits completed Board prerequisites on new dependents", async () => {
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

    const bA = board.createTask({ channel: "work", text: "Board Prerequisite A" });
    const bB = board.createTask({ channel: "work", text: "Board Dependent B", needs: [bA.id] });
    await waitForCondition(
      () =>
        syncedTasks.some((e) => e.boardTaskId === bA.id && e.action === "created") &&
        syncedTasks.some((e) => e.boardTaskId === bB.id && e.action === "created"),
    );
    const uA = syncedTasks.find((e) => e.boardTaskId === bA.id)!.uplinkTaskId;
    const uB = syncedTasks.find((e) => e.boardTaskId === bB.id)!.uplinkTaskId;
    expect(
      (await admin.query(api.tasks.board, { teamId })).find((c) => c.taskId === uB)!.needs?.map(
        (n) => n.taskId,
      ),
    ).toEqual([uA]);

    // Complete A on Board -> Room dependent B MUST have A removed from its needs so Room can run B!
    board.transitionTask(bA.id, "task.completed", "completed", { result: "Done on Board" });
    await waitForCondition(() =>
      syncedTasks.some(
        (e) =>
          e.uplinkTaskId === uB &&
          e.direction === "board_to_room" &&
          e.action === "needs_changed",
      ),
    );
    await reactive.notifyAll();
    expect(
      (await admin.query(api.tasks.board, { teamId })).find((c) => c.taskId === uB)!.needs ?? [],
    ).toEqual([]);
    // Zero unnecessary POST /tasks/:id/needs echo back to Board!
    expect(board.getNeedsPostCalls()).toBe(0);

    // New Board task C created depending on already-completed A MUST be created in Room with empty needs!
    const bC = board.createTask({
      channel: "work",
      text: "New dependent on completed A",
      needs: [bA.id],
    });
    await waitForCondition(() =>
      syncedTasks.some((e) => e.boardTaskId === bC.id && e.action === "created"),
    );
    const uC = syncedTasks.find((e) => e.boardTaskId === bC.id)!.uplinkTaskId;
    expect(
      (await admin.query(api.tasks.board, { teamId })).find((c) => c.taskId === uC)!.needs ?? [],
    ).toEqual([]);
    expect(errors).toEqual([]);

    ac.abort();
    await run;
  });

  test("restores existing Board and Room task mappings across bridge restarts without duplicating prerequisites", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
      "work.manage",
    ]);
    const client = new RoomClient({ url: SITE_URL, key, fetch: fetchTo(t) });
    const board = createFakeTaskBoard();

    // --- Run 1: import Board task bOrig and push Room task uOrig ---
    const reactive1 = createReactiveWatch(client);
    const ac1 = new AbortController();
    const synced1: BoardTaskSyncEvent[] = [];
    let ready1 = false;
    const run1 = bridgeBoardAndRoom(client, {
      boardUrl: "http://board.local",
      boardChannel: "work",
      uplinkChannelId: generalId,
      syncTasks: true,
      waitSec: 1,
      signal: ac1.signal,
      boardFetch: board.fetchImpl,
      watch: reactive1.watch,
      onReady: () => {
        ready1 = true;
      },
      onTaskSync: (ev) => synced1.push(ev),
    });
    await waitForCondition(() => ready1);

    const bOrig = board.createTask({ channel: "work", text: "Original Board task" });
    const uOrig = await admin.mutation(api.tasks.create, { teamId, title: "Original Room task" });
    await reactive1.notifyAll();
    await waitForCondition(
      () =>
        synced1.some((e) => e.boardTaskId === bOrig.id && e.action === "created") &&
        synced1.some((e) => e.uplinkTaskId === uOrig && e.action === "created"),
    );
    const uFromBoard = synced1.find((e) => e.boardTaskId === bOrig.id)!.uplinkTaskId;
    const bFromRoom = synced1.find((e) => e.uplinkTaskId === uOrig)!.boardTaskId;
    ac1.abort();
    await run1;

    const boardCountAfterRun1 = board.messages.filter((m) => m.task !== undefined).length;
    expect(boardCountAfterRun1).toBe(2);

    // --- Run 2 (bridge restart!): verify BOTH immediate Board -> Room lifecycle sync on Room-origin
    // task uOrig (with ZERO Room mutations!) AND reuse of original Board IDs for new dependents ---
    const reactive2 = createReactiveWatch(client);
    const ac2 = new AbortController();
    const synced2: BoardTaskSyncEvent[] = [];
    const errors2: Error[] = [];
    let ready2 = false;
    const run2 = bridgeBoardAndRoom(client, {
      boardUrl: "http://board.local",
      boardChannel: "work",
      uplinkChannelId: generalId,
      syncTasks: true,
      waitSec: 1,
      signal: ac2.signal,
      boardFetch: board.fetchImpl,
      watch: reactive2.watch,
      onReady: () => {
        ready2 = true;
      },
      onTaskSync: (ev) => synced2.push(ev),
      onError: (e) => errors2.push(e),
    });
    await waitForCondition(() => ready2);

    // Without ANY Room update after restart, claiming Room-origin task bFromRoom on Board MUST sync to uOrig!
    board.transitionTask(bFromRoom, "task.claimed", "claimed");
    await waitForCondition(() =>
      synced2.some(
        (e) => e.boardTaskId === bFromRoom && e.uplinkTaskId === uOrig && e.state === "claimed",
      ),
    );
    const uOrigAfterRestartClaim = (await admin.query(api.tasks.board, { teamId })).find(
      (c) => c.taskId === uOrig,
    )!;
    expect(uOrigAfterRestartClaim.description).toContain("Board status: claimed by Worker");

    const uAfterRestart = await admin.mutation(api.tasks.create, {
      teamId,
      title: "Dependent created after restart",
      needs: [uFromBoard as never, uOrig],
    });
    await reactive2.notifyAll();
    await waitForCondition(() =>
      synced2.some((e) => e.uplinkTaskId === uAfterRestart && e.action === "created"),
    );
    const bAfterRestart = synced2.find((e) => e.uplinkTaskId === uAfterRestart)!.boardTaskId;

    // Must point to the ORIGINAL Board task IDs with ZERO duplicate prerequisites created on Board!
    expect(board.messages.find((m) => m.id === bAfterRestart)!.task?.needs?.sort()).toEqual(
      [bOrig.id, bFromRoom].sort(),
    );
    expect(board.messages.filter((m) => m.task !== undefined)).toHaveLength(3);
    expect(errors2).toEqual([]);

    ac2.abort();
    await run2;
  });

  test("clears completed cache and reconciles dependencies when a completed Board task reopens", async () => {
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

    const bA = board.createTask({ channel: "work", text: "Reopenable Prerequisite A" });
    const bB = board.createTask({ channel: "work", text: "Dependent B", needs: [bA.id] });
    await waitForCondition(
      () =>
        syncedTasks.some((e) => e.boardTaskId === bA.id && e.action === "created") &&
        syncedTasks.some((e) => e.boardTaskId === bB.id && e.action === "created"),
    );
    const uA = syncedTasks.find((e) => e.boardTaskId === bA.id)!.uplinkTaskId;
    const uB = syncedTasks.find((e) => e.boardTaskId === bB.id)!.uplinkTaskId;

    // Complete A -> releases uB in Room
    board.transitionTask(bA.id, "task.completed", "completed", { result: "Initial pass" });
    await waitForCondition(() =>
      syncedTasks.some((e) => e.uplinkTaskId === uB && e.action === "needs_changed"),
    );
    expect(
      (await admin.query(api.tasks.board, { teamId })).find((c) => c.taskId === uB)!.needs ?? [],
    ).toEqual([]);

    // Reopen A on Board -> clears completed cache and restores uA in uB's Room needs!
    board.transitionTask(bA.id, "task.reopened", "ready");
    await waitForCondition(
      () =>
        syncedTasks.filter((e) => e.uplinkTaskId === uB && e.action === "needs_changed").length >= 2,
    );
    expect(
      (await admin.query(api.tasks.board, { teamId })).find((c) => c.taskId === uB)!.needs?.map(
        (n) => n.taskId,
      ),
    ).toEqual([uA]);

    // New Board task C depending on reopened A MUST keep needs: [uA] in Room!
    const bC = board.createTask({ channel: "work", text: "Board dependent after reopen", needs: [bA.id] });
    await waitForCondition(() =>
      syncedTasks.some((e) => e.boardTaskId === bC.id && e.action === "created"),
    );
    const uC = syncedTasks.find((e) => e.boardTaskId === bC.id)!.uplinkTaskId;
    expect(
      (await admin.query(api.tasks.board, { teamId })).find((c) => c.taskId === uC)!.needs?.map(
        (n) => n.taskId,
      ),
    ).toEqual([uA]);

    // New Room task D depending on reopened uA MUST publish with needs: [bA] on Board!
    const uD = await admin.mutation(api.tasks.create, {
      teamId,
      title: "Room dependent after reopen",
      needs: [uA as never],
    });
    await reactive.notifyAll();
    await waitForCondition(() =>
      syncedTasks.some((e) => e.uplinkTaskId === uD && e.action === "created"),
    );
    const bD = syncedTasks.find((e) => e.uplinkTaskId === uD)!.boardTaskId;
    expect(board.messages.find((m) => m.id === bD)!.task?.needs).toEqual([bA.id]);
    expect(errors).toEqual([]);

    ac.abort();
    await run;
  });

  test("suppresses Room watch echoes when an inbound Board -> Room tasks.create commits before its HTTP response drops", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
      "work.manage",
    ]);
    const baseFetch = fetchTo(t);
    let dropNextCreateResponse = true;
    const reactiveRef: { notify?: () => Promise<void> } = {};
    const flakyRoomFetch: typeof fetch = async (input, init) => {
      const req = new Request(input, init);
      let callFn: string | undefined;
      if (req.method === "POST") {
        try {
          callFn = (JSON.parse(await req.clone().text()) as { fn?: string }).fn;
        } catch {}
      }
      const res = await baseFetch(req);
      if (dropNextCreateResponse && callFn === "tasks.create") {
        dropNextCreateResponse = false;
        // Room already committed `tasks.create`; deliver the watch update BEFORE throwing!
        void reactiveRef.notify?.();
        throw new Error("room response dropped after tasks.create commit");
      }
      return res;
    };

    const client = new RoomClient({ url: SITE_URL, key, fetch: flakyRoomFetch });
    const board = createFakeTaskBoard();
    const reactive = createReactiveWatch(client);
    reactiveRef.notify = reactive.notifyAll;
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

    const bInbound = board.createTask({ channel: "work", text: "Inbound task with dropped Room response" });
    await waitForCondition(() =>
      syncedTasks.some((e) => e.boardTaskId === bInbound.id && e.direction === "board_to_room"),
    );
    await reactive.notifyAll();
    await new Promise((r) => setTimeout(r, 150));

    // Must reconcile the committed Room task WITHOUT echoing it back as a second Board task!
    expect(dropNextCreateResponse).toBe(false);
    expect(board.messages.filter((m) => m.task !== undefined)).toHaveLength(1);
    expect(board.getPostTasksCalls()).toBe(0);
    expect(await admin.query(api.tasks.board, { teamId })).toHaveLength(1);

    ac.abort();
    await run;
  });

  test("reconciles apparent cycles from stale Board event dependencies against live Board DAG state", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
      "work.manage",
    ]);
    const client = new RoomClient({ url: SITE_URL, key, fetch: fetchTo(t) });
    const board = createFakeTaskBoard();

    // Historical Board task A exists BEFORE the bridge starts.
    const bA = board.createTask({ channel: "work", text: "Historical Task A" });

    const reactive = createReactiveWatch(client);
    const ac = new AbortController();
    const syncedTasks: BoardTaskSyncEvent[] = [];
    const errors: Error[] = [];
    let ready = false;

    // Pause /events delivery until all 3 reversal mutations have landed on Board (simulating event backlog)
    let releaseEvents!: () => void;
    const eventsGate = new Promise<void>((r) => {
      releaseEvents = r;
    });
    let initialCursorServed = false;
    const gatedFetch: typeof fetch = async (input, init) => {
      const url = new URL(input instanceof Request ? input.url : String(input));
      if (url.pathname === "/events") {
        if (!initialCursorServed) {
          initialCursorServed = true;
          return board.fetchImpl(input, init);
        }
        await eventsGate;
      }
      return board.fetchImpl(input, init);
    };

    const run = bridgeBoardAndRoom(client, {
      boardUrl: "http://board.local",
      boardChannel: "work",
      uplinkChannelId: generalId,
      syncTasks: true,
      waitSec: 1,
      signal: ac.signal,
      boardFetch: gatedFetch,
      watch: reactive.watch,
      onReady: () => {
        ready = true;
      },
      onTaskSync: (ev) => syncedTasks.push(ev),
      onError: (e) => errors.push(e),
    });

    await waitForCondition(() => ready);

    // Dependency reversal before bridge reads `/events`:
    // 1) Create B needing historical A, 2) clear B's needs, 3) set A to need B (final valid DAG: A -> B).
    const bB = board.createTask({ channel: "work", text: "Task B", needs: [bA.id] });
    board.updateTaskNeeds(bB.id, []);
    board.updateTaskNeeds(bA.id, [bB.id]);
    releaseEvents();

    await waitForCondition(
      () =>
        syncedTasks.some((e) => e.boardTaskId === bB.id && e.action === "created") &&
        syncedTasks.some((e) => e.boardTaskId === bA.id && e.action === "created"),
    );

    const roomBoard = await admin.query(api.tasks.board, { teamId });
    expect(roomBoard).toHaveLength(2);
    const uA = syncedTasks.find((e) => e.boardTaskId === bA.id)!.uplinkTaskId;
    const uB = syncedTasks.find((e) => e.boardTaskId === bB.id)!.uplinkTaskId;
    expect(roomBoard.find((c) => c.taskId === uB)!.needs ?? []).toEqual([]);
    expect(roomBoard.find((c) => c.taskId === uA)!.needs?.map((n) => n.taskId)).toEqual([uB]);
    expect(errors).toEqual([]);

    ac.abort();
    await run;
  });

  test("preserves unsynced Room dependency edits when a Board prerequisite completes", async () => {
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

    const bA = board.createTask({ channel: "work", text: "Prereq A" });
    const bC = board.createTask({ channel: "work", text: "Prereq C" });
    const bB = board.createTask({ channel: "work", text: "Dependent B", needs: [bA.id] });
    await waitForCondition(
      () =>
        syncedTasks.some((e) => e.boardTaskId === bA.id && e.action === "created") &&
        syncedTasks.some((e) => e.boardTaskId === bC.id && e.action === "created") &&
        syncedTasks.some((e) => e.boardTaskId === bB.id && e.action === "created"),
    );
    const uA = syncedTasks.find((e) => e.boardTaskId === bA.id)!.uplinkTaskId;
    const uC = syncedTasks.find((e) => e.boardTaskId === bC.id)!.uplinkTaskId;
    const uB = syncedTasks.find((e) => e.boardTaskId === bB.id)!.uplinkTaskId;

    // Room adds prerequisite C to B right before Board completes A — before the watch callback runs!
    await admin.mutation(api.tasks.update, {
      teamId,
      taskId: uB as never,
      needs: [uA as never, uC as never],
    });
    board.transitionTask(bA.id, "task.completed", "completed", { result: "A done" });

    await waitForCondition(() =>
      syncedTasks.some(
        (e) =>
          e.uplinkTaskId === uB &&
          e.direction === "room_to_board" &&
          e.action === "needs_changed",
      ),
    );
    await reactive.notifyAll();

    // Room removed satisfied uA while keeping uC, AND Board learned about [bC] so B won't run early!
    expect(
      (await admin.query(api.tasks.board, { teamId })).find((c) => c.taskId === uB)!.needs?.map(
        (n) => n.taskId,
      ),
    ).toEqual([uC]);
    expect(board.messages.find((m) => m.id === bB.id)!.task?.needs).toEqual([bC.id]);
    expect(errors).toEqual([]);

    ac.abort();
    await run;
  });

  test("reuses identical tasks.create arguments when retrying an ambiguous prerequisite import whose Board state changed", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
      "work.manage",
    ]);
    const board = createFakeTaskBoard();
    const bA = board.createTask({ channel: "work", text: "Historical prerequisite A" });

    const baseFetch = fetchTo(t);
    let dropFirstCreate = true;
    const flakyFetch: typeof fetch = async (input, init) => {
      const req = new Request(input, init);
      let callFn: string | undefined;
      if (req.method === "POST") {
        try {
          callFn = (JSON.parse(await req.clone().text()) as { fn?: string }).fn;
        } catch {}
      }
      const res = await baseFetch(req);
      if (dropFirstCreate && callFn === "tasks.create") {
        dropFirstCreate = false;
        // Simulate A being claimed on Board right after tasks.create committed on Room,
        // before the dropped response is retried (and before Room watch restores the mapping).
        board.transitionTask(bA.id, "task.claimed", "claimed");
        throw new Error("room response dropped after prerequisite commit");
      }
      return res;
    };

    const client = new RoomClient({ url: SITE_URL, key, fetch: flakyFetch });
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

    const bB = board.createTask({
      channel: "work",
      text: "Dependent B requiring historical A",
      needs: [bA.id],
    });

    // Retry must replay identical tasks.create args for A (no `conflict` error!) and import B!
    await waitForCondition(
      () =>
        syncedTasks.some((e) => e.boardTaskId === bA.id && e.action === "created") &&
        syncedTasks.some((e) => e.boardTaskId === bB.id && e.action === "created"),
    );

    const roomBoard = await admin.query(api.tasks.board, { teamId });
    expect(dropFirstCreate).toBe(false);
    expect(roomBoard).toHaveLength(2);
    const uA = syncedTasks.find((e) => e.boardTaskId === bA.id)!.uplinkTaskId;
    const uB = syncedTasks.find((e) => e.boardTaskId === bB.id)!.uplinkTaskId;
    expect(roomBoard.find((c) => c.taskId === uB)!.needs?.map((n) => n.taskId)).toEqual([uA]);
    expect(roomBoard.find((c) => c.taskId === uA)!.description).toContain("Board status: claimed");
    expect(errors.some((e) => e.message.includes("conflict"))).toBe(false);

    ac.abort();
    await run;
  });

  test("preserves provenance marker and user text when importing Board tasks containing status-like lines", async () => {
    const formatted = upsertBoardStatusFooter(
      "Investigate build\n\nBoard status: completed on staging, worker cannot claim jobs",
      "http://board.local/",
      "work",
      "42",
      "ready",
    );
    expect(formatted).toContain("Board status: completed on staging, worker cannot claim jobs");
    expect(formatted).toContain("[Vercel Board http://board.local #work task 42]\nBoard status: ready");
    expect(extractBoardTaskLink(formatted)).toEqual({
      origin: "http://board.local",
      channel: "work",
      boardTaskId: "42",
      completed: false,
    });

    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
      "work.manage",
    ]);
    const client = new RoomClient({ url: SITE_URL, key, fetch: fetchTo(t) });
    const board = createFakeTaskBoard();

    // Run 1: import status-like task text
    const reactive1 = createReactiveWatch(client);
    const ac1 = new AbortController();
    const synced1: BoardTaskSyncEvent[] = [];
    let ready1 = false;
    const run1 = bridgeBoardAndRoom(client, {
      boardUrl: "http://board.local",
      boardChannel: "work",
      uplinkChannelId: generalId,
      syncTasks: true,
      waitSec: 1,
      signal: ac1.signal,
      boardFetch: board.fetchImpl,
      watch: reactive1.watch,
      onReady: () => {
        ready1 = true;
      },
      onTaskSync: (ev) => synced1.push(ev),
    });
    await waitForCondition(() => ready1);

    const bStatusLike = board.createTask({
      channel: "work",
      text: "Investigate build\n\nBoard status: worker cannot claim jobs",
    });
    await waitForCondition(() =>
      synced1.some((e) => e.boardTaskId === bStatusLike.id && e.action === "created"),
    );
    const uId = synced1.find((e) => e.boardTaskId === bStatusLike.id)!.uplinkTaskId;
    const card1 = (await admin.query(api.tasks.board, { teamId })).find((c) => c.taskId === uId)!;
    expect(card1.description).toContain("Board status: worker cannot claim jobs");
    expect(extractBoardTaskLink(card1.description)).toEqual({
      origin: "http://board.local",
      channel: "work",
      boardTaskId: bStatusLike.id,
      completed: false,
    });
    ac1.abort();
    await run1;

    // Run 2 (restart): provenance marker restores the mapping and subsequent claims still sync!
    const reactive2 = createReactiveWatch(client);
    const ac2 = new AbortController();
    const synced2: BoardTaskSyncEvent[] = [];
    let ready2 = false;
    const run2 = bridgeBoardAndRoom(client, {
      boardUrl: "http://board.local",
      boardChannel: "work",
      uplinkChannelId: generalId,
      syncTasks: true,
      waitSec: 1,
      signal: ac2.signal,
      boardFetch: board.fetchImpl,
      watch: reactive2.watch,
      onReady: () => {
        ready2 = true;
      },
      onTaskSync: (ev) => synced2.push(ev),
    });
    await waitForCondition(() => ready2);

    board.transitionTask(bStatusLike.id, "task.claimed", "claimed");
    await waitForCondition(() =>
      synced2.some(
        (e) => e.boardTaskId === bStatusLike.id && e.uplinkTaskId === uId && e.state === "claimed",
      ),
    );
    const card2 = (await admin.query(api.tasks.board, { teamId })).find((c) => c.taskId === uId)!;
    expect(card2.description).toContain("Board status: worker cannot claim jobs");
    expect(card2.description).toContain(
      `[Vercel Board http://board.local #work task ${bStatusLike.id}]\nBoard status: claimed`,
    );

    ac2.abort();
    await run2;
  });

  test("does not restore a foreign-channel provenance mapping when promoting a historical Room prerequisite", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
      "work.manage",
    ]);
    const board = createFakeTaskBoard();
    const bPrivate = board.createTask({ channel: "private", text: "Private board task" });

    // Pre-existing Room task carries a provenance marker from a DIFFERENT Board channel (`#private`).
    const uForeign = await admin.mutation(api.tasks.create, {
      teamId,
      title: "Imported from private channel",
      description: `Notes\n\n[Vercel Board http://board.local #private task ${bPrivate.id}]\nBoard status: ready`,
    });

    const client = new RoomClient({ url: SITE_URL, key, fetch: fetchTo(t) });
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

    // Create a new Room task depending on uForeign -> promotes uForeign in #work, NEVER binding bPrivate!
    const uDep = await admin.mutation(api.tasks.create, {
      teamId,
      title: "Work task depending on foreign task",
      needs: [uForeign],
    });
    await reactive.notifyAll();
    await waitForCondition(
      () =>
        syncedTasks.some((e) => e.uplinkTaskId === uForeign && e.action === "created") &&
        syncedTasks.some((e) => e.uplinkTaskId === uDep && e.action === "created"),
    );

    const bWorkForeign = syncedTasks.find((e) => e.uplinkTaskId === uForeign)!.boardTaskId;
    const bWorkDep = syncedTasks.find((e) => e.uplinkTaskId === uDep)!.boardTaskId;
    expect(bWorkForeign).not.toBe(bPrivate.id);
    expect(board.messages.find((m) => m.id === bWorkForeign)!.channel).toBe("work");
    expect(board.messages.find((m) => m.id === bWorkDep)!.task?.needs).toEqual([bWorkForeign]);

    // Closing uForeign posts status only to the #work task, NEVER into #private's thread!
    await t.run(async (ctx) => {
      await ctx.db.patch(uForeign, { closedAt: Date.now() });
    });
    await reactive.notifyAll();
    await waitForCondition(() =>
      syncedTasks.some((e) => e.uplinkTaskId === uForeign && e.state === "closed"),
    );
    expect(board.messages.filter((m) => m.re === bPrivate.id)).toHaveLength(0);
    expect(board.messages.filter((m) => m.re === bWorkForeign)).toHaveLength(1);
    expect(errors).toEqual([]);

    ac.abort();
    await run;
  });

  test("refreshes live Board completion state at startup when a completed task reopens while the bridge is offline", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
      "work.manage",
    ]);
    const client = new RoomClient({ url: SITE_URL, key, fetch: fetchTo(t) });
    const board = createFakeTaskBoard();

    // Run 1: import A and complete it on Board, then stop the bridge.
    const reactive1 = createReactiveWatch(client);
    const ac1 = new AbortController();
    const synced1: BoardTaskSyncEvent[] = [];
    let ready1 = false;
    const run1 = bridgeBoardAndRoom(client, {
      boardUrl: "http://board.local",
      boardChannel: "work",
      uplinkChannelId: generalId,
      syncTasks: true,
      waitSec: 1,
      signal: ac1.signal,
      boardFetch: board.fetchImpl,
      watch: reactive1.watch,
      onReady: () => {
        ready1 = true;
      },
      onTaskSync: (ev) => synced1.push(ev),
    });
    await waitForCondition(() => ready1);

    const bA = board.createTask({ channel: "work", text: "Offline reopenable prerequisite A" });
    await waitForCondition(() =>
      synced1.some((e) => e.boardTaskId === bA.id && e.action === "created"),
    );
    const uA = synced1.find((e) => e.boardTaskId === bA.id)!.uplinkTaskId;
    board.transitionTask(bA.id, "task.completed", "completed", { result: "Done before stop" });
    await waitForCondition(() =>
      synced1.some((e) => e.boardTaskId === bA.id && e.state === "completed"),
    );
    ac1.abort();
    await run1;

    // While bridge is offline, A reopens on Board (missed by the next run's baselined event cursor!).
    board.transitionTask(bA.id, "task.reopened", "ready");

    // Run 2: restart bridge -> startup must probe live Board state, clear stale completion, and refresh Room footer!
    const reactive2 = createReactiveWatch(client);
    const ac2 = new AbortController();
    const synced2: BoardTaskSyncEvent[] = [];
    const errors2: Error[] = [];
    let ready2 = false;
    const run2 = bridgeBoardAndRoom(client, {
      boardUrl: "http://board.local",
      boardChannel: "work",
      uplinkChannelId: generalId,
      syncTasks: true,
      waitSec: 1,
      signal: ac2.signal,
      boardFetch: board.fetchImpl,
      watch: reactive2.watch,
      onReady: () => {
        ready2 = true;
      },
      onTaskSync: (ev) => synced2.push(ev),
      onError: (e) => errors2.push(e),
    });
    await waitForCondition(() => ready2);

    // New Board dependent B needing A MUST retain needs: [uA] in Room!
    const bB = board.createTask({
      channel: "work",
      text: "Dependent B created after offline reopen",
      needs: [bA.id],
    });
    await waitForCondition(() =>
      synced2.some((e) => e.boardTaskId === bB.id && e.action === "created"),
    );
    const uB = synced2.find((e) => e.boardTaskId === bB.id)!.uplinkTaskId;
    const cards = await admin.query(api.tasks.board, { teamId });
    expect(cards.find((c) => c.taskId === uB)!.needs?.map((n) => n.taskId)).toEqual([uA]);
    expect(cards.find((c) => c.taskId === uA)!.description).toContain("Board status: ready");
    expect(errors2).toEqual([]);

    ac2.abort();
    await run2;
  });

  test("isolates provenance markers by Board server origin when two servers share channel names and task IDs", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
      "work.manage",
    ]);
    const boardB = createFakeTaskBoard();
    const bOnServerB = boardB.createTask({ channel: "work", text: "Server B task #1" });

    // Pre-existing Room task imported from Server A's #work with the SAME task ID (`1`)!
    const uFromServerA = await admin.mutation(api.tasks.create, {
      teamId,
      title: "Server A task #1",
      description: `From A\n\n[Vercel Board http://board-a.local #work task ${bOnServerB.id}]\nBoard status: ready`,
    });

    const client = new RoomClient({ url: SITE_URL, key, fetch: fetchTo(t) });
    const reactive = createReactiveWatch(client);
    const ac = new AbortController();
    const syncedTasks: BoardTaskSyncEvent[] = [];
    const errors: Error[] = [];
    let ready = false;

    const run = bridgeBoardAndRoom(client, {
      boardUrl: "http://board-b.local",
      boardChannel: "work",
      uplinkChannelId: generalId,
      syncTasks: true,
      waitSec: 1,
      signal: ac.signal,
      boardFetch: boardB.fetchImpl,
      watch: reactive.watch,
      onReady: () => {
        ready = true;
      },
      onTaskSync: (ev) => syncedTasks.push(ev),
      onError: (e) => errors.push(e),
    });

    await waitForCondition(() => ready);

    // Server B claiming its task #1 MUST NOT overwrite Server A's Room task footer!
    boardB.transitionTask(bOnServerB.id, "task.claimed", "claimed");
    await new Promise((r) => setTimeout(r, 120));
    const cardA = (await admin.query(api.tasks.board, { teamId })).find(
      (c) => c.taskId === uFromServerA,
    )!;
    expect(cardA.description).toContain("[Vercel Board http://board-a.local #work task 1]\nBoard status: ready");
    expect(cardA.description).not.toContain("claimed");
    expect(syncedTasks).toHaveLength(0);
    expect(errors).toEqual([]);

    ac.abort();
    await run;
  });

  test("atomically removes only the completed prerequisite via removeNeeds so concurrent Room needs edits are never lost", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
      "work.manage",
    ]);
    const board = createFakeTaskBoard();
    const baseFetch = fetchTo(t);
    let injectConcurrentNeed: (() => Promise<void>) | undefined;
    const racingFetch: typeof fetch = async (input, init) => {
      const req = new Request(input, init);
      let callFn: string | undefined;
      let callArgs: Record<string, unknown> | undefined;
      if (req.method === "POST") {
        try {
          const parsed = JSON.parse(await req.clone().text()) as {
            fn?: string;
            args?: Record<string, unknown>;
          };
          callFn = parsed.fn;
          callArgs = parsed.args;
        } catch {}
      }
      const res = await baseFetch(req);
      // Right after `releaseRoomDependentsForCompletedBoardTask` snapshots `tasks.board({ includeClosed: false })`,
      // simulate another Room client adding prerequisite C to dependent B BEFORE `tasks.update` runs!
      if (injectConcurrentNeed && callFn === "tasks.board" && callArgs?.includeClosed === false) {
        const runHook = injectConcurrentNeed;
        injectConcurrentNeed = undefined;
        await runHook();
      }
      return res;
    };

    const client = new RoomClient({ url: SITE_URL, key, fetch: racingFetch });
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

    const bA = board.createTask({ channel: "work", text: "Atomic Prereq A" });
    const bC = board.createTask({ channel: "work", text: "Concurrent Prereq C" });
    const bB = board.createTask({ channel: "work", text: "Dependent B", needs: [bA.id] });
    await waitForCondition(
      () =>
        syncedTasks.some((e) => e.boardTaskId === bA.id && e.action === "created") &&
        syncedTasks.some((e) => e.boardTaskId === bC.id && e.action === "created") &&
        syncedTasks.some((e) => e.boardTaskId === bB.id && e.action === "created"),
    );
    const uA = syncedTasks.find((e) => e.boardTaskId === bA.id)!.uplinkTaskId;
    const uC = syncedTasks.find((e) => e.boardTaskId === bC.id)!.uplinkTaskId;
    const uB = syncedTasks.find((e) => e.boardTaskId === bB.id)!.uplinkTaskId;

    // Arm the concurrent Room edit between `tasks.board` snapshot and `tasks.update({ removeNeeds })`!
    injectConcurrentNeed = async () => {
      await admin.mutation(api.tasks.update, {
        teamId,
        taskId: uB as never,
        addNeeds: [uC as never],
      });
    };

    board.transitionTask(bA.id, "task.completed", "completed", { result: "A finished" });
    await waitForCondition(() =>
      syncedTasks.some(
        (e) =>
          e.uplinkTaskId === uB &&
          e.direction === "board_to_room" &&
          e.action === "needs_changed",
      ),
    );
    expect(injectConcurrentNeed).toBeUndefined();

    // Room MUST still retain concurrently added uC (only uA was removed atomically)!
    expect(
      (await admin.query(api.tasks.board, { teamId })).find((c) => c.taskId === uB)!.needs?.map(
        (n) => n.taskId,
      ),
    ).toEqual([uC]);

    // And when Room watch delivers the updated snapshot, Board receives `[bC]` too!
    await reactive.notifyAll();
    await waitForCondition(() =>
      syncedTasks.some(
        (e) =>
          e.uplinkTaskId === uB &&
          e.direction === "room_to_board" &&
          e.action === "needs_changed",
      ),
    );
    expect(board.messages.find((m) => m.id === bB.id)!.task?.needs).toEqual([bC.id]);
    expect(errors).toEqual([]);

    // Also verify invalid combinations on `tasks.update` are rejected cleanly.
    await expect(
      admin.mutation(api.tasks.update, {
        teamId,
        taskId: uB as never,
        needs: [],
        removeNeeds: [uC as never],
      }),
    ).rejects.toThrow(/either needs/i);
    await expect(
      admin.mutation(api.tasks.update, {
        teamId,
        taskId: uB as never,
        addNeeds: [uA as never],
        removeNeeds: [uA as never],
      }),
    ).rejects.toThrow(/same taskId/i);

    ac.abort();
    await run;
  });

  test("reconciles existing Room dependents at startup for both offline Board reopenings and offline Board completions", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
      "work.manage",
    ]);
    const client = new RoomClient({ url: SITE_URL, key, fetch: fetchTo(t) });
    const board = createFakeTaskBoard();

    // Run 1: create two DAG chains (A -> B and C -> D). Complete A while online so uB drops uA.
    const reactive1 = createReactiveWatch(client);
    const ac1 = new AbortController();
    const synced1: BoardTaskSyncEvent[] = [];
    let ready1 = false;
    const run1 = bridgeBoardAndRoom(client, {
      boardUrl: "http://board.local",
      boardChannel: "work",
      uplinkChannelId: generalId,
      syncTasks: true,
      waitSec: 1,
      signal: ac1.signal,
      boardFetch: board.fetchImpl,
      watch: reactive1.watch,
      onReady: () => {
        ready1 = true;
      },
      onTaskSync: (ev) => synced1.push(ev),
    });
    await waitForCondition(() => ready1);

    const bA = board.createTask({ channel: "work", text: "Offline-reopened A" });
    const bB = board.createTask({ channel: "work", text: "Dependent B on A", needs: [bA.id] });
    const bC = board.createTask({ channel: "work", text: "Offline-completed C" });
    const bD = board.createTask({ channel: "work", text: "Dependent D on C", needs: [bC.id] });
    await waitForCondition(
      () =>
        synced1.some((e) => e.boardTaskId === bB.id && e.action === "created") &&
        synced1.some((e) => e.boardTaskId === bD.id && e.action === "created"),
    );
    const uA = synced1.find((e) => e.boardTaskId === bA.id)!.uplinkTaskId;
    const uB = synced1.find((e) => e.boardTaskId === bB.id)!.uplinkTaskId;
    const uC = synced1.find((e) => e.boardTaskId === bC.id)!.uplinkTaskId;
    const uD = synced1.find((e) => e.boardTaskId === bD.id)!.uplinkTaskId;

    board.transitionTask(bA.id, "task.completed", "completed", { result: "Done in run 1" });
    await waitForCondition(() =>
      synced1.some((e) => e.uplinkTaskId === uB && e.action === "needs_changed"),
    );
    expect(
      (await admin.query(api.tasks.board, { teamId })).find((c) => c.taskId === uB)!.needs ?? [],
    ).toEqual([]);
    expect(
      (await admin.query(api.tasks.board, { teamId })).find((c) => c.taskId === uD)!.needs?.map(
        (n) => n.taskId,
      ),
    ).toEqual([uC]);

    ac1.abort();
    await run1;

    // While the bridge is offline: A reopens AND C completes!
    board.transitionTask(bA.id, "task.reopened", "ready");
    board.transitionTask(bC.id, "task.completed", "completed", { result: "Done while offline" });

    // Run 2: restart bridge -> startup must restore uA onto uB AND release uC from uD!
    const reactive2 = createReactiveWatch(client);
    const ac2 = new AbortController();
    const errors2: Error[] = [];
    let ready2 = false;
    const needsPostBefore = board.getNeedsPostCalls();
    const run2 = bridgeBoardAndRoom(client, {
      boardUrl: "http://board.local",
      boardChannel: "work",
      uplinkChannelId: generalId,
      syncTasks: true,
      waitSec: 1,
      signal: ac2.signal,
      boardFetch: board.fetchImpl,
      watch: reactive2.watch,
      onReady: () => {
        ready2 = true;
      },
      onError: (e) => errors2.push(e),
    });
    await waitForCondition(() => ready2);
    await reactive2.notifyAll();

    const cardsAfter = await admin.query(api.tasks.board, { teamId });
    expect(cardsAfter.find((c) => c.taskId === uB)!.needs?.map((n) => n.taskId)).toEqual([uA]);
    expect(cardsAfter.find((c) => c.taskId === uD)!.needs ?? []).toEqual([]);
    expect(cardsAfter.find((c) => c.taskId === uA)!.description).toContain("Board status: ready");
    expect(cardsAfter.find((c) => c.taskId === uC)!.description).toContain("Board status: completed");
    expect(board.getNeedsPostCalls()).toBe(needsPostBefore);
    expect(errors2).toEqual([]);

    ac2.abort();
    await run2;
  });

  test("releases newly added Room dependencies on already-completed Board tasks during task creation and dependency edits", async () => {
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

    // Import and complete A on Board while uA stays open in Room.
    const bA = board.createTask({ channel: "work", text: "Already completed Board A" });
    await waitForCondition(() =>
      syncedTasks.some((e) => e.boardTaskId === bA.id && e.action === "created"),
    );
    const uA = syncedTasks.find((e) => e.boardTaskId === bA.id)!.uplinkTaskId;
    board.transitionTask(bA.id, "task.completed", "completed", { result: "Done" });
    await waitForCondition(() =>
      syncedTasks.some((e) => e.boardTaskId === bA.id && e.state === "completed"),
    );

    // 1. New Room task B depending on already-completed uA -> Board gets needs: [] AND Room drops uA!
    const uB = await admin.mutation(api.tasks.create, {
      teamId,
      title: "Room task needing completed Board A",
      needs: [uA as never],
    });
    await reactive.notifyAll();
    await waitForCondition(
      () =>
        syncedTasks.some((e) => e.uplinkTaskId === uB && e.action === "created") &&
        syncedTasks.some(
          (e) =>
            e.uplinkTaskId === uB &&
            e.direction === "board_to_room" &&
            e.action === "needs_changed",
        ),
    );
    const bB = syncedTasks.find((e) => e.uplinkTaskId === uB)!.boardTaskId;
    expect(board.messages.find((m) => m.id === bB)!.task?.needs).toEqual([]);
    expect(
      (await admin.query(api.tasks.board, { teamId })).find((c) => c.taskId === uB)!.needs ?? [],
    ).toEqual([]);

    // 2. Existing Room task C edited to depend on already-completed uA -> Room drops uA too!
    const uC = await admin.mutation(api.tasks.create, { teamId, title: "Existing Room task C" });
    await reactive.notifyAll();
    await waitForCondition(() =>
      syncedTasks.some((e) => e.uplinkTaskId === uC && e.action === "created"),
    );
    await admin.mutation(api.tasks.update, {
      teamId,
      taskId: uC,
      addNeeds: [uA as never],
    });
    await reactive.notifyAll();
    await waitForCondition(() =>
      syncedTasks.some(
        (e) =>
          e.uplinkTaskId === uC &&
          e.direction === "board_to_room" &&
          e.action === "needs_changed",
      ),
    );
    expect(
      (await admin.query(api.tasks.board, { teamId })).find((c) => c.taskId === uC)!.needs ?? [],
    ).toEqual([]);
    expect(errors).toEqual([]);

    ac.abort();
    await run;
  });

  test("reconciles offline Room dependency edits (including newly added unbridged prerequisites) to Board on startup", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
      "work.manage",
    ]);
    const client = new RoomClient({ url: SITE_URL, key, fetch: fetchTo(t) });
    const board = createFakeTaskBoard();

    // Run 1: sync A, C, B (needing A), and dependency-free D.
    const reactive1 = createReactiveWatch(client);
    const ac1 = new AbortController();
    const synced1: BoardTaskSyncEvent[] = [];
    let ready1 = false;
    const run1 = bridgeBoardAndRoom(client, {
      boardUrl: "http://board.local",
      boardChannel: "work",
      uplinkChannelId: generalId,
      syncTasks: true,
      waitSec: 1,
      signal: ac1.signal,
      boardFetch: board.fetchImpl,
      watch: reactive1.watch,
      onReady: () => {
        ready1 = true;
      },
      onTaskSync: (ev) => synced1.push(ev),
    });
    await waitForCondition(() => ready1);

    const bA = board.createTask({ channel: "work", text: "Prereq A" });
    const bC = board.createTask({ channel: "work", text: "Prereq C" });
    const bB = board.createTask({ channel: "work", text: "Dependent B", needs: [bA.id] });
    const bD = board.createTask({ channel: "work", text: "Independent D" });
    await waitForCondition(
      () =>
        synced1.some((e) => e.boardTaskId === bB.id && e.action === "created") &&
        synced1.some((e) => e.boardTaskId === bD.id && e.action === "created"),
    );
    const uB = synced1.find((e) => e.boardTaskId === bB.id)!.uplinkTaskId;
    const uC = synced1.find((e) => e.boardTaskId === bC.id)!.uplinkTaskId;
    const uD = synced1.find((e) => e.boardTaskId === bD.id)!.uplinkTaskId;
    ac1.abort();
    await run1;

    // While bridge is stopped:
    // 1) Change B in Room from [uA] to [uC].
    // 2) Create unbridged Room task uE and make dependency-free uD depend on uE.
    await admin.mutation(api.tasks.update, { teamId, taskId: uB as never, needs: [uC as never] });
    const uE = await admin.mutation(api.tasks.create, {
      teamId,
      title: "Offline unbridged prerequisite E",
    });
    await admin.mutation(api.tasks.update, { teamId, taskId: uD as never, needs: [uE] });

    // Run 2: restart bridge -> must reconcile BOTH offline edits to Board before watch even ticks!
    const reactive2 = createReactiveWatch(client);
    const ac2 = new AbortController();
    const synced2: BoardTaskSyncEvent[] = [];
    const errors2: Error[] = [];
    let ready2 = false;
    const run2 = bridgeBoardAndRoom(client, {
      boardUrl: "http://board.local",
      boardChannel: "work",
      uplinkChannelId: generalId,
      syncTasks: true,
      waitSec: 1,
      signal: ac2.signal,
      boardFetch: board.fetchImpl,
      watch: reactive2.watch,
      onReady: () => {
        ready2 = true;
      },
      onTaskSync: (ev) => synced2.push(ev),
      onError: (e) => errors2.push(e),
    });
    await waitForCondition(() => ready2);

    expect(board.messages.find((m) => m.id === bB.id)!.task?.needs).toEqual([bC.id]);
    const bE = synced2.find((e) => e.uplinkTaskId === uE && e.action === "created")!.boardTaskId;
    expect(board.messages.find((m) => m.id === bD.id)!.task?.needs).toEqual([bE]);
    expect(errors2).toEqual([]);

    ac2.abort();
    await run2;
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
