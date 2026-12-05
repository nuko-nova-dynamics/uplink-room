import { randomBytes } from "node:crypto";
import { api } from "@uplink-room/backend/api";
import { afterEach, describe, expect, test, vi } from "vitest";
import { fakeClerk } from "../../backend/tests/fakeClerk.ts";
import {
  MCP_EVENTS_EXTENSION,
  MCP_EVENTS_PROTOCOL_VERSION,
  McpJsonRpcError,
  McpRemoteEventsClient,
  subscribeRemoteMcpWebhook,
  type RemoteMcpWebhookSubscription,
} from "../src/mcpRemoteEvents.ts";
import {
  signStandardWebhook,
  startMcpWebhookReceiver,
  type WebhookEventOccurrence,
  type WebhookTerminatedError,
} from "../src/mcpWebhookReceiver.ts";
import { newBackend } from "./support.ts";

const activeSubs: RemoteMcpWebhookSubscription[] = [];

afterEach(async () => {
  while (activeSubs.length) {
    await activeSubs.pop()!.close().catch(() => {});
  }
  vi.unstubAllEnvs();
  vi.unstubAllGlobals();
});

function makeSignedHeaders(
  secret: string,
  body: string,
  opts: { id?: string; subscriptionId?: string } = {},
) {
  const id = opts.id ?? `msg_${Math.random().toString(36).slice(2, 10)}`;
  const ts = Math.floor(Date.now() / 1000);
  return {
    "content-type": "application/json",
    "webhook-id": id,
    "webhook-timestamp": String(ts),
    "webhook-signature": signStandardWebhook(secret, id, ts, body),
    ...(opts.subscriptionId ? { "x-mcp-subscription-id": opts.subscriptionId } : {}),
  };
}

