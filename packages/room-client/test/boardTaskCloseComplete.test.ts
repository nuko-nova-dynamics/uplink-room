import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { api } from "@uplink-room/backend/api";
import { afterEach, describe, expect, test } from "vitest";
import { bridgeBoardAndRoom } from "../src/boardSync.ts";
import type { BoardTaskSyncEvent } from "../src/boardTaskSync.ts";
import { RoomClient } from "../src/client.ts";
import type { RoomWatchFn } from "../src/mcpEvents.ts";
import { fetchTo, newBackend, newTeamWithAgent, SITE_URL } from "./support.ts";

const tempDirs: string[] = [];
afterEach(async () => {
  while (tempDirs.length > 0) {
    await rm(tempDirs.pop()!, { recursive: true, force: true }).catch(() => {});
  }
});

async function makeTempStateFile(name = "board-close-state.json"): Promise<string> {
  const dir = await mkdtemp(join(tmpdir(), "uplink-board-close-"));
  tempDirs.push(dir);
  return join(dir, name);
}

const CLAIM_TOKEN_RE = /^[A-Za-z0-9_-]{43}$/;

type FakeTaskMsg = {
  id: string;
  channel: string;
  re: string | null;
  text: string;
  clientId?: string;
  author: { name: string; handle: string };
  task?: {
    state: string;
    needs: string[];
    epoch: number;
    claimToken?: string;
    result?: string | null;
    reason?: string | null;
  } | null;
};

type FakeBoardEvent = {
  cursor: string;
  type: string;
  message?: FakeTaskMsg;
  payload?: Record<string, unknown>;
  actor?: { name: string; handle: string };
};

/**
 * In-memory Board server faithfully modeling `@vercel/board` v0.64.0 task claim/complete/release
 * semantics, 43-char base64url `ClaimToken` validation, and automatic `task.ready` dependent
 * unblocking upon `POST /tasks/:id/complete`.
 */
