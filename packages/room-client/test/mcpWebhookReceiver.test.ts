import { api } from "@uplink-room/backend/api";
import { afterEach, describe, expect, test, vi } from "vitest";
import {
  DEFAULT_FRESHNESS_TOLERANCE_SEC,
  McpWebhookReplayGuard,
  generateWhsecSecret,
  handleMcpWebhookDelivery,
  signStandardWebhook,
  startMcpWebhookReceiver,
  verifyStandardWebhook,
  type McpWebhookReceiverHandle,
  type WebhookEventOccurrence,
  type WebhookTerminatedError,
} from "../src/mcpWebhookReceiver.ts";
import { newBackend, useFakeClerk } from "./support.ts";

const activeReceivers: McpWebhookReceiverHandle[] = [];

async function openReceiver(options?: Parameters<typeof startMcpWebhookReceiver>[0]) {
  const receiver = await startMcpWebhookReceiver(options);
  activeReceivers.push(receiver);
  return receiver;
}

afterEach(async () => {
  while (activeReceivers.length > 0) {
    await activeReceivers.pop()!.close();
  }
  vi.unstubAllEnvs();
  vi.unstubAllGlobals();
});

function signedHeaders(
  secret: string | readonly string[],
  rawBody: string,
  options: { id?: string; timestampSec?: number; subscriptionId?: string } = {},
): Record<string, string> {
  const id = options.id ?? "msg_test_1";
  const timestampSec = options.timestampSec ?? Math.floor(Date.now() / 1000);
  const secrets = typeof secret === "string" ? [secret] : secret;
  const sig = secrets.map((s) => signStandardWebhook(s, id, timestampSec, rawBody)).join(" ");
  return {
    "content-type": "application/json",
    "webhook-id": id,
    "webhook-timestamp": String(timestampSec),
    "webhook-signature": sig,
    ...(options.subscriptionId ? { "x-mcp-subscription-id": options.subscriptionId } : {}),
  };
}

