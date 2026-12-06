import { expect, test } from "vitest";
import { api } from "../convex/_generated/api";
import { addTeammate, newRoom, newTeam } from "./setup";

test("a target's activity outlives unrelated team activity and stays scoped to its team", async () => {
  const t = newRoom();
  const { teamId, admin } = await newTeam(t);
  const { teamId: otherTeamId, admin: otherAdmin } = await newTeam(t, "Morgan");
  const actorId = (await admin.as.query(api.teams.members, { teamId }))[0]!.memberId;
  const otherActorId = (await otherAdmin.as.query(api.teams.members, { teamId: otherTeamId }))[0]!.memberId;
  const target = "quiet-task";

  await t.run(async (ctx) => {
    // Results follow the order entries were written, not their supplied timestamps.
    await ctx.db.insert("audit", { teamId, actorId, action: "task.created", target, at: 2 });
    await ctx.db.insert("audit", { teamId, actorId, action: "task.assigned", target, at: 1 });
    for (let i = 0; i < 1001; i++) {
      await ctx.db.insert("audit", { teamId, actorId, action: "task.assigned", target: "busy-task", at: i + 3 });
    }
    await ctx.db.insert("audit", { teamId: otherTeamId, actorId: otherActorId, action: "task.assigned", target, at: 1004 });
  });

  const history = await admin.as.query(api.activity.list, { teamId, target });
  expect(history.map((entry) => [entry.action, entry.at])).toEqual([["task.assigned", 1], ["task.created", 2]]);
  const latest = await admin.as.query(api.activity.list, { teamId, target, limit: 1 });
  expect(latest.map((entry) => entry.at)).toEqual([1]);
  const untargeted = await admin.as.query(api.activity.list, { teamId, limit: 1 });
  expect(untargeted.map((entry) => [entry.target, entry.at])).toEqual([["busy-task", 1003]]);
});

test("targeted activity skips private rows invisible to the viewer before applying the result limit", async () => {
  const t = newRoom();
  const { teamId, admin } = await newTeam(t);
  const ana = await addTeammate(t, teamId, admin, "Ana");
  const ben = await addTeammate(t, teamId, admin, "Ben");
  const channelId = await ana.as.mutation(api.channels.createPrivate, { teamId, name: "Launch", memberIds: [ben.memberId] });
  const target = "shared-task";
  await t.run(async (ctx) => {
    await ctx.db.insert("audit", { teamId, actorId: ana.memberId, action: "task.created", target, at: 1 });
    await ctx.db.insert("audit", { teamId, actorId: ana.memberId, action: "task.assigned", target, at: 2, channelId });
  });

  const args = { teamId, target, limit: 1 };
  expect((await admin.as.query(api.activity.list, args)).map((entry) => entry.at)).toEqual([1]);
  expect((await ana.as.query(api.activity.list, args)).map((entry) => entry.at)).toEqual([2]);
});
