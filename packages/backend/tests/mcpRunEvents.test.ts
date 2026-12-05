/**
 * Remote `/mcp` SEP-3415 `room.run.changed` events: hosted assistants wake on run transitions
 * (`working`, `waiting`, `done`, `failed`, `stopped`) without polling `runs.changes`.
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
  vi.useRealTimers();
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
  return (await res.json()) as Array<{ headers: Record<string, string>; body: string; verified: boolean }>;
}

async function waitForEvents(
  t: Room,
  hook: { id: string },
  minEvents: number,
): Promise<Array<{ verified: boolean; payload: any }>> {
  const deadline = Date.now() + 5_000;
  let last: Array<{ verified: boolean; payload: any }> = [];
  while (Date.now() < deadline) {
    await t.finishInProgressScheduledFunctions();
    const calls = await mcpHookCalls(hook);
    last = calls
      .map((c) => ({ verified: c.verified, payload: JSON.parse(c.body) }))
      .filter((x) => x.payload.type !== "verification");
    if (last.length >= minEvents) return last;
    await sleep(15);
  }
  return last;
}

async function setupConnectorWithMachine() {
  const t = newRoom();
  const { admin, teamId } = await newTeam(t);
  const token = await tokenFor();
  await mcp(t, "server/discover", {}, token);
  const [pending] = await admin.as.query(api.connectors.list, {});
  await admin.as.mutation(api.connectors.approve, {
    teamId,
    connectorId: pending!.connectorId,
    name: "Dot",
    scopes: ["room.read", "messages.post", "runs.start", "terminals.drive"],
  });
  const { code } = await admin.as.mutation(api.machines.createPairingCode, { teamId, name: "mac" });
  const { token: bridgeToken, machineId } = await t.mutation(api.bridge.pair, {
    code,
    hostname: "mac.local",
    os: "darwin",
  });
  await t.mutation(api.bridge.send, {
    token: bridgeToken,
    messages: [
      {
        v: 1,
        type: "register_machine",
        hostname: "mac.local",
        os: "darwin",
        bridgeVersion: "0.1.0",
        tools: [],
        limits: { mostOpenAccess: "open", slots: 2, longestProfileMs: 86_400_000 },
      },
    ],
  });
  return { t, admin, teamId, token, bridgeToken, machineId };
}

describe("SEP-3415 room.run.changed on remote /mcp", () => {
  test("events/list exposes room.run.changed, webhooks fire on bridge state changes + runs.stop, and runId filter isolates runs + enforces access", async () => {
    const { t, admin, teamId, token, bridgeToken, machineId } = await setupConnectorWithMachine();

    // 1. events/list advertises room.run.changed
    const listed = await mcp(t, "events/list", {}, token);
    expect(listed.status).toBe(200);
    expect(listed.body.error).toBeUndefined();
    const desc = listed.body.result.events.find((e: any) => e.name === "room.run.changed");
    expect(desc).toBeDefined();
    expect(desc.delivery).toEqual(["webhook", "poll"]);
    expect(desc.inputSchema.properties).toHaveProperty("runId");

    // 2. Connector starts two shell runs via /mcp tools/call
    const start1 = await mcp(
      t,
      "tools/call",
      { name: "runs_start", arguments: { machineId, harness: "shell", command: "echo one" } },
      token,
    );
    const run1 = JSON.parse(start1.body.result.content[0].text) as { runId: string; terminalId: string };
    const start2 = await mcp(
      t,
      "tools/call",
      { name: "runs_start", arguments: { machineId, harness: "shell", command: "echo two" } },
      token,
    );
    const run2 = JSON.parse(start2.body.result.content[0].text) as { runId: string; terminalId: string };

    // 3. Subscribe two webhooks: one unfiltered, one scoped to run1
    const allHook = await fakeMcpHook();
    const run1Hook = await fakeMcpHook();
    const subAll = await mcp(
      t,
      "events/subscribe",
      { name: "room.run.changed", delivery: { mode: "webhook", url: allHook.url, secret: SECRET }, cursor: null },
      token,
    );
    expect(subAll.body.error).toBeUndefined();
    const subRun1 = await mcp(
      t,
      "events/subscribe",
      {
        name: "room.run.changed",
        arguments: { runId: run1.runId },
        delivery: { mode: "webhook", url: run1Hook.url, secret: SECRET },
        cursor: null,
      },
      token,
    );
    expect(subRun1.body.error).toBeUndefined();

    // 4. Bridge drives run1 -> working -> waiting (question) -> done, and run2 -> stopped
    await t.mutation(api.bridge.send, {
      token: bridgeToken,
      messages: [
        { v: 1, type: "terminal_started", terminalId: run1.terminalId, localRef: "p1", title: "One", tool: "shell", access: "watch" },
        { v: 1, type: "run_state_changed", source: { kind: "terminal", terminalId: run1.terminalId }, state: "working" },
        { v: 1, type: "run_state_changed", source: { kind: "terminal", terminalId: run1.terminalId }, state: "waiting", prompt: { kind: "question", text: "Deploy now?" } },
        { v: 1, type: "terminal_ended", terminalId: run1.terminalId, reason: "exited", exitCode: 0 },
      ],
    });
    await mcp(t, "tools/call", { name: "runs_stop", arguments: { runId: run2.runId } }, token);

    const allEvents = await waitForEvents(t, allHook, 4);
    const run1Events = await waitForEvents(t, run1Hook, 3);

    expect(allEvents.every((e) => e.verified)).toBe(true);
    expect(run1Events.every((e) => e.verified)).toBe(true);
    expect(run1Events).toHaveLength(3);
    // Webhook deliveries scheduled in one batch run concurrently, so HTTP arrival order is
    // non-deterministic; verify the delivered set here and canonical order via events/poll.
    expect(new Set(run1Events.map((e) => e.payload.data.state))).toEqual(
      new Set(["working", "waiting", "done"]),
    );
    expect(
      run1Events.find((e) => e.payload.data.state === "waiting")?.payload.data.promptText,
    ).toBe("Deploy now?");
    expect(run1Events.every((e) => e.payload.data.runId === run1.runId)).toBe(true);
    // Unfiltered subscription sees both run1's transitions AND run2's stop!
    expect(allEvents.some((e) => e.payload.data.runId === run2.runId && e.payload.data.state === "stopped")).toBe(true);

    // 5. Polling preserves canonical emission order and isolates runs by runId filter
    const polledRun1 = await mcp(
      t,
      "events/poll",
      { name: "room.run.changed", arguments: { runId: run1.runId }, cursor: "ev1:0" },
      token,
    );
    expect(polledRun1.body.result.events.map((e: any) => e.data.state)).toEqual([
      "working",
      "waiting",
      "done",
    ]);
    const polled = await mcp(
      t,
      "events/poll",
      { name: "room.run.changed", arguments: { runId: run2.runId }, cursor: "ev1:0" },
      token,
    );
    expect(polled.body.result.events).toHaveLength(1);
    expect(polled.body.result.events[0].data).toMatchObject({ runId: run2.runId, state: "stopped" });

    // 6. Access control: another member's run (started by Julio, not Dot) is refused -32024 Forbidden
    const julioRun = await admin.as.mutation(api.runs.start, { teamId, machineId, harness: "shell", command: "echo julio" });
    const denied = await mcp(
      t,
      "events/poll",
      { name: "room.run.changed", arguments: { runId: julioRun.runId }, cursor: null },
      token,
    );
    expect(denied.body.error.code).toBe(-32024);
  });

  test("given-run progress reports (runs.report) emit room.run.changed to the connector that started the run", async () => {
    const { t, admin, teamId, token } = await setupConnectorWithMachine();
    // Create a second agent that receives a given run from Dot
    const workerId = await admin.as.mutation(api.agents.add, { teamId, name: "Worker", connection: "http" });
    const { secret: workerKey } = await admin.as.mutation(api.agents.createKey, {
      teamId,
      agentId: workerId,
      name: "worker-key",
      scopes: ["room.read", "messages.post"],
    });
    const started = await mcp(
      t,
      "tools/call",
      { name: "runs_start", arguments: { via: "agent", agentId: workerId, prompt: "Check build" } },
      token,
    );
    const { runId } = JSON.parse(started.body.result.content[0].text) as { runId: string };

    // Subscribe to room.run.changed for that run
    const hook = await fakeMcpHook();
    const sub = await mcp(
      t,
      "events/subscribe",
      {
        name: "room.run.changed",
        arguments: { runId },
        delivery: { mode: "webhook", url: hook.url, secret: SECRET },
        cursor: null,
      },
      token,
    );
    expect(sub.body.error).toBeUndefined();

    // Worker reports waiting -> done via HTTP Room API
    for (const args of [
      { runId, state: "waiting", message: "Need API key" },
      { runId, state: "done", message: "All green" },
    ]) {
      const resp = await t.fetch("/api/v1/call", {
        method: "POST",
        headers: { "content-type": "application/json", authorization: `Bearer ${workerKey}` },
        body: JSON.stringify({ fn: "runs.report", args }),
      });
      expect(resp.status).toBe(200);
    }

    const events = await waitForEvents(t, hook, 2);
    expect(events).toHaveLength(2);
    expect(events.every((e) => e.verified)).toBe(true);
    // Concurrent webhook deliveries can arrive in either order over HTTP; assert the delivered
    // set here and canonical emission order via events/poll.
    expect(new Set(events.map((e) => e.payload.data.state))).toEqual(new Set(["waiting", "done"]));
    expect(events.find((e) => e.payload.data.state === "waiting")?.payload.data.promptText).toBe(
      "Need API key",
    );
    const polled = await mcp(
      t,
      "events/poll",
      { name: "room.run.changed", arguments: { runId }, cursor: "ev1:0" },
      token,
    );
    expect(polled.body.result.events.map((e: any) => e.data.state)).toEqual(["waiting", "done"]);
  });
});