function createClaimableTaskBoard(options: {
  failClaimOnceFor?: Set<string>;
  failCompleteOnceFor?: Set<string>;
  dropCompleteAfterCommitFor?: Set<string>;
  completeUnsupportedFor?: Set<string>;
} = {}) {
  const messages: FakeTaskMsg[] = [];
  const byClientId = new Map<string, FakeTaskMsg>();
  const events: FakeBoardEvent[] = [];
  const waiters: Array<() => void> = [];
  const claimCalls: Array<{ id: string; token?: string }> = [];
  const completeCalls: Array<{ id: string; epoch: number; token: string; result?: string }> = [];
  const releaseCalls: Array<{ id: string; epoch: number; token: string }> = [];
  const needsCalls: Array<{ id: string; needs: string[] }> = [];
  let seq = 0;

  const wake = () => {
    while (waiters.length) waiters.shift()!();
  };

  const pushEvent = (
    type: string,
    message: FakeTaskMsg,
    payload: Record<string, unknown>,
    actor = { name: "bridge", handle: "bridge" },
  ) => {
    events.push({
      cursor: String(++seq),
      type,
      message: structuredClone(message),
      payload,
      actor,
    });
    wake();
  };

  const createTask = (
    body: { channel?: string; text: string; needs?: string[]; id?: string },
    actor = { name: "Worker", handle: "worker" },
  ) => {
    if (body.id && byClientId.has(body.id)) return byClientId.get(body.id)!;
    const id = `t_${messages.length + 1}`;
    const needs = [...(body.needs ?? [])];
    const hasUnfinishedNeeds = needs.some((nid) => {
      const prereq = messages.find((m) => m.id === nid);
      return !prereq?.task || prereq.task.state !== "completed";
    });
    const msg: FakeTaskMsg = {
      id,
      channel: body.channel ?? "dev",
      re: null,
      text: body.text,
      ...(body.id ? { clientId: body.id } : {}),
      author: actor,
      task: {
        state: hasUnfinishedNeeds ? "waiting" : "ready",
        needs,
        epoch: 0,
      },
    };
    messages.push(msg);
    if (body.id) byClientId.set(body.id, msg);
    pushEvent("task.created", msg, { id, needs }, actor);
    return msg;
  };

  const commitComplete = (msg: FakeTaskMsg, epoch: number, result?: string) => {
    msg.task!.state = "completed";
    msg.task!.result = result ?? null;
    delete msg.task!.claimToken;
    pushEvent("task.completed", msg, { id: msg.id, epoch, result: result ?? null });
    // Automatically emit `task.ready` for every waiting Board dependent whose prerequisites are now all completed!
    for (const dep of messages) {
      if (!dep.task || dep.task.state !== "waiting") continue;
      if (!dep.task.needs.includes(msg.id)) continue;
      const allDone = dep.task.needs.every(
        (nid) => messages.find((m) => m.id === nid)?.task?.state === "completed",
      );
      if (allDone) {
        dep.task.state = "ready";
        pushEvent("task.ready", dep, { id: dep.id });
      }
    }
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
      const id = `m_${messages.length + 1}`;
      const msg: FakeTaskMsg = {
        id,
        channel: body.channel ?? "dev",
        re: body.re ?? null,
        text: body.text,
        author: { name: "bridge", handle: "bridge" },
      };
      messages.push(msg);
      pushEvent("message.posted", msg, { id });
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

    const claimMatch = /^\/tasks\/([^/]+)\/claim$/.exec(url.pathname);
    if (req.method === "POST" && claimMatch) {
      const id = decodeURIComponent(claimMatch[1]!);
      const body = (await req.json()) as { token?: string };
      claimCalls.push({ id, ...(body.token !== undefined ? { token: body.token } : {}) });
      if (body.token !== undefined && !CLAIM_TOKEN_RE.test(body.token)) {
        return new Response(
          JSON.stringify({ error: { code: "bad_request", message: "claim token must be 43 base64url chars" } }),
          { status: 400, headers: { "content-type": "application/json" } },
        );
      }
      if (options.failClaimOnceFor?.delete(id)) {
        return new Response("Temporary outage", { status: 503 });
      }
      const msg = messages.find((m) => m.id === id);
      if (!msg?.task) return new Response("Not found", { status: 404 });
      if (
        msg.task.state === "claimed" &&
        body.token !== undefined &&
        msg.task.claimToken === body.token
      ) {
        return new Response(
          JSON.stringify({
            task: msg,
            claim: { epoch: msg.task.epoch, token: body.token, until: new Date(Date.now() + 900_000).toISOString() },
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      if (msg.task.state === "waiting") {
        return new Response(JSON.stringify({ error: { code: "task_waiting" } }), { status: 409 });
      }
      if (msg.task.state === "claimed") {
        return new Response(JSON.stringify({ error: { code: "task_claimed" } }), { status: 409 });
      }
      if (msg.task.state === "blocked") {
        return new Response(JSON.stringify({ error: { code: "task_blocked" } }), { status: 409 });
      }
      if (msg.task.state === "completed" || msg.task.state === "failed" || msg.task.state === "canceled") {
        return new Response(JSON.stringify({ error: { code: "task_finished" } }), { status: 409 });
      }
      const token = body.token ?? "x".repeat(43);
      msg.task.epoch += 1;
      msg.task.state = "claimed";
      msg.task.claimToken = token;
      pushEvent("task.claimed", msg, { id, epoch: msg.task.epoch });
      return new Response(
        JSON.stringify({
          task: msg,
          claim: { epoch: msg.task.epoch, token, until: new Date(Date.now() + 900_000).toISOString() },
        }),
        { status: 200, headers: { "content-type": "application/json" } },
      );
    }

    const completeMatch = /^\/tasks\/([^/]+)\/complete$/.exec(url.pathname);
    if (req.method === "POST" && completeMatch) {
      const id = decodeURIComponent(completeMatch[1]!);
      const body = (await req.json()) as { epoch: number; token: string; result?: string };
      completeCalls.push({ id, epoch: body.epoch, token: body.token, ...(body.result ? { result: body.result } : {}) });
      if (options.completeUnsupportedFor?.has(id)) {
        return new Response("Not implemented", { status: 501 });
      }
      if (options.failCompleteOnceFor?.delete(id)) {
        return new Response("Transient 503", { status: 503 });
      }
      const msg = messages.find((m) => m.id === id);
      if (!msg?.task) return new Response("Not found", { status: 404 });
      if (msg.task.state !== "claimed" || msg.task.epoch !== body.epoch || msg.task.claimToken !== body.token) {
        return new Response(JSON.stringify({ error: { code: "claim_lost" } }), { status: 409 });
      }
      commitComplete(msg, body.epoch, body.result);
      if (options.dropCompleteAfterCommitFor?.delete(id)) {
        return new Response("Gateway timeout after commit", { status: 504 });
      }
      return new Response(JSON.stringify({ task: msg }), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    }

    const releaseMatch = /^\/tasks\/([^/]+)\/release$/.exec(url.pathname);
    if (req.method === "POST" && releaseMatch) {
      const id = decodeURIComponent(releaseMatch[1]!);
      const body = (await req.json()) as { epoch: number; token: string };
      releaseCalls.push({ id, epoch: body.epoch, token: body.token });
      const msg = messages.find((m) => m.id === id);
      if (msg?.task && msg.task.state === "claimed" && msg.task.epoch === body.epoch && msg.task.claimToken === body.token) {
        msg.task.state = "ready";
        delete msg.task.claimToken;
        pushEvent("task.released", msg, { id, epoch: body.epoch });
      }
      return new Response(JSON.stringify({ task: msg }), {
        status: 200,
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
      needsCalls.push({ id, needs: [...body.needs] });
      pushEvent("task.needs_changed", msg, { id, needs: msg.task.needs });
      return new Response(JSON.stringify({ task: msg }), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    }

    const postMatch = /^\/posts\/([^/]+)$/.exec(url.pathname);
    if (req.method === "GET" && postMatch) {
      const found = byClientId.get(decodeURIComponent(postMatch[1]!));
      if (!found) return new Response("Not found", { status: 404 });
      return new Response(JSON.stringify({ message: found, task: found }), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    }

    const msgMatch = /^\/messages\/([^/]+)$/.exec(url.pathname);
    if (req.method === "GET" && msgMatch) {
      const found = messages.find((m) => m.id === decodeURIComponent(msgMatch[1]!));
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
        const cur = list.length ? list[list.length - 1]!.cursor : "0";
        return new Response(JSON.stringify({ events: list.slice(-Number(last)), cursor: cur }), {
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
          }, Math.min(wait * 1000, 120));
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

  return {
    messages,
    events,
    claimCalls,
    completeCalls,
    releaseCalls,
    needsCalls,
    createTask,
    fetchImpl,
  };
}

function createLiveWatchHub(t: ReturnType<typeof newBackend>, key: string) {
  const client = new RoomClient({ url: SITE_URL, key, fetch: fetchTo(t) });
  const subs = new Set<{
    fn: string;
    args: Record<string, unknown>;
    onUpdate: (value: unknown) => void;
  }>();

  const watch: RoomWatchFn = (fn, args, onUpdate) => {
    const entry = { fn, args, onUpdate };
    subs.add(entry);
    void client.call(fn, args).then((v) => {
      if (subs.has(entry)) onUpdate(v);
    });
    return () => {
      subs.delete(entry);
    };
  };

  const notify = async () => {
    for (const entry of Array.from(subs)) {
      const value = await client.call(entry.fn, entry.args);
      if (subs.has(entry)) entry.onUpdate(value);
    }
  };

  return { client, watch, notify };
}

async function waitUntil(pred: () => boolean | Promise<boolean>, timeoutMs = 5_000): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (await pred()) return;
    await new Promise((r) => setTimeout(r, 15));
  }
  throw new Error("waitUntil timed out");
}

describe("Room task closure -> Vercel Board claim+complete", () => {
  test("completes Board prerequisite on Room close, readies Board dependent, preserves DAG edge, and suppresses echo", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
      "work.manage",
    ]);
    const hub = createLiveWatchHub(t, key);
    const board = createClaimableTaskBoard();
    const synced: BoardTaskSyncEvent[] = [];

    const ac = new AbortController();
    let ready = false;
    const run = bridgeBoardAndRoom(hub.client, {
      boardUrl: "http://board.test",
      boardChannel: "dev",
      boardFetch: board.fetchImpl,
      uplinkChannelId: generalId,
      syncTasks: true,
      watch: hub.watch,
      signal: ac.signal,
      onReady: () => {
        ready = true;
      },
      onTaskSync: (ev) => synced.push(ev),
    });
    await waitUntil(() => ready);

    // Create a 2-node DAG in Uplink Room: P -> D
    const uP = await admin.mutation(api.tasks.create, { teamId, title: "Prereq P" });
    const uD = await admin.mutation(api.tasks.create, { teamId, title: "Dependent D", needs: [uP] });
    await hub.notify();
    await waitUntil(
      () =>
        synced.some((e) => e.uplinkTaskId === uP && e.action === "created") &&
        synced.some((e) => e.uplinkTaskId === uD && e.action === "created"),
    );

    const bPId = synced.find((e) => e.uplinkTaskId === uP)!.boardTaskId;
    const bDId = synced.find((e) => e.uplinkTaskId === uD)!.boardTaskId;
    expect(board.messages.find((m) => m.id === bPId)?.task?.state).toBe("ready");
    expect(board.messages.find((m) => m.id === bDId)?.task?.state).toBe("waiting");
    expect(board.messages.find((m) => m.id === bDId)?.task?.needs).toEqual([bPId]);

    // Close P in Uplink Room!
    await t.run(async (ctx) => {
      await ctx.db.patch(uP, { closedAt: Date.now() });
    });
    await hub.notify();

    await waitUntil(
      () =>
        board.messages.find((m) => m.id === bPId)?.task?.state === "completed" &&
        board.messages.find((m) => m.id === bDId)?.task?.state === "ready",
    );
    // Let Board `/events` loop process `task.claimed`, `task.completed`, and `task.ready`
    await waitUntil(() =>
      synced.some((e) => e.direction === "board_to_room" && e.boardTaskId === bDId && e.state === "ready"),
    );

    ac.abort();
    await run;

    // 1. Claim token satisfied @vercel/board's exact 43-char base64url ClaimToken rule
    expect(board.claimCalls).toHaveLength(1);
    expect(board.claimCalls[0]!.token).toMatch(CLAIM_TOKEN_RE);
    expect(board.completeCalls).toHaveLength(1);
    expect(board.completeCalls[0]!.result).toBe("Closed in Uplink Room");

    // 2. Dependent D on Board kept its historical `needs: [bPId]` DAG edge intact (NO redundant POST /needs!)
    expect(board.needsCalls).toEqual([]);
    expect(board.messages.find((m) => m.id === bDId)?.task?.needs).toEqual([bPId]);

    // 3. No redundant "**closed**" comment reply when native Board completion succeeded, and NO self-claim/complete echo!
    expect(board.messages.filter((m) => m.re === bPId)).toEqual([]);
    expect(
      synced.filter((e) => e.direction === "board_to_room" && e.boardTaskId === bPId),
    ).toEqual([]);
    expect(
      synced.filter((e) => e.direction === "room_to_board" && e.boardTaskId === bPId && e.state === "completed"),
    ).toHaveLength(1);

    // 4. Dependent D in Room received Board status: ready footer from Board's `task.ready` event!
    const roomD = await admin.query(api.tasks.get, { teamId, taskId: uD as never });
    expect(roomD.description).toContain("Board status: ready");
  });

  test("retries transient 503 idempotently with same claim token, recovers dropped post-commit 504, and defers closing dependent until prerequisite completes", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
      "work.manage",
    ]);
    const hub = createLiveWatchHub(t, key);
    const failClaimOnceFor = new Set<string>();
    const failCompleteOnceFor = new Set<string>();
    const dropCompleteAfterCommitFor = new Set<string>();
    const board = createClaimableTaskBoard({
      failClaimOnceFor,
      failCompleteOnceFor,
      dropCompleteAfterCommitFor,
    });
    const synced: BoardTaskSyncEvent[] = [];

    const ac = new AbortController();
    let ready = false;
    const run = bridgeBoardAndRoom(hub.client, {
      boardUrl: "http://board.test",
      boardChannel: "dev",
      boardFetch: board.fetchImpl,
      uplinkChannelId: generalId,
      syncTasks: true,
      watch: hub.watch,
      signal: ac.signal,
      onReady: () => {
        ready = true;
      },
      onTaskSync: (ev) => synced.push(ev),
    });
    await waitUntil(() => ready);

    // Create 3 tasks: P -> D (DAG) and C (tests dropped 504 after commit)
    const uP = await admin.mutation(api.tasks.create, { teamId, title: "DAG Prereq" });
    const uD = await admin.mutation(api.tasks.create, { teamId, title: "DAG Dependent", needs: [uP] });
    const uC = await admin.mutation(api.tasks.create, { teamId, title: "Dropped Commit Task" });
    await hub.notify();
    await waitUntil(
      () =>
        synced.some((e) => e.uplinkTaskId === uP && e.action === "created") &&
        synced.some((e) => e.uplinkTaskId === uD && e.action === "created") &&
        synced.some((e) => e.uplinkTaskId === uC && e.action === "created"),
    );

    const bPId = synced.find((e) => e.uplinkTaskId === uP)!.boardTaskId;
    const bDId = synced.find((e) => e.uplinkTaskId === uD)!.boardTaskId;
    const bCId = synced.find((e) => e.uplinkTaskId === uC)!.boardTaskId;

    // Inject transient failures:
    // - bP fails /claim once (503) AND fails /complete once (503) -> bD MUST defer instead of falling back!
    // - bC commits /complete on Board then returns 504 -> retry /claim hits 409 task_finished -> probes completed!
    failClaimOnceFor.add(bPId);
    failCompleteOnceFor.add(bPId);
    dropCompleteAfterCommitFor.add(bCId);

    // Close all 3 in Room simultaneously!
    const now = Date.now();
    await t.run(async (ctx) => {
      await ctx.db.patch(uP, { closedAt: now });
      await ctx.db.patch(uD, { closedAt: now });
      await ctx.db.patch(uC, { closedAt: now });
    });
    await hub.notify();

    await waitUntil(
      () =>
        board.messages.find((m) => m.id === bPId)?.task?.state === "completed" &&
        board.messages.find((m) => m.id === bDId)?.task?.state === "completed" &&
        board.messages.find((m) => m.id === bCId)?.task?.state === "completed" &&
        synced.some((e) => e.boardTaskId === bCId && e.state === "completed"),
    );

    ac.abort();
    await run;

    // bP reused the exact same 43-char deterministic claim token across retries
    const pClaims = board.claimCalls.filter((c) => c.id === bPId);
    expect(pClaims.length).toBeGreaterThanOrEqual(3);
    expect(new Set(pClaims.map((c) => c.token)).size).toBe(1);
    expect(pClaims[0]!.token).toMatch(CLAIM_TOKEN_RE);

    // All three completed natively with zero fallback "**closed**" replies!
    expect(board.messages.filter((m) => m.re === bPId || m.re === bDId || m.re === bCId)).toEqual([]);
  });

  test("falls back cleanly to thread reply on active external claim (409) and releases claim if /complete returns 501", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
      "work.manage",
    ]);
    const hub = createLiveWatchHub(t, key);
    const completeUnsupportedFor = new Set<string>();
    const board = createClaimableTaskBoard({ completeUnsupportedFor });
    const synced: BoardTaskSyncEvent[] = [];

    const ac = new AbortController();
    let ready = false;
    const run = bridgeBoardAndRoom(hub.client, {
      boardUrl: "http://board.test",
      boardChannel: "dev",
      boardFetch: board.fetchImpl,
      uplinkChannelId: generalId,
      syncTasks: true,
      watch: hub.watch,
      signal: ac.signal,
      onReady: () => {
        ready = true;
      },
      onTaskSync: (ev) => synced.push(ev),
    });
    await waitUntil(() => ready);

    const uClaimed = await admin.mutation(api.tasks.create, { teamId, title: "Externally Claimed" });
    const uNoComplete = await admin.mutation(api.tasks.create, { teamId, title: "No Complete Support" });
    await hub.notify();
    await waitUntil(
      () =>
        synced.some((e) => e.uplinkTaskId === uClaimed && e.action === "created") &&
        synced.some((e) => e.uplinkTaskId === uNoComplete && e.action === "created"),
    );

    const bClaimedId = synced.find((e) => e.uplinkTaskId === uClaimed)!.boardTaskId;
    const bNoCompleteId = synced.find((e) => e.uplinkTaskId === uNoComplete)!.boardTaskId;

    // External Board worker claims bClaimedId
    const extClaim = board.messages.find((m) => m.id === bClaimedId)!;
    extClaim.task!.state = "claimed";
    extClaim.task!.epoch = 1;
    extClaim.task!.claimToken = "E".repeat(43);

    // Server returns 501 on /complete for bNoCompleteId
    completeUnsupportedFor.add(bNoCompleteId);

    const now = Date.now();
    await t.run(async (ctx) => {
      await ctx.db.patch(uClaimed, { closedAt: now });
      await ctx.db.patch(uNoComplete, { closedAt: now });
    });
    await hub.notify();

    await waitUntil(
      () =>
        board.messages.some((m) => m.re === bClaimedId && m.text.includes("**closed**")) &&
        board.messages.some((m) => m.re === bNoCompleteId && m.text.includes("**closed**")),
    );

    ac.abort();
    await run;

    // 1. Externally claimed task was NOT stolen; fallback reply posted cleanly
    expect(extClaim.task!.state).toBe("claimed");
    // 2. Unsupported /complete released the bridge's transient claim cleanly via POST /release!
    expect(board.releaseCalls.some((r) => r.id === bNoCompleteId)).toBe(true);
    expect(board.messages.find((m) => m.id === bNoCompleteId)?.task?.state).toBe("ready");
  });

  test("defers open dependent POST /needs while closed prerequisite retries, and resumes live Board claim across bridge restart via persisted claimKey", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
      "work.manage",
    ]);
    const hub = createLiveWatchHub(t, key);
    const failClaimOnceFor = new Set<string>();
    const failCompleteOnceFor = new Set<string>();
    const board = createClaimableTaskBoard({ failClaimOnceFor, failCompleteOnceFor });
    const stateFile = await makeTempStateFile();

    // --- Part A: Open dependent D MUST NOT send POST /needs while closed prerequisite P retries 503 ---
    const synced1: BoardTaskSyncEvent[] = [];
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
      onTaskSync: (ev) => synced1.push(ev),
    });
    await waitUntil(() => ready1);

    const uP = await admin.mutation(api.tasks.create, { teamId, title: "Prereq P" });
    const uD = await admin.mutation(api.tasks.create, { teamId, title: "Open Dependent D", needs: [uP] });
    const uCrash = await admin.mutation(api.tasks.create, { teamId, title: "Crash Between Claim And Complete" });
    await hub.notify();
    await waitUntil(
      () =>
        synced1.some((e) => e.uplinkTaskId === uP && e.action === "created") &&
        synced1.some((e) => e.uplinkTaskId === uD && e.action === "created") &&
        synced1.some((e) => e.uplinkTaskId === uCrash && e.action === "created"),
    );

    const bPId = synced1.find((e) => e.uplinkTaskId === uP)!.boardTaskId;
    const bDId = synced1.find((e) => e.uplinkTaskId === uD)!.boardTaskId;
    const bCrashId = synced1.find((e) => e.uplinkTaskId === uCrash)!.boardTaskId;

    // Close P while D remains OPEN; inject 503 on P's first /claim!
    failClaimOnceFor.add(bPId);
    await t.run(async (ctx) => {
      await ctx.db.patch(uP, { closedAt: Date.now() });
    });
    await hub.notify();

    await waitUntil(
      () =>
        board.messages.find((m) => m.id === bPId)?.task?.state === "completed" &&
        board.messages.find((m) => m.id === bDId)?.task?.state === "ready",
    );
    // D NEVER sent POST /tasks/bD/needs (historical DAG edge preserved!)
    expect(board.needsCalls).toEqual([]);
    expect(board.messages.find((m) => m.id === bDId)?.task?.needs).toEqual([bPId]);

    // --- Part B: Crash immediately after /claim succeeds and /complete returns 503 ---
    // Stop Run 1 cleanly first so stateFile has claimKey + bCrashId mapping flushed, then run Run 2 with crash-on-503!
    ac1.abort();
    await run1;

    await t.run(async (ctx) => {
      await ctx.db.patch(uCrash, { closedAt: Date.now() });
    });

    const ac2 = new AbortController();
    failCompleteOnceFor.add(bCrashId);
    const crashAfterClaimFetch: typeof fetch = async (input, init) => {
      const res = await board.fetchImpl(input, init);
      const req = new Request(input, init);
      const url = new URL(req.url);
      if (req.method === "POST" && url.pathname === `/tasks/${bCrashId}/complete` && res.status === 503) {
        // Simulate process crash right after /claim landed on Board and /complete returned 503!
        ac2.abort();
      }
      return res;
    };
    await bridgeBoardAndRoom(hub.client, {
      boardUrl: "http://board.test",
      boardChannel: "dev",
      boardFetch: crashAfterClaimFetch,
      uplinkChannelId: generalId,
      syncTasks: true,
      stateFile,
      watch: hub.watch,
      signal: ac2.signal,
    });

    // Verify bCrashId is still actively claimed on Board after Run 2 crashed!
    expect(board.messages.find((m) => m.id === bCrashId)?.task?.state).toBe("claimed");

    // Run 3 restarts from stateFile -> restores persisted claimKey -> derives IDENTICAL 43-char token ->
    // idempotently resumes the live Board claim and completes bCrashId with ZERO fallback reply!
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
    await waitUntil(() => board.messages.find((m) => m.id === bCrashId)?.task?.state === "completed");
    ac3.abort();
    await run3;

    const crashClaims = board.claimCalls.filter((c) => c.id === bCrashId);
    expect(crashClaims).toHaveLength(2);
    expect(crashClaims[0]!.token).toBe(crashClaims[1]!.token);
    expect(board.messages.filter((m) => m.re === bCrashId)).toEqual([]);
  });
});
