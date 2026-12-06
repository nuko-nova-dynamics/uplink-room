import { convexTest } from "convex-test";
import { afterEach, expect, test, vi } from "vitest";
import { api } from "../convex/_generated/api";
import type { Doc, Id } from "../convex/_generated/dataModel";
import schema from "../convex/schema";
import { addAgent, addTeammate, callAsAgent, modules, newTeam } from "./setup";

const WALL = 1_790_000_000_000;
afterEach(() => vi.useRealTimers());

async function setup(legacyComparison = false) {
  vi.useFakeTimers({ toFake: ["Date"] });
  vi.setSystemTime(WALL);
  const t = convexTest({ schema, modules, transactionLimits: legacyComparison ? true : { documentsRead: 230, databaseQueries: 230 } });
  const { teamId, admin } = await newTeam(t);
  const adminId = (await admin.as.query(api.members.me, { teamId })).memberId;
  const poll = (after?: string) => admin.as.query(api.runs.changesPage, { teamId, after });
  const insert = (first: number, count: number, role: "both" | "driver" | "alternate" = "alternate", extra: Partial<Doc<"runs">> = {}) =>
    t.run(async (ctx) => {
      const ids: Id<"runs">[] = [];
      for (let i = first; i < first + count; i++) {
        ids.push(await ctx.db.insert("runs", {
          teamId, harness: "shell", state: "done", stateChangedAt: Date.now(),
          ...(role !== "alternate" || i % 3 !== 0 ? { driverId: adminId } : {}),
          ...(role === "both" || (role === "alternate" && i % 3 !== 1) ? { startedBy: adminId } : {}),
          stateCommitTs: ctx.db.vars.commitTs,
          stateCommitTie: `00000000-0000-4000-8000-${i.toString(16).padStart(12, "0")}`,
          ...extra,
        }));
      }
      return ids;
    });
  return { t, teamId, admin, adminId, poll, insert };
}

test.each([500, 501, 502])("drains %i rows with timestamp/commit ties, overlap, and a fixed fence", async (count) => {
  const { poll, insert, t } = await setup();
  await insert(0, 1);
  const baseline = await poll();
  expect(baseline).toMatchObject({ changes: [], more: false });
  const earlier = await insert(1, 1);
  const dense = await insert(2, count);
  let page = await poll(baseline.cursor);
  expect(await poll(baseline.cursor)).toEqual(page);
  const sameTime = await insert(800, 1, "both");
  vi.setSystemTime(WALL - 1000);
  const rollback = await insert(900, 1, "both", { stateChangedAt: WALL - 1000 });
  const superseded = dense[count - 2]!;
  await t.run(async (ctx) => ctx.db.patch(superseded, { stateCommitTs: ctx.db.vars.commitTs, state: "failed" }));
  const seen: Id<"runs">[] = [];
  let pages = 0;
  for (;;) {
    expect(++pages).toBeLessThanOrEqual(11);
    expect(page.changes.length).toBeLessThanOrEqual(50);
    seen.push(...page.changes.map((row) => row.runId));
    if (!page.more) break;
    const previous = page.cursor;
    page = await poll(previous);
    expect(page.cursor).not.toBe(previous);
  }
  expect(pages).toBe(Math.ceil(count / 50));
  expect(seen).toEqual([...earlier, ...dense.filter((id) => id !== superseded)]);
  const next = await poll(page.cursor);
  expect(next.changes.map((row) => row.runId)).toEqual([...sameTime, ...rollback, superseded]);
  expect(next.changes[1]?.stateChangedAt).toBe(WALL - 1000);
  expect(next.changes[2]?.state).toBe("failed");
  expect(await poll(next.cursor)).toMatchObject({ changes: [], more: false });
});

