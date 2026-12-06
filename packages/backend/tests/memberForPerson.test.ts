import { convexTest } from "convex-test";
import { expect, test } from "vitest";
import { api } from "../convex/_generated/api";
import schema from "../convex/schema";
import { modules } from "./setup";

test("a signed-in team lookup reads only the person, their first active membership, and the team", async () => {
  const t = convexTest({ schema, modules, transactionLimits: { documentsRead: 3 } });
  const subject = "member-lookup";
  const { teamId, first, second } = await t.run(async (ctx) => {
    const personId = await ctx.db.insert("people", { subject, name: "Member" });
    const teamId = await ctx.db.insert("teams", { name: "Target", createdAt: 0 });
    const member = { kind: "person" as const, personId, role: "member" as const, name: "Member" };
    const otherPerson = await ctx.db.insert("people", { subject: "different-member", name: "Other" });
    await ctx.db.insert("members", { ...member, teamId, personId: otherPerson, role: "admin" });
    // Interleave active memberships in other teams with prior memberships in this one.
    for (let i = 0; i < 128; i++) {
      const otherTeam = await ctx.db.insert("teams", { name: `Other ${i}`, createdAt: i });
      await ctx.db.insert("members", { ...member, teamId: otherTeam });
      await ctx.db.insert("members", { ...member, teamId, removedAt: i });
    }
    // Preserve the old lookup's earliest-active behavior even for duplicate legacy rows.
    const first = await ctx.db.insert("members", { ...member, teamId });
    const second = await ctx.db.insert("members", { ...member, teamId, role: "admin" });
    return { teamId, first, second };
  });
  const signedIn = t.withIdentity({ subject });
  const lookup = () => signedIn.query(api.members.me, { teamId });
  expect(await lookup()).toMatchObject({ memberId: first, role: "member" });
  await t.run((ctx) => ctx.db.patch(first, { removedAt: 0 }));
  expect(await lookup()).toMatchObject({ memberId: second, role: "admin" });
  await t.run((ctx) => ctx.db.patch(second, { removedAt: 0 }));
  await expect(lookup()).rejects.toThrow("You are not a member of this team.");
});
