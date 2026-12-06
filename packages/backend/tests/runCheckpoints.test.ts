import { convexTest } from "convex-test";
import { afterEach, expect, test, vi } from "vitest";
import { api } from "../convex/_generated/api";
import type { Id } from "../convex/_generated/dataModel";
import schema from "../convex/schema";
import * as members from "../convex/lib/members";
import { addAgent, bridgeSays, callAsAgent, linkMachine, modules, newRoom, newTeam } from "./setup";

afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
});

async function terminalRoom() {
  const t = newRoom();
  const { teamId, admin } = await newTeam(t);
  const { machineId, token } = await linkMachine(t, teamId, admin, "test-bridge");
  const start = async () => {
    const { runId, terminalId } = await admin.as.mutation(api.runs.start, { teamId, machineId, harness: "shell" });
    await bridgeSays(t, token, { type: "terminal_started", terminalId, localRef: terminalId, title: "sh", tool: "shell", access: "watch" });
    const ask = (text: string) => bridgeSays(t, token, {
      type: "run_state_changed", source: { kind: "terminal", terminalId }, state: "waiting", prompt: { kind: "question", text },
    });
    return { runId, ask, end: () => bridgeSays(t, token, { type: "terminal_ended", terminalId, exitCode: 0 }) };
  };
  const poll = (runIds: Id<"runs">[], after?: string) =>
    admin.as.query(api.runs.changesNamed, { teamId, runIds, after });
  return { t, start, poll, admin, teamId };
}

test.each([0, -1000])("named follow delivers a terminal finish with clock offset %i ms exactly once on resume", async (offset) => {
  vi.useFakeTimers({ toFake: ["Date"] });
  const { t, start, poll, admin, teamId } = await terminalRoom();
  const { runId, end } = await start();
  // convex-test keeps its transaction clock monotone; seed a persisted future timestamp for
  // the rollback case to exercise a real bridge update preceding the previous recorded time.
  if (offset < 0) await t.run(async (ctx) => ctx.db.patch(runId, { stateChangedAt: Date.now() - offset }));
  const { stateChangedAt } = await admin.as.query(api.runs.get, { teamId, runId });
  const first = await poll([runId]);
  expect(first).toEqual({ changes: [], cursor: expect.any(String) });
  expect(await poll([runId], first.cursor)).toEqual(first);

  vi.setSystemTime(stateChangedAt + offset);
  await end();
  const snapshot = await admin.as.query(api.runs.get, { teamId, runId });
  expect(snapshot.state).toBe("done");
  if (offset === 0) expect(snapshot.stateChangedAt).toBe(stateChangedAt);
  else expect(snapshot.stateChangedAt).toBeLessThan(stateChangedAt);
  const next = await poll([runId], first.cursor);
  expect(next.changes).toEqual([snapshot]);
  expect(await poll([runId], first.cursor)).toEqual(next); // retry before saving the response
  const caughtUp = { cursor: next.cursor, changes: [] };
  expect(await poll([runId], next.cursor)).toEqual(caughtUp);
  expect(await poll([runId], next.cursor)).toEqual(caughtUp);
});

test("named follow treats reordered and repeated IDs as the same set, not a different checkpoint", async () => {
  const { start, poll } = await terminalRoom();
  const a = await start();
  const b = await start();
  const { cursor } = await poll([a.runId, b.runId, b.runId]);
  await b.end();
  await a.end();
  const { changes } = await poll([b.runId, a.runId, a.runId], cursor);
  expect(changes.map((r) => r.runId)).toEqual([a.runId, b.runId].sort());
  expect(changes.every((r) => r.state === "done")).toBe(true);
  await expect(poll([a.runId], cursor)).rejects.toThrow(/checkpoint|cursor/i);
});

test("changing a question while waiting yields only the latest visible snapshot", async () => {
  vi.useFakeTimers({ toFake: ["Date"] });
  const { start, poll, admin, teamId } = await terminalRoom();
  const { runId, ask } = await start();
  await ask("Which branch?");
  const first = await poll([runId]);
  const previous = await admin.as.query(api.runs.get, { teamId, runId });
  vi.setSystemTime(previous.stateChangedAt);
  await ask("Which release?");
  await ask("Which target?");
  const latest = await admin.as.query(api.runs.get, { teamId, runId });
  expect(latest).toMatchObject({ state: "waiting", prompt: { text: "Which target?" }, stateChangedAt: previous.stateChangedAt });
  const page = await poll([runId], first.cursor);
  expect(page.changes).toEqual([latest]);
  expect((await poll([runId], page.cursor)).changes).toEqual([]);
});

