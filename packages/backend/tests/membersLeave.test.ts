import { expect, test } from "vitest";
import { api } from "../convex/_generated/api";
import { LAST_ADMIN } from "../convex/members";
import { addAgent, addTeammate, callAsAgent, newRoom, newTeam } from "./setup";

/** members.leave: a person leaves a team themselves, as the desktop app's Settings, Account offers. */

test("a member leaves the team themselves, and the agents they added stop with them", async () => {
  const t = newRoom();
  const { teamId, admin } = await newTeam(t);
  const ana = await addTeammate(t, teamId, admin, "Ana");
  const { key } = await addAgent(t, teamId, ana, "Ana's helper", ["room.read"]);
  expect(await callAsAgent(t, key, "members.me", {})).toMatchObject({ ok: true });

  await ana.as.mutation(api.members.leave, { teamId });

  const left = await admin.as.query(api.teams.members, { teamId });
  expect(left.map((m) => m.name)).not.toContain("Ana");
  expect(await callAsAgent(t, key, "members.me", {})).toMatchObject({ ok: false });
  await expect(ana.as.query(api.members.me, { teamId })).rejects.toThrow(/not a member/);
  expect((await ana.as.query(api.people.me, {})).teams).toEqual([]);
});

test("the team's only admin is told to make someone else an admin first, and stays", async () => {
  const t = newRoom();
  const { teamId, admin } = await newTeam(t);
  const ana = await addTeammate(t, teamId, admin, "Ana");

  await expect(admin.as.mutation(api.members.leave, { teamId })).rejects.toThrow(LAST_ADMIN);
  expect((await admin.as.query(api.members.me, { teamId })).role).toBe("admin");

  // With a second admin, the first may go.
  await admin.as.mutation(api.members.setRole, { teamId, memberId: ana.memberId, role: "admin" });
  await admin.as.mutation(api.members.leave, { teamId });
  expect((await ana.as.query(api.teams.members, { teamId })).map((m) => m.name)).toEqual(["Ana"]);
});

test("a team's only person, its admin, can't leave it empty", async () => {
  const t = newRoom();
  const { teamId, admin } = await newTeam(t);

  await expect(admin.as.mutation(api.members.leave, { teamId })).rejects.toThrow(LAST_ADMIN);
});

test("an agent can't leave; the person who added it removes it", async () => {
  const t = newRoom();
  const { teamId, admin } = await newTeam(t);
  const { key } = await addAgent(t, teamId, admin, "Helper", ["messages.post", "room.read"]);

  const answer = await callAsAgent(t, key, "members.leave", {});

  expect(answer).toMatchObject({ ok: false, error: { code: "forbidden" } });
  expect((await admin.as.query(api.teams.members, { teamId })).map((m) => m.name)).toContain("Helper");
});
