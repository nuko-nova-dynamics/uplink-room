import { defineSchema, defineTable } from "convex/server";
import { v } from "convex/values";
import { defineTestApp } from "convex-test";
import { afterEach, expect, test, vi } from "vitest";

// Kernel proof only: validates precise ordering and paging in convex-test, not the Room API,
// current run visibility, deployed performance, or a production feed schema.
const WALL = 1_760_000_000_000;
const PAGE = 50;
function resolved(value: unknown): bigint {
  if (typeof value !== "bigint") throw new Error("Expected a resolved commit timestamp.");
  return value;
}

const app = defineTestApp({
  schema: defineSchema({
    heads: defineTable({ commit: v.commitTs(), tie: v.number(), stateChangedAt: v.number() })
      .index("by_commit_tie", ["commit", "tie"]),
  }),
});
const { api, createTest } = app.defineModules({
  feed: {
    write: app.mutation({
      args: { first: v.number(), count: v.number(), stateChangedAt: v.number() },
      returns: v.commitTs(),
      handler: async (ctx, { first, count, stateChangedAt }) => {
        for (let i = 0; i < count; i++) {
          await ctx.db.insert("heads", { commit: ctx.db.vars.commitTs, tie: first + i, stateChangedAt });
        }
        return ctx.db.vars.commitTs;
      },
    }),
    supersede: app.mutation({
      args: { commit: v.string(), tie: v.number() },
      returns: v.commitTs(),
      handler: async (ctx, { commit, tie }) => {
        const head = await ctx.db.query("heads")
          .withIndex("by_commit_tie", (q) => q.eq("commit", BigInt(commit)).eq("tie", tie)).unique();
        if (!head) throw new Error("Expected the run head to exist.");
        await ctx.db.patch(head._id, { commit: ctx.db.vars.commitTs });
        return ctx.db.vars.commitTs;
      },
    }),
    scan: app.query({
      args: { after: v.string(), tie: v.optional(v.number()), upper: v.optional(v.string()) },
      returns: v.object({
        upper: v.string(), more: v.boolean(),
        rows: v.array(v.object({ commit: v.string(), tie: v.number(), stateChangedAt: v.number() })),
      }),
      handler: async (ctx, args) => {
        const lower = BigInt(args.after);
        const upper = args.upper === undefined ? ctx.meta.getSnapshotTs() : BigInt(args.upper);
        const tie = args.tie;
        const tied = tie === undefined || lower > upper ? [] : await ctx.db.query("heads")
          .withIndex("by_commit_tie", (q) => q.eq("commit", lower).gt("tie", tie)).take(PAGE + 1);
        const later = lower >= upper || tied.length >= PAGE + 1 ? [] : await ctx.db.query("heads")
          .withIndex("by_commit_tie", (q) => q.gt("commit", lower).lte("commit", upper)).take(PAGE + 1 - tied.length);
        const rows = [...tied, ...later];
        return {
          upper: upper.toString(), more: rows.length > PAGE,
          rows: rows.slice(0, PAGE).map((r) => ({ commit: resolved(r.commit).toString(), tie: r.tie, stateChangedAt: r.stateChangedAt })),
        };
      },
    }),
  },
});

afterEach(() => vi.useRealTimers());

test.each([false, true])("bounded commit paging preserves exact ties (supersede unread head: %s)", async (supersede) => {
  vi.useFakeTimers({ toFake: ["Date"] });
  vi.setSystemTime(WALL);
  const t = createTest({ transactionLimits: { documentsRead: PAGE + 1 } });
  const baseline = await t.query(api.feed.scan, { after: "0" });
  expect(baseline.rows).toEqual([]);
  const bulk = resolved(await t.mutation(api.feed.write, { first: 0, count: 502, stateChangedAt: WALL }));
  let page = await t.query(api.feed.scan, { after: baseline.upper });
  const upper = page.upper;
  expect(upper).toBe(bulk.toString());
  const later = resolved(await t.mutation(api.feed.write, { first: 700, count: 1, stateChangedAt: WALL }));
  vi.setSystemTime(WALL - 5000);
  const rollback = resolved(await t.mutation(api.feed.write, { first: 900, count: 1, stateChangedAt: WALL - 5000 }));
  expect(bulk < later && later < rollback).toBe(true);
  expect(Number(bulk)).toBe(Number(later)); // A JS number would collapse nanosecond commits.
  const moved = supersede ? resolved(await t.mutation(api.feed.supersede, { commit: upper, tie: 500 })) : null;

  const consumed: number[] = [];
  for (let index = 0; index < 11; index++) {
    expect(page.upper).toBe(upper);
    expect(page.rows.length).toBe(index < 10 ? PAGE : supersede ? 1 : 2);
    for (const row of page.rows) {
      expect(row.commit).toBe(upper);
      expect(row.stateChangedAt).toBe(WALL);
      consumed.push(row.tie);
    }
    expect(page.more).toBe(index < 10);
    if (!page.more) break;
    const last = page.rows.at(-1)!;
    page = await t.query(api.feed.scan, { after: last.commit, tie: last.tie, upper });
  }
  expect(consumed).toEqual(Array.from({ length: 502 }, (_, i) => i).filter((i) => !supersede || i !== 500));

  const next = await t.query(api.feed.scan, { after: upper });
  expect(next.rows).toEqual([
    { commit: later.toString(), tie: 700, stateChangedAt: WALL },
    { commit: rollback.toString(), tie: 900, stateChangedAt: WALL - 5000 },
    ...(moved === null ? [] : [{ commit: moved.toString(), tie: 500, stateChangedAt: WALL }]),
  ]);
  expect(await t.query(api.feed.scan, { after: next.upper })).toEqual({ upper: next.upper, more: false, rows: [] });
});