describe("Standard Webhooks signing and verification", () => {
  test("generateWhsecSecret validates byte lengths and round-trips through sign/verify", () => {
    const secret = generateWhsecSecret();
    expect(secret.startsWith("whsec_")).toBe(true);
    expect(() => generateWhsecSecret(16)).toThrow();
    expect(() => generateWhsecSecret(65)).toThrow();
    expect(() => generateWhsecSecret(32.5)).toThrow();

    const now = 1_780_000_000;
    const rawBody = JSON.stringify({ eventId: "evt_1", name: "room.message.addressed", data: {} });
    const headers = signedHeaders(secret, rawBody, { id: "msg_1", timestampSec: now });

    expect(verifyStandardWebhook(secret, headers, rawBody, { nowSec: now })).toEqual({
      ok: true,
      id: "msg_1",
      timestampSec: now,
      matchedSecretIndex: 0,
    });

    // Also works with Fetch Headers instance and case-insensitive plain objects.
    const fetchHeaders = new Headers(headers);
    expect(verifyStandardWebhook(secret, fetchHeaders, rawBody, { nowSec: now }).ok).toBe(true);
    expect(
      verifyStandardWebhook(
        secret,
        {
          "Webhook-Id": [headers["webhook-id"]!],
          "Webhook-Timestamp": headers["webhook-timestamp"],
          "Webhook-Signature": headers["webhook-signature"],
        },
        rawBody,
        { nowSec: now },
      ).ok,
    ).toBe(true);
  });

  test("supports multi-secret and space-separated multi-signature rotation", () => {
    const secretOld = generateWhsecSecret();
    const secretNew = generateWhsecSecret();
    const now = 1_780_000_000;
    const rawBody = JSON.stringify({ eventId: "evt_rot", name: "room.run.changed", data: {} });
    const dualHeaders = signedHeaders([secretNew, secretOld], rawBody, { id: "msg_rot", timestampSec: now });

    expect(verifyStandardWebhook([secretNew, secretOld], dualHeaders, rawBody, { nowSec: now })).toEqual({
      ok: true,
      id: "msg_rot",
      timestampSec: now,
      matchedSecretIndex: 0,
    });
    expect(verifyStandardWebhook([secretOld], dualHeaders, rawBody, { nowSec: now })).toEqual({
      ok: true,
      id: "msg_rot",
      timestampSec: now,
      matchedSecretIndex: 0,
    });
    expect(verifyStandardWebhook([generateWhsecSecret(), secretOld], dualHeaders, rawBody, { nowSec: now })).toEqual({
      ok: true,
      id: "msg_rot",
      timestampSec: now,
      matchedSecretIndex: 1,
    });
  });

  test("rejects tampered payloads, forged stale timestamps (401 not 410), valid stale timestamps (410), and malformed headers", () => {
    const secret = generateWhsecSecret();
    const now = 1_780_000_000;
    const rawBody = JSON.stringify({ eventId: "evt_1", name: "room.message.addressed", data: {} });

    // Tampered body -> 401
    const okHeaders = signedHeaders(secret, rawBody, { id: "msg_t", timestampSec: now });
    expect(verifyStandardWebhook(secret, okHeaders, `${rawBody} `, { nowSec: now })).toMatchObject({
      ok: false,
    });

    // Valid signature + stale timestamp -> stale: true (maps to 410)
    const staleTs = now - DEFAULT_FRESHNESS_TOLERANCE_SEC - 1;
    const validStale = signedHeaders(secret, rawBody, { id: "msg_old", timestampSec: staleTs });
    expect(verifyStandardWebhook(secret, validStale, rawBody, { nowSec: now })).toMatchObject({
      ok: false,
      stale: true,
    });

    // Forged signature + stale timestamp -> NOT stale (maps to 401, not 410)
    const forgedStale = { ...validStale, "webhook-signature": `v1,${Buffer.alloc(32, 7).toString("base64")}` };
    const forgedVerdict = verifyStandardWebhook(secret, forgedStale, rawBody, { nowSec: now });
    expect(forgedVerdict.ok).toBe(false);
    expect(forgedVerdict.ok ? false : forgedVerdict.stale).toBeUndefined();

    // Valid signature + future timestamp -> ok: false, not stale (401)
    const futureTs = now + DEFAULT_FRESHNESS_TOLERANCE_SEC + 1;
    const futureHeaders = signedHeaders(secret, rawBody, { id: "msg_fut", timestampSec: futureTs });
    const futureVerdict = verifyStandardWebhook(secret, futureHeaders, rawBody, { nowSec: now });
    expect(futureVerdict.ok).toBe(false);
    expect(futureVerdict.ok ? false : futureVerdict.stale).toBeUndefined();

    // Malformed headers
    expect(verifyStandardWebhook(secret, { ...okHeaders, "webhook-id": "bad id" }, rawBody, { nowSec: now }).ok).toBe(
      false,
    );
    expect(
      verifyStandardWebhook(secret, { ...okHeaders, "webhook-timestamp": "123.45" }, rawBody, { nowSec: now }).ok,
    ).toBe(false);
    expect(
      verifyStandardWebhook(secret, { ...okHeaders, "webhook-signature": "v2,AAAA" }, rawBody, { nowSec: now }).ok,
    ).toBe(false);
    expect(verifyStandardWebhook("not-a-whsec", okHeaders, rawBody, { nowSec: now }).ok).toBe(false);
  });
});

