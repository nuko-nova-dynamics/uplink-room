import { convexTest } from "convex-test";
import { expect, test } from "vitest";
import { api } from "../convex/_generated/api";
import schema from "../convex/schema";
import { addAgent, modules, newTeam } from "./setup";

test("a given run shows its latest delivery without reading its history", async () => {
  // Includes room access, agent metadata and run hydration, but not 100 old deliveries.
  const t = convexTest({ schema, modules, transactionLimits: { documentsRead: 40 } });
  const { teamId, admin } = await newTeam(t);
  const { agentId } = await addAgent(t, teamId, admin, "Bot", ["room.read"]);
  const start = () => admin.as.mutation(api.runs.start, { teamId, via: "agent", agentId, prompt: "Check the build" });
  const { runId } = await start();
  const other = await start();
  const read = () => admin.as.query(api.runs.get, { teamId, runId });

  expect((await read()).given?.delivery).toEqual({ status: "waiting" });
  await t.run(async (ctx) => {
    const first = (await ctx.db.query("agentDeliveries").withIndex("by_run", (q) => q.eq("runId", runId)).unique())!;
    const row = {
      teamId, runId, memberId: first.memberId, agentId, via: "webhook" as const,
      senderId: first.senderId, accountableId: first.accountableId,
    };
    // The existing by_run index uses creation order, not the timestamp supplied by a sender.
    for (let i = 0; i < 100; i++) {
      await ctx.db.insert("agentDeliveries", { ...row, status: "sent", at: i + 1 });
    }
    await ctx.db.insert("agentDeliveries", { ...row, status: "failed", reason: "delivery timed out", at: 0 });
    await ctx.db.insert("agentDeliveries", { ...row, runId: other.runId, status: "sent", at: 999 });
  });
  expect((await read()).given?.delivery).toEqual({ status: "failed", reason: "delivery timed out" });
});
