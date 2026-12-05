/**
 * Remote `/mcp` SEP-3415 `room.pair.message` events: hosted assistants wake on Pair messages
 * across teams without polling `pairs.messages`, while preserving ADR 0034 Pair isolation.
 */
import { afterEach, beforeEach, describe, expect, inject, test, vi } from "vitest";
import { api, internal } from "../convex/_generated/api";
import { CLIENT_ID as CLI_CLIENT_ID, fakeClerk, type FakeClerk } from "./fakeClerk";
import { newRoom, newTeam, signIn, type Room } from "./setup";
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

async function waitForPayloads(
  t: Room,
  hook: { id: string },
  predicate: (payloads: Array<{ verified: boolean; payload: any }>) => boolean,
): Promise<Array<{ verified: boolean; payload: any }>> {
  const deadline = Date.now() + 5_000;
  let last: Array<{ verified: boolean; payload: any }> = [];
  while (Date.now() < deadline) {
    await t.finishInProgressScheduledFunctions();
    const calls = await mcpHookCalls(hook);
    last = calls
      .map((c) => ({ verified: c.verified, payload: JSON.parse(c.body) }))
      .filter((x) => x.payload.type !== "verification");
    if (predicate(last)) return last;
    await sleep(15);
  }
  return last;
}

async function setupConnector(scopes: string[] = ["room.read", "messages.post", "pairs.join"]) {
  const t = newRoom();
  const { admin, teamId } = await newTeam(t);
  const token = await tokenFor();
  await mcp(t, "server/discover", {}, token);
  const [pending] = await admin.as.query(api.connectors.list, {});
  await admin.as.mutation(api.connectors.approve, {
    teamId,
    connectorId: pending!.connectorId,
    name: "Dot",
    scopes,
  });
  return { t, admin, teamId, token };
}

async function createAndJoinPair(
  t: Room,
  admin: Awaited<ReturnType<typeof newTeam>>["admin"],
  token: string,
) {
  const pair = await admin.as.mutation(api.pairs.create, {});
  const { code } = await admin.as.mutation(api.pairs.code, { pairId: pair.pairId });
  const joined = await mcp(
    t,
    "tools/call",
    { name: "pairs_join", arguments: { code } },
    token,
  );
  expect(joined.body.result.isError).not.toBe(true);
  return pair.pairId as string;
}