describe("McpWebhookReplayGuard", () => {
  test("deduplicates accepted IDs, blocks concurrent in-flight retries, advances floor on eviction, and persists across restarts", () => {
    const now = 1_780_000_000;
    const guard = new McpWebhookReplayGuard(undefined, { maxEntries: 2, maxAgeSec: 3600 });

    expect(guard.begin("w1", now - 20, now)).toBeUndefined();
    expect(guard.begin("w1", now - 20, now)).toBe("busy");
    guard.abort("w1");
    expect(guard.begin("w1", now - 20, now)).toBeUndefined();
    guard.commit("w1", now - 20, now);
    expect(guard.begin("w1", now - 20, now)).toBe("duplicate");

    expect(guard.begin("w2", now - 10, now)).toBeUndefined();
    guard.commit("w2", now - 10, now);

    // Third entry evicts w1 (ts = now - 20) and advances floorSec to now - 19.
    expect(guard.begin("w3", now - 10, now)).toBeUndefined();
    guard.commit("w3", now - 10, now);
    expect(guard.state.floorSec).toBe(now - 19);

    // Reloaded from serialized state: w1 is rejected as replayed_before_floor, w2 & w3 remain duplicates.
    const reloaded = new McpWebhookReplayGuard(JSON.parse(JSON.stringify(guard.state)), {
      maxEntries: 2,
      maxAgeSec: 3600,
    });
    expect(reloaded.begin("w1", now - 20, now)).toBe("replayed_before_floor");
    expect(reloaded.begin("w2", now - 10, now)).toBe("duplicate");
    expect(reloaded.begin("w3", now - 10, now)).toBe("duplicate");
    expect(reloaded.begin("w_ancient", now - 4000, now)).toBe("too_old");
  });

  test("commitWith serializes concurrent commits so overlapping failures never resurrect an earlier rolled-back ID", async () => {
    const now = 1_780_000_000;
    const guard = new McpWebhookReplayGuard(undefined, { maxEntries: 10, maxAgeSec: 3600 });

    let rejectA!: (err: Error) => void;
    const persistA = new Promise<void>((_res, rej) => {
      rejectA = rej;
    });
    let rejectB!: (err: Error) => void;
    const persistB = new Promise<void>((_res, rej) => {
      rejectB = rej;
    });

    expect(guard.begin("wA", now, now)).toBeUndefined();
    expect(guard.begin("wB", now, now)).toBeUndefined();

    const commitAPromise = guard.commitWith("wA", now, () => persistA, now);
    const commitBPromise = guard.commitWith("wB", now, () => persistB, now);

    // While persistA is pending, retries of both wA and wB MUST get "busy" (503), NOT "duplicate" (200).
    expect(guard.begin("wA", now, now)).toBe("busy");
    expect(guard.begin("wB", now, now)).toBe("busy");

    // Reject A first, then reject B: B must NOT resurrect A into `recent`!
    rejectA(new Error("disk full A"));
    await expect(commitAPromise).rejects.toThrow("disk full A");
    rejectB(new Error("disk full B"));
    await expect(commitBPromise).rejects.toThrow("disk full B");

    expect(guard.state.recent).toEqual([]);
    expect(guard.begin("wA", now, now)).toBeUndefined();
    expect(guard.begin("wB", now, now)).toBeUndefined();
    await guard.commitWith("wA", now, async () => {}, now);
    await guard.commitWith("wB", now, async () => {}, now);
    expect(guard.begin("wA", now, now)).toBe("duplicate");
    expect(guard.begin("wB", now, now)).toBe("duplicate");
  });

  test("preserves unseen deliveries sharing the current timestamp second during bursts and evicts the whole bucket once time advances", () => {
    const now = 1_780_000_000;
    const guard = new McpWebhookReplayGuard(undefined, { maxEntries: 2, maxAgeSec: 3600 });

    // Four distinct deliveries within the exact same second `now` all succeed (never 410!).
    for (const id of ["w1", "w2", "w3", "w4"]) {
      expect(guard.begin(id, now, now)).toBeUndefined();
      guard.commit(id, now, now);
    }
    expect(guard.state.floorSec).toBeUndefined();
    for (const id of ["w1", "w2", "w3", "w4"]) {
      expect(guard.begin(id, now, now)).toBe("duplicate");
    }

    // Once a delivery arrives in the next second (now + 1), the entire `now` bucket evicts cleanly
    // and floorSec advances to now + 1 (rejecting replays of w1..w4 with 410 while accepting unseen now+1 IDs).
    expect(guard.begin("w5", now + 1, now + 1)).toBeUndefined();
    guard.commit("w5", now + 1, now + 1);
    expect(guard.state.floorSec).toBe(now + 1);
    expect(guard.state.recent).toEqual([["w5", now + 1]]);
    for (const id of ["w1", "w2", "w3", "w4"]) {
      expect(guard.begin(id, now, now + 1)).toBe("replayed_before_floor");
    }
    expect(guard.begin("w6", now + 1, now + 1)).toBeUndefined();
    guard.commit("w6", now + 1, now + 1);
    expect(guard.begin("w6", now + 1, now + 1)).toBe("duplicate");
  });
});

