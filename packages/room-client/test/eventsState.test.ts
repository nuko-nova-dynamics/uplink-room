import { randomBytes } from "node:crypto";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { api } from "@uplink-room/backend/api";
import { afterEach, describe, expect, test, vi } from "vitest";
import { Command } from "commander";
import { fakeClerk } from "../../backend/tests/fakeClerk.ts";
import { main } from "../src/cli.ts";
import { addEventsCommands } from "../src/eventsCli.ts";
import {
  buildRemoteEventsScope,
  loadRemoteEventsState,
  RemoteEventsStateStore,
  type RemoteEventsPersistedState,
} from "../src/eventsState.ts";
import {
  McpRemoteEventsClient,
  shouldAdvanceEventCursor,
  subscribeRemoteMcpWebhook,
} from "../src/mcpRemoteEvents.ts";
import { McpWebhookReplayGuard, signStandardWebhook } from "../src/mcpWebhookReceiver.ts";
import { newBackend } from "./support.ts";

const tempDirs: string[] = [];

afterEach(async () => {
  vi.unstubAllEnvs();
  vi.unstubAllGlobals();
  while (tempDirs.length > 0) {
    const dir = tempDirs.pop()!;
    await rm(dir, { recursive: true, force: true }).catch(() => {});
  }
});

async function makeTempStateFile(name = "events-state.json"): Promise<string> {
  const dir = await mkdtemp(join(tmpdir(), "uplink-events-state-"));
  tempDirs.push(dir);
  return join(dir, name);
}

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

async function setupLiveMcpBackend(siteHost = "https://events-state-e2e.convex.site") {
  const resource = `${siteHost}/mcp`;
  const realFetch = globalThis.fetch;

  const clerk = await fakeClerk();
  vi.stubEnv("CLERK_JWT_ISSUER_DOMAIN", clerk.issuer);
  vi.stubEnv("CONVEX_SITE_URL", siteHost);
  vi.stubEnv("A2A_ALLOW_INSECURE_PEERS", "1");
  vi.stubEnv("A2A_CREDENTIALS_KEY", randomBytes(32).toString("base64"));

  vi.stubGlobal("fetch", (input: RequestInfo | URL, init?: RequestInit) => {
    const urlStr =
      typeof input === "string" ? input : input instanceof URL ? input.toString() : input.url;
    if (urlStr.startsWith(clerk.issuer)) return clerk.fetch(input, init);
    return realFetch(input, init);
  });

  const t = newBackend();
  const mcpFetch: typeof fetch = async (input, init) => {
    const req = new Request(input, init);
    const u = new URL(req.url);
    return await t.fetch(`${u.pathname}${u.search}`, {
      method: req.method,
      headers: req.headers,
      body: await req.text(),
    });
  };

  const admin = t.withIdentity({ subject: "user_julio", name: "Julio", email: "julio@example.com" });
  await admin.mutation(api.people.ensure, {});
  const teamId = await admin.mutation(api.teams.create, { name: "Events State E2E" });
  const [general] = await admin.query(api.channels.list, { teamId });
  const token = await clerk.accessToken(
    { subject: "user_julio" },
    { clientId: "https://events-state.example.test/oauth.json", resource },
  );

  // Trigger connector discovery and approve it with room.read + messages.post
  let discOut = "";
  const discCode = await main(["--json", "events", "discover"], {
    env: { UPLINK_MCP_URL: resource, UPLINK_MCP_TOKEN: token },
    fetch: mcpFetch,
    stdout: (s) => {
      discOut += s;
    },
    stderr: () => {},
  });
  expect(discCode).toBe(0);
  expect(JSON.parse(discOut)).toMatchObject({ eventsSupported: true });

  const [pending] = await admin.query(api.connectors.list, {});
  const approved = await admin.mutation(api.connectors.approve, {
    teamId,
    connectorId: pending!.connectorId,
    name: "StateBot",
    scopes: ["room.read", "messages.post"],
  });

  return { t, admin, teamId, general: general!, approved, resource, token, mcpFetch };
}

