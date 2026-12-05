/**
 * Remote `/mcp` SEP-3415 `room.task.changed` events: DAG task creation, readiness transitions,
 * dependency unblocking cascades (`tasks.keepRun`), `projectId` & `readyOnly` filtering, and
 * ADR 0016 / ADR 0049 privacy & channel-limited key enforcement.
 */
import { afterEach, beforeEach, describe, expect, inject, test, vi } from "vitest";
import { api } from "../convex/_generated/api";
import { CLIENT_ID as CLI_CLIENT_ID, fakeClerk, type FakeClerk } from "./fakeClerk";
import { newRoom, newTeam, type Room } from "./setup";
import { sleep } from "./a2a/helpers";

const SITE = "https://some.convex.site";
const RESOURCE = `${SITE}/mcp`;
const DOT_CLIENT = "https://chatgpt.com/oauth/mcp-client-metadata";
const JULIO = { subject: "user_Julio" };
const MODERN = "2026-07-28";
const SECRET = `whsec_${Buffer.from("0123456789abcdef0123456789abcdef").toString("base64")}`;

let clerk: FakeClerk;

beforeEach(async () => {
  clerk = await fakeClerk();
  vi.stubEnv("CLERK_JWT_ISSUER_DOMAIN", clerk.issuer);
  vi.stubEnv("CLERK_CLI_CLIENT_ID", CLI_CLIENT_ID);
  vi.stubEnv("CONVEX_SITE_URL", SITE);
  vi.stubEnv("A2A_ALLOW_INSECURE_PEERS", "1");
  const realFetch = globalThis.fetch;
  vi.stubGlobal("fetch", (input: RequestInfo | URL, init?: RequestInit) => {
    const url =
      typeof input === "string" ? input : input instanceof URL ? input.toString() : input.url;
    if (url.startsWith(clerk.issuer)) return clerk.fetch(input, init);
    return realFetch(input, init);
  });
});

afterEach(() => {
  vi.unstubAllEnvs();
  vi.unstubAllGlobals();
});

async function tokenFor(user = JULIO, clientId = DOT_CLIENT) {
  return await clerk.accessToken(user, { clientId, resource: RESOURCE });
}

async function mcp(
  t: Room,
  method: string,
  params: Record<string, unknown> = {},
  token?: string,
): Promise<{ status: number; body: any }> {
  const headers: Record<string, string> = {
    "content-type": "application/json",
    accept: "application/json, text/event-stream",
    "mcp-protocol-version": MODERN,
    "mcp-method": method,
  };
  if (token) headers.authorization = `Bearer ${token}`;
  if (
    (method === "tools/call" ||
      method === "events/poll" ||
      method === "events/subscribe" ||
      method === "events/unsubscribe") &&
    typeof params.name === "string"
  ) {
    headers["mcp-name"] = params.name;
  }
  const response = await t.fetch("/mcp", {
    method: "POST",
    headers,
    body: JSON.stringify({
      jsonrpc: "2.0",
      id: 1,
      method,
      params: {
        ...params,
        _meta: {
          "io.modelcontextprotocol/protocolVersion": MODERN,
          "io.modelcontextprotocol/clientCapabilities": {},
          "io.modelcontextprotocol/clientInfo": { name: "Dot", version: "1.0.0" },
        },
      },
    }),
  });
  return { status: response.status, body: await response.json() };
}

async function fakeMcpHook() {
  const res = await fetch(`${inject("fakeAgents")}/mcp-hooks`, {
    method: "POST",
    body: JSON.stringify({ secrets: [SECRET] }),
  });
  return (await res.json()) as { id: string; url: string };
}

async function mcpHookCalls(hook: { id: string }) {
  const res = await fetch(`${inject("fakeAgents")}/mcp-hooks/${hook.id}/calls`);
  return (await res.json()) as Array<{
    headers: Record<string, string>;
    body: string;
    verified: boolean;
  }>;
}

async function waitForCalls(t: Room, hook: { id: string }, count: number, ms = 5000) {
  const deadline = Date.now() + ms;
  while (Date.now() < deadline) {
    await t.finishInProgressScheduledFunctions();
    const calls = await mcpHookCalls(hook);
    if (calls.length >= count) return calls;
    await sleep(15);
  }
  return await mcpHookCalls(hook);
}