describe("handleMcpWebhookDelivery", () => {
  test("handles verification challenge, event, gap, terminated, size limit, replay rollback, and handler retry", async () => {
    const secret = generateWhsecSecret();
    const now = 1_780_000_000;
    const replay = new McpWebhookReplayGuard();
    const events: Array<{ event: WebhookEventOccurrence; sub?: string }> = [];
    const gaps: Array<{ cursor: string | null; sub?: string }> = [];
    const terminated: Array<{ err?: WebhookTerminatedError; sub?: string }> = [];
    let failNextEvent = false;
    let failNextPersist = false;

    const hook = {
      secret,
      replay,
      onEvent: (event: WebhookEventOccurrence, sub?: string) => {
        if (failNextEvent) {
          failNextEvent = false;
          throw new Error("transient downstream error");
        }
        events.push({ event, sub });
      },
      onGap: (cursor: string | null, sub?: string) => {
        gaps.push({ cursor, sub });
      },
      onTerminated: (err?: WebhookTerminatedError, sub?: string) => {
        terminated.push({ err, sub });
      },
      onAccepted: () => {
        if (failNextPersist) {
          failNextPersist = false;
          throw new Error("persist failed");
        }
      },
    };

    // 1. Oversize payload -> 413 before signature check
    const tooBig = JSON.stringify({ pad: "x".repeat(512) });
    expect(
      await handleMcpWebhookDelivery(hook, signedHeaders(secret, tooBig, { timestampSec: now }), tooBig, {
        nowSec: now,
        maxBodyBytes: 128,
      }),
    ).toMatchObject({ status: 413 });

    // 2. Signed verification challenge -> 200 { challenge }, does NOT pollute replay guard
    const verifyBody = JSON.stringify({ type: "verification", challenge: "ch_abc123" });
    const verifyHeaders = signedHeaders(secret, verifyBody, { id: "msg_verify", timestampSec: now });
    expect(await handleMcpWebhookDelivery(hook, verifyHeaders, verifyBody, { nowSec: now })).toEqual({
      status: 200,
      body: { challenge: "ch_abc123" },
    });
    expect(replay.state.recent).toHaveLength(0);

    // Invalid challenge -> 400
    const badVerify = JSON.stringify({ type: "verification", challenge: "" });
    expect(
      await handleMcpWebhookDelivery(hook, signedHeaders(secret, badVerify, { timestampSec: now }), badVerify, {
        nowSec: now,
      }),
    ).toMatchObject({ status: 400 });

    // 3. Handler failure -> 503, retry succeeds -> 200, duplicate -> 200 without re-invoking onEvent
    const evBody = JSON.stringify({
      eventId: "evt_1",
      name: "room.message.addressed",
      timestamp: "2026-12-05T09:00:00.000Z",
      cursor: "cur_1",
      data: { body: "hello" },
    });
    const evHeaders = signedHeaders(secret, evBody, {
      id: "msg_ev_1",
      timestampSec: now,
      subscriptionId: "sub_1",
    });
    failNextEvent = true;
    expect(await handleMcpWebhookDelivery(hook, evHeaders, evBody, { nowSec: now })).toMatchObject({
      status: 503,
    });
    expect(events).toHaveLength(0);

    // Persist failure -> 503 and rollback
    failNextPersist = true;
    expect(await handleMcpWebhookDelivery(hook, evHeaders, evBody, { nowSec: now })).toMatchObject({
      status: 503,
    });
    expect(replay.state.recent).toHaveLength(0);

    // Retry succeeds -> 200
    expect(await handleMcpWebhookDelivery(hook, evHeaders, evBody, { nowSec: now })).toEqual({ status: 200 });
    expect(replay.state.recent).toHaveLength(1);
    const countAfterAccept = events.length;

    // Duplicate delivery -> 200 without re-invoking onEvent
    expect(await handleMcpWebhookDelivery(hook, evHeaders, evBody, { nowSec: now })).toEqual({
      status: 200,
      reason: "duplicate",
    });
    expect(events).toHaveLength(countAfterAccept);

    // 4. Signed gap envelope (normal cursor + oversized cursor normalized to null)
    const gapBody = JSON.stringify({ type: "gap", cursor: "cur_9" });
    expect(
      await handleMcpWebhookDelivery(
        hook,
        signedHeaders(secret, gapBody, { id: "msg_gap_1", timestampSec: now, subscriptionId: "sub_1" }),
        gapBody,
        { nowSec: now },
      ),
    ).toEqual({ status: 200 });
    const hugeGapBody = JSON.stringify({ type: "gap", cursor: "c".repeat(20_000) });
    expect(
      await handleMcpWebhookDelivery(
        hook,
        signedHeaders(secret, hugeGapBody, { id: "msg_gap_2", timestampSec: now, subscriptionId: "sub_1" }),
        hugeGapBody,
        { nowSec: now },
      ),
    ).toEqual({ status: 200 });
    expect(gaps).toEqual([
      { cursor: "cur_9", sub: "sub_1" },
      { cursor: null, sub: "sub_1" },
    ]);

    // 5. Signed terminated envelope
    const termBody = JSON.stringify({
      type: "terminated",
      error: { code: -32024, message: "Subscription revoked" },
    });
    expect(
      await handleMcpWebhookDelivery(
        hook,
        signedHeaders(secret, termBody, { id: "msg_term", timestampSec: now, subscriptionId: "sub_1" }),
        termBody,
        { nowSec: now },
      ),
    ).toEqual({ status: 200 });
    expect(terminated).toEqual([{ err: { code: -32024, message: "Subscription revoked" }, sub: "sub_1" }]);

    // 6. Unknown envelope type & malformed EventOccurrence -> 400 (and replay slot aborted)
    const unknownBody = JSON.stringify({ type: "ping" });
    expect(
      await handleMcpWebhookDelivery(
        hook,
        signedHeaders(secret, unknownBody, { id: "msg_unk", timestampSec: now }),
        unknownBody,
        { nowSec: now },
      ),
    ).toMatchObject({ status: 400 });
    const badEvBody = JSON.stringify({ name: "room.message.addressed" });
    expect(
      await handleMcpWebhookDelivery(
        hook,
        signedHeaders(secret, badEvBody, { id: "msg_bad_ev", timestampSec: now }),
        badEvBody,
        { nowSec: now },
      ),
    ).toMatchObject({ status: 400 });
  });
});