describe("McpRemoteEventsClient unit behavior", () => {
  test("sends SEP-3415 routing headers, supports SSE JSON-RPC responses, dynamic token refresh, and pollAll pagination", async () => {
    const requests: Array<{ headers: Record<string, string>; body: Record<string, unknown> }> = [];
    let tokenSeq = 0;

    const fakeFetch: typeof fetch = async (_input, init) => {
      const headers: Record<string, string> = {};
      new Headers(init?.headers).forEach((v, k) => {
        headers[k] = v;
      });
      const body = JSON.parse(String(init?.body ?? "{}")) as Record<string, unknown>;
      requests.push({ headers, body });

      const id = body.id as number;
      if (body.method === "server/discover") {
        // Return Streamable HTTP text/event-stream SSE response!
        const sse = [
          ": keep-alive",
          `data: ${JSON.stringify({
            jsonrpc: "2.0",
            id,
            result: {
              protocolVersion: MCP_EVENTS_PROTOCOL_VERSION,
              serverInfo: { name: "TestMCP", version: "2.0.0" },
              capabilities: { extensions: { [MCP_EVENTS_EXTENSION]: { delivery: ["webhook", "poll"] } } },
            },
          })}`,
          "",
        ].join("\n");
        return new Response(sse, { status: 200, headers: { "content-type": "text/event-stream" } });
      }

      if (body.method === "events/poll") {
        const params = body.params as { cursor: string | null };
        if (params.cursor === null) {
          return new Response(
            JSON.stringify({
              jsonrpc: "2.0",
              id,
              result: {
                resultType: "complete",
                events: [
                  { eventId: "e1", name: "room.message.addressed", timestamp: "2026-12-05T10:00:00Z", data: { n: 1 } },
                ],
                cursor: "cur:1",
                hasMore: true,
                truncated: true,
              },
            }),
            { status: 200, headers: { "content-type": "application/json" } },
          );
        }
        return new Response(
          JSON.stringify({
            jsonrpc: "2.0",
            id,
            result: {
              resultType: "complete",
              events: [
                { eventId: "e2", name: "room.message.addressed", timestamp: "2026-12-05T10:00:01Z", data: { n: 2 } },
              ],
              cursor: "cur:2",
              hasMore: false,
              truncated: false,
            },
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }

      return new Response(
        JSON.stringify({
          jsonrpc: "2.0",
          id,
          error: { code: -32024, message: "Forbidden", data: { reason: "revoked" } },
        }),
        { status: 403, headers: { "content-type": "application/json" } },
      );
    };

    const client = new McpRemoteEventsClient({
      url: "https://remote.example.test/mcp",
      token: async () => `tok_${++tokenSeq}`,
      fetch: fakeFetch,
    });

    const disc = await client.discover();
    expect(disc.eventsSupported).toBe(true);
    expect(disc.serverInfo).toEqual({ name: "TestMCP", version: "2.0.0" });
    expect(requests[0]!.headers["mcp-protocol-version"]).toBe(MCP_EVENTS_PROTOCOL_VERSION);
    expect(requests[0]!.headers["mcp-method"]).toBe("server/discover");
    expect(requests[0]!.headers.authorization).toBe("Bearer tok_1");

    const drained = await client.pollAll({ name: "room.message.addressed", cursor: null, limit: 7 });
    expect(drained.pages).toBe(2);
    expect(drained.cursor).toBe("cur:2");
    expect(drained.truncated).toBe(true);
    expect(drained.hasMore).toBe(false);
    expect(drained.events.map((e) => e.eventId)).toEqual(["e1", "e2"]);
    expect(requests[1]!.headers["mcp-name"]).toBe("room.message.addressed");
    expect((requests[1]!.body.params as Record<string, unknown>).maxEvents).toBe(7);
    expect(requests[2]!.headers.authorization).toBe("Bearer tok_3");

    // Non-ASCII and literal sentinel event names encode with SEP-2243 `=?base64?...?=`!
    await client.poll({ name: "room event 🚀", cursor: null }).catch(() => {});
    expect(requests[3]!.headers["mcp-name"]).toBe(
      `=?base64?${Buffer.from("room event 🚀", "utf8").toString("base64")}?=`,
    );
    await client.poll({ name: "=?base64?literal?=", cursor: null }).catch(() => {});
    expect(requests[4]!.headers["mcp-name"]).toBe(
      `=?base64?${Buffer.from("=?base64?literal?=", "utf8").toString("base64")}?=`,
    );

    await expect(client.listEvents()).rejects.toMatchObject({
      name: "McpJsonRpcError",
      code: -32024,
      httpStatus: 403,
      data: { reason: "revoked" },
    });
  });

  test("recovers signed gap envelopes via events/poll with cross-transport eventId dedup and cleans up on failed subscribe", async () => {
    let registeredSecret = "";
    let subscribed = false;
    let unsubscribed = false;
    let failPollOnce = true;

    const fakeFetch: typeof fetch = async (_input, init) => {
      const body = JSON.parse(String(init?.body ?? "{}")) as {
        id: number;
        method: string;
        params: Record<string, unknown>;
      };
      if (body.method === "events/subscribe") {
        const delivery = body.params.delivery as { url: string; secret: string };
        registeredSecret = delivery.secret;
        if (body.params.name === "fail.me") {
          return new Response(
            JSON.stringify({ jsonrpc: "2.0", id: body.id, error: { code: -32023, message: "Unknown event" } }),
            { status: 400, headers: { "content-type": "application/json" } },
          );
        }
        subscribed = true;
        return new Response(
          JSON.stringify({
            jsonrpc: "2.0",
            id: body.id,
            result: { id: "sub_gap_test", cursor: "cur:10", refreshBefore: new Date(Date.now() + 3_600_000).toISOString() },
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      if (body.method === "events/poll") {
        if (failPollOnce) {
          failPollOnce = false;
          return new Response(
            JSON.stringify({ jsonrpc: "2.0", id: body.id, error: { code: -32000, message: "Transient poll failure" } }),
            { status: 503, headers: { "content-type": "application/json" } },
          );
        }
        return new Response(
          JSON.stringify({
            jsonrpc: "2.0",
            id: body.id,
            result: {
              events: [
                { eventId: "evt_gap_1", name: "room.message.addressed", timestamp: "2026-12-05T10:00:00Z", cursor: "cur:11", data: { step: 1 } },
                { eventId: "evt_gap_2", name: "room.message.addressed", timestamp: "2026-12-05T10:00:01Z", cursor: "cur:12", data: { step: 2 } },
              ],
              cursor: "cur:12",
              hasMore: false,
              truncated: false,
            },
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      if (body.method === "events/unsubscribe") {
        unsubscribed = true;
        return new Response(
          JSON.stringify({ jsonrpc: "2.0", id: body.id, result: { unsubscribed: true } }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      return new Response("Not found", { status: 404 });
    };

    const client = new McpRemoteEventsClient({ url: "https://remote.example.test/mcp", fetch: fakeFetch });

    // Failed startup tears down owned receiver cleanly without leaking port.
    await expect(
      subscribeRemoteMcpWebhook(client, {
        name: "fail.me",
        onEvent: () => {},
      }),
    ).rejects.toBeInstanceOf(McpJsonRpcError);

    const received: Array<{ id: string; source: string }> = [];
    const gaps: Array<{ cursor: string | null; recovered: number }> = [];
    const sub = await subscribeRemoteMcpWebhook(client, {
      name: "room.message.addressed",
      wellKnown: true,
      onEvent: (ev, meta) => {
        received.push({ id: ev.eventId, source: meta.source });
      },
      onGap: (info) => {
        gaps.push({ cursor: info.cursor, recovered: info.recovered });
      },
    });
    activeSubs.push(sub);
    expect(subscribed).toBe(true);

    // 1. Signed gap arrives; first poll fails transiently -> receiver MUST return 503 so server retries!
    const gapBody = JSON.stringify({ type: "gap", cursor: "cur:10" });
    const gapHeaders = makeSignedHeaders(registeredSecret, gapBody, { id: "wh_gap_1", subscriptionId: sub.id });
    expect((await fetch(sub.callbackUrl, { method: "POST", headers: gapHeaders, body: gapBody })).status).toBe(503);
    expect(received).toEqual([]);

    // 2. Retry with same webhook-id succeeds -> recovers evt_gap_1 and evt_gap_2 via events/poll!
    expect((await fetch(sub.callbackUrl, { method: "POST", headers: gapHeaders, body: gapBody })).status).toBe(200);
    expect(received).toEqual([
      { id: "evt_gap_1", source: "gap_poll" },
      { id: "evt_gap_2", source: "gap_poll" },
    ]);
    expect(gaps).toEqual([{ cursor: "cur:10", recovered: 2 }]);
    expect(sub.cursor).toBe("cur:12");

    // 3. Subsequent webhook delivering already-recovered evt_gap_2 is deduplicated (not re-invoked)!
    const dupEvBody = JSON.stringify({
      eventId: "evt_gap_2",
      name: "room.message.addressed",
      timestamp: "2026-12-05T10:00:01Z",
      data: { step: 2 },
    });
    expect(
      (
        await fetch(sub.callbackUrl, {
          method: "POST",
          headers: makeSignedHeaders(registeredSecret, dupEvBody, { id: "wh_ev_dup", subscriptionId: sub.id }),
          body: dupEvBody,
        })
      ).status,
    ).toBe(200);
    expect(received).toHaveLength(2);

    // 4. Close sends events/unsubscribe and closes receiver cleanly.
    await sub.close();
    expect(unsubscribed).toBe(true);
  });

  test("drains >50-page gaps, coordinates concurrent webhook + gap_poll dispatches, and keeps pendingSecret intact when an earlier grace timer expires", async () => {
    let latestSecret = "";
    let subscribeCalls = 0;
    let holdThirdSubscribe!: () => void;
    const thirdSubscribeStarted = new Promise<void>((r) => {
      holdThirdSubscribe = r;
    });
    let releaseThirdSubscribe!: () => void;
    const thirdSubscribeRelease = new Promise<void>((r) => {
      releaseThirdSubscribe = r;
    });

    const totalGapPages = 55;
    const fakeFetch: typeof fetch = async (_input, init) => {
      const body = JSON.parse(String(init?.body ?? "{}")) as {
        id: number;
        method: string;
        params: Record<string, unknown>;
      };
      if (body.method === "events/subscribe") {
        subscribeCalls++;
        const delivery = body.params.delivery as { url: string; secret: string };
        latestSecret = delivery.secret;
        if (subscribeCalls === 3) {
          holdThirdSubscribe();
          await thirdSubscribeRelease;
        }
        return new Response(
          JSON.stringify({
            jsonrpc: "2.0",
            id: body.id,
            result: {
              id: "sub_stress",
              cursor: "cur:0",
              refreshBefore: new Date(Date.now() + 3_600_000).toISOString(),
            },
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      if (body.method === "events/poll") {
        const cur = Number(String(body.params.cursor ?? "cur:0").split(":")[1] ?? "0");
        const next = cur + 1;
        return new Response(
          JSON.stringify({
            jsonrpc: "2.0",
            id: body.id,
            result: {
              events: [
                {
                  eventId: `evt_p_${next}`,
                  name: "room.message.addressed",
                  timestamp: "2026-12-05T10:00:00Z",
                  cursor: `cur:${next}`,
                  data: { n: next },
                },
              ],
              cursor: `cur:${next}`,
              hasMore: next < totalGapPages,
              truncated: false,
            },
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      if (body.method === "events/unsubscribe") {
        return new Response(
          JSON.stringify({ jsonrpc: "2.0", id: body.id, result: { unsubscribed: true } }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      return new Response("Not found", { status: 404 });
    };

    const client = new McpRemoteEventsClient({ url: "https://remote.example.test/mcp", fetch: fakeFetch });

    // Slow async onEvent on evt_p_1 to test concurrent webhook + gap_poll coordination!
    const dispatchedIds: string[] = [];
    const sub = await subscribeRemoteMcpWebhook(client, {
      name: "room.message.addressed",
      rotationGraceMs: 40,
      onEvent: async (ev) => {
        if (ev.eventId === "evt_p_1") {
          await new Promise((r) => setTimeout(r, 30));
        }
        dispatchedIds.push(ev.eventId);
      },
    });
    activeSubs.push(sub);

    // 1. Fire live webhook for evt_p_1 AND 55-page gap recovery concurrently!
    const ev1Body = JSON.stringify({
      eventId: "evt_p_1",
      name: "room.message.addressed",
      timestamp: "2026-12-05T10:00:00Z",
      cursor: "cur:1",
      data: { n: 1 },
    });
    const gapBody = JSON.stringify({ type: "gap", cursor: "cur:0" });
    const [whRes, gapRes] = await Promise.all([
      fetch(sub.callbackUrl, {
        method: "POST",
        headers: makeSignedHeaders(latestSecret, ev1Body, { id: "wh_race_1", subscriptionId: sub.id }),
        body: ev1Body,
      }),
      fetch(sub.callbackUrl, {
        method: "POST",
        headers: makeSignedHeaders(latestSecret, gapBody, { id: "wh_gap_55", subscriptionId: sub.id }),
        body: gapBody,
      }),
    ]);
    expect(whRes.status).toBe(200);
    expect(gapRes.status).toBe(200);
    // All 55 pages drained AND evt_p_1 dispatched EXACTLY ONCE!
    expect(dispatchedIds).toHaveLength(55);
    expect(dispatchedIds.filter((id) => id === "evt_p_1")).toHaveLength(1);
    expect(sub.cursor).toBe("cur:55");

    // 2. Rotate once (starts 40ms grace timer for secret1), immediately start a 2nd rotation
    //    and let the 40ms grace timer expire WHILE the 2nd rotation is in-flight!
    await sub.renew({ rotateSecret: true }); // subscribeCalls === 2
    const secondRenewP = sub.renew({ rotateSecret: true }); // subscribeCalls === 3 (held)
    await thirdSubscribeStarted;
    // Wait past the 40ms grace timer from rotation #1 while rotation #2 is still pending!
    await new Promise((r) => setTimeout(r, 70));
    const secret3 = latestSecret;
    // Verification challenge signed with secret3 MUST still return 200 (not clobbered by grace timer)!
    const verBody = JSON.stringify({ type: "verification", challenge: "chal_overlap" });
    const verRes = await fetch(sub.callbackUrl, {
      method: "POST",
      headers: makeSignedHeaders(secret3, verBody, { id: "wh_ver_overlap" }),
      body: verBody,
    });
    expect(verRes.status).toBe(200);
    expect(await verRes.json()).toEqual({ challenge: "chal_overlap" });

    releaseThirdSubscribe();
    await secondRenewP;

    // Subsequent delivery signed with secret3 MUST succeed after renewal completes!
    const afterBody = JSON.stringify({
      eventId: "evt_after_overlap",
      name: "room.message.addressed",
      timestamp: "2026-12-05T10:01:00Z",
      data: { ok: true },
    });
    const afterRes = await fetch(sub.callbackUrl, {
      method: "POST",
      headers: makeSignedHeaders(secret3, afterBody, { id: "wh_after_overlap", subscriptionId: sub.id }),
      body: afterBody,
    });
    expect(afterRes.status).toBe(200);
    expect(dispatchedIds).toContain("evt_after_overlap");

    await sub.close();
  });

  test("forwards maxAgeMs during gap recovery and allows await sub.close() inside onEvent and onTerminated without deadlocking", async () => {
    const secrets = new Map<string, string>();
    const pollParams: Array<Record<string, unknown>> = [];
    let unsubCalls = 0;

    const fakeFetch: typeof fetch = async (_input, init) => {
      const body = JSON.parse(String(init?.body ?? "{}")) as {
        id: number;
        method: string;
        params: Record<string, unknown>;
      };
      if (body.method === "events/subscribe") {
        const delivery = body.params.delivery as { url: string; secret: string };
        secrets.set(delivery.url, delivery.secret);
        return new Response(
          JSON.stringify({
            jsonrpc: "2.0",
            id: body.id,
            result: {
              id: `sub_${secrets.size}`,
              cursor: "cur:1",
              refreshBefore: new Date(Date.now() + 3_600_000).toISOString(),
            },
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      if (body.method === "events/poll") {
        pollParams.push(body.params);
        return new Response(
          JSON.stringify({
            jsonrpc: "2.0",
            id: body.id,
            result: { events: [], cursor: "cur:2", hasMore: false, truncated: false },
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      if (body.method === "events/unsubscribe") {
        unsubCalls++;
        return new Response(
          JSON.stringify({ jsonrpc: "2.0", id: body.id, result: { unsubscribed: true } }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      return new Response("Not found", { status: 404 });
    };

    const client = new McpRemoteEventsClient({ url: "https://remote.example.test/mcp", fetch: fakeFetch });

    // 1. Default owned receiver: gap forwards maxAgeMs, then onEvent calls `await sub1.close()`!
    let sub1!: RemoteMcpWebhookSubscription;
    sub1 = await subscribeRemoteMcpWebhook(client, {
      name: "room.message.addressed",
      maxAgeMs: 45_000,
      onEvent: async () => {
        await sub1.close();
      },
    });
    activeSubs.push(sub1);

    const gapBody = JSON.stringify({ type: "gap", cursor: "cur:1" });
    const gapRes = await fetch(sub1.callbackUrl, {
      method: "POST",
      headers: makeSignedHeaders(secrets.get(sub1.callbackUrl)!, gapBody, {
        id: "wh_gap_age",
        subscriptionId: sub1.id,
      }),
      body: gapBody,
    });
    expect(gapRes.status).toBe(200);
    expect(pollParams).toHaveLength(1);
    expect(pollParams[0]!.maxAgeMs).toBe(45_000);

    const evBody = JSON.stringify({
      eventId: "evt_close_in_cb",
      name: "room.message.addressed",
      timestamp: "2026-12-05T11:00:00Z",
      data: { done: true },
    });
    const evRes = await fetch(sub1.callbackUrl, {
      method: "POST",
      headers: makeSignedHeaders(secrets.get(sub1.callbackUrl)!, evBody, {
        id: "wh_close_in_ev",
        subscriptionId: sub1.id,
      }),
      body: evBody,
      signal: AbortSignal.timeout(2_000),
    });
    expect(evRes.status).toBe(200);
    expect(unsubCalls).toBe(1);
    // External close() awaits full HTTP server shutdown cleanly after the response ended.
    await sub1.close();
    await expect(fetch(sub1.callbackUrl, { method: "POST", body: "{}" })).rejects.toThrow();

    // 2. Default owned receiver: onTerminated calls `await sub2.close()` without deadlocking!
    let sub2!: RemoteMcpWebhookSubscription;
    sub2 = await subscribeRemoteMcpWebhook(client, {
      name: "room.message.addressed",
      onEvent: () => {},
      onTerminated: async () => {
        await sub2.close();
      },
    });
    activeSubs.push(sub2);

    const termBody = JSON.stringify({
      type: "terminated",
      error: { code: -32024, message: "Key revoked" },
    });
    const termRes = await fetch(sub2.callbackUrl, {
      method: "POST",
      headers: makeSignedHeaders(secrets.get(sub2.callbackUrl)!, termBody, {
        id: "wh_close_in_term",
        subscriptionId: sub2.id,
      }),
      body: termBody,
      signal: AbortSignal.timeout(2_000),
    });
    expect(termRes.status).toBe(200);
    expect(unsubCalls).toBe(1); // Skips events/unsubscribe when already terminated
    await sub2.close();
    await expect(fetch(sub2.callbackUrl, { method: "POST", body: "{}" })).rejects.toThrow();
  });
});

describe("McpRemoteEventsClient real end-to-end interop with Uplink Room /mcp", () => {
  test("discovers, subscribes with live HMAC challenge, wakes on mention, rotates secret on renew(), unsubscribes, and handles terminated", async () => {
    const SITE = "https://remote-sdk-e2e.convex.site";
    const RESOURCE = `${SITE}/mcp`;
    const realFetch = globalThis.fetch;

    const clerk = await fakeClerk();
    vi.stubEnv("CLERK_JWT_ISSUER_DOMAIN", clerk.issuer);
    vi.stubEnv("CONVEX_SITE_URL", SITE);
    vi.stubEnv("A2A_ALLOW_INSECURE_PEERS", "1");
    vi.stubEnv("A2A_CREDENTIALS_KEY", randomBytes(32).toString("base64"));

    // Route Clerk JWKS to fakeClerk while letting real loopback webhook HTTP hit our receiver.
    vi.stubGlobal("fetch", (input: RequestInfo | URL, init?: RequestInit) => {
      const urlStr = typeof input === "string" ? input : input instanceof URL ? input.toString() : input.url;
      if (urlStr.startsWith(clerk.issuer)) return clerk.fetch(input, init);
      return realFetch(input, init);
    });

    const t = newBackend();
    const waitUntil = async (predicate: () => boolean, timeoutMs = 5_000) => {
      const end = Date.now() + timeoutMs;
      while (Date.now() < end) {
        await t.finishInProgressScheduledFunctions();
        if (predicate()) return;
        await new Promise((r) => setTimeout(r, 15));
      }
      throw new Error("Timed out waiting for scheduled webhook delivery.");
    };

    const admin = t.withIdentity({ subject: "user_julio", name: "Julio", email: "julio@example.com" });
    await admin.mutation(api.people.ensure, {});
    const teamId = await admin.mutation(api.teams.create, { name: "Remote Client E2E Team" });
    const [general] = await admin.query(api.channels.list, { teamId });
    const token = await clerk.accessToken(
      { subject: "user_julio" },
      { clientId: "https://remote-sdk.example.test/oauth.json", resource: RESOURCE },
    );

    const client = new McpRemoteEventsClient({
      url: RESOURCE,
      token,
      clientInfo: { name: "RemoteEventsSdkTest", version: "1.0.0" },
      fetch: async (input, init) => {
        const req = new Request(input, init);
        const u = new URL(req.url);
        return await t.fetch(`${u.pathname}${u.search}`, {
          method: req.method,
          headers: req.headers,
          body: await req.text(),
        });
      },
    });

    // 1. Discover & approve connector
    const disc = await client.discover();
    expect(disc.eventsSupported).toBe(true);
    const [pending] = await admin.query(api.connectors.list, {});
    const approved = await admin.mutation(api.connectors.approve, {
      teamId,
      connectorId: pending!.connectorId,
      name: "RemoteEventsSdkTest",
      scopes: ["room.read", "messages.post"],
    });

    // 2. List event types (preserving payloadSchema!)
    const listed = await client.listEvents();
    const addressedDesc = listed.events.find((e) => e.name === "room.message.addressed");
    expect(addressedDesc).toBeDefined();
    expect(addressedDesc?.payloadSchema).toBeDefined();

    // 3. Subscribe with managed receiver + live HMAC verification challenge
    const events: Array<{ event: WebhookEventOccurrence; source: string }> = [];
    const renewals: Array<{ id: string; rotatedSecret: boolean }> = [];
    const terminated: Array<{ error?: WebhookTerminatedError; subscriptionId?: string }> = [];

    const sharedReceiver = await startMcpWebhookReceiver({ wellKnown: true });
    try {
      const sub1 = await subscribeRemoteMcpWebhook(client, {
        name: "room.message.addressed",
        receiver: sharedReceiver,
        onEvent: (event, meta) => {
          events.push({ event, source: meta.source });
        },
        onRenewed: (info) => {
          renewals.push({ id: info.id, rotatedSecret: info.rotatedSecret });
        },
      });
      activeSubs.push(sub1);
      expect(sub1.id).toMatch(/^sub_/);

      // Post @mention -> live webhook wake!
      const msg1 = await admin.mutation(api.messages.post, {
        teamId,
        channelId: general!.channelId,
        body: `<@${approved.memberId}> hello remote sdk`,
      });
      await waitUntil(() => events.length >= 1);
      expect(events[0]!.source).toBe("webhook");
      expect(events[0]!.event.data).toMatchObject({ messageId: msg1, channelId: general!.channelId });

      // 4. Renew with secret rotation -> server dual-signs with [new, old], receiver accepts seamlessly!
      const renewed = await sub1.renew({ rotateSecret: true });
      expect(renewed.id).toBe(sub1.id);
      expect(renewals).toEqual([{ id: sub1.id, rotatedSecret: true }]);

      const msg2 = await admin.mutation(api.messages.post, {
        teamId,
        channelId: general!.channelId,
        body: `<@${approved.memberId}> wake after secret rotation`,
      });
      await waitUntil(() => events.length >= 2);
      expect(events[1]!.event.data).toMatchObject({ messageId: msg2, channelId: general!.channelId });

      // 5. Close sub1 -> sends real events/unsubscribe so subsequent mention delivers nothing to sub1!
      await sub1.close();
      await admin.mutation(api.messages.post, {
        teamId,
        channelId: general!.channelId,
        body: `<@${approved.memberId}> after unsubscribe`,
      });
      await t.finishInProgressScheduledFunctions();
      expect(events).toHaveLength(2);

      // 6. Subscribe sub2, then revoke connector key -> receives signed { type: "terminated" }!
      const sub2 = await subscribeRemoteMcpWebhook(client, {
        name: "room.message.addressed",
        receiver: sharedReceiver,
        onEvent: () => {},
        onTerminated: (error, subscriptionId) => {
          terminated.push({
            ...(error ? { error } : {}),
            ...(subscriptionId ? { subscriptionId } : {}),
          });
        },
      });
      activeSubs.push(sub2);
      await admin.mutation(api.agents.revokeKey, { teamId, keyId: approved.keyId });
      await waitUntil(() => terminated.length >= 1);
      expect(terminated[0]!.subscriptionId).toBe(sub2.id);
      expect(terminated[0]!.error?.code).toBe(-32024);
      await sub2.close();
    } finally {
      await sharedReceiver.close();
    }
  });
});
