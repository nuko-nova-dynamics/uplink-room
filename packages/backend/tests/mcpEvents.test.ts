/**
 * SEP-3415 MCP Events (`io.modelcontextprotocol/events`) on Uplink Room's remote MCP connector
 * (`/mcp`, ADR 0031, ADR 0052). Covers capability negotiation, `events/list`, `events/poll`,
 * `events/subscribe`, `events/unsubscribe`, SEP-2243 `Mcp-Name` validation, Standard Webhooks
 * HMAC-SHA256 signing & rotation, endpoint verification challenge + well-known bypass, retries,
 * revocation `terminated` envelopes, `reach: "mcp_events"`, and real end-to-end wake-up + reply.
 */
import { afterEach, beforeEach, describe, expect, inject, test, vi } from "vitest";
import { api, internal } from "../convex/_generated/api";
import { setResolverForTests } from "../convex/lib/a2a/guardedFetch";
import { setMcpEventRetryDelaysForTests } from "../convex/lib/mcpEvents";
import { CLIENT_ID as CLI_CLIENT_ID, fakeClerk, type FakeClerk } from "./fakeClerk";
import { addTeammate, newRoom, newTeam, type Room } from "./setup";
import { sleep } from "./a2a/helpers";

const SITE = "https://some.convex.site";
const RESOURCE = `${SITE}/mcp`;
const DOT_CLIENT = "https://chatgpt.com/oauth/mcp-client-metadata";
const JULIO = { subject: "user_Julio" };
const MODERN = "2026-07-28";

/** Valid 32-byte Standard Webhooks signing secrets (`whsec_<base64>`). */
const SECRET_A = `whsec_${Buffer.from("0123456789abcdef0123456789abcdef").toString("base64")}`;
const SECRET_B = `whsec_${Buffer.from("fedcba9876543210fedcba9876543210").toString("base64")}`;

let clerk: FakeClerk;

beforeEach(async () => {
  clerk = await fakeClerk();
  vi.stubEnv("CLERK_JWT_ISSUER_DOMAIN", clerk.issuer);
  vi.stubEnv("CLERK_CLI_CLIENT_ID", CLI_CLIENT_ID);
  vi.stubEnv("CONVEX_SITE_URL", SITE);
  // Allow Clerk JWKS fake fetch while letting localhost fakeAgents hook requests pass through to real fetch!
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
  setResolverForTests(undefined);
  setMcpEventRetryDelaysForTests(undefined);
  vi.useRealTimers();
});

type Rpc = { status: number; headers: Headers; body: any };
type McpHook = { id: string; url: string };
type McpHookCall = {
  headers: Record<string, string | string[] | undefined>;
  body: string;
  receivedAt: number;
  verified: boolean;
};

async function fakeMcpHook(
  options: {
    secrets?: string[];
    failChallenge?: boolean;
    wrongChallenge?: boolean;
    statuses?: number[];
    useWellKnown?: boolean;
  } = {},
): Promise<McpHook> {
  const response = await fetch(`${inject("fakeAgents")}/mcp-hooks`, {
    method: "POST",
    body: JSON.stringify(options),
  });
  return (await response.json()) as McpHook;
}

async function updateMcpHook(
  hook: McpHook,
  patch: {
    secrets?: string[];
    statuses?: number[];
    failChallenge?: boolean;
    wrongChallenge?: boolean;
  },
): Promise<void> {
  await fetch(`${inject("fakeAgents")}/mcp-hooks/${hook.id}/options`, {
    method: "POST",
    body: JSON.stringify(patch),
  });
}

async function mcpHookCalls(hook: McpHook): Promise<McpHookCall[]> {
  return (await (
    await fetch(`${inject("fakeAgents")}/mcp-hooks/${hook.id}/calls`)
  ).json()) as McpHookCall[];
}

async function until<T>(
  t: Room,
  read: () => Promise<T>,
  ok: (value: T) => boolean,
  ms = 10_000,
): Promise<T> {
  const end = Date.now() + ms;
  let last: T | undefined;
  while (Date.now() < end) {
    await t.finishInProgressScheduledFunctions();
    last = await read();
    if (ok(last)) return last;
    await sleep(15);
  }
  throw new Error(`Timed out waiting for condition. Last value: ${JSON.stringify(last, null, 2)}`);
}

async function rpc(
  t: Room,
  token: string,
  method: string,
  params: Record<string, unknown> = {},
  opts: { headers?: Record<string, string>; omitMcpName?: boolean; clientName?: string } = {},
): Promise<Rpc> {
  const headers: Record<string, string> = {
    "content-type": "application/json",
    accept: "application/json, text/event-stream",
    authorization: `Bearer ${token}`,
    "mcp-protocol-version": MODERN,
    "mcp-method": method,
  };
  if (
    !opts.omitMcpName &&
    (method === "tools/call" ||
      method === "events/poll" ||
      method === "events/subscribe" ||
      method === "events/unsubscribe") &&
    typeof params.name === "string"
  ) {
    headers["mcp-name"] = params.name;
  }
  const body = {
    jsonrpc: "2.0",
    id: 1,
    method,
    params: {
      ...params,
      _meta: {
        "io.modelcontextprotocol/protocolVersion": MODERN,
        "io.modelcontextprotocol/clientInfo": {
          name: opts.clientName ?? "ChatGPT Dot",
          version: "1.0.0",
        },
        "io.modelcontextprotocol/clientCapabilities": {
          extensions: { "io.modelcontextprotocol/events": {} },
        },
      },
    },
  };
  const response = await t.fetch("/mcp", {
    method: "POST",
    headers: { ...headers, ...opts.headers },
    body: JSON.stringify(body),
  });
  const text = await response.text();
  return {
    status: response.status,
    headers: response.headers,
    body: text ? JSON.parse(text) : null,
  };
}