describe("remote MCP events --state-file durability", () => {
  test("real /mcp end-to-end: resumes offline events across subscribe restarts and shares state with events poll", async () => {
    const { t, admin, teamId, general, approved, resource, token, mcpFetch } = await setupLiveMcpBackend();
    const stateFile = await makeTempStateFile();
    const execCmd = `${JSON.stringify(process.execPath)} -e "const ev = JSON.parse(process.env.UPLINK_EVENT_JSON); process.stdout.write(ev.data.messageId)"`;

    // --- Run 1: subscribe --state-file --once --exec, receive message 1, flush state and exit ---
    let out1 = "";
    let err1 = "";
    let ready1 = false;
    const run1 = main(
      [
        "--json",
        "events",
        "subscribe",
        "room.message.addressed",
        "--state-file",
        stateFile,
        "--once",
        "--exec",
        execCmd,
      ],
      {
        env: { UPLINK_MCP_URL: resource, UPLINK_MCP_TOKEN: token },
        fetch: mcpFetch,
        stdout: (s) => {
          out1 += s;
          if (out1.includes('"type":"subscribed"')) ready1 = true;
        },
        stderr: (s) => {
          err1 += s;
        },
      },
    );
    await vi.waitFor(() => expect(ready1).toBe(true), { timeout: 10_000 });

    const msg1 = await admin.mutation(api.messages.post, {
      teamId,
      channelId: general.channelId,
      body: `<@${approved.memberId}> live event one`,
    });
    await t.finishInProgressScheduledFunctions();
    expect(await run1).toBe(0);
    expect(err1).toBe("");

    const lines1 = out1
      .trim()
      .split("\n")
      .map((l) => JSON.parse(l) as Record<string, unknown>);
    expect(lines1.filter((l) => l.type === "handled").map((l) => l.stdout)).toEqual([msg1]);

    // Verify durable state file on disk after Run 1
    const saved1 = JSON.parse(await readFile(stateFile, "utf8")) as RemoteEventsPersistedState;
    expect(saved1.version).toBe(1);
    expect(saved1.cursor).toBe("ev1:1");
    expect(saved1.seenEventIds).toHaveLength(1);
    expect(saved1.replay.recent).toHaveLength(1);

    // --- While OFFLINE: post 2 mentions while no subscriber is running ---
    const msg2 = await admin.mutation(api.messages.post, {
      teamId,
      channelId: general.channelId,
      body: `<@${approved.memberId}> offline event two`,
    });
    const msg3 = await admin.mutation(api.messages.post, {
      teamId,
      channelId: general.channelId,
      body: `<@${approved.memberId}> offline event three`,
    });

    // --- Run 2: restart with ONLY --state-file (no --cursor), expect both offline events with zero duplicates ---
    let out2 = "";
    let err2 = "";
    const run2 = main(
      [
        "--json",
        "events",
        "subscribe",
        "room.message.addressed",
        "--state-file",
        stateFile,
        "--max-events",
        "2",
        "--exec",
        execCmd,
      ],
      {
        env: { UPLINK_MCP_URL: resource, UPLINK_MCP_TOKEN: token },
        fetch: mcpFetch,
        stdout: (s) => {
          out2 += s;
        },
        stderr: (s) => {
          err2 += s;
        },
      },
    );
    // Drive Convex scheduled replay deliveries until Run 2 finishes both offline events
    let run2Done = false;
    void run2.finally(() => {
      run2Done = true;
    });
    await vi.waitFor(
      async () => {
        await t.finishInProgressScheduledFunctions();
        expect(run2Done).toBe(true);
      },
      { timeout: 10_000 },
    );
    expect(await run2).toBe(0);
    expect(err2).toBe("");

    const lines2 = out2
      .trim()
      .split("\n")
      .map((l) => JSON.parse(l) as Record<string, unknown>);
    const handled2 = lines2.filter((l) => l.type === "handled").map((l) => l.stdout);
    expect(new Set(handled2)).toEqual(new Set([msg2, msg3]));
    expect(handled2).not.toContain(msg1);

    const saved2 = JSON.parse(await readFile(stateFile, "utf8")) as RemoteEventsPersistedState;
    expect(saved2.seenEventIds).toHaveLength(3);
    expect(saved2.replay.recent.length).toBeGreaterThanOrEqual(3);

    // --- Run 3: seamlessly switch to `events poll --state-file --all` on the exact same state file ---
    const msg4 = await admin.mutation(api.messages.post, {
      teamId,
      channelId: general.channelId,
      body: `<@${approved.memberId}> polled event four`,
    });
    let out3 = "";
    let err3 = "";
    const code3 = await main(
      ["--json", "events", "poll", "room.message.addressed", "--state-file", stateFile, "--all"],
      {
        env: { UPLINK_MCP_URL: resource, UPLINK_MCP_TOKEN: token },
        fetch: mcpFetch,
        stdout: (s) => {
          out3 += s;
        },
        stderr: (s) => {
          err3 += s;
        },
      },
    );
    expect(code3).toBe(0);
    expect(err3).toBe("");
    const polled3 = JSON.parse(out3) as {
      cursor: string;
      events: Array<{ eventId: string; data: { messageId: string } }>;
    };
    expect(polled3.events.map((e) => e.data.messageId)).toEqual([msg4]);
    expect(polled3.cursor).toBe("ev1:4");

    // Replay guard state from subscribe is preserved across poll updates
    const saved3 = JSON.parse(await readFile(stateFile, "utf8")) as RemoteEventsPersistedState;
    expect(saved3.cursor).toBe("ev1:4");
    expect(saved3.seenEventIds).toHaveLength(4);
    expect(saved3.replay.recent.length).toBe(saved2.replay.recent.length);

    // Explicit --cursor rewind overrides saved cursor and returns all events since ev1:0
    let outRewind = "";
    const codeRewind = await main(
      [
        "--json",
        "events",
        "poll",
        "room.message.addressed",
        "--state-file",
        stateFile,
        "--cursor",
        "ev1:0",
        "--all",
      ],
      {
        env: { UPLINK_MCP_URL: resource, UPLINK_MCP_TOKEN: token },
        fetch: mcpFetch,
        stdout: (s) => {
          outRewind += s;
        },
        stderr: () => {},
      },
    );
    expect(codeRewind).toBe(0);
    const rewound = JSON.parse(outRewind) as { events: Array<{ data: { messageId: string } }> };
    expect(rewound.events.map((e) => e.data.messageId)).toEqual([msg1, msg2, msg3, msg4]);
  });

  test("persists initial baseline cursor on zero-event subscribe so events posted after shutdown are caught on restart", async () => {
    const { t, admin, teamId, general, approved, resource, token, mcpFetch } = await setupLiveMcpBackend(
      "https://events-baseline-e2e.convex.site",
    );
    const stateFile = await makeTempStateFile("baseline.json");

    // Run 1 subscribes, receives zero events, and shuts down cleanly
    const ac1 = new AbortController();
    let out1 = "";
    const run1 = main(
      ["--json", "events", "subscribe", "room.message.addressed", "--state-file", stateFile],
      {
        env: { UPLINK_MCP_URL: resource, UPLINK_MCP_TOKEN: token },
        fetch: mcpFetch,
        signal: ac1.signal,
        stdout: (s) => {
          out1 += s;
          if (out1.includes('"type":"subscribed"')) ac1.abort();
        },
        stderr: () => {},
      },
    );
    expect(await run1).toBe(0);

    const saved = JSON.parse(await readFile(stateFile, "utf8")) as RemoteEventsPersistedState;
    expect(saved.cursor).toBe("ev1:0");

    // Post mention while offline
    const offlineMsg = await admin.mutation(api.messages.post, {
      teamId,
      channelId: general.channelId,
      body: `<@${approved.memberId}> sent right after zero-event shutdown`,
    });

    // Run 2 restarts from --state-file and receives the offline mention
    let out2 = "";
    const run2 = main(
      ["--json", "events", "subscribe", "room.message.addressed", "--state-file", stateFile, "--once"],
      {
        env: { UPLINK_MCP_URL: resource, UPLINK_MCP_TOKEN: token },
        fetch: mcpFetch,
        stdout: (s) => {
          out2 += s;
        },
        stderr: () => {},
      },
    );
    let done2 = false;
    void run2.finally(() => {
      done2 = true;
    });
    await vi.waitFor(
      async () => {
        await t.finishInProgressScheduledFunctions();
        expect(done2).toBe(true);
      },
      { timeout: 10_000 },
    );
    expect(await run2).toBe(0);
    const events2 = out2
      .trim()
      .split("\n")
      .map((l) => JSON.parse(l) as { type: string; event?: { data: { messageId: string } } })
      .filter((l) => l.type === "event");
    expect(events2.map((e) => e.event?.data.messageId)).toEqual([offlineMsg]);
  });

  test("deduplicates replayed webhook-ids and eventIds across restarts, keeps ev1 cursors monotonic, and handles partial gap_poll stop", async () => {
    const stateFile = await makeTempStateFile("sdk-durability.json");
    const url = "https://mock-mcp.example.test/mcp";
    const scope = buildRemoteEventsScope(url, "room.message.addressed");

    expect(shouldAdvanceEventCursor("ev1:2", "ev1:1", true)).toBe(false);
    expect(shouldAdvanceEventCursor("ev1:1", "ev1:2", false)).toBe(true);
    expect(shouldAdvanceEventCursor("opaque-a", "opaque-b", false)).toBe(false);
    expect(shouldAdvanceEventCursor("opaque-a", "opaque-b", true)).toBe(true);

    let registeredUrl = "";
    let registeredSecret = "";
    let subscribedCursor: string | null | undefined;
    const pollPages = [
      {
        events: [
          { eventId: "ev_gap_1", name: "room.message.addressed", timestamp: "2026-12-05T12:00:01Z", data: { n: 1 }, cursor: "ev1:10" },
          { eventId: "ev_gap_2", name: "room.message.addressed", timestamp: "2026-12-05T12:00:02Z", data: { n: 2 }, cursor: "ev1:11" },
        ],
        cursor: "ev1:11",
        truncated: false,
        hasMore: false,
      },
    ];

    const fakeFetch: typeof fetch = async (_input, init) => {
      const req = JSON.parse(String(init?.body ?? "{}")) as {
        id: number;
        method: string;
        params: Record<string, unknown>;
      };
      if (req.method === "events/subscribe") {
        const delivery = req.params.delivery as { url: string; secret: string };
        registeredUrl = delivery.url;
        registeredSecret = delivery.secret;
        subscribedCursor = (req.params.cursor as string | null | undefined) ?? null;
        return new Response(
          JSON.stringify({
            jsonrpc: "2.0",
            id: req.id,
            result: { id: "sub_1", cursor: subscribedCursor ?? "ev1:0" },
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      if (req.method === "events/poll") {
        const page = pollPages[0]!;
        return new Response(
          JSON.stringify({ jsonrpc: "2.0", id: req.id, result: page }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      if (req.method === "events/unsubscribe") {
        return new Response(
          JSON.stringify({ jsonrpc: "2.0", id: req.id, result: { unsubscribed: true } }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      return new Response("Not found", { status: 404 });
    };

    const client = new McpRemoteEventsClient({ url, fetch: fakeFetch });
    const store1 = new RemoteEventsStateStore(stateFile, scope);
    const seenRun1: string[] = [];

    // Run 1: deliver ev_2 out of order with cursor ev1:0, then ev_1 with cursor ev1:1 -> cursor must stay ev1:1
    const sub1 = await subscribeRemoteMcpWebhook(client, {
      name: "room.message.addressed",
      onEvent: (ev) => {
        seenRun1.push(ev.eventId);
      },
      onStatePersist: (getState) => store1.save(getState),
    });

    const ev2Body = JSON.stringify({
      eventId: "ev_2",
      name: "room.message.addressed",
      timestamp: "2026-12-05T12:00:02Z",
      data: { n: 2 },
      cursor: "ev1:0",
    });
    const ev1Body = JSON.stringify({
      eventId: "ev_1",
      name: "room.message.addressed",
      timestamp: "2026-12-05T12:00:01Z",
      data: { n: 1 },
      cursor: "ev1:1",
    });

    expect(
      (await fetch(registeredUrl, { method: "POST", headers: makeSignedHeaders(registeredSecret, ev2Body, { id: "wh_ev2" }), body: ev2Body })).status,
    ).toBe(200);
    expect(
      (await fetch(registeredUrl, { method: "POST", headers: makeSignedHeaders(registeredSecret, ev1Body, { id: "wh_ev1" }), body: ev1Body })).status,
    ).toBe(200);
    expect(sub1.cursor).toBe("ev1:1");
    await sub1.close();
    await store1.drain();

    // Run 2: reload persisted state -> replays of wh_ev1 (same webhook-id) AND ev_2 (new webhook-id, cursor ev1:2)
    // must NOT re-invoke onEvent, while ev_2's monotonic cursor ev1:2 advances state to ev1:2!
    const loaded2 = await loadRemoteEventsState(stateFile, scope);
    expect(loaded2?.cursor).toBe("ev1:1");
    expect(loaded2?.seenEventIds).toEqual(["ev_2", "ev_1"]);

    const store2 = new RemoteEventsStateStore(stateFile, scope);
    const seenRun2: string[] = [];
    const sub2 = await subscribeRemoteMcpWebhook(client, {
      name: "room.message.addressed",
      cursor: loaded2?.cursor ?? null,
      replay: new McpWebhookReplayGuard(loaded2?.replay),
      initialSeenEventIds: loaded2?.seenEventIds,
      onEvent: (ev) => {
        seenRun2.push(ev.eventId);
      },
      onStatePersist: (getState) => store2.save(getState),
    });
    expect(subscribedCursor).toBe("ev1:1");

    // Duplicate webhook-id from Run 1 -> HTTP 200 duplicate, onEvent NOT called
    expect(
      (await fetch(registeredUrl, { method: "POST", headers: makeSignedHeaders(registeredSecret, ev1Body, { id: "wh_ev1" }), body: ev1Body })).status,
    ).toBe(200);
    // Replay of ev_2 with brand-new webhook-id and newer cursor ev1:2 -> onEvent NOT called, cursor advances to ev1:2!
    const ev2ReplayBody = JSON.stringify({
      eventId: "ev_2",
      name: "room.message.addressed",
      timestamp: "2026-12-05T12:00:02Z",
      data: { n: 2 },
      cursor: "ev1:2",
    });
    expect(
      (await fetch(registeredUrl, { method: "POST", headers: makeSignedHeaders(registeredSecret, ev2ReplayBody, { id: "wh_ev2_replay" }), body: ev2ReplayBody })).status,
    ).toBe(200);
    expect(seenRun2).toEqual([]);
    expect(sub2.cursor).toBe("ev1:2");

    // Partial gap_poll stop (simulate closing after 1st gap event): persists ev_gap_1 & ev1:10 without jumping to ev1:11!
    let gapHandled = 0;
    const sub3Store = new RemoteEventsStateStore(stateFile, scope);
    await sub2.close();
    await store2.drain();

    const loaded3 = await loadRemoteEventsState(stateFile, scope);
    expect(loaded3?.cursor).toBe("ev1:2");
    const sub3 = await subscribeRemoteMcpWebhook(client, {
      name: "room.message.addressed",
      cursor: loaded3?.cursor ?? null,
      replay: new McpWebhookReplayGuard(loaded3?.replay),
      initialSeenEventIds: loaded3?.seenEventIds,
      onEvent: async (ev) => {
        gapHandled++;
        seenRun2.push(ev.eventId);
        if (gapHandled >= 1) {
          await sub3.close();
        }
      },
      onStatePersist: (getState) => sub3Store.save(getState),
    });
    const gapBody = JSON.stringify({ type: "gap", cursor: "ev1:2" });
    await fetch(registeredUrl, {
      method: "POST",
      headers: makeSignedHeaders(registeredSecret, gapBody, { id: "wh_gap_1" }),
      body: gapBody,
    });
    await sub3.close();
    await sub3Store.drain();

    const loaded4 = await loadRemoteEventsState(stateFile, scope);
    expect(seenRun2).toEqual(["ev_gap_1"]);
    expect(loaded4?.cursor).toBe("ev1:10");
    expect(loaded4?.seenEventIds).toContain("ev_gap_1");
    expect(loaded4?.seenEventIds).not.toContain("ev_gap_2");
  });

  test("rejects mismatched scopes, corrupt state files, and refuses to persist failed --fail-on-exec-error deliveries", async () => {
    const stateFile = await makeTempStateFile("validation.json");
    const url = "https://mock-mcp.example.test/mcp";

    // Canonical argument key ordering matches cleanly
    const scopeA = buildRemoteEventsScope(url, "room.message.addressed", { b: 2, a: 1 });
    const scopeB = buildRemoteEventsScope(url, "room.message.addressed", { a: 1, b: 2 });
    expect(scopeA).toEqual(scopeB);

    const store = new RemoteEventsStateStore(stateFile, scopeA);
    await store.save(() => ({
      cursor: "ev1:7",
      seenEventIds: ["ev_7"],
      replay: { recent: [] },
    }));

    // Same scope with different key order succeeds via CLI poll/subscribe validation
    expect((await loadRemoteEventsState(stateFile, scopeB))?.cursor).toBe("ev1:7");

    // Different event name -> rejected before hitting network
    let fetched = false;
    const noNetFetch: typeof fetch = async () => {
      fetched = true;
      return new Response("unexpected", { status: 500 });
    };
    let errDiffName = "";
    const codeDiffName = await main(
      [
        "events",
        "poll",
        "room.run.changed",
        "--url",
        url,
        "--args",
        '{"a":1,"b":2}',
        "--state-file",
        stateFile,
      ],
      {
        env: {},
        fetch: noNetFetch,
        stdout: () => {},
        stderr: (s) => {
          errDiffName += s;
        },
      },
    );
    expect(codeDiffName).not.toBe(0);
    expect(fetched).toBe(false);
    expect(errDiffName).toContain("Use a separate --state-file");

    // Different --args -> rejected before hitting network
    let errDiffArgs = "";
    const codeDiffArgs = await main(
      [
        "events",
        "subscribe",
        "room.message.addressed",
        "--url",
        url,
        "--args",
        '{"a":99}',
        "--state-file",
        stateFile,
      ],
      {
        env: {},
        fetch: noNetFetch,
        stdout: () => {},
        stderr: (s) => {
          errDiffArgs += s;
        },
      },
    );
    expect(codeDiffArgs).not.toBe(0);
    expect(fetched).toBe(false);
    expect(errDiffArgs).toContain("Use a separate --state-file");

    // Corrupt JSON -> rejected cleanly
    const corruptFile = await makeTempStateFile("corrupt.json");
    await writeFile(corruptFile, "{not json", "utf8");
    let errCorrupt = "";
    const codeCorrupt = await main(
      ["events", "poll", "room.message.addressed", "--url", url, "--state-file", corruptFile],
      {
        env: {},
        fetch: noNetFetch,
        stdout: () => {},
        stderr: (s) => {
          errCorrupt += s;
        },
      },
    );
    expect(codeCorrupt).not.toBe(0);
    expect(errCorrupt).toContain("Invalid JSON");

    // Failed --exec with --fail-on-exec-error returns HTTP 503 and does NOT advance --state-file
    const failStateFile = await makeTempStateFile("exec-fail.json");
    let registeredUrl = "";
    let registeredSecret = "";
    const failFetch: typeof fetch = async (_input, init) => {
      const req = JSON.parse(String(init?.body ?? "{}")) as {
        id: number;
        method: string;
        params: Record<string, unknown>;
      };
      if (req.method === "events/subscribe") {
        const delivery = req.params.delivery as { url: string; secret: string };
        registeredUrl = delivery.url;
        registeredSecret = delivery.secret;
        return new Response(
          JSON.stringify({ jsonrpc: "2.0", id: req.id, result: { id: "sub_fail", cursor: "ev1:0" } }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      if (req.method === "events/unsubscribe") {
        return new Response(
          JSON.stringify({ jsonrpc: "2.0", id: req.id, result: { unsubscribed: true } }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      return new Response("Not found", { status: 404 });
    };

    const ac = new AbortController();
    let subOut = "";
    const runFail = main(
      [
        "--json",
        "events",
        "subscribe",
        "room.message.addressed",
        "--url",
        url,
        "--state-file",
        failStateFile,
        "--exec",
        `${JSON.stringify(process.execPath)} -e "process.exit(2)"`,
        "--fail-on-exec-error",
      ],
      {
        env: {},
        fetch: failFetch,
        signal: ac.signal,
        stdout: (s) => {
          subOut += s;
        },
        stderr: () => {},
      },
    );
    await vi.waitFor(() => expect(subOut).toContain('"type":"subscribed"'), { timeout: 10_000 });

    const evBody = JSON.stringify({
      eventId: "ev_fail_1",
      name: "room.message.addressed",
      timestamp: "2026-12-05T12:00:00Z",
      data: { preview: "retry me" },
      cursor: "ev1:1",
    });
    const deliveryRes = await fetch(registeredUrl, {
      method: "POST",
      headers: makeSignedHeaders(registeredSecret, evBody, { id: "wh_fail_1" }),
      body: evBody,
    });
    expect(deliveryRes.status).toBe(503);

    ac.abort();
    expect(await runFail).toBe(0);

    const savedAfterFail = JSON.parse(await readFile(failStateFile, "utf8")) as RemoteEventsPersistedState;
    expect(savedAfterFail.cursor).toBe("ev1:0");
    expect(savedAfterFail.seenEventIds).toEqual([]);
    expect(savedAfterFail.replay.recent).toEqual([]);
  });

  test("checkpoints completed poll-page cursors during multi-page gap recovery without per-event cursors", async () => {
    const stateFile = await makeTempStateFile("multipage-gap.json");
    const url = "https://mock-mcp.example.test/mcp";
    const scope = buildRemoteEventsScope(url, "room.message.addressed");

    // 3 pages of 10 events WITHOUT per-event `cursor` (exact Uplink Room `events/poll` shape),
    // exceeding `maxDedupEventIds: 16` so stopping mid-page-3 would duplicate event 1 unless
    // completed page cursors (`ev1:10`, `ev1:20`) were checkpointed durably!
    const allEvents = Array.from({ length: 30 }, (_, i) => ({
      eventId: `ev_${i + 1}`,
      name: "room.message.addressed",
      timestamp: "2026-12-05T12:00:00Z",
      data: { n: i + 1 },
    }));

    let registeredUrl = "";
    let registeredSecret = "";
    const fakeFetch: typeof fetch = async (_input, init) => {
      const req = JSON.parse(String(init?.body ?? "{}")) as {
        id: number;
        method: string;
        params: Record<string, unknown>;
      };
      if (req.method === "events/subscribe") {
        const delivery = req.params.delivery as { url: string; secret: string };
        registeredUrl = delivery.url;
        registeredSecret = delivery.secret;
        return new Response(
          JSON.stringify({
            jsonrpc: "2.0",
            id: req.id,
            result: { id: "sub_mp", cursor: (req.params.cursor as string | null) ?? "ev1:0" },
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      if (req.method === "events/poll") {
        const cur = String(req.params.cursor ?? "ev1:0");
        const start = Number(cur.replace("ev1:", ""));
        const slice = allEvents.slice(start, start + 10);
        const end = start + slice.length;
        return new Response(
          JSON.stringify({
            jsonrpc: "2.0",
            id: req.id,
            result: {
              events: slice,
              cursor: `ev1:${end}`,
              truncated: false,
              hasMore: end < allEvents.length,
            },
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      if (req.method === "events/unsubscribe") {
        return new Response(
          JSON.stringify({ jsonrpc: "2.0", id: req.id, result: { unsubscribed: true } }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      return new Response("Not found", { status: 404 });
    };

    const client = new McpRemoteEventsClient({ url, fetch: fakeFetch });
    const store1 = new RemoteEventsStateStore(stateFile, scope, { maxEventIds: 16 });
    const handled1: string[] = [];

    // Run 1 stops after event 25 (mid page 3, past maxDedupEventIds = 16)
    const sub1 = await subscribeRemoteMcpWebhook(client, {
      name: "room.message.addressed",
      maxDedupEventIds: 16,
      onEvent: async (ev) => {
        handled1.push(ev.eventId);
        if (handled1.length >= 25) {
          await sub1.close();
        }
      },
      onStatePersist: (getState) => store1.save(getState),
    });
    const gapBody = JSON.stringify({ type: "gap", cursor: "ev1:0" });
    await fetch(registeredUrl, {
      method: "POST",
      headers: makeSignedHeaders(registeredSecret, gapBody, { id: "wh_mp_gap_1" }),
      body: gapBody,
    });
    await sub1.close();
    await store1.drain();

    expect(handled1).toHaveLength(25);
    const savedMid = await loadRemoteEventsState(stateFile, scope, 16);
    // Page 2 cursor `ev1:20` was checkpointed durably; Page 3 cursor `ev1:30` was NOT!
    expect(savedMid?.cursor).toBe("ev1:20");
    expect(savedMid?.seenEventIds).toContain("ev_25");
    expect(savedMid?.seenEventIds).not.toContain("ev_26");

    // Run 2 resumes from `ev1:20`, skips already-handled `ev_21..ev_25`, and delivers ONLY `ev_26..ev_30`!
    const store2 = new RemoteEventsStateStore(stateFile, scope, { maxEventIds: 16 });
    const handled2: string[] = [];
    const sub2 = await subscribeRemoteMcpWebhook(client, {
      name: "room.message.addressed",
      cursor: savedMid?.cursor ?? null,
      maxDedupEventIds: 16,
      replay: new McpWebhookReplayGuard(savedMid?.replay),
      initialSeenEventIds: savedMid?.seenEventIds,
      onEvent: (ev) => {
        handled2.push(ev.eventId);
      },
      onStatePersist: (getState) => store2.save(getState),
    });
    const gapBody2 = JSON.stringify({ type: "gap", cursor: savedMid?.cursor ?? "ev1:0" });
    expect(
      (
        await fetch(registeredUrl, {
          method: "POST",
          headers: makeSignedHeaders(registeredSecret, gapBody2, { id: "wh_mp_gap_2" }),
          body: gapBody2,
        })
      ).status,
    ).toBe(200);
    await sub2.close();
    await store2.drain();

    expect(handled2).toEqual(["ev_26", "ev_27", "ev_28", "ev_29", "ev_30"]);
    const savedFinal = await loadRemoteEventsState(stateFile, scope, 16);
    expect(savedFinal?.cursor).toBe("ev1:30");
  });

  test("events poll --state-file delivers output before committing state so stdout EPIPE does not skip events", async () => {
    const stateFile = await makeTempStateFile("poll-epipe.json");
    const url = "https://mock-mcp.example.test/mcp";
    const scope = buildRemoteEventsScope(url, "room.message.addressed");

    const seedStore = new RemoteEventsStateStore(stateFile, scope);
    await seedStore.save(() => ({
      cursor: "ev1:0",
      seenEventIds: [],
      replay: { recent: [] },
    }));

    const fakeFetch: typeof fetch = async (_input, init) => {
      const req = JSON.parse(String(init?.body ?? "{}")) as { id: number; method: string };
      if (req.method === "events/poll") {
        return new Response(
          JSON.stringify({
            jsonrpc: "2.0",
            id: req.id,
            result: {
              events: [
                {
                  eventId: "ev_epipe_1",
                  name: "room.message.addressed",
                  timestamp: "2026-12-05T12:00:00Z",
                  data: { preview: "must not be skipped on EPIPE" },
                },
              ],
              cursor: "ev1:1",
              truncated: false,
              hasMore: false,
            },
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      return new Response("Not found", { status: 404 });
    };

    // Attempt 1: stdout fails with EPIPE -> state file MUST remain at ev1:0 with empty seenEventIds!
    const failCode = await main(
      ["--json", "events", "poll", "room.message.addressed", "--url", url, "--state-file", stateFile],
      {
        env: {},
        fetch: fakeFetch,
        stdout: () => {
          const err = new Error("write EPIPE") as NodeJS.ErrnoException;
          err.code = "EPIPE";
          throw err;
        },
        stderr: () => {},
      },
    );
    expect(failCode).not.toBe(0);
    const afterEpipe = await loadRemoteEventsState(stateFile, scope);
    expect(afterEpipe?.cursor).toBe("ev1:0");
    expect(afterEpipe?.seenEventIds).toEqual([]);

    // Attempt 2: stdout succeeds -> event is delivered AND state advances to ev1:1!
    let out = "";
    const okCode = await main(
      ["--json", "events", "poll", "room.message.addressed", "--url", url, "--state-file", stateFile],
      {
        env: {},
        fetch: fakeFetch,
        stdout: (s) => {
          out += s;
        },
        stderr: () => {},
      },
    );
    expect(okCode).toBe(0);
    expect(JSON.parse(out).events.map((e: { eventId: string }) => e.eventId)).toEqual(["ev_epipe_1"]);
    const afterOk = await loadRemoteEventsState(stateFile, scope);
    expect(afterOk?.cursor).toBe("ev1:1");
    expect(afterOk?.seenEventIds).toEqual(["ev_epipe_1"]);
  });

  test("events subscribe --state-file awaits writeOut flush before acknowledging webhook or committing state", async () => {
    const stateFile = await makeTempStateFile("subscribe-flush.json");
    const url = "https://mock-mcp.example.test/mcp";
    const scope = buildRemoteEventsScope(url, "room.message.addressed");

    let registeredUrl = "";
    let registeredSecret = "";
    const fakeFetch: typeof fetch = async (_input, init) => {
      const req = JSON.parse(String(init?.body ?? "{}")) as {
        id: number;
        method: string;
        params: Record<string, unknown>;
      };
      if (req.method === "events/subscribe") {
        const delivery = req.params.delivery as { url: string; secret: string };
        registeredUrl = delivery.url;
        registeredSecret = delivery.secret;
        return new Response(
          JSON.stringify({ jsonrpc: "2.0", id: req.id, result: { id: "sub_flush", cursor: "ev1:0" } }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      if (req.method === "events/unsubscribe") {
        return new Response(
          JSON.stringify({ jsonrpc: "2.0", id: req.id, result: { unsubscribed: true } }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      return new Response("Not found", { status: 404 });
    };

    const ac = new AbortController();
    let subscribedOut = "";
    let writeCall = 0;
    let releaseFirstWrite!: (ok: boolean) => void;
    let firstWriteStarted!: () => void;
    const firstWriteStartedP = new Promise<void>((r) => {
      firstWriteStarted = r;
    });

    const program = new Command("uplink").option("--json");
    addEventsCommands(program, {
      env: {},
      fetch: fakeFetch,
      out: (s) => {
        subscribedOut += s;
      },
      writeOut: async (text) => {
        writeCall++;
        if (writeCall === 1) {
          firstWriteStarted();
          await new Promise<void>((resolve, reject) => {
            releaseFirstWrite = (ok) => {
              if (ok) {
                subscribedOut += text;
                resolve();
              } else {
                const err = new Error("write EPIPE") as NodeJS.ErrnoException;
                err.code = "EPIPE";
                reject(err);
              }
            };
          });
          return;
        }
        subscribedOut += text;
      },
      err: () => {},
      json: () => true,
      makeStopSignal: () => ({ signal: ac.signal, cleanup: () => {} }),
    });

    const runP = program.parseAsync(
      ["node", "uplink", "--json", "events", "subscribe", "room.message.addressed", "--url", url, "--state-file", stateFile],
    );
    await vi.waitFor(() => expect(subscribedOut).toContain('"type":"subscribed"'), { timeout: 10_000 });

    const evBody = JSON.stringify({
      eventId: "ev_flush_1",
      name: "room.message.addressed",
      timestamp: "2026-12-05T12:00:00Z",
      data: { preview: "slow consumer" },
      cursor: "ev1:1",
    });

    // Attempt 1: hold writeOut open -> webhook MUST NOT ACK or advance state while write is pending!
    let settled1 = false;
    const req1 = fetch(registeredUrl, {
      method: "POST",
      headers: makeSignedHeaders(registeredSecret, evBody, { id: "wh_flush_1" }),
      body: evBody,
    }).then((r) => {
      settled1 = true;
      return r;
    });
    await firstWriteStartedP;
    await new Promise((r) => setTimeout(r, 40));
    expect(settled1).toBe(false);
    const duringBlocked = await loadRemoteEventsState(stateFile, scope);
    expect(duringBlocked?.cursor).toBe("ev1:0");
    expect(duringBlocked?.seenEventIds).toEqual([]);

    // Fail the blocked write with EPIPE -> webhook MUST return 503 and NOT commit state!
    releaseFirstWrite(false);
    expect((await req1).status).toBe(503);
    const afterFailedWrite = await loadRemoteEventsState(stateFile, scope);
    expect(afterFailedWrite?.cursor).toBe("ev1:0");
    expect(afterFailedWrite?.seenEventIds).toEqual([]);
    expect(afterFailedWrite?.replay.recent).toEqual([]);

    // Attempt 2: retry same webhook-id -> writeOut succeeds -> HTTP 200 and state advances to ev1:1!
    const req2 = await fetch(registeredUrl, {
      method: "POST",
      headers: makeSignedHeaders(registeredSecret, evBody, { id: "wh_flush_1" }),
      body: evBody,
    });
    expect(req2.status).toBe(200);
    const afterOkWrite = await loadRemoteEventsState(stateFile, scope);
    expect(afterOkWrite?.cursor).toBe("ev1:1");
    expect(afterOkWrite?.seenEventIds).toEqual(["ev_flush_1"]);
    expect(afterOkWrite?.replay.recent).toHaveLength(1);

    ac.abort();
    await runP;
  });
});
