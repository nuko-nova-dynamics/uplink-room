// From the repo root after pnpm install and cargo build -p uplink:
// pnpm exec bun scripts/uplink-cli-parity.mjs [path/to/uplink] [path/to/cli.ts]
// No live Room, saved sign-in, shell command, exec listener or Room mutation.
import { spawn } from "node:child_process";
import { mkdtemp, mkdir, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import "../packages/backend/convex/roomModules.ts";
import {
  argsJsonSchema,
  catalog,
  ROOM_API_VERSION,
} from "../packages/backend/convex/lib/catalog.ts";
import { SCOPES } from "../packages/backend/convex/lib/scopes.ts";
import { fixtureArgs, startRoom } from "./uplink-cli-parity-fixture.mjs";

const rust = resolve(
  process.argv[2] ?? `target/debug/uplink${process.platform === "win32" ? ".exe" : ""}`,
);
const ts = resolve(process.argv[3] ?? "packages/room-client/src/cli.ts");
const functions = catalog().map(({ name, kind, realm, scope, description, args, argDocs }) => ({
  name,
  kind,
  realm,
  scope,
  description,
  inputSchema: argsJsonSchema(args, argDocs, realm),
}));
const queries = functions.filter((f) => f.kind === "query");
if (!queries.length) throw new Error("No Room queries registered; cannot check CLI parity.");

// join/pair/leave/open/close/say/reply and login/logout/upload/run-in-terminal change state.
// A bare inbox claims/acks messages; events subscribe/unsubscribe change subscriptions.
// listen starts an exec handler; skills/mcp install, bridge-board, hooks, keeper and receiver
// set up or run services. Test their read-only catalog variants only where exposed.
const reserved = new Set(
  (
    "login logout whoami functions call upload run-in-terminal wait-for-terminal " +
    "wait-for-runs wait tail listen events bridge-board webhook-receiver wait-for-named-runs guide help " +
    "join pair leave open close say reply download hook joined-keeper skills mcp"
  ).split(" "),
);
const cases = [];
function add(name, args, options = {}) {
  cases.push({ name, args, ...options });
}
add("help", ["--help"], { reads: ["catalog"] });
add("guide", ["guide"]);
for (const flag of [[], ["--json"]]) {
  add("functions" + flag.join(""), ["functions", ...flag], { reads: ["catalog"] });
  for (const [key, me] of [
    ["urk_fixture", "members.me"],
    ["urs_fixture", "people.me"],
  ]) {
    add(me + flag.join(""), ["whoami", ...flag], { key, reads: [me] });
  }
}
add("call/query", ["call", "members.me", "--json"], { reads: ["members.me"] });
add("call/bad-args", ["call", "members.me", "--args", "false", "--json"], { status: 1 });
add("whoami/not-configured", ["whoami", "--json"], { key: "", status: 1 });
for (const f of queries) {
  const path = f.name.split(".");
  // A future namespace must not shadow a built-in and invoke its side effects.
  const generated = f.realm !== "run" && path.length > 1 && !reserved.has(path[0]);
  add(
    f.name,
    [
      ...(generated ? path : ["call", f.name]),
      "--args",
      JSON.stringify(fixtureArgs(f.inputSchema)),
      "--json",
    ],
    {
      key:
        f.realm === "run" ? "urj_fixture" : f.realm === "account" ? "urs_fixture" : "urk_fixture",
      reads: generated ? ["catalog", f.name] : [f.name],
    },
  );
}
for (const [name, args, extra] of [
  ["flag", ["tasks", "get", "--task-id", "0007"], {}],
  ["pair", ["call", "tasks.get", "taskId=0007"], {}],
  ["stdin", ["tasks", "get", "--stdin", "taskId"], { input: "0007\r\n" }],
]) {
  add(`tasks.get/${name}`, [...args, "--json"], { reads: ["catalog", "tasks.get"], ...extra });
}
for (const [command, args] of [
  ["wait-for-terminal", ["term", "--after-seq", "bad"]],
  ["wait-for-runs", ["--after", "bad"]],
  ["wait-for-named-runs", ["run", "--wait-ms", "bad"]],
])
  add(command + "/invalid", [command, ...args, "--json"], { status: 1 });
for (const [method, args] of [
  ["server/discover", ["discover"]],
  ["events/list", ["list"]],
  ["events/poll", ["poll", "room.message.addressed"]],
]) {
  add(method, ["events", ...args, "--json"], { reads: [method] });
}
add("download", ["download", "msg-fixture", "--dir", "files", "--json"], {
  reads: ["joined.download", "file"],
  download: true,
});
add("wait-for-terminal", ["wait-for-terminal", "fixture-term", "--team-id", "fixture-team"], {
  mode: "terminal",
  reads: ["terminals.output"],
});
add("wait/replay", ["wait", "--runs", "--after", "run:1", "--team-id", "fixture-team"], {
  mode: "changed",
  reads: ["runs.changes"],
});
// The JSON success payload for these waits contains measured wall time. Exercise a
// real refused read instead of masking differences or comparing two stopwatch values.
for (const [command, extra, read] of [
  ["wait-for-runs", ["--after", "1"], "runs.changes"],
  ["wait-for-named-runs", ["r1", "--after", "cursor"], "runs.changesNamed"],
  ["wait", ["--runs", "--after", "run:1"], "runs.changes"],
  ["tail", ["--runs", "--after", "run:1"], "runs.changes"],
]) {
  add(command, [command, ...extra, "--team-id", "fixture-team", "--json"], {
    mode: "refused",
    status: 1,
    reads: [read],
  });
}

async function run(command, args, cwd, env, input) {
  return new Promise((done, fail) => {
    const child = spawn(command, args, {
      cwd,
      env,
      stdio: [input ? "pipe" : "ignore", "pipe", "pipe"],
      timeout: 20_000, // Match the CLI suite: packages/room-client/vitest.config.ts:12.
      killSignal: "SIGKILL",
    });
    if (input) {
      child.stdin.on("error", (e) => {
        if (e.code !== "EPIPE") fail(e);
      });
      child.stdin.end(input);
    }
    const stdout = [],
      stderr = [];
    child.stdout.on("data", (bytes) => stdout.push(bytes));
    child.stderr.on("data", (bytes) => stderr.push(bytes));
    child.once("error", fail);
    child.once("close", (status, signal) => {
      if (signal || status === null)
        return fail(new Error(`${command} exited by ${signal ?? "unknown signal"}`));
      done({ status, stdout: Buffer.concat(stdout), stderr: Buffer.concat(stderr) });
    });
  });
}
function compare(a, b) {
  const errors = [];
  if (a.status !== b.status) errors.push(`exit: TS ${a.status}; Rust ${b.status}`);
  for (const k of ["stdout", "stderr"]) {
    if (a[k].equals(b[k])) continue;
    let i = 0;
    while (i < a[k].length && i < b[k].length && a[k][i] === b[k][i]) i++;
    const sample = (v) => JSON.stringify(v.subarray(i, i + 100).toString());
    errors.push(`${k} byte ${i}: TS ${sample(a[k])}; Rust ${sample(b[k])}`);
  }
  return errors;
}

const room = await startRoom({ version: ROOM_API_VERSION, scopes: SCOPES, functions });
const root = await mkdtemp(join(tmpdir(), "uplink-cli-parity-"));
const home = join(root, "home");
let passed = 0;
try {
  for (const c of cases) {
    try {
      const results = [];
      const errors = [];
      for (const [label, executable, prefix] of [
        ["TS", "node", ["--experimental-transform-types", ts]],
        ["Rust", rust, []],
      ]) {
        // Same paths and contents for both binaries, never the caller's environment or config.
        await rm(home, { recursive: true, force: true });
        await mkdir(join(home, "joined"), { recursive: true });
        if (c.download)
          await writeFile(
            join(home, "joined/codex-fixture.json"),
            JSON.stringify({
              url: room.url,
              token: "urj_fixture",
              runId: "run-fixture",
              label: "Fixture",
              harness: "codex",
              sessionRef: "fixture",
              hearing: "none",
              via: "inbox",
              joinedAt: 1,
              heartbeatMs: 1000,
            }),
          );
        room.reset(c.mode);
        const value = await run(
          executable,
          [...prefix, ...c.args],
          home,
          {
            PATH: process.env.PATH,
            ...(process.env.SystemRoot ? { SystemRoot: process.env.SystemRoot } : {}),
            HOME: home,
            USERPROFILE: home,
            TMPDIR: home,
            TEMP: home,
            TMP: home,
            UPLINK_HOME: home,
            UPLINK_URL: room.url,
            UPLINK_AGENT_KEY: c.key ?? "urk_fixture",
            CODEX_THREAD_ID: "fixture",
            NODE_COMPILE_CACHE: join(root, "compile-cache"),
            NO_COLOR: "1",
            NODE_NO_WARNINGS: "1",
            TZ: "UTC",
          },
          c.input,
        );
        results.push(value);
        const expected = c.status ?? 0;
        if (value.stdout.length + value.stderr.length === 0)
          errors.push(`${label} produced no output`);
        if (value.status !== expected)
          errors.push(
            `${label} exit ${value.status} (expected ${expected}): ${value.stderr.toString().slice(0, 160)}`,
          );
        const missing = (c.reads ?? []).filter((read) => !room.trace.includes(read));
        if (missing.length || room.trace.includes("unexpected")) {
          errors.push(
            `${label} expected reads ${(c.reads ?? []).join(",")}, observed ${room.trace.join(",") || "none"}`,
          );
        }
        if (
          c.download &&
          value.status === 0 &&
          !(await readFile(join(home, "files/note.txt"))).equals(Buffer.from("Fixture file.\n"))
        ) {
          errors.push(`${label} downloaded incorrect bytes`);
        }
      }
      errors.push(...compare(...results));
      if (errors.length) throw new Error(errors.join("\n  "));
      passed++;
    } catch (error) {
      console.error(`FAIL ${c.name}: ${error.message}`);
    }
  }
  console.log(
    `${passed}/${cases.length} read-only comparisons passed (${queries.length} catalog queries). Compared exact stdout, stderr and exit status.`,
  );
  if (passed !== cases.length) process.exitCode = 1;
} finally {
  await room.close();
  await rm(root, { recursive: true, force: true });
}