async function setupTeamWithConnector() {
  const t = newRoom();
  const { teamId, admin } = await newTeam(t);
  const token = await tokenFor();
  await mcp(t, "server/discover", {}, token);
  const [pending] = await admin.as.query(api.connectors.list, {});
  const approved = await admin.as.mutation(api.connectors.approve, {
    teamId,
    connectorId: pending!.connectorId,
    name: "Dot",
    scopes: ["room.read", "messages.post", "work.manage"],
  });
  const adminMe = await admin.as.query(api.members.me, { teamId });
  const projectAId = await admin.as.mutation(api.projects.create, { teamId, name: "Launch" });
  const projectBId = await admin.as.mutation(api.projects.create, { teamId, name: "Infra" });
  const allProjects = await admin.as.query(api.projects.list, { teamId });
  const projectA = allProjects.find((p) => p.projectId === projectAId)!;
  const projectB = allProjects.find((p) => p.projectId === projectBId)!;
  return { t, teamId, admin, adminMemberId: adminMe.memberId, token, approved, projectA, projectB };
}

describe("SEP-3415 room.task.changed on remote /mcp", () => {
  test("validates arguments, supports readyOnly and projectId filtering, and cascades ready events when prerequisite tasks close", async () => {
    const { t, teamId, admin, adminMemberId, token, projectA, projectB } = await setupTeamWithConnector();

    // 1. events/list advertises room.task.changed with optional projectId and readyOnly
    const listed = await mcp(t, "events/list", {}, token);
    const desc = listed.body.result.events.find((e: { name: string }) => e.name === "room.task.changed");
    expect(desc).toBeDefined();
    expect(desc.delivery).toEqual(["webhook", "poll"]);
    expect(desc.inputSchema.properties.projectId).toBeDefined();
    expect(desc.inputSchema.properties.readyOnly).toBeDefined();

    // 2. Argument validation rejects non-boolean readyOnly, unknown args, and foreign projectId
    const badReady = await mcp(
      t,
      "events/poll",
      { name: "room.task.changed", arguments: { readyOnly: "yes" }, cursor: null },
      token,
    );
    expect(badReady.body.error.code).toBe(-32602);

    const badKey = await mcp(
      t,
      "events/poll",
      { name: "room.task.changed", arguments: { unknown: 1 }, cursor: null },
      token,
    );
    expect(badKey.body.error.code).toBe(-32602);

    const badProject = await mcp(
      t,
      "events/poll",
      { name: "room.task.changed", arguments: { projectId: "not_a_project_id" }, cursor: null },
      token,
    );
    expect(badProject.body.error.code).toBe(-32024);

    // 3. Establish poll cursor & subscribe TWO webhooks:
    //    - allHook: all task events in projectA
    //    - readyHook: ONLY readyOnly task events in projectA
    const basePoll = await mcp(
      t,
      "events/poll",
      { name: "room.task.changed", arguments: { projectId: projectA.projectId }, cursor: null },
      token,
    );
    expect(basePoll.body.result.events).toEqual([]);
    const pollCursor = basePoll.body.result.cursor as string;

    const allHook = await fakeMcpHook();
    const readyHook = await fakeMcpHook();
    const subAll = await mcp(
      t,
      "events/subscribe",
      {
        name: "room.task.changed",
        arguments: { projectId: projectA.projectId },
        delivery: { mode: "webhook", url: allHook.url, secret: SECRET },
        cursor: null,
      },
      token,
    );
    expect(subAll.body.error).toBeUndefined();
    const subReady = await mcp(
      t,
      "events/subscribe",
      {
        name: "room.task.changed",
        arguments: { projectId: projectA.projectId, readyOnly: true },
        delivery: { mode: "webhook", url: readyHook.url, secret: SECRET },
        cursor: null,
      },
      token,
    );
    expect(subReady.body.error).toBeUndefined();

    // 4. Create a 2-step DAG plan in projectA (step1 unblocked, step2 needs step1) + unrelated task in projectB
    const plan = await admin.as.mutation(api.tasks.createMany, {
      teamId,
      tasks: [
        { key: "build", title: "Build artifact", projectId: projectA.projectId },
        { key: "deploy", title: "Deploy artifact", projectId: projectA.projectId, needs: ["build"] },
      ],
    });
    const buildId = plan.tasks[0]!.taskId;
    const deployId = plan.tasks[1]!.taskId;
    await admin.as.mutation(api.tasks.create, {
      teamId,
      title: "Unrelated infra task",
      projectId: projectB.projectId,
    });

    // allHook receives verification + build (created, ready:true) + deploy (created, ready:false); NOT projectB!
    const allCallsAfterCreate = await waitForCalls(t, allHook, 3);
    const allEvents1 = allCallsAfterCreate.slice(1).map((c) => JSON.parse(c.body));
    expect(allEvents1).toHaveLength(2);
    expect(allEvents1[0]).toMatchObject({
      name: "room.task.changed",
      data: { taskId: buildId, change: "created", ready: true, openNeedIds: [], projectId: projectA.projectId },
    });
    expect(allEvents1[1]).toMatchObject({
      name: "room.task.changed",
      data: { taskId: deployId, change: "created", ready: false, openNeedIds: [buildId] },
    });

    // readyHook receives ONLY verification + build (skips blocked deploy and skips projectB!)
    const readyCallsAfterCreate = await waitForCalls(t, readyHook, 2);
    expect(readyCallsAfterCreate).toHaveLength(2);
    expect(JSON.parse(readyCallsAfterCreate[1]!.body)).toMatchObject({
      name: "room.task.changed",
      data: { taskId: buildId, change: "created", ready: true },
    });

    // 5. Cosmetic title update on already-ready buildId -> allHook gets "updated", readyHook gets NOTHING!
    await admin.as.mutation(api.tasks.update, {
      teamId,
      taskId: buildId,
      title: "Build release artifact",
    });
    const allCallsAfterEdit = await waitForCalls(t, allHook, 4);
    expect(JSON.parse(allCallsAfterEdit[3]!.body)).toMatchObject({
      data: { taskId: buildId, change: "updated", title: "Build release artifact", ready: true },
    });
    expect(await mcpHookCalls(readyHook)).toHaveLength(2);

    // 6. Close buildId via tasks.keepRun -> emits "closed" for buildId AND cascades "ready" for deployId!
    const buildRunId = await t.run(async (ctx) =>
      ctx.db.insert("runs", {
        teamId,
        taskId: buildId,
        title: "Build run",
        harness: "codex",
        state: "done",
        stateChangedAt: Date.now(),
        driverId: adminMemberId,
        startedBy: adminMemberId,
      }),
    );
    await admin.as.mutation(api.tasks.keepRun, {
      teamId,
      taskId: buildId,
      runId: buildRunId,
    });

    // allHook receives closed(buildId) + ready(deployId)
    const allCallsAfterClose = await waitForCalls(t, allHook, 6);
    const closeAndUnblock = allCallsAfterClose.slice(4).map((c) => JSON.parse(c.body));
    expect(closeAndUnblock[0]).toMatchObject({
      data: { taskId: buildId, change: "closed", ready: false, keptRunId: buildRunId },
    });
    expect(closeAndUnblock[1]).toMatchObject({
      data: { taskId: deployId, change: "ready", ready: true, openNeedIds: [] },
    });

    // readyHook wakes up specifically for deployId becoming ready (skipping buildId's "closed")!
    const readyCallsAfterClose = await waitForCalls(t, readyHook, 3);
    expect(readyCallsAfterClose).toHaveLength(3);
    expect(readyCallsAfterClose[2]!.verified).toBe(true);
    expect(JSON.parse(readyCallsAfterClose[2]!.body)).toMatchObject({
      name: "room.task.changed",
      data: { taskId: deployId, change: "ready", ready: true, openNeedIds: [] },
    });

    // 7. events/poll with readyOnly: true returns ONLY the 2 readiness transitions in projectA
    const readyPoll = await mcp(
      t,
      "events/poll",
      {
        name: "room.task.changed",
        arguments: { projectId: projectA.projectId, readyOnly: true },
        cursor: pollCursor,
      },
      token,
    );
    expect(readyPoll.body.result.events.map((e: any) => [e.data.taskId, e.data.change])).toEqual([
      [buildId, "created"],
      [deployId, "ready"],
    ]);

    // 8. Concurrent closure of two prerequisites (A and B) before either background cascade runs
    //    MUST emit exactly ONE `ready` transition for C (deduplicated via readyNotifiedAt)!
    const multiPlan = await admin.as.mutation(api.tasks.createMany, {
      teamId,
      tasks: [
        { key: "pA", title: "Prereq A", projectId: projectA.projectId },
        { key: "pB", title: "Prereq B", projectId: projectA.projectId },
        { key: "pC", title: "Join C", projectId: projectA.projectId, needs: ["pA", "pB"] },
      ],
    });
    const taskA = multiPlan.tasks[0]!.taskId;
    const taskB = multiPlan.tasks[1]!.taskId;
    const taskC = multiPlan.tasks[2]!.taskId;
    await t.finishInProgressScheduledFunctions();
    const beforeMultiCloseCursor = (
      await mcp(
        t,
        "events/poll",
        { name: "room.task.changed", arguments: { projectId: projectA.projectId, readyOnly: true }, cursor: null },
        token,
      )
    ).body.result.cursor as string;

    const runA = await t.run(async (ctx) =>
      ctx.db.insert("runs", {
        teamId,
        taskId: taskA,
        title: "Run A",
        harness: "codex",
        state: "done",
        stateChangedAt: Date.now(),
        driverId: adminMemberId,
        startedBy: adminMemberId,
      }),
    );
    const runB = await t.run(async (ctx) =>
      ctx.db.insert("runs", {
        teamId,
        taskId: taskB,
        title: "Run B",
        harness: "codex",
        state: "done",
        stateChangedAt: Date.now(),
        driverId: adminMemberId,
        startedBy: adminMemberId,
      }),
    );
    // Close BOTH A and B back-to-back BEFORE either scheduled cascadeReadyDependents runs!
    await admin.as.mutation(api.tasks.keepRun, { teamId, taskId: taskA, runId: runA });
    await admin.as.mutation(api.tasks.keepRun, { teamId, taskId: taskB, runId: runB });
    await t.finishInProgressScheduledFunctions();

    const afterMultiClose = await mcp(
      t,
      "events/poll",
      {
        name: "room.task.changed",
        arguments: { projectId: projectA.projectId, readyOnly: true },
        cursor: beforeMultiCloseCursor,
      },
      token,
    );
    expect(afterMultiClose.body.result.events.map((e: any) => [e.data.taskId, e.data.change])).toEqual([
      [taskC, "ready"],
    ]);

    // 9. Updating a dependent's title after its prerequisite closes but BEFORE the background
    //    cascade runs MUST emit `"ready"` when claiming the pending transition (never silently
    //    swallowing the transition as `"updated"` and never double-emitting when cascade runs)!
    const racePlan = await admin.as.mutation(api.tasks.createMany, {
      teamId,
      tasks: [
        { key: "rPre", title: "Race prereq", projectId: projectA.projectId },
        { key: "rDep", title: "Race dependent v1", projectId: projectA.projectId, needs: ["rPre"] },
      ],
    });
    const rPre = racePlan.tasks[0]!.taskId;
    const rDep = racePlan.tasks[1]!.taskId;
    await t.finishInProgressScheduledFunctions();
    const beforeRaceCursor = (
      await mcp(
        t,
        "events/poll",
        { name: "room.task.changed", arguments: { projectId: projectA.projectId, readyOnly: true }, cursor: null },
        token,
      )
    ).body.result.cursor as string;

    const rPreRun = await t.run(async (ctx) =>
      ctx.db.insert("runs", {
        teamId,
        taskId: rPre,
        title: "Race prereq run",
        harness: "codex",
        state: "done",
        stateChangedAt: Date.now(),
        driverId: adminMemberId,
        startedBy: adminMemberId,
      }),
    );
    // Close rPre, then IMMEDIATELY update rDep's title BEFORE scheduled cascadeReadyDependents runs!
    await admin.as.mutation(api.tasks.keepRun, { teamId, taskId: rPre, runId: rPreRun });
    await admin.as.mutation(api.tasks.update, {
      teamId,
      taskId: rDep,
      title: "Race dependent v2",
    });
    await t.finishInProgressScheduledFunctions();

    const afterRacePoll = await mcp(
      t,
      "events/poll",
      {
        name: "room.task.changed",
        arguments: { projectId: projectA.projectId, readyOnly: true },
        cursor: beforeRaceCursor,
      },
      token,
    );
    expect(
      afterRacePoll.body.result.events.map((e: any) => [e.data.taskId, e.data.change, e.data.title]),
    ).toEqual([[rDep, "ready", "Race dependent v2"]]);
  });

  test("enforces ADR 0049 channel-limited keys and ADR 0016 private-channel task redaction live on poll and webhook", async () => {
    const { t, teamId, admin, adminMemberId, token, approved, projectA, projectB } = await setupTeamWithConnector();

    // Limit connector's key strictly to projectA's channel -> projectB MUST be forbidden!
    await admin.as.mutation(api.agents.setKeyChannels, {
      teamId,
      keyId: approved.keyId,
      channelIds: [projectA.channelId],
    });

    const forbiddenProj = await mcp(
      t,
      "events/poll",
      { name: "room.task.changed", arguments: { projectId: projectB.projectId }, cursor: null },
      token,
    );
    expect(forbiddenProj.body.error.code).toBe(-32024);

    // Baseline poll cursor on all accessible tasks
    const basePoll = await mcp(
      t,
      "events/poll",
      { name: "room.task.changed", arguments: {}, cursor: null },
      token,
    );
    const startCursor = basePoll.body.result.cursor as string;

    // Create a task in disallowed projectB (must emit ZERO events) and an allowed task in projectA
    await admin.as.mutation(api.tasks.create, {
      teamId,
      title: "Secret projectB work",
      projectId: projectB.projectId,
    });
    const allowedTaskId = await admin.as.mutation(api.tasks.create, {
      teamId,
      title: "Allowed projectA work",
      projectId: projectA.projectId,
    });

    // Create a private channel (without Dot!) and a private task originating from it (ADR 0016)
    const secretChannelId = await admin.as.mutation(api.channels.createPrivate, {
      teamId,
      name: "exec-only",
    });
    // Allow Dot's key across all channels now so we specifically test ADR 0016 private-channel redaction
    await admin.as.mutation(api.agents.setKeyChannels, {
      teamId,
      keyId: approved.keyId,
      channelIds: null,
    });
    const privateTaskId = await t.run(async (ctx) =>
      ctx.db.insert("tasks", {
        teamId,
        projectId: projectA.projectId,
        title: "Top secret board acquisition",
        ownerId: adminMemberId,
        createdBy: adminMemberId,
        directChannelId: secretChannelId,
        needs: [allowedTaskId],
      }),
    );
    // Update the private task's description to emit a room.task.changed event
    await admin.as.mutation(api.tasks.update, {
      teamId,
      taskId: privateTaskId,
      description: "Confidential details",
    });

    // Poll ALL task events: allowedTaskId shows raw title; privateTaskId is REDACTED (private:true, ready:false, openNeedIds:[]); projectB never emitted!
    const allPolled = await mcp(
      t,
      "events/poll",
      { name: "room.task.changed", arguments: {}, cursor: startCursor },
      token,
    );
    const events = allPolled.body.result.events as Array<{ data: Record<string, unknown> }>;
    expect(events.some((e) => String(e.data.title).includes("Secret projectB work"))).toBe(false);
    const allowedEv = events.find((e) => e.data.taskId === allowedTaskId);
    expect(allowedEv?.data).toMatchObject({ title: "Allowed projectA work", private: false, ready: true });
    const privateEv = events.find((e) => e.data.taskId === privateTaskId);
    expect(privateEv?.data).toMatchObject({ private: true, ready: false, openNeedIds: [] });
    expect(String(privateEv?.data.title)).not.toContain("Top secret board acquisition");

    // Also verify live redaction clears openNeedIds when channel access is revoked AFTER emission:
    await admin.as.mutation(api.channels.addMembers, {
      teamId,
      channelId: secretChannelId,
      memberIds: [approved.memberId],
    });
    const beforePrivMemberEv = (
      await mcp(t, "events/poll", { name: "room.task.changed", arguments: {}, cursor: null }, token)
    ).body.result.cursor as string;
    await admin.as.mutation(api.tasks.update, {
      teamId,
      taskId: privateTaskId,
      description: "Visible while in channel",
    });
    await admin.as.mutation(api.channels.removeMember, {
      teamId,
      channelId: secretChannelId,
      memberId: approved.memberId,
    });
    const afterRevokedPoll = await mcp(
      t,
      "events/poll",
      { name: "room.task.changed", arguments: {}, cursor: beforePrivMemberEv },
      token,
    );
    expect(afterRevokedPoll.body.result.events).toHaveLength(1);
    expect(afterRevokedPoll.body.result.events[0].data).toMatchObject({
      taskId: privateTaskId,
      private: true,
      ready: false,
      openNeedIds: [],
    });
    expect(String(afterRevokedPoll.body.result.events[0].data.title)).not.toContain(
      "Top secret board acquisition",
    );

    // Key-aware redaction (ADR 0049 + ADR 0016): agent IS a member of secretChannelId, task is filed
    // under allowed projectA, but key is narrowed to [projectA.channelId] (excluding secretChannelId).
    // Both newly emitted events AND historical events emitted before narrowing MUST be redacted!
    await admin.as.mutation(api.channels.addMembers, {
      teamId,
      channelId: secretChannelId,
      memberIds: [approved.memberId],
    });
    const beforeKeyNarrowCursor = (
      await mcp(t, "events/poll", { name: "room.task.changed", arguments: {}, cursor: null }, token)
    ).body.result.cursor as string;
    // Emit while key still allows all channels (unredacted at emit time)
    await admin.as.mutation(api.tasks.update, {
      teamId,
      taskId: privateTaskId,
      description: "Before narrowing key",
    });
    // Now narrow the key to ONLY projectA.channelId (excluding secretChannelId!)
    await admin.as.mutation(api.agents.setKeyChannels, {
      teamId,
      keyId: approved.keyId,
      channelIds: [projectA.channelId],
    });
    // Emit another update AFTER narrowing key (must be redacted at emit time too!)
    await admin.as.mutation(api.tasks.update, {
      teamId,
      taskId: privateTaskId,
      description: "After narrowing key",
    });
    const narrowedPoll = await mcp(
      t,
      "events/poll",
      { name: "room.task.changed", arguments: { projectId: projectA.projectId }, cursor: beforeKeyNarrowCursor },
      token,
    );
    expect(narrowedPoll.body.result.events).toHaveLength(2);
    for (const ev of narrowedPoll.body.result.events as Array<{ data: Record<string, unknown> }>) {
      expect(ev.data).toMatchObject({
        taskId: privateTaskId,
        private: true,
        ready: false,
        openNeedIds: [],
      });
      expect(String(ev.data.title)).not.toContain("Top secret board acquisition");
    }
    // Restore unrestricted key for remaining assertions
    await admin.as.mutation(api.agents.setKeyChannels, {
      teamId,
      keyId: approved.keyId,
      channelIds: null,
    });
    await admin.as.mutation(api.channels.removeMember, {
      teamId,
      channelId: secretChannelId,
      memberId: approved.memberId,
    });

    // Poll readyOnly: true -> privateTaskId MUST NOT appear!
    const readyPolled = await mcp(
      t,
      "events/poll",
      { name: "room.task.changed", arguments: { readyOnly: true }, cursor: startCursor },
      token,
    );
    expect(readyPolled.body.result.events.map((e: any) => e.data.taskId)).toEqual([allowedTaskId]);

    // Clearing needs on a blocked task via tasks.update emits change: "ready"
    const blockerId = await admin.as.mutation(api.tasks.create, {
      teamId,
      title: "Blocker",
      projectId: projectA.projectId,
    });
    const blockedId = await admin.as.mutation(api.tasks.create, {
      teamId,
      title: "Waiting task",
      projectId: projectA.projectId,
      needs: [blockerId],
    });
    const beforeClear = (
      await mcp(t, "events/poll", { name: "room.task.changed", arguments: { readyOnly: true }, cursor: null }, token)
    ).body.result.cursor as string;
    await admin.as.mutation(api.tasks.update, {
      teamId,
      taskId: blockedId,
      needs: null,
    });
    const afterClear = await mcp(
      t,
      "events/poll",
      { name: "room.task.changed", arguments: { readyOnly: true }, cursor: beforeClear },
      token,
    );
    expect(afterClear.body.result.events).toHaveLength(1);
    expect(afterClear.body.result.events[0].data).toMatchObject({
      taskId: blockedId,
      change: "ready",
      ready: true,
      openNeedIds: [],
    });
  });
});