function connectorToken(subject = JULIO.subject, clientId = DOT_CLIENT) {
  return clerk.accessToken({ subject }, { clientId, resource: RESOURCE });
}

/** Creates a team with an approved remote MCP connector ("ChatGPT Dot") and a teammate Ana. */
async function dotTeam() {
  const t = newRoom();
  const { teamId, admin } = await newTeam(t);
  const ana = await addTeammate(t, teamId, admin, "Ana");
  const token = await connectorToken();

  // First call registers the pending connector.
  const disc = await rpc(t, token, "server/discover");
  expect(disc.status).toBe(200);
  const pending = await admin.as.query(api.connectors.list, {});
  expect(pending).toHaveLength(1);
  const { agentId, memberId, keyId } = await admin.as.mutation(api.connectors.approve, {
    teamId,
    connectorId: pending[0]!.connectorId,
    name: "ChatGPT Dot",
    scopes: ["room.read", "messages.post", "work.manage"],
  });
  const channels = await admin.as.query(api.channels.list, { teamId });
  const general = channels.find((c) => c.name === "general")!.channelId;
  return {
    t,
    teamId,
    admin,
    ana,
    token,
    connectorId: pending[0]!.connectorId,
    agentId,
    dotMemberId: memberId,
    keyId,
    general,
  };
}

describe("SEP-3415 capability discovery and routing headers", () => {
  test("server/discover advertises io.modelcontextprotocol/events and events/list describes room event types", async () => {
    const { t, token } = await dotTeam();

    const discover = await rpc(t, token, "server/discover");
    expect(discover.status).toBe(200);
    expect(
      discover.body.result.capabilities.extensions?.["io.modelcontextprotocol/events"],
    ).toEqual({});

    const listed = await rpc(t, token, "events/list");
    expect(listed.status).toBe(200);
    expect(listed.body.result.resultType).toBe("complete");
    const names = listed.body.result.events.map((e: { name: string }) => e.name);
    expect(names).toEqual([
      "room.message.addressed",
      "room.task.assigned",
      "room.task.changed",
      "room.run.changed",
      "room.pair.message",
      "room.channel.message",
    ]);
    for (const ev of listed.body.result.events) {
      expect(ev.delivery).toEqual(["webhook", "poll"]);
      expect(ev.inputSchema).toBeTruthy();
      expect(ev.payloadSchema).toBeTruthy();
    }
  });

  test("enforces SEP-2243 Mcp-Name header on events/poll, events/subscribe, events/unsubscribe and refuses events/stream", async () => {
    const { t, token } = await dotTeam();

    const missing = await rpc(
      t,
      token,
      "events/poll",
      { name: "room.message.addressed", arguments: {}, cursor: null },
      { omitMcpName: true },
    );
    expect(missing.status).toBe(400);
    expect(missing.body.error.code).toBe(-32020);

    const mismatch = await rpc(
      t,
      token,
      "events/poll",
      { name: "room.message.addressed", arguments: {}, cursor: null },
      { headers: { "mcp-name": "room.task.assigned" } },
    );
    expect(mismatch.status).toBe(400);
    expect(mismatch.body.error.code).toBe(-32020);

    const stream = await rpc(
      t,
      token,
      "events/stream",
      { name: "room.message.addressed", arguments: {}, cursor: null },
      { headers: { "mcp-name": "room.message.addressed" } },
    );
    expect(stream.body.error.code).toBe(-32026);
    expect(stream.body.error.data).toMatchObject({ feature: "deliveryMode", value: "push" });
  });
});