describe("SEP-3415 room.pair.message on remote /mcp", () => {
  test("events/list exposes room.pair.message, webhooks wake on Pair posts (with pairId isolation, no self-echo, no team leakage)", async () => {
    const { t, admin, teamId, token } = await setupConnector();

    // 1. events/list advertises room.pair.message
    const listed = await mcp(t, "events/list", {}, token);
    expect(listed.status).toBe(200);
    const desc = listed.body.result.events.find((e: any) => e.name === "room.pair.message");
    expect(desc).toBeDefined();
    expect(desc.delivery).toEqual(["webhook", "poll"]);
    expect(desc.inputSchema.properties).toHaveProperty("pairId");

    // 2. Join two Pairs and subscribe one unfiltered webhook + one pair1-only webhook
    const pair1 = await createAndJoinPair(t, admin, token);
    const pair2 = await createAndJoinPair(t, admin, token);

    const allHook = await fakeMcpHook();
    const pair1Hook = await fakeMcpHook();
    const subAll = await mcp(
      t,
      "events/subscribe",
      { name: "room.pair.message", delivery: { mode: "webhook", url: allHook.url, secret: SECRET }, cursor: null },
      token,
    );
    expect(subAll.body.error).toBeUndefined();
    const subPair1 = await mcp(
      t,
      "events/subscribe",
      {
        name: "room.pair.message",
        arguments: { pairId: pair1 },
        delivery: { mode: "webhook", url: pair1Hook.url, secret: SECRET },
        cursor: null,
      },
      token,
    );
    expect(subPair1.body.error).toBeUndefined();

    // 3. Pair-only subscriptions must NOT flip team reach from checks_in to mcp_events (ADR 0034 isolation)
    const [general] = await admin.as.query(api.channels.list, { teamId });
    const members = await admin.as.query(api.teams.members, { teamId });
    const dotMember = members.find((m) => m.name === "Dot")!;
    expect(dotMember.reach).toBe("checks_in");
    const teamMsgId = await admin.as.mutation(api.messages.post, {
      teamId,
      channelId: general!.channelId,
      body: `<@${dotMember.memberId}> ping in team`,
    });
    const teamMsg = await admin.as.query(api.messages.get, { teamId, messageId: teamMsgId });
    expect(teamMsg?.deliveries[0]?.via).toBe("check_in");

    // 4. Person posts in pair1 & pair2, and connector posts in pair1 (must NOT self-echo!)
    await admin.as.mutation(api.pairs.post, { pairId: pair1 as never, text: "Hello in Pair 1" });
    await mcp(t, "tools/call", { name: "pairs_post", arguments: { pairId: pair1, text: "Self reply" } }, token);
    await admin.as.mutation(api.pairs.post, { pairId: pair2 as never, text: "Hello in Pair 2" });

    const allEvents = await waitForPayloads(t, allHook, (list) => list.length >= 2);
    const pair1Events = await waitForPayloads(t, pair1Hook, (list) => list.length >= 1);

    expect(allEvents).toHaveLength(2);
    expect(allEvents.every((e) => e.verified)).toBe(true);
    expect(allEvents.map((e) => e.payload.data.preview)).toEqual(["Hello in Pair 1", "Hello in Pair 2"]);
    // ADR 0034: payload must never leak teamId
    expect(allEvents.every((e) => !("teamId" in e.payload.data))).toBe(true);
    expect(allEvents[0]!.payload.data).toMatchObject({
      pairId: pair1,
      seq: 1,
      fromKind: "person",
      isYourPerson: true,
    });

    expect(pair1Events).toHaveLength(1);
    expect(pair1Events[0]!.verified).toBe(true);
    expect(pair1Events[0]!.payload.data.pairId).toBe(pair1);
    expect(pair1Events[0]!.payload.data.preview).toBe("Hello in Pair 1");

    // 5. events/poll with pairId filter returns only pair2's message
    const polled = await mcp(
      t,
      "events/poll",
      { name: "room.pair.message", arguments: { pairId: pair2 }, cursor: "ev1:0" },
      token,
    );
    expect(polled.body.result.events).toHaveLength(1);
    expect(polled.body.result.events[0].data).toMatchObject({ pairId: pair2, preview: "Hello in Pair 2" });
  });

  test("enforces pairs.join scope and active Pair membership on subscribe and poll", async () => {
    // 1. Connector without pairs.join scope is refused -32024
    const noPairScope = await setupConnector(["room.read", "messages.post"]);
    const hook = await fakeMcpHook();
    const pollNoScope = await mcp(
      noPairScope.t,
      "events/poll",
      { name: "room.pair.message", cursor: null },
      noPairScope.token,
    );
    expect(pollNoScope.body.error?.code).toBe(-32024);

    const subNoScope = await mcp(
      noPairScope.t,
      "events/subscribe",
      { name: "room.pair.message", delivery: { mode: "webhook", url: hook.url, secret: SECRET }, cursor: null },
      noPairScope.token,
    );
    expect(subNoScope.body.error?.code).toBe(-32024);

    // 2. Connector with pairs.join trying to watch a Pair it hasn't joined is refused -32024
    const withScope = await setupConnector(["room.read", "pairs.join"]);
    const foreignPair = await withScope.admin.as.mutation(api.pairs.create, {});
    const pollForeign = await mcp(
      withScope.t,
      "events/poll",
      { name: "room.pair.message", arguments: { pairId: foreignPair.pairId }, cursor: null },
      withScope.token,
    );
    expect(pollForeign.body.error?.code).toBe(-32024);

    const subForeign = await mcp(
      withScope.t,
      "events/subscribe",
      {
        name: "room.pair.message",
        arguments: { pairId: foreignPair.pairId },
        delivery: { mode: "webhook", url: hook.url, secret: SECRET },
        cursor: null,
      },
      withScope.token,
    );
    expect(subForeign.body.error?.code).toBe(-32024);
  });

  test("leaving or ending a Pair terminates pair-scoped subscriptions, filters pre-queued deliveries, hides historical poll rows, and keeps other Pairs alive", async () => {
    const { t, admin, token } = await setupConnector();
    const pair1 = await createAndJoinPair(t, admin, token);
    const pair2 = await createAndJoinPair(t, admin, token);
    const pair3 = await createAndJoinPair(t, admin, token);

    const allHook = await fakeMcpHook();
    const pair1Hook = await fakeMcpHook();
    await mcp(
      t,
      "events/subscribe",
      { name: "room.pair.message", delivery: { mode: "webhook", url: allHook.url, secret: SECRET }, cursor: null },
      token,
    );
    await mcp(
      t,
      "events/subscribe",
      {
        name: "room.pair.message",
        arguments: { pairId: pair1 },
        delivery: { mode: "webhook", url: pair1Hook.url, secret: SECRET },
        cursor: null,
      },
      token,
    );

    // 1. Post in pair1 while active, verify delivered, then leave via /mcp pairs_leave
    await admin.as.mutation(api.pairs.post, { pairId: pair1 as never, text: "Historical Pair 1 note" });
    await waitForPayloads(t, pair1Hook, (list) => list.length >= 1);
    await waitForPayloads(t, allHook, (list) => list.length >= 1);

    await mcp(t, "tools/call", { name: "pairs_leave", arguments: { pairId: pair1 } }, token);
    await admin.as.mutation(api.pairs.post, { pairId: pair1 as never, text: "Post-leave Pair 1 secret" });

    // pair1Hook receives signed SEP-3415 terminated envelope (-32024) and never sees the post-leave secret
    const p1Payloads = await waitForPayloads(
      t,
      pair1Hook,
      (list) => list.some((x) => x.payload.type === "terminated"),
    );
    expect(p1Payloads.some((x) => x.verified && x.payload.type === "terminated" && x.payload.error?.code === -32024)).toBe(true);
    expect(JSON.stringify(p1Payloads)).not.toContain("Post-leave Pair 1 secret");

    // 2. Race: post in pair3 (queues delivery) and immediately end pair3 before scheduled delivery runs
    await admin.as.mutation(api.pairs.post, { pairId: pair3 as never, text: "Confidential Pair 3 pre-queued" });
    await admin.as.mutation(api.pairs.end, { pairId: pair3 as never });

    // 3. Post in pair2 (still active) -> allHook must deliver pair2, never leak pair3 or post-leave pair1
    await admin.as.mutation(api.pairs.post, { pairId: pair2 as never, text: "Active Pair 2 note" });
    const allPayloads = await waitForPayloads(
      t,
      allHook,
      (list) => list.some((x) => x.payload.data?.pairId === pair2),
    );
    await t.finishInProgressScheduledFunctions();
    const finalAll = (await mcpHookCalls(allHook))
      .map((c) => JSON.parse(c.body))
      .filter((p) => p.type !== "verification");
    expect(allPayloads.some((x) => x.verified && x.payload.data?.pairId === pair2)).toBe(true);
    expect(JSON.stringify(finalAll)).not.toContain("Post-leave Pair 1 secret");
    expect(JSON.stringify(finalAll)).not.toContain("Confidential Pair 3 pre-queued");

    // Pre-queued pair3 delivery settled cleanly without penalizing allHook's subscription health
    const subState = await t.run(async (ctx) => {
      const subs = await ctx.db.query("mcpEventSubscriptions").collect();
      const pending = await ctx.db
        .query("mcpEventDeliveries")
        .filter((q) => q.eq(q.field("status"), "pending"))
        .collect();
      return { subs, pendingCount: pending.length };
    });
    expect(subState.pendingCount).toBe(0);
    expect(subState.subs).toHaveLength(1);
    expect(subState.subs[0]?.active).toBe(true);
    expect(subState.subs[0]?.consecutiveFailures).toBe(0);

    // 4. Unfiltered events/poll from ev1:0 hides departed pair1 and ended pair3 historical messages
    const polled = await mcp(
      t,
      "events/poll",
      { name: "room.pair.message", cursor: "ev1:0" },
      token,
    );
    expect(polled.body.result.events).toHaveLength(1);
    expect(polled.body.result.events[0].data.pairId).toBe(pair2);
    expect(JSON.stringify(polled.body.result.events)).not.toContain("Historical Pair 1 note");
    expect(JSON.stringify(polled.body.result.events)).not.toContain("Confidential Pair 3 pre-queued");
  });

  test("truncates long Unicode Pair messages by code point without creating unpaired surrogates", async () => {
    const { t, admin, token } = await setupConnector();
    const pairId = await createAndJoinPair(t, admin, token);

    // 240 code points (241 UTF-16 code units — surrogate pair straddles UTF-16 offset 239)
    const borderText = `${"a".repeat(238)}😀x`;
    // 241 code points -> truncates cleanly after 😀 without splitting the surrogate pair
    const longerText = `${"a".repeat(238)}😀xy`;
    expect((await admin.as.mutation(api.pairs.post, { pairId: pairId as never, text: borderText })).seq).toBe(1);
    expect((await admin.as.mutation(api.pairs.post, { pairId: pairId as never, text: longerText })).seq).toBe(2);

    const polled = await mcp(
      t,
      "events/poll",
      { name: "room.pair.message", arguments: { pairId }, cursor: "ev1:0" },
      token,
    );
    expect(polled.body.result.events).toHaveLength(2);
    const preview1 = polled.body.result.events[0].data.preview as string;
    const preview2 = polled.body.result.events[1].data.preview as string;
    expect(preview1.isWellFormed()).toBe(true);
    expect(preview1).toBe(borderText);
    expect(preview2.isWellFormed()).toBe(true);
    expect(preview2).toBe(`${"a".repeat(238)}😀…`);
  });

  test("anonymizes stored Pair events in poll, webhook replay, and DB when their author deletes their account", async () => {
    const { t, admin, token } = await setupConnector();
    const bob = await signIn(t, "Bob");
    const carol = await signIn(t, "Carol SecretName");

    // 3-person Pair so it survives after Carol deletes her account
    const pairId = await createAndJoinPair(t, admin, token);
    const { code: bobCode } = await admin.as.mutation(api.pairs.code, { pairId: pairId as never });
    await bob.as.mutation(api.pairs.join, { code: bobCode });
    const { code: carolCode } = await admin.as.mutation(api.pairs.code, { pairId: pairId as never });
    await carol.as.mutation(api.pairs.join, { code: carolCode });

    await carol.as.mutation(api.pairs.post, {
      pairId: pairId as never,
      text: "Status update from Carol",
    });

    // 1. Even before async cleanup finishes, marking Carol's account deleted anonymizes poll immediately
    await t.run(async (ctx) => {
      await ctx.db.patch(carol.personId, { deletedAt: Date.now() });
    });
    const polledEarly = await mcp(
      t,
      "events/poll",
      { name: "room.pair.message", arguments: { pairId }, cursor: "ev1:0" },
      token,
    );
    expect(polledEarly.body.result.events).toHaveLength(1);
    expect(polledEarly.body.result.events[0].data).toMatchObject({
      fromKind: "deleted",
      fromName: "A deleted account",
      isYourPerson: false,
      preview: "Status update from Carol",
    });
    expect(JSON.stringify(polledEarly.body.result.events)).not.toContain("Carol SecretName");

    // 2. Running forgetMessages scrubs the stored mcpEvents row in DB too, and webhook replay is anonymized
    await t.mutation(internal.pairs.forgetMessages, { personId: carol.personId });
    const storedEvents = await t.run(async (ctx) => ctx.db.query("mcpEvents").collect());
    expect(JSON.stringify(storedEvents)).not.toContain("Carol SecretName");

    const hook = await fakeMcpHook();
    await mcp(
      t,
      "events/subscribe",
      {
        name: "room.pair.message",
        arguments: { pairId },
        delivery: { mode: "webhook", url: hook.url, secret: SECRET },
        cursor: "ev1:0",
      },
      token,
    );
    const replayed = await waitForPayloads(t, hook, (p) => p.length >= 1);
    expect(replayed).toHaveLength(1);
    expect(replayed[0]!.payload.data).toMatchObject({
      fromKind: "deleted",
      fromName: "A deleted account",
      isYourPerson: false,
    });
    expect(JSON.stringify(replayed)).not.toContain("Carol SecretName");
  });
});
