import { randomBytes } from "node:crypto";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { api } from "@uplink-room/backend/api";
import { afterEach, describe, expect, test, vi } from "vitest";
import { fakeClerk } from "../../backend/tests/fakeClerk.ts";
import { main } from "../src/cli.ts";
import { signStandardWebhook } from "../src/mcpWebhookReceiver.ts";
import { newBackend } from "./support.ts";

afterEach(() => {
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

describe("uplink events CLI subcommands", () => {
  test("real end-to-end interop against Uplink Room /mcp: discover, list, poll, subscribe --once --exec, and terminated exit code", async () => {
    const SITE = "https://events-cli-e2e.convex.site";
    const RESOURCE = `${SITE}/mcp`;
    const realFetch = globalThis.fetch;

    const clerk = await fakeClerk();
    vi.stubEnv("CLERK_JWT_ISSUER_DOMAIN", clerk.issuer);
    vi.stubEnv("CONVEX_SITE_URL", SITE);
    vi.stubEnv("A2A_ALLOW_INSECURE_PEERS", "1");
    vi.stubEnv("A2A_CREDENTIALS_KEY", randomBytes(32).toString("base64"));

    vi.stubGlobal("fetch", (input: RequestInfo | URL, init?: RequestInit) => {
      const urlStr = typeof input === "string" ? input : input instanceof URL ? input.toString() : input.url;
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
    const teamId = await admin.mutation(api.teams.create, { name: "Events CLI E2E" });
    const [general] = await admin.query(api.channels.list, { teamId });
    const token = await clerk.accessToken(
      { subject: "user_julio" },
      { clientId: "https://events-cli.example.test/oauth.json", resource: RESOURCE },
    );

    const runCli = async (argv: string[], signal?: AbortSignal) => {
      let stdout = "";
      let stderr = "";
      const code = await main(argv, {
        env: { UPLINK_MCP_URL: RESOURCE, UPLINK_MCP_TOKEN: token },
        fetch: mcpFetch,
        ...(signal ? { signal } : {}),
        stdout: (s) => {
          stdout += s;
        },
        stderr: (s) => {
          stderr += s;
        },
      });
      return { code, stdout, stderr };
    };

    // 1. Discover (JSON and human) & approve connector
    const discHuman = await runCli(["events", "discover"]);
    expect(discHuman.code).toBe(0);
    expect(discHuman.stdout).toContain("MCP Events (supported)");

    const discRes = await runCli(["--json", "events", "discover"]);
    expect(discRes.stderr).toBe("");
    expect(discRes.code).toBe(0);
    expect(JSON.parse(discRes.stdout)).toMatchObject({ url: RESOURCE, eventsSupported: true });

    const [pending] = await admin.query(api.connectors.list, {});
    const approved = await admin.mutation(api.connectors.approve, {
      teamId,
      connectorId: pending!.connectorId,
      name: "EventsCliBot",
      scopes: ["room.read", "messages.post"],
    });

    // 2. List available event types (JSON and human)
    const listHuman = await runCli(["events", "list"]);
    expect(listHuman.code).toBe(0);
    expect(listHuman.stdout).toContain("room.message.addressed");

    const listRes = await runCli(["--json", "events", "list"]);
    expect(listRes.stderr).toBe("");
    expect(listRes.code).toBe(0);
    const listed = JSON.parse(listRes.stdout) as { events: Array<{ name: string; payloadSchema?: unknown }> };
    expect(listed.events.some((e) => e.name === "room.message.addressed" && e.payloadSchema !== undefined)).toBe(true);

    // 2b. Establish initial poll baseline cursor (cursor: null -> events: [], returns head cursor)
    const basePollRes = await runCli(["--json", "events", "poll", "room.message.addressed"]);
    expect(basePollRes.stderr).toBe("");
    expect(basePollRes.code).toBe(0);
    const basePoll = JSON.parse(basePollRes.stdout) as { cursor: string; events: unknown[] };
    expect(basePoll.events).toEqual([]);
    expect(typeof basePoll.cursor).toBe("string");

    // 3. Subscribe with --well-known --once --exec, wait for startup NDJSON, post mention -> wakes & exits 0!
    let subStdout = "";
    let subStderr = "";
    let subscribedInfo: { id: string; callbackUrl: string } | undefined;
    const execCmd = `${JSON.stringify(process.execPath)} -e "const ev = JSON.parse(process.env.UPLINK_EVENT_JSON); process.stdout.write(process.env.UPLINK_EVENT_SOURCE + ':' + ev.data.messageId)"`;
    const subPromise = main(
      [
        "--json",
        "events",
        "subscribe",
        "room.message.addressed",
        "--well-known",
        "--once",
        "--exec",
        execCmd,
      ],
      {
        env: { UPLINK_MCP_URL: RESOURCE, UPLINK_MCP_TOKEN: token },
        fetch: mcpFetch,
        stdout: (s) => {
          subStdout += s;
          for (const line of s.split("\n")) {
            if (!line.trim()) continue;
            const parsed = JSON.parse(line) as { type?: string; id?: string; callbackUrl?: string };
            if (parsed.type === "subscribed" && parsed.id && parsed.callbackUrl) {
              subscribedInfo = { id: parsed.id, callbackUrl: parsed.callbackUrl };
            }
          }
        },
        stderr: (s) => {
          subStderr += s;
        },
      },
    );

    const deadline = Date.now() + 5_000;
    while (!subscribedInfo && Date.now() < deadline) {
      await new Promise((r) => setTimeout(r, 15));
    }
    expect(subscribedInfo).toBeDefined();
    expect(subscribedInfo!.id).toMatch(/^sub_/);

    const msgId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: general!.channelId,
      body: `<@${approved.memberId}> hello from events cli`,
    });

    // Pump Convex scheduled webhook delivery until subscribe --once finishes.
    const pumpUntilDone = (async () => {
      const end = Date.now() + 5_000;
      let done = false;
      void subPromise.finally(() => {
        done = true;
      });
      while (!done && Date.now() < end) {
        await t.finishInProgressScheduledFunctions();
        await new Promise((r) => setTimeout(r, 15));
      }
    })();
    const [subCode] = await Promise.all([subPromise, pumpUntilDone]);
    expect(subStderr).toBe("");
    expect(subCode).toBe(0);

    const lines = subStdout
      .trim()
      .split("\n")
      .map((l) => JSON.parse(l) as Record<string, unknown>);
    expect(lines.some((l) => l.type === "subscribed")).toBe(true);
    const handled = lines.find((l) => l.type === "handled");
    expect(handled).toMatchObject({
      exitCode: 0,
      source: "webhook",
      stdout: `webhook:${msgId}`,
    });

    // 4. Poll events after the baseline cursor with --all --max-age 1m -> returns the posted mention!
    const pollRes = await runCli([
      "--json",
      "events",
      "poll",
      "room.message.addressed",
      "--cursor",
      basePoll.cursor,
      "--max-age",
      "1m",
      "--all",
    ]);
    expect(pollRes.stderr).toBe("");
    expect(pollRes.code).toBe(0);
    const polled = JSON.parse(pollRes.stdout) as { events: Array<{ data: { messageId: string } }> };
    expect(polled.events.some((e) => e.data.messageId === msgId)).toBe(true);

    // 5. Subscribe again, then revoke connector key -> receives signed { type: "terminated" } and exits 1!
    let termOut = "";
    let termReady = false;
    const termPromise = main(
      ["--json", "events", "subscribe", "room.message.addressed"],
      {
        env: { UPLINK_MCP_URL: RESOURCE, UPLINK_MCP_TOKEN: token },
        fetch: mcpFetch,
        stdout: (s) => {
          termOut += s;
          if (s.includes('"type":"subscribed"')) termReady = true;
        },
        stderr: () => {},
      },
    );
    const termDeadline = Date.now() + 5_000;
    while (!termReady && Date.now() < termDeadline) {
      await new Promise((r) => setTimeout(r, 15));
    }
    expect(termReady).toBe(true);
    await admin.mutation(api.agents.revokeKey, { teamId, keyId: approved.keyId });

    const pumpTerm = (async () => {
      const end = Date.now() + 5_000;
      let done = false;
      void termPromise.finally(() => {
        done = true;
      });
      while (!done && Date.now() < end) {
        await t.finishInProgressScheduledFunctions();
        await new Promise((r) => setTimeout(r, 15));
      }
    })();
    const [termCode] = await Promise.all([termPromise, pumpTerm]);
    expect(termCode).toBe(1);
    expect(termOut).toContain('"type":"terminated"');
  });

  test("does not leak UPLINK_AGENT_KEY as MCP Bearer token and supports --fail-on-exec-error retry semantics", async () => {
    let seenAuthHeader: string | null = null;
    let secret = "";
    let callbackUrl = "";

    const fakeFetch: typeof fetch = async (_input, init) => {
      seenAuthHeader = new Headers(init?.headers).get("authorization");
      const body = JSON.parse(String(init?.body ?? "{}")) as {
        id: number;
        method: string;
        params: Record<string, unknown>;
      };
      if (body.method === "events/subscribe") {
        const delivery = body.params.delivery as { url: string; secret: string };
        secret = delivery.secret;
        callbackUrl = delivery.url;
        return new Response(
          JSON.stringify({
            jsonrpc: "2.0",
            id: body.id,
            result: {
              id: "sub_retry",
              cursor: null,
              refreshBefore: new Date(Date.now() + 3_600_000).toISOString(),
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

    // Pass UPLINK_AGENT_KEY in env WITHOUT UPLINK_MCP_TOKEN -> Authorization header MUST remain null!
    const failOnceCmd = `${JSON.stringify(process.execPath)} -e "const ev = JSON.parse(process.env.UPLINK_EVENT_JSON); process.exit(ev.data.fail ? 2 : 0)"`;
    let ready = false;
    const subPromise = main(
      [
        "--json",
        "events",
        "subscribe",
        "demo.event",
        "--url",
        "https://thirdparty.example.test/mcp",
        "--exec",
        failOnceCmd,
        "--fail-on-exec-error",
        "--once",
      ],
      {
        env: { UPLINK_AGENT_KEY: "secret_room_key_must_not_leak" },
        fetch: fakeFetch,
        stdout: (s) => {
          if (s.includes('"type":"subscribed"')) ready = true;
        },
        stderr: () => {},
      },
    );

    const deadline = Date.now() + 3_000;
    while (!ready && Date.now() < deadline) {
      await new Promise((r) => setTimeout(r, 10));
    }
    expect(ready).toBe(true);
    expect(seenAuthHeader).toBeNull();

    // 1. Failing --exec with --fail-on-exec-error returns 503 AND does not satisfy --once!
    const badBody = JSON.stringify({
      eventId: "evt_fail",
      name: "demo.event",
      timestamp: "2026-12-05T11:30:00Z",
      data: { fail: true },
    });
    const badRes = await fetch(callbackUrl, {
      method: "POST",
      headers: makeSignedHeaders(secret, badBody, { id: "wh_fail_1", subscriptionId: "sub_retry" }),
      body: badBody,
    });
    expect(badRes.status).toBe(503);

    // 2. Subsequent passing event returns 200 AND satisfies --once cleanly!
    const okBody = JSON.stringify({
      eventId: "evt_ok",
      name: "demo.event",
      timestamp: "2026-12-05T11:30:01Z",
      data: { fail: false },
    });
    const okRes = await fetch(callbackUrl, {
      method: "POST",
      headers: makeSignedHeaders(secret, okBody, { id: "wh_ok_2", subscriptionId: "sub_retry" }),
      body: okBody,
    });
    expect(okRes.status).toBe(200);
    expect(await subPromise).toBe(0);
  });

  test("cancels an in-flight --exec handler promptly on stop signal and returns 503 instead of acknowledging", async () => {
    let secret = "";
    let callbackUrl = "";
    let unsubscribed = false;

    const fakeFetch: typeof fetch = async (_input, init) => {
      const body = JSON.parse(String(init?.body ?? "{}")) as {
        id: number;
        method: string;
        params: Record<string, unknown>;
      };
      if (body.method === "events/subscribe") {
        const delivery = body.params.delivery as { url: string; secret: string };
        secret = delivery.secret;
        callbackUrl = delivery.url;
        return new Response(
          JSON.stringify({
            jsonrpc: "2.0",
            id: body.id,
            result: {
              id: "sub_cancel",
              cursor: null,
              refreshBefore: new Date(Date.now() + 3_600_000).toISOString(),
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

    const ac = new AbortController();
    let ready = false;
    const slowCmd = `${JSON.stringify(process.execPath)} -e "setTimeout(() => {}, 30000)"`;
    const subPromise = main(
      [
        "--json",
        "events",
        "subscribe",
        "demo.slow",
        "--url",
        "https://slow.example.test/mcp",
        "--exec",
        slowCmd,
      ],
      {
        env: {},
        fetch: fakeFetch,
        signal: ac.signal,
        stdout: (s) => {
          if (s.includes('"type":"subscribed"')) ready = true;
        },
        stderr: () => {},
      },
    );

    const deadline = Date.now() + 3_000;
    while (!ready && Date.now() < deadline) {
      await new Promise((r) => setTimeout(r, 10));
    }
    expect(ready).toBe(true);

    const evBody = JSON.stringify({
      eventId: "evt_slow",
      name: "demo.slow",
      timestamp: "2026-12-05T11:32:00Z",
      data: {},
    });
    const deliveryPromise = fetch(callbackUrl, {
      method: "POST",
      headers: makeSignedHeaders(secret, evBody, { id: "wh_slow_1", subscriptionId: "sub_cancel" }),
      body: evBody,
    });

    await new Promise((r) => setTimeout(r, 50));
    const abortAt = Date.now();
    ac.abort();

    const [deliveryRes, code] = await Promise.all([deliveryPromise, subPromise]);
    expect(deliveryRes.status).toBe(503);
    expect(code).toBe(0);
    expect(unsubscribed).toBe(true);
    expect(Date.now() - abortAt).toBeLessThan(3_000);
  });

  test("supports paginated events list (--cursor, --all, human hint) and delivers >128 KiB events via stdin without E2BIG", async () => {
    let secret = "";
    let callbackUrl = "";
    const listCursors: Array<string | undefined> = [];

    const fakeFetch: typeof fetch = async (_input, init) => {
      const body = JSON.parse(String(init?.body ?? "{}")) as {
        id: number;
        method: string;
        params?: Record<string, unknown>;
      };
      if (body.method === "events/list") {
        const cursor = body.params?.cursor as string | undefined;
        listCursors.push(cursor);
        if (!cursor) {
          return new Response(
            JSON.stringify({
              jsonrpc: "2.0",
              id: body.id,
              result: {
                events: [{ name: "page.one", delivery: ["webhook"], description: "First page event" }],
                nextCursor: "page_2",
              },
            }),
            { status: 200, headers: { "content-type": "application/json" } },
          );
        }
        return new Response(
          JSON.stringify({
            jsonrpc: "2.0",
            id: body.id,
            result: {
              events: [{ name: "page.two", delivery: ["poll"], description: "Second page event" }],
            },
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      if (body.method === "events/subscribe") {
        const delivery = (body.params as { delivery: { url: string; secret: string } }).delivery;
        secret = delivery.secret;
        callbackUrl = delivery.url;
        return new Response(
          JSON.stringify({
            jsonrpc: "2.0",
            id: body.id,
            result: {
              id: "sub_big",
              cursor: null,
              refreshBefore: new Date(Date.now() + 3_600_000).toISOString(),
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

    const runCli = async (argv: string[]) => {
      let stdout = "";
      let stderr = "";
      const code = await main(argv, {
        env: { UPLINK_MCP_URL: "https://paged.example.test/mcp" },
        fetch: fakeFetch,
        stdout: (s) => {
          stdout += s;
        },
        stderr: (s) => {
          stderr += s;
        },
      });
      return { code, stdout, stderr };
    };

    // 1. First page human output prints continuation hint
    const p1 = await runCli(["events", "list"]);
    expect(p1.code).toBe(0);
    expect(p1.stdout).toContain("page.one");
    expect(p1.stdout).toContain("--cursor page_2");

    // 2. Explicit --cursor fetches page 2
    const p2 = await runCli(["--json", "events", "list", "--cursor", "page_2"]);
    expect(p2.code).toBe(0);
    expect((JSON.parse(p2.stdout) as { events: Array<{ name: string }> }).events.map((e) => e.name)).toEqual([
      "page.two",
    ]);

    // 3. --all drains all pages
    const all = await runCli(["--json", "events", "list", "--all"]);
    expect(all.code).toBe(0);
    expect((JSON.parse(all.stdout) as { events: Array<{ name: string }> }).events.map((e) => e.name)).toEqual([
      "page.one",
      "page.two",
    ]);
    expect(listCursors).toEqual([undefined, "page_2", undefined, "page_2"]);

    // 4. Oversized ~150 KiB signed event (above Linux 128 KiB env var limit, below 256 KiB webhook limit)
    //    succeeds with HTTP 200 via stdin and sets UPLINK_EVENT_JSON_OMITTED=1 (no stale env var).
    let ready = false;
    let out = "";
    const stdinCmd = `${JSON.stringify(process.execPath)} -e "let s=''; process.stdin.on('data',c=>s+=c); process.stdin.on('end',()=>{ const ev=JSON.parse(s); process.stdout.write(JSON.stringify({len:ev.data.blob.length, omitted:process.env.UPLINK_EVENT_JSON_OMITTED, hasEnv:process.env.UPLINK_EVENT_JSON!==undefined})); })"`;
    const subPromise = main(
      [
        "--json",
        "events",
        "subscribe",
        "big.event",
        "--url",
        "https://paged.example.test/mcp",
        "--once",
        "--exec",
        stdinCmd,
      ],
      {
        env: { UPLINK_EVENT_JSON: "stale_parent_value" },
        fetch: fakeFetch,
        stdout: (s) => {
          out += s;
          if (s.includes('"type":"subscribed"')) ready = true;
        },
        stderr: () => {},
      },
    );
    const deadline = Date.now() + 3_000;
    while (!ready && Date.now() < deadline) {
      await new Promise((r) => setTimeout(r, 10));
    }
    expect(ready).toBe(true);

    const bigBody = JSON.stringify({
      eventId: "evt_big_150k",
      name: "big.event",
      timestamp: "2026-12-05T11:35:00Z",
      data: { blob: "x".repeat(150_000) },
    });
    const bigRes = await fetch(callbackUrl, {
      method: "POST",
      headers: makeSignedHeaders(secret, bigBody, { id: "wh_big_1", subscriptionId: "sub_big" }),
      body: bigBody,
    });
    expect(bigRes.status).toBe(200);
    expect(await subPromise).toBe(0);
    const handledLine = out
      .trim()
      .split("\n")
      .map((l) => JSON.parse(l) as Record<string, unknown>)
      .find((l) => l.type === "handled");
    expect(handledLine?.exitCode).toBe(0);
    expect(JSON.parse(String(handledLine?.stdout ?? "{}"))).toEqual({
      len: 150_000,
      omitted: "1",
      hasEnv: false,
    });
  });

  test.skipIf(process.platform === "win32")(
    "awaits POSIX SIGKILL escalation when a SIGTERM-ignoring grandchild with redirected stdio survives shell exit",
    async () => {
      const tmp = await mkdtemp(join(tmpdir(), "uplink-events-grandchild-"));
      const pidFile = join(tmp, "grandchild.pid");
      let secret = "";
      let callbackUrl = "";
      try {
        const fakeFetch: typeof fetch = async (_input, init) => {
          const body = JSON.parse(String(init?.body ?? "{}")) as {
            id: number;
            method: string;
            params?: Record<string, unknown>;
          };
          if (body.method === "events/subscribe") {
            const delivery = (body.params as { delivery: { url: string; secret: string } }).delivery;
            secret = delivery.secret;
            callbackUrl = delivery.url;
            return new Response(
              JSON.stringify({
                jsonrpc: "2.0",
                id: body.id,
                result: {
                  id: "sub_gc",
                  cursor: null,
                  refreshBefore: new Date(Date.now() + 3_600_000).toISOString(),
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

        const ac = new AbortController();
        let ready = false;
        // Spawn a background grandchild with redirected stdio that ignores SIGTERM, then keep the shell alive until SIGTERM.
        const gcScript = `const fs=require('fs'); process.on('SIGTERM',()=>{}); fs.writeFileSync(${JSON.stringify(pidFile)}, String(process.pid)); setInterval(()=>{}, 10000);`;
        const cmd = `${JSON.stringify(process.execPath)} -e ${JSON.stringify(gcScript)} >/dev/null 2>&1 </dev/null & sleep 30`;

        const subPromise = main(
          [
            "--json",
            "events",
            "subscribe",
            "demo.gc",
            "--url",
            "https://gc.example.test/mcp",
            "--exec",
            cmd,
          ],
          {
            env: {},
            fetch: fakeFetch,
            signal: ac.signal,
            stdout: (s) => {
              if (s.includes('"type":"subscribed"')) ready = true;
            },
            stderr: () => {},
          },
        );

        const readyDeadline = Date.now() + 3_000;
        while (!ready && Date.now() < readyDeadline) {
          await new Promise((r) => setTimeout(r, 10));
        }
        expect(ready).toBe(true);

        const evBody = JSON.stringify({
          eventId: "evt_gc",
          name: "demo.gc",
          timestamp: "2026-12-05T11:36:00Z",
          data: {},
        });
        const deliveryP = fetch(callbackUrl, {
          method: "POST",
          headers: makeSignedHeaders(secret, evBody, { id: "wh_gc_1", subscriptionId: "sub_gc" }),
          body: evBody,
        });

        let gcPid = 0;
        const pidDeadline = Date.now() + 3_000;
        while (!gcPid && Date.now() < pidDeadline) {
          try {
            const raw = (await readFile(pidFile, "utf8")).trim();
            if (/^\d+$/.test(raw)) gcPid = Number(raw);
          } catch {
            // Wait for grandchild to write its PID.
          }
          if (!gcPid) await new Promise((r) => setTimeout(r, 15));
        }
        expect(gcPid).toBeGreaterThan(0);

        ac.abort();
        const [deliveryRes, code] = await Promise.all([deliveryP, subPromise]);
        expect(deliveryRes.status).toBe(503);
        expect(code).toBe(0);

        // Grandchild MUST already be dead the moment `main()` returns!
        let stillAlive = true;
        try {
          process.kill(gcPid, 0);
        } catch (err) {
          if ((err as NodeJS.ErrnoException)?.code === "ESRCH") stillAlive = false;
        }
        expect(stillAlive).toBe(false);
      } finally {
        await rm(tmp, { recursive: true, force: true });
      }
    },
  );

  test("validates URL security and flag combinations cleanly", async () => {
    const runErr = async (argv: string[]) => {
      let stderr = "";
      const code = await main(argv, {
        env: {},
        stdout: () => {},
        stderr: (s) => {
          stderr += s;
        },
      });
      return { code, stderr };
    };

    expect(await runErr(["events", "discover", "--url", "http://remote.example.com/mcp"])).toMatchObject({
      code: 1,
      stderr: expect.stringContaining("isn't HTTPS"),
    });
    expect(await runErr(["events", "poll", "e", "--url", "https://example.com/mcp", "--max-pages", "5"])).toMatchObject({
      code: 1,
      stderr: expect.stringContaining("--max-pages requires --all"),
    });
    expect(await runErr(["events", "poll", "e", "--url", "https://example.com/mcp", "--args", "[1,2]"])).toMatchObject({
      code: 1,
      stderr: expect.stringContaining("--args must be a JSON object"),
    });
    expect(
      await runErr(["events", "subscribe", "e", "--url", "https://example.com/mcp", "--fail-on-exec-error"]),
    ).toMatchObject({
      code: 1,
      stderr: expect.stringContaining("--fail-on-exec-error requires --exec"),
    });
    expect(
      await runErr(["events", "subscribe", "e", "--url", "https://example.com/mcp", "--path", "no-slash"]),
    ).toMatchObject({
      code: 1,
      stderr: expect.stringContaining("--path must start with '/'"),
    });
    expect(
      await runErr(["events", "subscribe", "e", "--url", "https://example.com/mcp", "--port", "99999"]),
    ).toMatchObject({
      code: 1,
      stderr: expect.stringContaining("--port must be an integer"),
    });
  });
});