describe("SEP-3415 poll delivery", () => {
  test("pending connector is refused Forbidden (-32024); approved connector polls addressed mentions, DMs, thread replies, and tasks with cursors", async () => {
    const t = newRoom();
    const { teamId, admin } = await newTeam(t);
    const ana = await addTeammate(t, teamId, admin, "Ana");
    const token = await connectorToken();

    // Unapproved connector cannot poll.
    const forbidden = await rpc(t, token, "events/poll", {
      name: "room.message.addressed",
      arguments: {},
      cursor: null,
    });
    expect(forbidden.body.error.code).toBe(-32024);

    // Approve connector.
    const [pending] = await admin.as.query(api.connectors.list, {});
    const { agentId, memberId: dotMemberId } = await admin.as.mutation(api.connectors.approve, {
      teamId,
      connectorId: pending!.connectorId,
      name: "ChatGPT Dot",
      scopes: ["room.read", "messages.post", "work.manage"],
    });
    const channels = await admin.as.query(api.channels.list, { teamId });
    const general = channels.find((c) => c.name === "general")!.channelId;

    // Initial poll with cursor: null returns empty events + fresh cursor.
    const initPoll = await rpc(t, token, "events/poll", {
      name: "room.message.addressed",
      arguments: {},
      cursor: null,
    });
    expect(initPoll.status).toBe(200);
    expect(initPoll.body.result).toMatchObject({
      resultType: "complete",
      events: [],
      truncated: false,
      hasMore: false,
    });
    expect(typeof initPoll.body.result.cursor).toBe("string");
    let cursor: string = initPoll.body.result.cursor;

    // Unaddressed message produces NO event.
    await ana.as.mutation(api.messages.post, {
      teamId,
      channelId: general,
      body: "anyone around for coffee?",
    });
    const quiet = await rpc(t, token, "events/poll", {
      name: "room.message.addressed",
      arguments: {},
      cursor,
    });
    expect(quiet.body.result.events).toEqual([]);

    // Mention + DM produce 2 events; maxEvents: 1 pages with hasMore: true.
    const m1 = await ana.as.mutation(api.messages.post, {
      teamId,
      channelId: general,
      body: `<@${dotMemberId}> please review pricing`,
    });
    const dmChannel = (
      await ana.as.mutation(api.channels.openDirect, { teamId, memberIds: [dotMemberId] })
    ).channelId;
    const m2 = await ana.as.mutation(api.messages.post, {
      teamId,
      channelId: dmChannel,
      body: "also send the slide deck link",
    });

    const page1 = await rpc(t, token, "events/poll", {
      name: "room.message.addressed",
      arguments: {},
      cursor,
      maxEvents: 1,
    });
    expect(page1.body.result.events).toHaveLength(1);
    expect(page1.body.result.hasMore).toBe(true);
    const ev1 = page1.body.result.events[0];
    expect(ev1.eventId).toMatch(/^evt_[A-Za-z0-9_-]+$/);
    expect(ev1.name).toBe("room.message.addressed");
    expect(ev1.data).toMatchObject({
      messageId: m1,
      channelId: general,
      fromName: "Ana",
      isYourPerson: false,
    });

    const page2 = await rpc(t, token, "events/poll", {
      name: "room.message.addressed",
      arguments: {},
      cursor: page1.body.result.cursor,
      maxEvents: 10,
    });
    expect(page2.body.result.events).toHaveLength(1);
    expect(page2.body.result.hasMore).toBe(false);
    expect(page2.body.result.events[0].data).toMatchObject({
      messageId: m2,
      channelId: dmChannel,
      channelKind: "direct",
    });

    // Filtering by a private channel the agent cannot see returns Forbidden (-32024).
    const secretChannel = await ana.as.mutation(api.channels.createPrivate, {
      teamId,
      name: "exec-private",
    });
    const privPoll = await rpc(t, token, "events/poll", {
      name: "room.message.addressed",
      arguments: { channelId: secretChannel },
      cursor: null,
    });
    expect(privPoll.body.error.code).toBe(-32024);

    // Given task emits room.task.assigned.
    const taskInit = await rpc(t, token, "events/poll", {
      name: "room.task.assigned",
      arguments: {},
      cursor: null,
    });
    const taskId = await admin.as.mutation(api.tasks.create, {
      teamId,
      title: "Draft launch post",
    });
    const { runId } = await admin.as.mutation(api.runs.start, {
      teamId,
      taskId,
      via: "agent",
      agentId,
      prompt: "Draft the launch blog post.",
    });
    const taskPoll = await rpc(t, token, "events/poll", {
      name: "room.task.assigned",
      arguments: {},
      cursor: taskInit.body.result.cursor,
    });
    expect(taskPoll.body.result.events).toHaveLength(1);
    expect(taskPoll.body.result.events[0].data).toMatchObject({
      runId,
      taskId,
      title: "Draft launch post",
      isYourPerson: true,
    });
  });
});

