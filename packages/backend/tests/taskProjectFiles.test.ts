import { expect, test } from "vitest";
import { api } from "../convex/_generated/api";
import { addAgent, addTeammate, callAsAgent, newRoom, newTeam } from "./setup";

async function setup() {
  const t = newRoom();
  const { admin, teamId } = await newTeam(t);
  const projectId = await admin.as.mutation(api.projects.create, {
    teamId,
    name: "Release",
    repos: [],
  });
  const other = await admin.as.mutation(api.projects.create, { teamId, name: "Ops", repos: [] });
  const file = (name: string, project = projectId) =>
    admin.as.mutation(api.files.save, { teamId, projectId: project, name, content: "brief" });
  return { t, admin, teamId, projectId, other, file };
}

test("task detail links same-project files by ID, never copies bytes or adds file data to the board", async () => {
  const { t, admin, teamId, projectId, file } = await setup();
  const brief = await file("Brief.md");
  const taskId = await admin.as.mutation(api.tasks.create, {
    teamId,
    projectId,
    title: "Review",
    projectFileIds: [brief, brief],
  });
  const { key } = await addAgent(t, teamId, admin, "Reviewer", ["room.read"]);
  const result = await callAsAgent(t, key, "tasks.get", { taskId });
  expect(result.result.projectFiles).toEqual([
    { fileId: brief, name: "Brief.md", format: "markdown", size: 5 },
  ]);
  expect((await callAsAgent(t, key, "files.get", { fileId: brief })).result.content).toBe("brief");
  expect((await admin.as.query(api.tasks.board, { teamId }))[0]).not.toHaveProperty("projectFiles");
  expect(
    await admin.as.mutation(api.tasks.update, { teamId, taskId, removeProjectFileIds: [brief] }),
  ).toBeNull();
  expect(await admin.as.query(api.tasks.get, { teamId, taskId })).not.toHaveProperty(
    "projectFiles",
  );
  expect(await admin.as.query(api.files.get, { teamId, fileId: brief })).toMatchObject({
    content: "brief",
  });
});

test("concurrent link edits compose; old project files cannot follow a move, deleted files disappear", async () => {
  const { admin, teamId, projectId, other, file } = await setup();
  const a = await file("a.md"),
    b = await file("b.md"),
    c = await file("c.md", other);
  const taskId = await admin.as.mutation(api.tasks.create, { teamId, projectId, title: "Plan" });
  for (const id of [a, b])
    await admin.as.mutation(api.tasks.update, { teamId, taskId, addProjectFileIds: [id] });
  await expect(
    admin.as.mutation(api.tasks.update, { teamId, taskId, projectId: other }),
  ).rejects.toThrow(/Remove linked/);
  await expect(
    admin.as.mutation(api.tasks.update, { teamId, taskId, addProjectFileIds: [c] }),
  ).rejects.toThrow(/this task's project/);
  const props = { teamId, taskId };
  expect((await admin.as.query(api.tasks.get, props)).projectFiles?.map((f) => f.fileId)).toEqual([
    a,
    b,
  ]);
  await admin.as.mutation(api.files.delete, { teamId, fileId: a });
  expect((await admin.as.query(api.tasks.get, props)).projectFiles?.map((f) => f.fileId)).toEqual([
    b,
  ]);
  await admin.as.mutation(api.tasks.update, {
    ...props,
    projectId: other,
    removeProjectFileIds: [b],
    addProjectFileIds: [c],
  });
  expect((await admin.as.query(api.tasks.get, props)).projectFiles?.map((f) => f.fileId)).toEqual([
    c,
  ]);
});

test("task from a private channel shows project-file links only to channel members, not on its redacted card", async () => {
  const { t, admin, teamId, projectId, file } = await setup();
  const ben = await addTeammate(t, teamId, admin, "Ben");
  const cy = await addTeammate(t, teamId, admin, "Cy");
  const directChannelId = await admin.as.mutation(api.channels.createPrivate, {
    teamId,
    name: "planning",
    memberIds: [ben.memberId],
  });
  const brief = await file("Brief.md");
  const taskId = await admin.as.mutation(api.tasks.create, {
    teamId,
    projectId,
    title: "Plan",
    projectFileIds: [brief],
  });
  await t.run((ctx) => ctx.db.patch(taskId, { directChannelId }));
  expect(await ben.as.query(api.tasks.get, { teamId, taskId })).toMatchObject({
    projectFiles: [{ fileId: brief }],
  });
  const hidden = await cy.as.query(api.tasks.get, { teamId, taskId });
  expect(hidden.private).toBe(true);
  expect(hidden).not.toHaveProperty("projectFiles");
});

test("name choices are bounded and searchable; the ten-link maximum is atomic", async () => {
  const { admin, teamId, projectId, file } = await setup();
  const ids = [];
  for (let i = 0; i < 12; i++) ids.push(await file(`Brief-${String(i).padStart(2, "0")}.md`));
  const choose = (prefix: string) =>
    admin.as.query(api.tasks.projectFileChoices, { teamId, projectId, prefix });
  expect(await choose("Brief-11")).toEqual({
    more: false,
    files: [{ fileId: ids[11], size: 5, name: "Brief-11.md" }],
  });
  const first = await choose("");
  expect(first.files).toHaveLength(10);
  expect(first.more).toBe(true);
  await expect(
    admin.as.mutation(api.tasks.create, {
      teamId,
      projectId,
      title: "Too many",
      projectFileIds: ids,
    }),
  ).rejects.toThrow(/at most 10/);
  expect(await admin.as.query(api.tasks.board, { teamId, projectId })).toHaveLength(0);
});

test("project-channel scope applies to the source as well as the destination task", async () => {
  const { t, admin, teamId, projectId, other, file } = await setup();
  const otherFile = await file("Other.md", other);
  const linked = await file("OK.md");
  const { agentId, key } = await addAgent(t, teamId, admin, "Writer", ["room.read", "work.manage"]);
  const keyId = (await admin.as.query(api.agents.keys, { teamId, agentId }))[0]!.keyId;
  const channel = (await admin.as.query(api.projects.list, { teamId })).find(
    (p) => p.projectId === projectId,
  )!.channelId;
  await admin.as.mutation(api.agents.setKeyChannels, { teamId, keyId, channelIds: [channel] });
  const made = await callAsAgent(t, key, "tasks.create", {
    projectId,
    title: "Review",
    projectFileIds: [linked],
  });
  expect(made.ok).toBe(true);
  expect(
    (
      await callAsAgent(t, key, "tasks.update", {
        taskId: made.result,
        addProjectFileIds: [otherFile],
      })
    ).error?.code,
  ).toBe("not_found");
  expect(
    (await callAsAgent(t, key, "tasks.get", { taskId: made.result })).result.projectFiles.map(
      (f: { fileId: string }) => f.fileId,
    ),
  ).toEqual([linked]);
});