test("a room.read agent can start and resume a named watch through the Room HTTP API", async () => {
  const { t, start, admin, teamId } = await terminalRoom();
  const { runId, end } = await start();
  const { key } = await addAgent(t, teamId, admin, "Observer", ["room.read"]);
  const first = await callAsAgent(t, key, "runs.changesNamed", { runIds: [runId] });
  expect(first).toMatchObject({ status: 200, ok: true, result: { changes: [], cursor: expect.any(String) } });
  await end();
  const page = await callAsAgent(t, key, "runs.changesNamed", { runIds: [runId], after: first.result.cursor });
  expect(page).toMatchObject({ status: 200, ok: true, result: { changes: [{ runId, state: "done" }], cursor: expect.any(String) } });
  const resumed = await callAsAgent(t, key, "runs.changesNamed", { runIds: [runId], after: page.result.cursor });
  expect(resumed).toMatchObject({ status: 200, ok: true, result: { changes: [], cursor: page.result.cursor } });
});

test("a timestamp client still receives and resumes a numeric cursor", async () => {
  const { start, admin, teamId } = await terminalRoom();
  const { runId } = await start();
  const { cursor, changes, more } = await admin.as.query(api.runs.changes, { teamId, runIds: [runId] });
  expect(typeof cursor).toBe("number");
  expect(changes).toEqual([]);
  expect(more).toBe(false);
  expect(await admin.as.query(api.runs.changes, { teamId, runIds: [runId], after: cursor })).toEqual({ cursor, changes: [], more: false });
});

test.each(["named", "default"])("timestamp follow (%s) retries a run whose visibility could not be read", async (mode) => {
  const { start, admin, teamId } = await terminalRoom();
  const { runId, end } = await start();
  await end();
  const poll = (after: number) => admin.as.query(api.runs.changes, { teamId, runIds: mode === "named" ? [runId] : undefined, after });
  vi.spyOn(members, "inTeam").mockRejectedValueOnce(new Error("temporary read failure"));
  await expect(poll(0)).rejects.toThrow("temporary read failure");
  const next = await poll(0);
  expect(next.changes).toMatchObject([{ runId, state: "done" }]);
  expect(await poll(next.cursor))
    .toEqual({ cursor: next.cursor, changes: [], more: false });
});

test("both checkpoint types can start with 50 named runs without rescanning unrelated history", async () => {
  // A get per named run leaves room for auth and a changed view, but not a second pass over 50 runs.
  const t = convexTest({ schema, modules, transactionLimits: { documentsRead: 60 } });
  const { teamId, admin } = await newTeam(t);
  const ids = await t.run(async (ctx) => {
    const out: Id<"runs">[] = [];
    for (let i = 0; i < 150; i++) {
      out.push(await ctx.db.insert("runs", { teamId, harness: "shell", state: "unknown", stateChangedAt: 1 }));
    }
    return out;
  });
  await expect(admin.as.query(api.runs.changesNamed, { teamId, runIds: [] })).rejects.toThrow(/50/);
  await expect(admin.as.query(api.runs.changesNamed, { teamId, runIds: ids.slice(0, 51) })).rejects.toThrow(/50/);
  for (const size of [1, 10, 50]) {
    const runIds = ids.slice(0, size);
    expect(await admin.as.query(api.runs.changes, { teamId, runIds })).toEqual({ changes: [], cursor: 1, more: false });
    expect(await admin.as.query(api.runs.changes, { teamId, runIds, after: 1 })).toEqual({ changes: [], cursor: 1, more: false });
    const first = await admin.as.query(api.runs.changesNamed, { teamId, runIds });
    expect(first.changes).toEqual([]);
    expect(await admin.as.query(api.runs.changesNamed, { teamId, runIds, after: first.cursor })).toEqual(first);
  }
});
