/**
 * Runs once, in Node, before the backend tests (which run in the edge runtime
 * and can't start servers). It serves a small controller the tests call to
 * start fake A2A agents with the options each test needs:
 *
 *   POST /agents            FakeAgentOptions  ->  { id, url, cardUrl }
 *   GET  /agents/:id/calls  ->  the JSON-RPC calls that agent received
 *   POST /agents/:id/options   Partial<FakeAgentOptions>: change them while it runs
 */
import { createHmac, timingSafeEqual } from "node:crypto";
import { createServer, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import type { TestProject } from "vitest/node";
import { startFakeAgent, type FakeAgent } from "./fakeAgent";

declare module "vitest" {
  export interface ProvidedContext {
    fakeAgents: string;
  }
}

/**
 * A fake Grok Bot routine webhook (tests/webhooks.test.ts): it records each POST's headers and body
 * and answers with what the test set, as docs.x.ai/grok-bot/skills-routines-and-automations
 * describes a routine webhook (200 means a run started, anything else that it didn't).
 *
 *   POST /webhooks                { status?, body?, delayMs?, location? }  ->  { id, url }
 *   GET  /webhooks/:id/calls      ->  [{ headers, body }]
 *   POST /hook/:id                the webhook itself
 */
type FakeHook = {
  status: number;
  body: string;
  delayMs: number;
  location?: string;
  calls: { headers: Record<string, string | string[] | undefined>; body: string }[];
};

/**
 * A fake SEP-3415 Standard Webhooks receiver (tests/mcpEvents.test.ts): verifies `v1,` HMAC-SHA256
 * signatures against registered `whsec_` secret(s), echoes `{ challenge }` for verification
 * envelopes unless configured to fail, supports transient status queues for retry tests, and
 * records every received call with its wall-clock arrival time.
 *
 *   POST /mcp-hooks                { secrets?: string[], failChallenge?: boolean, wrongChallenge?: boolean, statuses?: number[], useWellKnown?: boolean } -> { id, url }
 *   POST /mcp-hooks/:id/options    update secrets / statuses at runtime (e.g. secret rotation)
 *   GET  /mcp-hooks/:id/calls      -> [{ headers, body, receivedAt, verified }]
 *   POST /mcp-hook/:id             (requires verification challenge)
 *   POST /mcp-wk-hook/:id          (covered by GET /.well-known/mcp-webhook-receiver.json)
 */
type FakeMcpHook = {
  secrets: string[];
  failChallenge: boolean;
  wrongChallenge: boolean;
  statuses: number[];
  calls: {
    headers: Record<string, string | string[] | undefined>;
    body: string;
    receivedAt: number;
    verified: boolean;
  }[];
};

function verifyWhsec(
  secrets: string[],
  headers: Record<string, string | string[] | undefined>,
  rawBody: string,
): boolean {
  const id = typeof headers["webhook-id"] === "string" ? headers["webhook-id"] : "";
  const ts = typeof headers["webhook-timestamp"] === "string" ? headers["webhook-timestamp"] : "";
  const sigHeader =
    typeof headers["webhook-signature"] === "string" ? headers["webhook-signature"] : "";
  if (!id || !ts || !sigHeader) return false;
  const sigs = sigHeader
    .trim()
    .split(/\s+/)
    .filter((s) => s.startsWith("v1,"))
    .map((s) => s.slice(3));
  if (!sigs.length) return false;
  const payload = `${id}.${ts}.${rawBody}`;
  for (const secret of secrets) {
    if (!secret.startsWith("whsec_")) continue;
    const key = Buffer.from(secret.slice("whsec_".length), "base64");
    const expected = Buffer.from(createHmac("sha256", key).update(payload).digest("base64"));
    for (const candidate of sigs) {
      const actual = Buffer.from(candidate);
      if (actual.length === expected.length && timingSafeEqual(actual, expected)) return true;
    }
  }
  return false;
}

export default async function setup(project: TestProject) {
  const agents = new Map<string, FakeAgent>();
  const hooks = new Map<string, FakeHook>();
  const mcpHooks = new Map<string, FakeMcpHook>();
  let next = 0;
  let base = "";
  const server: Server = createServer(async (req, res) => {
    const send = (status: number, body: unknown) => {
      res.writeHead(status, { "content-type": "application/json" });
      res.end(JSON.stringify(body));
    };
    const readBody = async () => {
      let raw = "";
      for await (const chunk of req) raw += chunk;
      return raw;
    };
    try {
      if (req.method === "POST" && req.url === "/webhooks") {
        const raw = await readBody();
        const options = (raw ? JSON.parse(raw) : {}) as Partial<FakeHook>;
        const id = String(++next);
        hooks.set(id, {
          status: options.status ?? 200,
          body: options.body ?? "",
          delayMs: options.delayMs ?? 0,
          ...(options.location ? { location: options.location } : {}),
          calls: [],
        });
        send(200, { id, url: `${base}/hook/${id}` });
        return;
      }
      const hookCalls = req.url?.match(/^\/webhooks\/(\d+)\/calls$/);
      if (req.method === "GET" && hookCalls) {
        send(200, hooks.get(hookCalls[1]!)?.calls ?? []);
        return;
      }
      const hook = req.url?.match(/^\/hook\/(\d+)$/);
      if (hook) {
        const fake = hooks.get(hook[1]!);
        if (!fake) return send(404, { error: "no such routine" });
        const body = await readBody();
        fake.calls.push({ headers: { ...req.headers }, body });
        if (fake.delayMs) await new Promise((resolve) => setTimeout(resolve, fake.delayMs));
        res.writeHead(fake.status, {
          "content-type": "text/plain",
          ...(fake.location ? { location: fake.location } : {}),
        });
        res.end(fake.body);
        return;
      }
      if (req.method === "POST" && req.url === "/agents") {
        let raw = "";
        for await (const chunk of req) raw += chunk;
        const agent = await startFakeAgent(raw ? JSON.parse(raw) : {});
        const id = String(++next);
        agents.set(id, agent);
        send(200, { id, url: agent.url, cardUrl: agent.cardUrl });
        return;
      }
      const set = req.url?.match(/^\/agents\/(\d+)\/options$/);
      if (req.method === "POST" && set) {
        const agent = agents.get(set[1]!);
        if (!agent) return send(404, { error: "no such agent" });
        let raw = "";
        for await (const chunk of req) raw += chunk;
        agent.setOptions(JSON.parse(raw));
        send(200, {});
        return;
      }
      const match = req.url?.match(/^\/agents\/(\d+)\/calls$/);
      if (req.method === "GET" && match) {
        const agent = agents.get(match[1]!);
        if (!agent) return send(404, { error: "no such agent" });
        send(200, agent.calls);
        return;
      }
      if (req.method === "GET" && req.url === "/.well-known/mcp-webhook-receiver.json") {
        send(200, { receivers: ["/mcp-wk-hook/"] });
        return;
      }
      if (req.method === "POST" && req.url === "/mcp-hooks") {
        const raw = await readBody();
        const options = (raw ? JSON.parse(raw) : {}) as Partial<FakeMcpHook> & {
          useWellKnown?: boolean;
        };
        const id = String(++next);
        mcpHooks.set(id, {
          secrets: options.secrets ?? [],
          failChallenge: options.failChallenge ?? false,
          wrongChallenge: options.wrongChallenge ?? false,
          statuses: options.statuses ? [...options.statuses] : [],
          calls: [],
        });
        const prefix = options.useWellKnown ? "/mcp-wk-hook/" : "/mcp-hook/";
        send(200, { id, url: `${base}${prefix}${id}` });
        return;
      }
      const mcpHookOpts = req.url?.match(/^\/mcp-hooks\/(\d+)\/options$/);
      if (req.method === "POST" && mcpHookOpts) {
        const hookObj = mcpHooks.get(mcpHookOpts[1]!);
        if (!hookObj) return send(404, { error: "no such mcp hook" });
        const raw = await readBody();
        const patch = (raw ? JSON.parse(raw) : {}) as Partial<FakeMcpHook>;
        if (patch.secrets !== undefined) hookObj.secrets = patch.secrets;
        if (patch.failChallenge !== undefined) hookObj.failChallenge = patch.failChallenge;
        if (patch.wrongChallenge !== undefined) hookObj.wrongChallenge = patch.wrongChallenge;
        if (patch.statuses !== undefined) hookObj.statuses = [...patch.statuses];
        send(200, { ok: true });
        return;
      }
      const mcpHookCalls = req.url?.match(/^\/mcp-hooks\/(\d+)\/calls$/);
      if (req.method === "GET" && mcpHookCalls) {
        send(200, mcpHooks.get(mcpHookCalls[1]!)?.calls ?? []);
        return;
      }
      const mcpHookTarget = req.url?.match(/^\/(?:mcp-hook|mcp-wk-hook)\/(\d+)$/);
      if (req.method === "POST" && mcpHookTarget) {
        const hookObj = mcpHooks.get(mcpHookTarget[1]!);
        if (!hookObj) return send(404, { error: "no such mcp hook" });
        const body = await readBody();
        const receivedAt = Date.now();
        const verified =
          hookObj.secrets.length === 0 ? false : verifyWhsec(hookObj.secrets, req.headers, body);
        hookObj.calls.push({ headers: { ...req.headers }, body, receivedAt, verified });
        let parsed: Record<string, unknown> | null = null;
        try {
          parsed = JSON.parse(body) as Record<string, unknown>;
        } catch {
          parsed = null;
        }
        if (parsed?.type === "verification" && typeof parsed.challenge === "string") {
          if (!verified || hookObj.failChallenge) {
            res.writeHead(403, { "content-type": "text/plain" });
            res.end("SECRET_ORACLE_MUST_NOT_LEAK");
            return;
          }
          send(200, { challenge: hookObj.wrongChallenge ? "wrong-nonce" : parsed.challenge });
          return;
        }
        const status = hookObj.statuses.length ? hookObj.statuses.shift()! : 200;
        res.writeHead(status, { "content-type": "application/json" });
        res.end(JSON.stringify({ ok: status >= 200 && status < 300 }));
        return;
      }
      send(404, { error: "not found" });
    } catch (error) {
      send(500, { error: String(error) });
    }
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  base = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
  project.provide("fakeAgents", base);
  return async () => {
    await Promise.all([...agents.values()].map((a) => a.close()));
    server.closeAllConnections();
    await new Promise((resolve) => server.close(resolve));
  };
}
