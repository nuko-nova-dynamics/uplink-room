// A stateless loopback Room. This intentionally never forwards requests.
import { createServer } from "node:http";

export async function startRoom(catalog) {
  const queries = new Set(catalog.functions.filter((f) => f.kind === "query").map((f) => f.name));
  const mcp = {
    "server/discover": {
      protocolVersion: "2026-07-28",
      serverInfo: { name: "Fixture room", version: "1" },
      capabilities: { extensions: { "io.modelcontextprotocol/events": { delivery: ["poll"] } } },
    },
    "events/list": {
      events: [
        { name: "room.message.addressed", delivery: ["poll"], description: "Fixture event" },
      ],
    },
    "events/poll": {
      resultType: "complete",
      events: [],
      cursor: "addr:23",
      hasMore: false,
      truncated: false,
    },
  };
  const account = {
    name: "Fixture Person",
    teams: [{ teamId: "team-fixture", name: "Fixture Team", role: "owner" }],
  };
  const member = {
    name: "Fixture Agent",
    team: { name: "Fixture Team" },
    kind: "agent",
    scopes: Object.keys(catalog.scopes).map((scope) => ({ scope })),
  };
  const waitReads = new Set(["runs.changes", "runs.changesNamed"]);
  const response = (res, data, status = 200) => {
    res.writeHead(status, { "content-type": "application/json" }).end(JSON.stringify(data));
  };
  const trace = [];
  let mode;
  const server = createServer(async (req, res) => {
    try {
      if (req.method === "GET" && req.url === "/fixture-file") {
        trace.push("file");
        return res
          .writeHead(200, { "content-type": "application/octet-stream" })
          .end("Fixture file.\n");
      }
      if (req.method === "GET" && req.url === "/api/v1/functions") {
        trace.push("catalog");
        return response(res, catalog);
      }
      if (req.method !== "POST" || !["/mcp", "/api/v1/call"].includes(req.url)) {
        throw new Error("Non-fixture endpoint");
      }
      let body = "";
      for await (const chunk of req.setEncoding("utf8")) body += chunk;
      const request = JSON.parse(body);
      if (req.url === "/mcp" && Object.hasOwn(mcp, request.method)) {
        trace.push(request.method);
        return response(res, { jsonrpc: "2.0", id: request.id, result: mcp[request.method] });
      }
      const { fn, args } = request;
      // joined.download usually mints file links; here it only names our static loopback file.
      if (req.url !== "/api/v1/call" || (!queries.has(fn) && fn !== "joined.download")) {
        throw new Error("Not a fixture read");
      }
      trace.push(fn);
      if (mode === "refused" && waitReads.has(fn)) {
        return response(
          res,
          { ok: false, error: { code: "forbidden", message: "Fixture access refused." } },
          403,
        );
      }
      if (mode === "changed" && fn === "runs.changes") {
        return response(res, {
          ok: true,
          result: {
            cursor: 2,
            more: false,
            changes: [{ runId: "run-fixture", state: "done", stateChangedAt: 2 }],
          },
        });
      }
      let result = { fixture: fn, args };
      if (fn === "members.me") result = member;
      if (fn === "people.me") result = account;
      if (fn === "joined.download")
        result = {
          messageId: args.messageId,
          files: [{ name: "note.txt", kind: "file", size: 14, url: "/fixture-file" }],
        };
      if (mode === "terminal" && fn === "terminals.output")
        result = {
          status: "ended",
          exitCode: 0,
          runState: "done",
          chunks: [{ seq: 1, data: "Fixture output.\r\n" }],
          cursor: 1,
          more: false,
        };
      return response(res, { ok: true, result });
    } catch {
      trace.push("unexpected");
      return response(
        res,
        { ok: false, error: { code: "invalid", message: "Unexpected fixture request." } },
        400,
      );
    }
  });
  await new Promise((ok, fail) => {
    server.once("error", fail);
    server.listen(0, "127.0.0.1", ok);
  });
  return {
    url: `http://127.0.0.1:${server.address().port}`,
    trace,
    reset(next) {
      trace.length = 0;
      mode = next;
    },
    close: () =>
      new Promise((ok) => {
        server.close(ok);
        server.closeAllConnections();
      }),
  };
}

function fixtureValue(schema) {
  if (Object.hasOwn(schema, "const")) return schema.const;
  if (schema.enum?.length) return schema.enum[0];
  if (schema.anyOf?.length) return fixtureValue(schema.anyOf[0]);
  switch (schema.type) {
    case "string":
      return "fixture-007";
    case "number":
    case "integer":
      return 7;
    case "boolean":
      return true;
    case "null":
      return null;
    case "array":
      return [fixtureValue(schema.items)];
    case "object":
      return fixtureArgs(schema);
    case undefined:
      return "fixture";
    default:
      throw new Error(`No fixture for schema type ${schema.type}`);
  }
}

export function fixtureArgs(schema) {
  return Object.fromEntries(
    (schema.required ?? []).map((key) => {
      if (!Object.hasOwn(schema.properties ?? {}, key))
        throw new Error(`No schema for required argument ${key}`);
      return [key, fixtureValue(schema.properties[key])];
    }),
  );
}
