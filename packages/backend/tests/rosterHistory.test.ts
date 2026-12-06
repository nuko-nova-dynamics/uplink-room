import { convexTest } from "convex-test";
import { expect, test } from "vitest";
import { api } from "../convex/_generated/api";
import schema from "../convex/schema";
import { addTeammate, modules, newRoom, newTeam } from "./setup";

test("team roster reads active runs even when finished history exceeds the read budget", async () => {
  const t = convexTest({ schema, modules, transactionLimits: { documentsRead: 60 } });
  const { teamId, admin } = await newTeam(t);
  const driverId = (await admin.as.query(api.teams.members, { teamId }))[0]!.memberId;
  await t.run(async (ctx) => {
    const ended = ["done", "stopped", "failed"] as const;
    for (let i = 0; i < 120; i++) {
      await ctx.db.insert("runs", {
        teamId, harness: "archived", state: ended[i % ended.length]!, stateChangedAt: i,
      });
    }
    // Finished T3 turns may still take messages, but they are not active on the roster.
    await ctx.db.insert("runs", {
      teamId, harness: "old-thread", state: "done", stateChangedAt: 120,
      driverId, threadRef: "fixture-thread", threadOpen: true,
    });
    await ctx.db.insert("runs", {
      teamId, harness: "codex", state: "working", stateChangedAt: 121, title: "Active work",
    });
  });

  expect(await admin.as.query(api.teams.roster, { teamId })).toEqual([
    { kind: "harness", name: "codex", state: "working", runs: 1, joined: 0, line: "Active work" },
  ]);
});

test("team roster keeps harness order, priority ties, joined counts, and closed-run visibility", async () => {
  const t = newRoom();
  const { teamId, admin } = await newTeam(t);
  const teammate = await addTeammate(t, teamId, admin, "Ana");
  const adminId = (await admin.as.query(api.teams.members, { teamId })).find((m) => m.name === admin.name)!.memberId;
  const { teamId: otherTeamId } = await newTeam(t, "Morgan");

  await t.run(async (ctx) => {
    const signInId = await ctx.db.insert("cliSignIns", {
      personId: admin.personId, hash: "fixture", prefix: "fixture", name: "fixture", createdAt: 1, expiresAt: 2,
    });
    const joinedSessionId = await ctx.db.insert("joinedSessions", {
      teamId, personId: admin.personId, signInId, hash: "joined-fixture", prefix: "fixture",
      harness: "claude-code", sessionRef: "fixture", createdAt: 1, lastSeenAt: 1,
    });
    const joinedRun = await ctx.db.insert("runs", {
      teamId, harness: "claude-code", state: "unknown", stateChangedAt: 7,
      title: "Joined from a terminal", driverId: adminId, joinedSessionId,
    });
    await ctx.db.patch(joinedSessionId, { runId: joinedRun });
    await ctx.db.insert("runs", {
      teamId, harness: "codex", state: "working", stateChangedAt: 6, title: "First work",
    });
    await ctx.db.insert("runs", {
      teamId, harness: "codex", state: "working", stateChangedAt: 5, title: "Second work",
    });
    await ctx.db.insert("runs", {
      teamId, harness: "claude-code", state: "waiting", stateChangedAt: 4, title: "Most urgent",
    });
    await ctx.db.insert("runs", {
      teamId, harness: "owner-only", state: "waiting", stateChangedAt: 3,
      title: "Private to its driver", driverId: adminId, closed: true,
    });
    await ctx.db.insert("runs", {
      teamId, harness: "gemini", state: "unknown", stateChangedAt: 2, title: "Still counted",
    });
    await ctx.db.insert("runs", {
      teamId: otherTeamId, harness: "other-team", state: "waiting", stateChangedAt: 1, title: "Other team",
    });
  });

  const claude = { kind: "harness", name: "claude-code", state: "waiting", runs: 2, joined: 1, line: "Most urgent" };
  const codex = { kind: "harness", name: "codex", state: "working", runs: 2, joined: 0, line: "First work" };
  const gemini = { kind: "harness", name: "gemini", state: "unknown", runs: 1, joined: 0, line: "Still counted" };
  const closed = { kind: "harness", name: "owner-only", state: "waiting", runs: 1, joined: 0, line: "Private to its driver" };
  expect(await teammate.as.query(api.teams.roster, { teamId })).toEqual([claude, codex, gemini]);
  expect(await admin.as.query(api.teams.roster, { teamId })).toEqual([claude, codex, closed, gemini]);
});
