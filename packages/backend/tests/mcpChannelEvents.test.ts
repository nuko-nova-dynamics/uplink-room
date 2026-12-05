/**
 * Remote `/mcp` SEP-3415 `room.channel.message` events: opt-in channel-wide watching without
 * requiring `@mentions` (inspired by Vercel Board's channel event streams), backed directly by
 * `messages.by_channel_seq` with unified `ch1:<seq>` cursors and deterministic `eventId`s.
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

async function setupConnector() {
  const t = newRoom();
  const { admin, teamId } = await newTeam(t);
  const token = await tokenFor();
  await mcp(t, "server/discover", {}, token);
  const [pending] = await admin.as.query(api.connectors.list, {});
  await admin.as.mutation(api.connectors.approve, {
    teamId,
    connectorId: pending!.connectorId,
    name: "Dot",
    scopes: ["room.read", "messages.post"],
  });
  const [general] = await admin.as.query(api.channels.list, { teamId });
  const deploysId = await admin.as.mutation(api.channels.create, { teamId, name: "deploys" });
  const members = await admin.as.query(api.teams.members, { teamId });
  const adminMemberId = members.find((m) => m.name === admin.name)!.memberId;
  return { t, admin, adminMemberId, teamId, token, generalId: general!.channelId, deploysId };
}

describe("SEP-3415 room.channel.message on remote /mcp", () => {
  test("wakes on unmentioned channel posts, avoids self-echo, isolates channels, and matches eventId + ch1 cursor across webhook and poll", async () => {
    const { t, admin, adminMemberId, teamId, token, generalId, deploysId } = await setupConnector();

    // 1. events/list exposes room.channel.message with required channelId
    const listed = await mcp(t, "events/list", {}, token);
    const desc = listed.body.result.events.find((e: any) => e.name === "room.channel.message");
    expect(desc).toBeDefined();
    expect(desc.delivery).toEqual(["webhook", "poll"]);
    expect(desc.inputSchema.required).toEqual(["channelId"]);

    // 2. Missing channelId or mismatched cursor namespace -> -32602 InvalidParams
    const missing = await mcp(t, "events/poll", { name: "room.channel.message", cursor: null }, token);
    expect(missing.body.error?.code).toBe(-32602);
    const wrongPrefix = await mcp(
      t,
      "events/poll",
      { name: "room.channel.message", arguments: { channelId: generalId }, cursor: "ev1:0" },
      token,
    );
    expect(wrongPrefix.body.error?.code).toBe(-32602);

    // 3. Poll works on #general even with ZERO webhook subscriptions active, resolving <@memberId> tokens!
    const generalBase = await mcp(
      t,
      "events/poll",
      { name: "room.channel.message", arguments: { channelId: generalId }, cursor: null },
      token,
    );
    expect(generalBase.body.error).toBeUndefined();
    expect(generalBase.body.result.cursor).toBe("ch1:0");

    await admin.as.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: `Unmentioned update cc <@${adminMemberId}> in #general`,
    });
    const generalPoll = await mcp(
      t,
      "events/poll",
      { name: "room.channel.message", arguments: { channelId: generalId }, cursor: generalBase.body.result.cursor },
      token,
    );
    expect(generalPoll.body.result.events).toHaveLength(1);
    expect(generalPoll.body.result.events[0].data).toMatchObject({
      channelId: generalId,
      channelName: "general",
      preview: `Unmentioned update cc @${admin.name} in #general`,
      seq: 1,
    });
    expect(generalPoll.body.result.cursor).toBe("ch1:1");

    // 4. Subscribe webhook to #deploys
    const hook = await fakeMcpHook();
    const sub = await mcp(
      t,
      "events/subscribe",
      {
        name: "room.channel.message",
        arguments: { channelId: deploysId },
        delivery: { mode: "webhook", url: hook.url, secret: SECRET },
        cursor: null,
      },
      token,
    );
    expect(sub.body.error).toBeUndefined();
    expect(sub.body.result.cursor).toBe("ch1:0");

    // Post in #general (different channel), post as Dot in #deploys (self-echo!), and post as admin in #deploys
    await admin.as.mutation(api.messages.post, { teamId, channelId: generalId, body: "Noise in general" });
    await mcp(t, "tools/call", { name: "messages_post", arguments: { channelId: deploysId, body: "Dot self post" } }, token);
    const deployMsgId = await admin.as.mutation(api.messages.post, {
      teamId,
      channelId: deploysId,
      body: "Release v1.2.3 deployed to prod",
    });

    const delivered = await waitForEvents(t, hook, 1);
    expect(delivered).toHaveLength(1);
    expect(delivered[0]!.verified).toBe(true);
    expect(delivered[0]!.payload.cursor).toBe("ch1:2");
    expect(delivered[0]!.payload.data).toMatchObject({
      messageId: deployMsgId,
      channelId: deploysId,
      channelName: "deploys",
      preview: "Release v1.2.3 deployed to prod",
      seq: 2,
    });

    // Polling #deploys from ch1:0 yields the EXACT SAME deterministic eventId and skips Dot's own post!
    const deploysPoll = await mcp(
      t,
      "events/poll",
      { name: "room.channel.message", arguments: { channelId: deploysId }, cursor: "ch1:0" },
      token,
    );
    expect(deploysPoll.body.result.events).toHaveLength(1);
    expect(deploysPoll.body.result.events[0].eventId).toBe(delivered[0]!.payload.eventId);
    expect(deploysPoll.body.result.cursor).toBe("ch1:2");
  });

  test("enforces private channel membership and key channel restrictions across subscribe, poll, and queued webhook deliveries", async () => {
    const { t, admin, teamId, token, generalId, deploysId } = await setupConnector();

    // 1. Private channel Dot isn't a member of -> -32024 Forbidden
    const secretId = await admin.as.mutation(api.channels.createPrivate, { teamId, name: "secret" });
    const pollSecret = await mcp(
      t,
      "events/poll",
      { name: "room.channel.message", arguments: { channelId: secretId }, cursor: null },
      token,
    );
    expect(pollSecret.body.error?.code).toBe(-32024);

    // 2. Subscribe to #deploys, post a message, then IMMEDIATELY restrict key to #general only before delivery runs
    const hook = await fakeMcpHook();
    await mcp(
      t,
      "events/subscribe",
      {
        name: "room.channel.message",
        arguments: { channelId: deploysId },
        delivery: { mode: "webhook", url: hook.url, secret: SECRET },
        cursor: null,
      },
      token,
    );

    await admin.as.mutation(api.messages.post, {
      teamId,
      channelId: deploysId,
      body: "Confidential deploy token rotation",
    });
    const connectorRow = await t.run(async (ctx) => ctx.db.query("connectors").first());
    await admin.as.mutation(api.agents.setKeyChannels, {
      teamId,
      keyId: connectorRow!.agentKeyId!,
      channelIds: [generalId],
    });
    await t.finishInProgressScheduledFunctions();

    const calls = (await mcpHookCalls(hook))
      .map((c) => JSON.parse(c.body))
      .filter((p) => p.type !== "verification");
    expect(calls).toHaveLength(0);

    // Filtered deliveries settle cleanly without incrementing failure counters or leaving pending rows
    const subState = await t.run(async (ctx) => {
      const subRow = await ctx.db.query("mcpEventSubscriptions").first();
      const pending = await ctx.db
        .query("mcpEventDeliveries")
        .filter((q) => q.eq(q.field("status"), "pending"))
        .collect();
      return { consecutiveFailures: subRow?.consecutiveFailures, pendingCount: pending.length };
    });
    expect(subState).toEqual({ consecutiveFailures: 0, pendingCount: 0 });

    // Polling #deploys is now also refused -32024 Forbidden
    const deniedPoll = await mcp(
      t,
      "events/poll",
      { name: "room.channel.message", arguments: { channelId: deploysId }, cursor: "ch1:0" },
      token,
    );
    expect(deniedPoll.body.error?.code).toBe(-32024);
  });

  test("suppresses messages deleted before webhook delivery and supports ch1 cursor replay on subscribe", async () => {
    const { t, admin, teamId, token, deploysId } = await setupConnector();

    // Post two messages before subscribing (one kept, one deleted)
    const msg1 = await admin.as.mutation(api.messages.post, { teamId, channelId: deploysId, body: "Keep me" });
    const msg2 = await admin.as.mutation(api.messages.post, { teamId, channelId: deploysId, body: "Delete me before replay" });
    await admin.as.mutation(api.messages.delete, { teamId, messageId: msg2 });

    // Subscribe with cursor: "ch1:0" -> replays msg1 only, skips deleted msg2
    const hook = await fakeMcpHook();
    const sub = await mcp(
      t,
      "events/subscribe",
      {
        name: "room.channel.message",
        arguments: { channelId: deploysId },
        delivery: { mode: "webhook", url: hook.url, secret: SECRET },
        cursor: "ch1:0",
      },
      token,
    );
    expect(sub.body.error).toBeUndefined();
    const replayed = await waitForEvents(t, hook, 1);
    expect(replayed).toHaveLength(1);
    expect(replayed[0]!.payload.data.messageId).toBe(msg1);

    // Post msg3 and immediately delete it before scheduled webhook delivery runs -> suppressed cleanly
    const msg3 = await admin.as.mutation(api.messages.post, { teamId, channelId: deploysId, body: "Deleted in flight" });
    await admin.as.mutation(api.messages.delete, { teamId, messageId: msg3 });
    const msg4 = await admin.as.mutation(api.messages.post, { teamId, channelId: deploysId, body: "Still alive" });

    const finalEvents = await waitForEvents(t, hook, 2);
    await t.finishInProgressScheduledFunctions();
    expect(finalEvents).toHaveLength(2);
    expect(finalEvents.map((e) => e.payload.data.messageId)).toEqual([msg1, msg4]);
    expect(JSON.stringify(finalEvents)).not.toContain("Deleted in flight");
  });
});
