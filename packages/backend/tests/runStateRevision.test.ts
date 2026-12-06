import { expect, test } from "vitest";
import { api } from "../convex/_generated/api";
import { setRunState } from "../convex/lib/bridgeMessages";
import { addAgent, callAsAgent, newRoom, newTeam } from "./setup";

test("bridge state transitions in one millisecond count separately, including a replacement question", async () => {
  const t = newRoom();
  const { teamId } = await newTeam(t);
  await t.run(async (ctx) => {
    // Convex pins Date.now() inside a transaction. Both transitions really share the same timestamp.
    const at = Date.now();
    const id = await ctx.db.insert("runs", { teamId, harness: "codex", state: "unknown", stateChangedAt: at });
    await setRunState(ctx, id, "waiting", { kind: "question", text: "Which branch?" });
    expect(await ctx.db.get(id)).toMatchObject({ stateRevision: 1, stateChangedAt: at });
    await setRunState(ctx, id, "waiting", { kind: "question", text: "Which target?" });
    await setRunState(ctx, id, "waiting", { kind: "question", text: "Which target?" });
    expect(await ctx.db.get(id)).toMatchObject({ stateRevision: 2, stateChangedAt: at });
  });
});

test("given run revisions count only state or question changes, including an explicit stop", async () => {
  const t = newRoom();
  const { teamId, admin } = await newTeam(t);
  const agent = await addAgent(t, teamId, admin, "Keyed", ["room.read", "messages.post"]);
  const start = (prompt: string) =>
    admin.as.mutation(api.runs.start, { teamId, via: "agent", agentId: agent.agentId, prompt });
  const first = await start("Check the build");
  const other = await start("Check the docs");
  const read = (runId: typeof first.runId) => t.run((ctx) => ctx.db.get(runId));
  expect((await read(first.runId))!.stateRevision ?? 0).toBe(0);

  const report = async (state: "working" | "waiting", message: string, revision: number) => {
    const result = await callAsAgent(t, agent.key, "runs.report", { runId: first.runId, state, message });
    expect(result).toMatchObject({ ok: true });
    expect(await read(first.runId)).toMatchObject({ state, stateRevision: revision });
  };
  await report("working", "Reading", 1);
  await report("working", "Still reading", 1); // Progress text is not a state change.
  await report("waiting", "Which branch?", 2);
  await report("waiting", "Which branch?", 2);
  await report("waiting", "Which target?", 3);
  await admin.as.mutation(api.runs.stop, { teamId, runId: first.runId });
  expect(await read(first.runId)).toMatchObject({ state: "stopped", stateRevision: 4 });
  expect((await read(other.runId))!.stateRevision ?? 0).toBe(0);
});

test("an existing unstamped run joins the commit feed on its first real transition, not a heartbeat", async () => {
  const t = newRoom();
  const { teamId } = await newTeam(t);
  const id = await t.run((ctx) => ctx.db.insert("runs", {
    teamId, harness: "codex", state: "working", stateChangedAt: 10,
  }));
  const read = () => t.run((ctx) => ctx.db.get(id));
  await t.run((ctx) => setRunState(ctx, id, "working", undefined));
  expect((await read())?.stateCommitTs).toBeUndefined();
  await t.run((ctx) => setRunState(ctx, id, "waiting", { kind: "question", text: "Proceed?" }));
  const first = (await read())!;
  expect(typeof first.stateCommitTs).toBe("bigint");
  expect(first.stateCommitTie).toMatch(/^[a-f0-9-]{36}$/);
  await t.run((ctx) => setRunState(ctx, id, "waiting", { kind: "question", text: "Proceed?" }));
  expect(await read()).toMatchObject({ stateCommitTs: first.stateCommitTs, stateCommitTie: first.stateCommitTie });
  await t.run((ctx) => setRunState(ctx, id, "done", undefined));
  const last = (await read())!;
  expect(last.stateCommitTie).not.toBe(first.stateCommitTie);
  expect(last.stateCommitTs).toBeGreaterThan(first.stateCommitTs as bigint);
});

test("a given run is stamped at creation; text-only progress leaves its commit position unchanged", async () => {
  const t = newRoom();
  const { teamId, admin } = await newTeam(t);
  const agent = await addAgent(t, teamId, admin, "Keyed", ["room.read", "messages.post"]);
  const start = (prompt: string) => admin.as.mutation(api.runs.start, { teamId, via: "agent", agentId: agent.agentId, prompt });
  const { runId } = await start("Build");
  const read = (id = runId) => t.run((ctx) => ctx.db.get(id));
  const initial = (await read())!;
  expect(typeof initial.stateCommitTs).toBe("bigint");
  expect(initial.stateCommitTie).toMatch(/^[a-f0-9-]{36}$/);
  const other = (await read((await start("Docs")).runId))!;
  expect(initial.stateCommitTie).not.toBe(other.stateCommitTie);
  const report = (message: string) => callAsAgent(t, agent.key, "runs.report", { runId, state: "working", message });
  expect(await report("Starting")).toMatchObject({ ok: true });
  const working = (await read())!;
  expect(working.stateCommitTs).toBeGreaterThan(initial.stateCommitTs as bigint);
  expect(working.stateCommitTie).not.toBe(initial.stateCommitTie);
  expect(await report("Halfway")).toMatchObject({ ok: true });
  expect(await read()).toMatchObject({ stateCommitTs: working.stateCommitTs, stateCommitTie: working.stateCommitTie });
});