describe("SEP-3415 webhook delivery, security, retries, and end-to-end wake-up", () => {
  test("rejects invalid whsec_ secret, non-https URL (when insecure disabled), and failed verification without leaking body", async () => {
    const { t, token } = await dotTeam();

    const badSecret = await rpc(t, token, "events/subscribe", {
      name: "room.message.addressed",
      arguments: {},
      delivery: { mode: "webhook", url: "https://example.com/hooks/dot", secret: "not_a_whsec" },
      cursor: null,
    });
    expect(badSecret.body.error.code).toBe(-32602);

    vi.stubEnv("A2A_ALLOW_INSECURE_PEERS", "");
    const httpUrl = await rpc(t, token, "events/subscribe", {
      name: "room.message.addressed",
      arguments: {},
      delivery: { mode: "webhook", url: "http://example.com/hooks/dot", secret: SECRET_A },
      cursor: null,
    });
    expect(httpUrl.body.error.code).toBe(-32602);

    // DNS-rebinding SSRF protection: a public hostname resolving to 169.254.169.254 is blocked at connect time.
    setResolverForTests(async () => [{ address: "169.254.169.254", family: 4 }]);
    const rebind = await rpc(t, token, "events/subscribe", {
      name: "room.message.addressed",
      arguments: {},
      delivery: { mode: "webhook", url: "https://rebind.example/hooks/dot", secret: SECRET_A },
      cursor: null,
    });
    expect(rebind.body.error.code).toBe(-32027);
    expect(rebind.body.error.data).toMatchObject({ reason: "connection_refused" });
    setResolverForTests(undefined);

    // Re-enable local test peer for challenge failure check.
    vi.stubEnv("A2A_ALLOW_INSECURE_PEERS", "1");
    const badHook = await fakeMcpHook({ secrets: [SECRET_A], failChallenge: true });
    const failed = await rpc(t, token, "events/subscribe", {
      name: "room.message.addressed",
      arguments: {},
      delivery: { mode: "webhook", url: badHook.url, secret: SECRET_A },
      cursor: null,
    });
    expect(failed.body.error.code).toBe(-32027);
    expect(failed.body.error.data).toMatchObject({ reason: "challenge_failed" });
    expect(JSON.stringify(failed.body)).not.toContain("SECRET_ORACLE_MUST_NOT_LEAK");
  });

  test("real end-to-end wake-up: challenge verification, reach upgrade, signed webhook delivery, Dot reads & replies in thread, rotation, retries, and revocation", async () => {
    const { t, teamId, admin, ana, token, connectorId, dotMemberId, general } = await dotTeam();
    const hook = await fakeMcpHook({ secrets: [SECRET_A] });

    // Before subscribing, Dot is checks_in.
    let members = await admin.as.query(api.teams.members, { teamId });
    expect(members.find((m) => m.memberId === dotMemberId)!.reach).toBe("checks_in");

    // Subscribe over SEP-3415 webhook: triggers signed verification challenge handshake synchronously.
    const sub = await rpc(t, token, "events/subscribe", {
      name: "room.message.addressed",
      arguments: {},
      delivery: { mode: "webhook", url: hook.url, secret: SECRET_A },
      cursor: null,
      ttlMs: 3600_000,
    });
    expect(sub.status).toBe(200);
    expect(sub.body.result).toMatchObject({
      resultType: "complete",
      truncated: false,
    });
    const subId: string = sub.body.result.id;
    expect(subId).toMatch(/^sub_[0-9a-f]{16}$/);
    expect(typeof sub.body.result.refreshBefore).toBe("string");

    // Verify challenge POST arrived signed with SECRET_A and X-MCP-Subscription-Id.
    const afterSubCalls = await mcpHookCalls(hook);
    expect(afterSubCalls).toHaveLength(1);
    expect(afterSubCalls[0]!.verified).toBe(true);
    expect(afterSubCalls[0]!.headers["x-mcp-subscription-id"]).toBe(subId);
    expect(JSON.parse(afterSubCalls[0]!.body)).toMatchObject({ type: "verification" });

    // Reach automatically upgraded from checks_in -> mcp_events!
    members = await admin.as.query(api.teams.members, { teamId });
    expect(members.find((m) => m.memberId === dotMemberId)!.reach).toBe("mcp_events");

    // --- End-to-end wake & reply ---
    const sentAt = Date.now();
    const askId = await ana.as.mutation(api.messages.post, {
      teamId,
      channelId: general,
      body: `<@${dotMemberId}> confirm launch checklist`,
    });
    const calls = await until(
      t,
      () => mcpHookCalls(hook),
      (c) => c.length >= 2,
    );
    const wakeCall = calls[1]!;
    expect(wakeCall.verified).toBe(true);
    expect(wakeCall.headers["x-mcp-subscription-id"]).toBe(subId);
    expect(String(wakeCall.headers["webhook-id"])).toMatch(/^msg_[A-Za-z0-9_-]+$/);
    const wakeBody = JSON.parse(wakeCall.body);
    expect(wakeBody).toMatchObject({
      name: "room.message.addressed",
      data: { messageId: askId, channelId: general, fromName: "Ana" },
    });
    expect(wakeBody.eventId).toMatch(/^evt_[A-Za-z0-9_-]+$/);
    expect(typeof wakeBody.cursor).toBe("string");
    expect(wakeCall.receivedAt - sentAt).toBeGreaterThanOrEqual(0);

    // Woken Dot calls MCP tools to read the full message and post its reply in the thread!
    const readRes = await rpc(t, token, "tools/call", {
      name: "messages_get",
      arguments: { teamId, messageId: wakeBody.data.messageId },
    });
    const fullMsg = JSON.parse(readRes.body.result.content[0].text);
    expect(fullMsg.body).toContain("confirm launch checklist");

    const replyRes = await rpc(t, token, "tools/call", {
      name: "messages_post",
      arguments: {
        teamId,
        channelId: general,
        replyTo: askId,
        body: "Checklist confirmed — ready to launch.",
      },
    });
    expect(replyRes.body.result.isError).not.toBe(true);
    const replies = await ana.as.query(api.messages.replies, { teamId, messageId: askId });
    expect(replies).toHaveLength(1);
    expect(replies[0]!.body).toBe("Checklist confirmed — ready to launch.");

    // --- Refresh & dual-sign secret rotation (SECRET_A -> SECRET_B) ---
    await updateMcpHook(hook, { secrets: [SECRET_B] });
    const refreshed = await rpc(t, token, "events/subscribe", {
      name: "room.message.addressed",
      arguments: {},
      delivery: { mode: "webhook", url: hook.url, secret: SECRET_B },
      cursor: wakeBody.cursor,
      ttlMs: 3600_000,
    });
    expect(refreshed.body.result.id).toBe(subId);
    expect(refreshed.body.result.deliveryStatus).toMatchObject({ active: true, lastError: null });
    // Cached (principal, url) verification means NO extra verification POST on refresh.
    expect(await mcpHookCalls(hook)).toHaveLength(2);

    await ana.as.mutation(api.messages.post, {
      teamId,
      channelId: general,
      body: `<@${dotMemberId}> post-rotation ping`,
    });
    const afterRotate = await until(
      t,
      () => mcpHookCalls(hook),
      (c) => c.length >= 3,
    );
    expect(afterRotate[2]!.verified).toBe(true);
    // Dual-sign header carries two space-separated v1 signatures during rotation grace window!
    expect(String(afterRotate[2]!.headers["webhook-signature"]).trim().split(/\s+/)).toHaveLength(
      2,
    );

    // --- Revoking connector sends signed `terminated` envelope (-32024 Forbidden) ---
    await admin.as.mutation(api.connectors.remove, { connectorId });
    const afterRevoke = await until(
      t,
      () => mcpHookCalls(hook),
      (c) => c.length >= 4,
    );
    expect(afterRevoke[3]!.verified).toBe(true);
    expect(JSON.parse(afterRevoke[3]!.body)).toMatchObject({
      type: "terminated",
      error: { code: -32024, message: "Forbidden" },
    });
  });

  test("well-known receiver skips challenge POST, and unsubscribe reverts reach back to checks_in", async () => {
    const { t, teamId, admin, ana, token, dotMemberId, general } = await dotTeam();
    const wkHook = await fakeMcpHook({ secrets: [SECRET_A], useWellKnown: true });

    const sub = await rpc(t, token, "events/subscribe", {
      name: "room.message.addressed",
      arguments: {},
      delivery: { mode: "webhook", url: wkHook.url, secret: SECRET_A },
      cursor: null,
    });
    expect(sub.status).toBe(200);
    // Well-known document proved consent without needing a verification challenge POST!
    expect(await mcpHookCalls(wkHook)).toHaveLength(0);

    await ana.as.mutation(api.messages.post, {
      teamId,
      channelId: general,
      body: `<@${dotMemberId}> well-known wake`,
    });
    const calls = await until(
      t,
      () => mcpHookCalls(wkHook),
      (c) => c.length >= 1,
    );
    expect(calls[0]!.verified).toBe(true);

    const unsub = await rpc(t, token, "events/unsubscribe", {
      name: "room.message.addressed",
      arguments: {},
      delivery: { url: wkHook.url },
    });
    expect(unsub.body.result).toMatchObject({ resultType: "complete" });
    const members = await admin.as.query(api.teams.members, { teamId });
    expect(members.find((m) => m.memberId === dotMemberId)!.reach).toBe("checks_in");

    // Unsubscribing again returns NotFound (-32023).
    const unsubAgain = await rpc(t, token, "events/unsubscribe", {
      name: "room.message.addressed",
      arguments: {},
      delivery: { url: wkHook.url },
    });
    expect(unsubAgain.body.error.code).toBe(-32023);
  });

  test("retries transient HTTP 500 with identical webhook-id and stops immediately on 410 Gone", async () => {
    setMcpEventRetryDelaysForTests([20, 40, 80]);
    const { t, teamId, ana, token, dotMemberId, general } = await dotTeam();
    const hook = await fakeMcpHook({ secrets: [SECRET_A], statuses: [500, 200, 410] });

    const sub = await rpc(t, token, "events/subscribe", {
      name: "room.message.addressed",
      arguments: {},
      delivery: { mode: "webhook", url: hook.url, secret: SECRET_A },
      cursor: null,
    });
    expect(sub.status).toBe(200);

    // Event 1: first attempt gets 500, retry gets 200 with SAME webhook-id!
    await ana.as.mutation(api.messages.post, {
      teamId,
      channelId: general,
      body: `<@${dotMemberId}> retry test`,
    });
    const afterRetry = await until(
      t,
      () => mcpHookCalls(hook),
      (c) => c.length >= 3,
      15_000,
    );
    expect(afterRetry[1]!.verified).toBe(true);
    expect(afterRetry[2]!.verified).toBe(true);
    expect(afterRetry[1]!.headers["webhook-id"]).toBe(afterRetry[2]!.headers["webhook-id"]);

    // Event 2: gets 410 Gone -> non-retryable, exactly 1 attempt.
    await ana.as.mutation(api.messages.post, {
      teamId,
      channelId: general,
      body: `<@${dotMemberId}> gone test`,
    });
    await until(
      t,
      () => mcpHookCalls(hook),
      (c) => c.length >= 4,
    );
    await sleep(300);
    await t.finishInProgressScheduledFunctions();
    expect(await mcpHookCalls(hook)).toHaveLength(4);
  });

  test("reliability and latency eval: 20 sequential end-to-end wakes achieve 100% HMAC-verified delivery with monotonic cursors", async () => {
    const { t, teamId, ana, token, dotMemberId, general } = await dotTeam();
    const hook = await fakeMcpHook({ secrets: [SECRET_A] });

    const sub = await rpc(t, token, "events/subscribe", {
      name: "room.message.addressed",
      arguments: {},
      delivery: { mode: "webhook", url: hook.url, secret: SECRET_A },
      cursor: null,
    });
    expect(sub.status).toBe(200);

    const N = 20;
    const latencies: number[] = [];
    const seenEventIds = new Set<string>();
    let lastCursorSeq = 0;

    for (let i = 0; i < N; i++) {
      const started = Date.now();
      const expectedCalls = 1 + (i + 1); // 1 verification + (i+1) events
      const msgId = await ana.as.mutation(api.messages.post, {
        teamId,
        channelId: general,
        body: `<@${dotMemberId}> bench ping #${i + 1}`,
      });
      const calls = await until(
        t,
        () => mcpHookCalls(hook),
        (c) => c.length >= expectedCalls,
      );
      const call = calls[expectedCalls - 1]!;
      expect(call.verified).toBe(true);
      const payload = JSON.parse(call.body);
      expect(payload.data.messageId).toBe(msgId);
      expect(seenEventIds.has(payload.eventId)).toBe(false);
      seenEventIds.add(payload.eventId);
      const seq = Number(String(payload.cursor).split(":")[1]);
      expect(seq).toBeGreaterThan(lastCursorSeq);
      lastCursorSeq = seq;
      latencies.push(Math.max(0, call.receivedAt - started));
    }

    latencies.sort((a, b) => a - b);
    const p50 = latencies[Math.floor(latencies.length * 0.5)]!;
    const p95 = latencies[Math.floor(latencies.length * 0.95)]!;
    const max = latencies[latencies.length - 1]!;
    console.info(
      `[mcp-events bench] delivered=${seenEventIds.size}/${N} (100%) p50=${p50}ms p95=${p95}ms max=${max}ms`,
    );
    expect(seenEventIds.size).toBe(N);
  });

  test("connectors.subscriptions redacts secrets and private channels, and connectors.revokeSubscription terminates and downgrades reach", async () => {
    const { t, teamId, admin, ana, token, agentId: dotAgentId, dotMemberId, general } = await dotTeam();
    const hook = await fakeMcpHook({ secrets: [SECRET_A] });

    // Private channel that admin + Dot are in, but Ana (regular teammate) is NOT in.
    const privateChId = await admin.as.mutation(api.channels.createPrivate, {
      teamId,
      name: "exec-secret",
      memberIds: [dotMemberId],
    });

    // Subscribe to general and to private channel via SEP-3415 webhook.
    const subPublic = await rpc(t, token, "events/subscribe", {
      name: "room.message.addressed",
      arguments: { channelId: general },
      delivery: { mode: "webhook", url: hook.url, secret: SECRET_A },
      cursor: null,
    });
    expect(subPublic.status).toBe(200);
    expect(subPublic.body.error).toBeUndefined();
    const publicSubId = subPublic.body.result.id as string;

    const subPrivate = await rpc(t, token, "events/subscribe", {
      name: "room.message.addressed",
      arguments: { channelId: privateChId },
      delivery: { mode: "webhook", url: hook.url, secret: SECRET_A },
      cursor: null,
    });
    expect(subPrivate.status).toBe(200);
    expect(subPrivate.body.error).toBeUndefined();
    const privateSubId = subPrivate.body.result.id as string;

    // Trigger one delivery so lastDeliveryAt is populated.
    await ana.as.mutation(api.messages.post, {
      teamId,
      channelId: general,
      body: `<@${dotMemberId}> status check`,
    });
    await until(
      t,
      () => mcpHookCalls(hook),
      (c) => c.length >= 2,
    );

    // Admin (member of exec-secret) sees both channels, host only (no webhook path/token or whsec_!).
    const adminSubs = await admin.as.query(api.connectors.subscriptions, {
      teamId,
      agentId: dotAgentId,
    });
    expect(adminSubs).toHaveLength(2);
    const hookPath = new URL(hook.url).pathname;
    for (const s of adminSubs) {
      expect(s.host).toBe(new URL(hook.url).host);
      expect(JSON.stringify(s)).not.toContain(hookPath);
      expect(JSON.stringify(s)).not.toContain(SECRET_A);
      expect(s.status).toBe("active");
    }
    const adminPriv = adminSubs.find((s) => s.subscriptionId === privateSubId)!;
    expect(adminPriv).toMatchObject({
      channelId: privateChId,
      channelName: "exec-secret",
      isDirect: false,
    });
    const adminPub = adminSubs.find((s) => s.subscriptionId === publicSubId)!;
    expect(adminPub.lastDeliveryAt).toBeTypeOf("number");

    // Ana (NOT in exec-secret) sees general, but exec-secret's channelId and channelName are REDACTED!
    const anaSubs = await ana.as.query(api.connectors.subscriptions, {
      teamId,
      agentId: dotAgentId,
    });
    const anaPriv = anaSubs.find((s) => s.subscriptionId === privateSubId)!;
    expect(anaPriv).toMatchObject({ privateChannel: true });
    expect("channelId" in anaPriv).toBe(false);
    expect("channelName" in anaPriv).toBe(false);
    expect(JSON.stringify(anaPriv)).not.toContain("exec-secret");

    // Ana (non-admin, did not add Dot) CANNOT revoke Dot's subscription -> forbidden.
    await expect(
      ana.as.mutation(api.connectors.revokeSubscription, {
        teamId,
        agentId: dotAgentId,
        subscriptionId: publicSubId,
      }),
    ).rejects.toThrow(/accountable|admin/i);

    // Admin revokes public subscription -> signed `terminated` webhook sent, private sub still active!
    const callsBeforeRevoke = (await mcpHookCalls(hook)).length;
    await admin.as.mutation(api.connectors.revokeSubscription, {
      teamId,
      agentId: dotAgentId,
      subscriptionId: publicSubId,
    });
    const afterFirstRevoke = await until(
      t,
      () => mcpHookCalls(hook),
      (c) => c.length >= callsBeforeRevoke + 1,
    );
    expect(afterFirstRevoke.at(-1)!.verified).toBe(true);
    expect(JSON.parse(afterFirstRevoke.at(-1)!.body)).toMatchObject({
      type: "terminated",
      error: { code: -32024, message: "Forbidden" },
    });
    expect(
      (await admin.as.query(api.teams.members, { teamId })).find((m) => m.memberId === dotMemberId)!
        .reach,
    ).toBe("mcp_events");

    // Revoking the last active subscription immediately downgrades reach back to checks_in!
    await admin.as.mutation(api.connectors.revokeSubscription, {
      teamId,
      agentId: dotAgentId,
      subscriptionId: privateSubId,
    });
    await until(
      t,
      () => mcpHookCalls(hook),
      (c) => c.length >= callsBeforeRevoke + 2,
    );
    expect(
      await admin.as.query(api.connectors.subscriptions, { teamId, agentId: dotAgentId }),
    ).toEqual([]);
    expect(
      (await admin.as.query(api.teams.members, { teamId })).find((m) => m.memberId === dotMemberId)!
        .reach,
    ).toBe("checks_in");
  });

  test("emits a signed SEP-3415 gap envelope immediately after HTTP 413 abandonment without duplicating on later acks", async () => {
    const { t, teamId, ana, token, dotMemberId, general } = await dotTeam();
    // Verification challenge gets 200 (handled before statuses queue), then Event 1 gets 413,
    // immediate gap gets 200, and Event 2 gets 200.
    const hook = await fakeMcpHook({ secrets: [SECRET_A], statuses: [413, 200, 200] });

    const sub = await rpc(t, token, "events/subscribe", {
      name: "room.message.addressed",
      arguments: {},
      delivery: { mode: "webhook", url: hook.url, secret: SECRET_A },
      cursor: null,
    });
    expect(sub.status).toBe(200);
    const subId = sub.body.result.id as string;

    // Event 1 -> HTTP 413 -> abandoned -> immediate signed SEP-3415 gap envelope!
    await ana.as.mutation(api.messages.post, {
      teamId,
      channelId: general,
      body: `<@${dotMemberId}> oversized event triggers 413`,
    });
    const after413 = await until(
      t,
      () => mcpHookCalls(hook),
      (c) => c.length >= 3,
    );
    const gapCall = after413[2]!;
    expect(gapCall.verified).toBe(true);
    expect(gapCall.headers["x-mcp-subscription-id"]).toBe(subId);
    expect(String(gapCall.headers["webhook-id"])).toMatch(/^msg_gap_/);
    expect(JSON.parse(gapCall.body)).toEqual({ type: "gap", cursor: "ev1:1" });

    // Event 2 -> HTTP 200 -> NO duplicate gap emitted!
    await ana.as.mutation(api.messages.post, {
      teamId,
      channelId: general,
      body: `<@${dotMemberId}> normal event after gap`,
    });
    await until(
      t,
      () => mcpHookCalls(hook),
      (c) => c.length >= 4,
    );
    await sleep(150);
    await t.finishInProgressScheduledFunctions();
    const all = await mcpHookCalls(hook);
    expect(all).toHaveLength(4);
    expect(JSON.parse(all[3]!.body).cursor).toBe("ev1:2");
  });

  test("defers signed SEP-3415 gap envelope across downtime until the receiver recovers and acks a later event", async () => {
    setMcpEventRetryDelaysForTests([15, 15, 15, 15]);
    const { t, teamId, ana, token, dotMemberId, general } = await dotTeam();
    // Event 1 fails all 4 attempts with 503 -> abandoned while down (no immediate gap!).
    const hook = await fakeMcpHook({ secrets: [SECRET_A], statuses: [503, 503, 503, 503] });

    const sub = await rpc(t, token, "events/subscribe", {
      name: "room.message.addressed",
      arguments: {},
      delivery: { mode: "webhook", url: hook.url, secret: SECRET_A },
      cursor: null,
    });
    expect(sub.status).toBe(200);
    const subId = sub.body.result.id as string;

    await ana.as.mutation(api.messages.post, {
      teamId,
      channelId: general,
      body: `<@${dotMemberId}> dropped during outage`,
    });
    await until(
      t,
      () => mcpHookCalls(hook),
      (c) => c.length >= 5, // 1 verification + 4 failed attempts
      15_000,
    );
    await sleep(150);
    await t.finishInProgressScheduledFunctions();
    // Still exactly 5 calls: server did NOT hammer the down receiver with a gap POST!
    expect(await mcpHookCalls(hook)).toHaveLength(5);

    // Receiver comes back online and accepts Event 2 (200) -> server delivers signed gap (cursor ev1:2)!
    await updateMcpHook(hook, { statuses: [200, 200, 200] });
    await ana.as.mutation(api.messages.post, {
      teamId,
      channelId: general,
      body: `<@${dotMemberId}> delivered after recovery`,
    });
    const afterRecovery = await until(
      t,
      () => mcpHookCalls(hook),
      (c) => c.length >= 7, // +1 Event 2 +1 deferred gap
    );
    const ev2 = JSON.parse(afterRecovery[5]!.body);
    const gap = afterRecovery[6]!;
    expect(ev2.cursor).toBe("ev1:2");
    expect(gap.verified).toBe(true);
    expect(gap.headers["x-mcp-subscription-id"]).toBe(subId);
    expect(String(gap.headers["webhook-id"])).toMatch(/^msg_gap_/);
    expect(JSON.parse(gap.body)).toEqual({ type: "gap", cursor: "ev1:2" });

    // Event 3 acks cleanly with no duplicate gap!
    await ana.as.mutation(api.messages.post, {
      teamId,
      channelId: general,
      body: `<@${dotMemberId}> clean event after gap cleared`,
    });
    await until(
      t,
      () => mcpHookCalls(hook),
      (c) => c.length >= 8,
    );
    await sleep(150);
    await t.finishInProgressScheduledFunctions();
    expect(await mcpHookCalls(hook)).toHaveLength(8);
  });

  test("dual-signs gap envelopes during secret rotation and skips gap delivery if key was revoked", async () => {
    const { t, teamId, admin, ana, token, dotMemberId, keyId, general } = await dotTeam();
    const hook = await fakeMcpHook({ secrets: [SECRET_A] });

    const sub = await rpc(t, token, "events/subscribe", {
      name: "room.message.addressed",
      arguments: {},
      delivery: { mode: "webhook", url: hook.url, secret: SECRET_A },
      cursor: null,
    });
    expect(sub.status).toBe(200);

    // Rotate secret from SECRET_A to SECRET_B (starts 5-minute dual-signing grace window).
    const rotated = await rpc(t, token, "events/subscribe", {
      name: "room.message.addressed",
      arguments: {},
      delivery: { mode: "webhook", url: hook.url, secret: SECRET_B },
      cursor: null,
    });
    expect(rotated.status).toBe(200);

    // Receiver only accepts SECRET_A still (simulating mid-rotation receiver), and rejects Event 1 with 413.
    await updateMcpHook(hook, { secrets: [SECRET_A], statuses: [413, 200] });
    await ana.as.mutation(api.messages.post, {
      teamId,
      channelId: general,
      body: `<@${dotMemberId}> 413 during secret rotation`,
    });
    const afterRotateGap = await until(
      t,
      () => mcpHookCalls(hook),
      (c) => c.length >= 3,
    );
    const gapCall = afterRotateGap[2]!;
    expect(gapCall.verified).toBe(true);
    const sigs = String(gapCall.headers["webhook-signature"]).split(" ");
    expect(sigs).toHaveLength(2);
    expect(JSON.parse(gapCall.body)).toEqual({ type: "gap", cursor: "ev1:1" });

    // Revoking key delivers terminated (-32024) and prevents any future gap delivery.
    await updateMcpHook(hook, { secrets: [SECRET_B], statuses: [200] });
    await admin.as.mutation(api.agents.revokeKey, { teamId, keyId });
    const finalCalls = await until(
      t,
      () => mcpHookCalls(hook),
      (c) => c.length >= 4,
    );
    expect(finalCalls[3]!.verified).toBe(true);
    expect(JSON.parse(finalCalls[3]!.body)).toMatchObject({
      type: "terminated",
      error: { code: -32024 },
    });
  });

  test("preserves deferred immediate gap until an earlier pending delivery is filtered and releases gap marker when channel access is temporarily removed", async () => {
    setMcpEventRetryDelaysForTests([120, 120, 120]);
    const { t, teamId, admin, ana, token, dotMemberId, keyId, general } = await dotTeam();
    const otherChannel = await admin.as.mutation(api.channels.create, {
      teamId,
      name: "other-gap-test",
    });

    // Subscribe to room.channel.message on #general so deleting msg1 before retry settles it as `filtered`.
    const hook = await fakeMcpHook({ secrets: [SECRET_A], statuses: [503, 413, 200, 200, 200] });
    const sub = await rpc(t, token, "events/subscribe", {
      name: "room.channel.message",
      arguments: { channelId: general },
      delivery: { mode: "webhook", url: hook.url, secret: SECRET_A },
      cursor: null,
    });
    expect(sub.status).toBe(200);
    const subId = sub.body.result.id as string;

    // Post msg1 (seq 1 -> 503 retry scheduled) and msg2 (seq 2 -> immediate 413 while seq 1 is pending!).
    const msg1 = await ana.as.mutation(api.messages.post, {
      teamId,
      channelId: general,
      body: "msg1 will be deleted before retry",
    });
    await until(
      t,
      () => mcpHookCalls(hook),
      (c) => c.length >= 2, // verification + msg1 attempt 1 (503)
    );
    await ana.as.mutation(api.messages.post, {
      teamId,
      channelId: general,
      body: "msg2 gets 413 while msg1 is pending",
    });
    await until(
      t,
      () => mcpHookCalls(hook),
      (c) => c.length >= 3, // +msg2 (413)
    );
    // Delete msg1 before its retry runs -> retry claims `filtered`, advancing watermark to seq 2
    // and immediately firing the persisted immediate gap envelope!
    await ana.as.mutation(api.messages.delete, { teamId, messageId: msg1 });
    const afterFilteredGap = await until(
      t,
      () => mcpHookCalls(hook),
      (c) => c.length >= 4,
      15_000,
    );
    expect(afterFilteredGap[3]!.verified).toBe(true);
    expect(afterFilteredGap[3]!.headers["x-mcp-subscription-id"]).toBe(subId);
    expect(JSON.parse(afterFilteredGap[3]!.body)).toEqual({ type: "gap", cursor: "ch1:2" });

    // Part 2: Temporarily remove #general from key's allowed channels while a gap is scheduled,
    // verify sendGap defers and releases pendingGapNotifiedSeq (without sending a gap while restricted),
    // then restore channel access and confirm the next acked delivery sends the verified gap!
    const hook2 = await fakeMcpHook({ secrets: [SECRET_A], statuses: [503, 503, 503, 503] });
    const sub2 = await rpc(t, token, "events/subscribe", {
      name: "room.message.addressed",
      arguments: { channelId: general },
      delivery: { mode: "webhook", url: hook2.url, secret: SECRET_A },
      cursor: null,
    });
    expect(sub2.status).toBe(200);
    const sub2Id = sub2.body.result.id as string;
    await admin.as.mutation(api.agents.setKeyChannels, {
      teamId,
      keyId,
      channelIds: [general],
    });
    // Exhaust retries so pendingGapSeq is recorded cleanly.
    setMcpEventRetryDelaysForTests([15, 15, 15, 15]);
    await ana.as.mutation(api.messages.post, {
      teamId,
      channelId: general,
      body: `<@${dotMemberId}> exhaust retries for gap defer test`,
    });
    await until(
      t,
      () => mcpHookCalls(hook2),
      (c) => c.length >= 5,
      15_000,
    );
    await sleep(100);
    await t.finishInProgressScheduledFunctions();

    // Simulate sendGap running while channel access is temporarily removed (mark notified, restrict key, run sendGap).
    const sub2DocId = await t.run(async (ctx) => {
      const subs = await ctx.db.query("mcpEventSubscriptions").collect();
      const found = subs.find((s) => s.subscriptionId === sub2Id)!;
      await ctx.db.patch(found._id, { pendingGapNotifiedSeq: found.pendingGapSeq });
      return found._id;
    });
    await admin.as.mutation(api.agents.setKeyChannels, {
      teamId,
      keyId,
      channelIds: [otherChannel],
    });
    await updateMcpHook(hook2, { secrets: [SECRET_A], statuses: [200, 200] });
    await t.action(internal.mcpEventsNode.sendGap, { subscriptionDocId: sub2DocId });
    // No gap sent while restricted, AND pendingGapNotifiedSeq was cleanly released!
    expect(await mcpHookCalls(hook2)).toHaveLength(5);
    const sub2AfterDefer = await t.run(async (ctx) => ctx.db.get(sub2DocId));
    expect(sub2AfterDefer?.pendingGapSeq).toBeDefined();
    expect(sub2AfterDefer?.pendingGapNotifiedSeq).toBeUndefined();

    // Restore channel access -> next acked delivery reschedules sendGap and delivers the verified gap!
    await admin.as.mutation(api.agents.setKeyChannels, {
      teamId,
      keyId,
      channelIds: [general],
    });
    await ana.as.mutation(api.messages.post, {
      teamId,
      channelId: general,
      body: `<@${dotMemberId}> post after channel access restored`,
    });
    const hook2Final = await until(
      t,
      () => mcpHookCalls(hook2),
      (c) => c.length >= 7,
    );
    const deferredGapCall = hook2Final[6]!;
    expect(deferredGapCall.verified).toBe(true);
    expect(deferredGapCall.headers["x-mcp-subscription-id"]).toBe(sub2Id);
    expect(JSON.parse(deferredGapCall.body).type).toBe("gap");
  });
});