test("the paged feed drains a single-role batch the numeric feed cannot safely return", async () => {
  const { admin, teamId, poll, insert } = await setup(true);
  const baseline = await poll();
  const ids = await insert(0, 602, "driver");
  await expect(admin.as.query(api.runs.changes, { teamId, after: 0 })).rejects.toThrow(/share one timestamp/);

  let page = await poll(baseline.cursor);
  const seen: Id<"runs">[] = [];
  for (let n = 1; ; n++) {
    expect(n).toBeLessThanOrEqual(13);
    expect(page.changes).toHaveLength(n === 13 ? 2 : 50);
    seen.push(...page.changes.map((change) => change.runId));
    if (!page.more) break;
    page = await poll(page.cursor);
  }
  expect(seen).toEqual(ids);
});

test("a fully hidden page advances without disclosing IDs or run payload, and visibility is checked on resume", async () => {
  const { t, teamId, admin, poll, insert } = await setup();
  const other = await addTeammate(t, teamId, admin, "Other");
  const privateId = await other.as.mutation(api.channels.createPrivate, { teamId, name: "Private" });
  const baseline = await poll();
  const hidden = await insert(0, 51, "both", { directChannelId: privateId, title: "private run" });
  const publicIds = await insert(100, 2, "both");
  const first = await poll(baseline.cursor);
  expect(first).toMatchObject({ changes: [], more: true });
  for (const id of hidden) expect(first.cursor).not.toContain(id);
  // Reassign visibility after page one. Resume respects present access, not a frozen ACL.
  await t.run(async (ctx) => ctx.db.patch(publicIds[0]!, { directChannelId: privateId }));
  const next = await poll(first.cursor);
  expect(next).toMatchObject({ more: false, changes: [{ runId: publicIds[1] }] });
  expect(next.changes).toEqual([{ runId: publicIds[1], state: "done", stateChangedAt: expect.any(Number) }]);
});

test("heavy run documents shorten pages but still drain without a read-limit error", async () => {
  const { poll, insert } = await setup();
  const baseline = await poll();
  // Real database limits enforced by convex-test. Split insert batches to isolate read-side behavior.
  const title = "x".repeat(620_000);
  const ids = [...await insert(0, 6, "both", { title }), ...await insert(6, 6, "both", { title })];
  let page = await poll(baseline.cursor);
  const seen = page.changes.map((row) => row.runId);
  expect(page.more).toBe(true);
  expect(seen.length).toBeGreaterThan(0);
  for (let i = 0; page.more; i++) {
    expect(i).toBeLessThan(12);
    page = await poll(page.cursor);
    seen.push(...page.changes.map((row) => row.runId));
  }
  expect(seen).toEqual(ids);
});

test("checkpoints are caller and credential scoped, reject malformed input, and expire explicitly", async () => {
  const { t, teamId, admin, poll } = await setup();
  const other = await addTeammate(t, teamId, admin, "Other");
  const { cursor } = await poll();
  await expect(other.as.query(api.runs.changesPage, { teamId, after: cursor })).rejects.toThrow(/this caller/);
  await expect(poll("1")).rejects.toThrow(/checkpoint/);
  await expect(poll(cursor + "999999999999999999999999")).rejects.toThrow(/checkpoint/);
  const { key } = await addAgent(t, teamId, admin, "WatchBot", ["room.read"]);
  expect(await callAsAgent(t, key, "runs.changesPage", { after: cursor })).toMatchObject({ status: 400, ok: false });
  const baseline = await callAsAgent(t, key, "runs.changesPage", {});
  expect(baseline).toMatchObject({ status: 200, ok: true, result: { cursor: expect.any(String), changes: [], more: false } });
  expect(await callAsAgent(t, key, "runs.changesPage", { after: baseline.result.cursor })).toMatchObject({ status: 200, ok: true });
  vi.setSystemTime(WALL + 8 * 24 * 60 * 60_000);
  await t.run(async (ctx) => ctx.db.patch(teamId, { name: "After expiration" }));
  await expect(poll(cursor)).rejects.toThrow(/expired/);
});