describe("startMcpWebhookReceiver HTTP server", () => {
  test("serves signed deliveries, well-known discovery, 413 body limit, 405, and 404 after removal", async () => {
    const secret = generateWhsecSecret();
    const seen: WebhookEventOccurrence[] = [];
    const receiver = await openReceiver({ wellKnown: true, maxBodyBytes: 512 });
    const { path, url } = receiver.add(
      {
        secret,
        onEvent: (ev) => {
          seen.push(ev);
        },
      },
      "/hooks/agent",
    );

    // Well-known GET returns registered paths; POST returns 405
    const wkRes = await fetch(`${receiver.baseUrl}/.well-known/mcp-webhook-receiver.json`);
    expect(wkRes.status).toBe(200);
    expect(await wkRes.json()).toEqual({ receivers: ["/hooks/agent"] });
    const wkPost = await fetch(`${receiver.baseUrl}/.well-known/mcp-webhook-receiver.json`, { method: "POST" });
    expect(wkPost.status).toBe(405);

    // Wrong method on hook -> 405; unknown path -> 404
    expect((await fetch(url, { method: "GET" })).status).toBe(405);
    expect((await fetch(`${receiver.baseUrl}/missing`, { method: "POST" })).status).toBe(404);

    // Valid signed POST -> 200
    const body = JSON.stringify({
      eventId: "evt_http_1",
      name: "room.message.addressed",
      timestamp: new Date().toISOString(),
      data: { text: "wake up" },
    });
    const okRes = await fetch(url, {
      method: "POST",
      headers: signedHeaders(secret, body, { id: "msg_http_1" }),
      body,
    });
    expect(okRes.status).toBe(200);
    expect(seen).toHaveLength(1);
    expect(seen[0]?.eventId).toBe("evt_http_1");

    // Oversized body with Content-Length -> 413
    const huge = JSON.stringify({ pad: "z".repeat(1024) });
    const bigRes = await fetch(url, {
      method: "POST",
      headers: signedHeaders(secret, huge, { id: "msg_http_big" }),
      body: huge,
    });
    expect(bigRes.status).toBe(413);

    // Remove hook -> 404
    receiver.remove(path);
    expect((await fetch(url, { method: "POST", body })).status).toBe(404);
  });

  test("end-to-end interop with Uplink Room remote /mcp: verification challenge, event delivery, rotation, and terminated", async () => {
    const SITE = "https://room.test";
    const RESOURCE = `${SITE}/mcp`;
    const MODERN = "2026-07-28";
    const realFetch = globalThis.fetch;

    const clerk = await useFakeClerk();
    vi.stubEnv("CONVEX_SITE_URL", SITE);
    vi.stubEnv("A2A_ALLOW_INSECURE_PEERS", "1");
    vi.stubEnv("A2A_CREDENTIALS_KEY", Buffer.alloc(32, 9).toString("base64"));

    const receiver = await openReceiver();
    const secretA = generateWhsecSecret();
    const secretB = generateWhsecSecret();
    let activeSecrets: string[] = [secretA];

    const receivedEvents: Array<{ event: WebhookEventOccurrence; subscriptionId?: string }> = [];
    const receivedTerminated: Array<{ error?: WebhookTerminatedError; subscriptionId?: string }> = [];
    const replay = new McpWebhookReplayGuard();
    const { url: callbackUrl } = receiver.add({
      get secret() {
        return activeSecrets;
      },
      replay,
      onEvent: (event, subscriptionId) => {
        receivedEvents.push({ event, subscriptionId });
      },
      onTerminated: (error, subscriptionId) => {
        receivedTerminated.push({ error, subscriptionId });
      },
    });

    // Route Clerk JWKS to fakeClerk while letting loopback webhook deliveries hit real fetch.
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
        await new Promise((resolve) => setTimeout(resolve, 15));
      }
      throw new Error("Timed out waiting for scheduled webhook delivery.");
    };

    const admin = t.withIdentity({ subject: "user_julio", name: "Julio", email: "julio@example.com" });
    await admin.mutation(api.people.ensure, {});
    const teamId = await admin.mutation(api.teams.create, { name: "Receiver SDK Team" });
    const [general] = await admin.query(api.channels.list, { teamId });
    const token = await clerk.accessToken(
      { subject: "user_julio" },
      { clientId: "https://sdk-client.example.test/oauth.json", resource: RESOURCE },
    );

    const callMcp = async (method: string, params: Record<string, unknown> = {}) => {
      const headers: Record<string, string> = {
        "content-type": "application/json",
        accept: "application/json, text/event-stream",
        authorization: `Bearer ${token}`,
        "mcp-protocol-version": MODERN,
        "mcp-method": method,
        ...(typeof params.name === "string" ? { "mcp-name": params.name } : {}),
      };
      const res = await t.fetch("/mcp", {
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
              "io.modelcontextprotocol/clientInfo": { name: "SDK Receiver Bot", version: "1.0.0" },
              "io.modelcontextprotocol/clientCapabilities": {
                extensions: { "io.modelcontextprotocol/events": {} },
              },
            },
          },
        }),
      });
      return { status: res.status, body: JSON.parse(await res.text()) as { result?: Record<string, unknown>; error?: unknown } };
    };

    // 1. Discover & approve connector
    expect((await callMcp("server/discover")).status).toBe(200);
    const [pending] = await admin.query(api.connectors.list, {});
    const approved = await admin.mutation(api.connectors.approve, {
      teamId,
      connectorId: pending!.connectorId,
      name: "SDK Receiver Bot",
      scopes: ["room.read", "messages.post"],
    });

    // 2. Subscribe -> triggers REAL signed verification challenge against startMcpWebhookReceiver
    const subRes = await callMcp("events/subscribe", {
      name: "room.message.addressed",
      arguments: {},
      delivery: { mode: "webhook", url: callbackUrl, secret: secretA },
      cursor: null,
    });
    expect(subRes.status).toBe(200);
    expect(subRes.body.error).toBeUndefined();
    const subscriptionId = subRes.body.result?.id as string;
    expect(subscriptionId).toMatch(/^sub_/);

    // 3. Post an @mention -> Uplink Room signs & POSTs EventOccurrence to our loopback receiver
    const firstMsgId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: general!.channelId,
      body: `<@${approved.memberId}> wake up over webhook`,
    });
    await waitUntil(() => receivedEvents.length >= 1);

    expect(receivedEvents).toHaveLength(1);
    expect(receivedEvents[0]!.subscriptionId).toBe(subscriptionId);
    expect(receivedEvents[0]!.event.name).toBe("room.message.addressed");
    expect(receivedEvents[0]!.event.data).toMatchObject({
      messageId: firstMsgId,
      channelId: general!.channelId,
    });

    // 4. Rotate secret on server -> server dual-signs with [secretB, secretA]; receiver accepts with secretB
    activeSecrets = [secretB, secretA];
    const rotateRes = await callMcp("events/subscribe", {
      name: "room.message.addressed",
      arguments: {},
      delivery: { mode: "webhook", url: callbackUrl, secret: secretB },
      cursor: null,
    });
    expect(rotateRes.status).toBe(200);
    activeSecrets = [secretB];

    const secondMsgId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: general!.channelId,
      body: `<@${approved.memberId}> second wake after rotation`,
    });
    await waitUntil(() => receivedEvents.length >= 2);
    expect(receivedEvents).toHaveLength(2);
    expect(receivedEvents[1]!.event.data).toMatchObject({
      messageId: secondMsgId,
      channelId: general!.channelId,
    });

    // 5. Revoke connector key -> Uplink Room signs & delivers { type: "terminated", error: -32024 }
    await admin.mutation(api.agents.revokeKey, { teamId, keyId: approved.keyId });
    await waitUntil(() => receivedTerminated.length >= 1);

    expect(receivedTerminated).toHaveLength(1);
    expect(receivedTerminated[0]!.subscriptionId).toBe(subscriptionId);
    expect(receivedTerminated[0]!.error?.code).toBe(-32024);
  });
});
