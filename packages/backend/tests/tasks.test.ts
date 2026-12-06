import { convexTest } from "convex-test";
import { expect, test } from "vitest";
import { api } from "../convex/_generated/api";
import schema from "../convex/schema";
import { addAgent, addTeammate, callAsAgent, modules, newRoom, newTeam } from "./setup";

test("a task can be written down before its first run, owned by whoever created it", async () => {
  const t = newRoom();
  const { teamId, admin } = await newTeam(t);
  const projectId = await admin.as.mutation(api.projects.create, { teamId, name: "Billing", repos: [] });

  const taskId = await admin.as.mutation(api.tasks.create, { teamId, projectId, title: "Fix invoice totals" });

  const board = await admin.as.query(api.tasks.board, { teamId, projectId });
  expect(board).toMatchObject([
    { taskId, title: "Fix invoice totals", state: "not_started", column: "not_started", owner: { name: "Julio" }, runs: [] },
  ]);
});

test("a task can't be given an agent as owner", async () => {
  const t = newRoom();
  const { teamId, admin } = await newTeam(t);
  const { agentId } = await addAgent(t, teamId, admin, "Hermes");
  const members = await admin.as.query(api.teams.members, { teamId });
  const hermes = members.find((m) => m.name === "Hermes")!;

  await expect(
    admin.as.mutation(api.tasks.create, { teamId, title: "Plan Q1", ownerId: hermes.memberId }),
  ).rejects.toThrow(/owner must be a person/i);
  expect(agentId).toBeDefined();
});

test("a task an agent creates is owned by the person accountable for the agent", async () => {
  const t = newRoom();
  const { teamId, admin } = await newTeam(t);
  const { key } = await addAgent(t, teamId, admin, "Chief of staff", ["room.read", "work.manage"]);

  const created = await callAsAgent(t, key, "tasks.create", { title: "Triage inbox" });
  expect(created.ok).toBe(true);

  const [task] = await admin.as.query(api.tasks.board, { teamId });
  expect(task).toMatchObject({ title: "Triage inbox", owner: { name: "Julio", kind: "person" } });
});

test("mine lists the caller’s owned tasks in board order, not what they created for others", async () => {
  const t = newRoom();
  const { teamId, admin } = await newTeam(t);
  const axel = await addTeammate(t, teamId, admin, "Axel");
  const projectId = await admin.as.mutation(api.projects.create, { teamId, name: "Billing", repos: [] });
  const first = await admin.as.mutation(api.tasks.create, { teamId, projectId, title: "First" });
  const axels = await admin.as.mutation(api.tasks.create, { teamId, projectId, title: "For Axel", ownerId: axel.memberId });
  const last = await admin.as.mutation(api.tasks.create, { teamId, title: "Last" });
  await t.run(async (ctx) => ctx.db.patch(last, { closedAt: Date.now() }));

  const ids = (rows: { taskId: string }[]) => rows.map((row) => row.taskId);
  expect(ids(await admin.as.query(api.tasks.board, { teamId, mine: true }))).toEqual([first]);
  expect(ids(await admin.as.query(api.tasks.board, { teamId, mine: true, includeClosed: true }))).toEqual([first, last]);
  expect(ids(await admin.as.query(api.tasks.board, { teamId, mine: false }))).toEqual([first, axels]);
  expect(ids(await axel.as.query(api.tasks.board, { teamId, projectId, mine: true }))).toEqual([axels]);
});

test("mine through the Room API uses the agent’s accountable owner and still respects its channel scope", async () => {
  const t = newRoom();
  const { teamId, admin } = await newTeam(t);
  const axel = await addTeammate(t, teamId, admin, "Axel");
  const projectId = await admin.as.mutation(api.projects.create, { teamId, name: "Billing", repos: [] });
  const project = (await admin.as.query(api.projects.list, { teamId })).find((row) => row.projectId === projectId)!;
  const visible = await admin.as.mutation(api.tasks.create, { teamId, projectId, title: "Review invoices" });
  const axels = await admin.as.mutation(api.tasks.create, { teamId, projectId, title: "Axel’s invoices", ownerId: axel.memberId });
  const otherProjectId = await admin.as.mutation(api.projects.create, { teamId, name: "Payroll", repos: [] });
  await admin.as.mutation(api.tasks.create, { teamId, projectId: otherProjectId, title: "Process payroll" });
  await admin.as.mutation(api.tasks.create, { teamId, title: "Plan offsite" });

  const { agentId, key } = await addAgent(t, teamId, admin, "Reader", ["room.read"]);
  const keyId = (await admin.as.query(api.agents.keys, { teamId, agentId }))[0]!.keyId;
  await admin.as.mutation(api.agents.setKeyChannels, { teamId, keyId, channelIds: [project.channelId] });
  const board = await callAsAgent(t, key, "tasks.board", { mine: true });
  expect(board.ok).toBe(true);
  expect(board.result.map((row: { taskId: string }) => row.taskId)).toEqual([visible]);
  expect((await callAsAgent(t, key, "tasks.board", { mine: true, projectId: otherProjectId })).result).toEqual([]);

  const open = await callAsAgent(t, key, "tasks.board");
  expect(open.ok).toBe(true);
  expect(open.result.map((row: { taskId: string }) => row.taskId)).toEqual([visible, axels]);
  expect(await callAsAgent(t, key, "tasks.board", { projectId: otherProjectId })).toMatchObject({ ok: true, result: [] });
});

test("pages preserve oldest-first board order, closed state, and private-card redaction", async () => {
  const t = newRoom();
  const { teamId, admin } = await newTeam(t);
  const axel = await addTeammate(t, teamId, admin, "Axel");
  const projectId = await admin.as.mutation(api.projects.create, { teamId, name: "Billing", repos: [] });
  const first = await admin.as.mutation(api.tasks.create, { teamId, projectId, title: "First" });
  const privateChannel = await axel.as.mutation(api.channels.createPrivate, { teamId, name: "Axel private" });
  const hidden = await axel.as.mutation(api.tasks.create, { teamId, projectId, title: "Private topic", description: "Private notes" });
  await t.run(async (ctx) => ctx.db.patch(hidden, { directChannelId: privateChannel }));
  const closed = await admin.as.mutation(api.tasks.create, { teamId, projectId, title: "Closed" });
  await t.run(async (ctx) => ctx.db.patch(closed, { closedAt: Date.now() }));

  const filters = { teamId, projectId };
  const one = await admin.as.query(api.tasks.boardPage, { ...filters, limit: 1 });
  expect(one.page.map((c) => c.taskId)).toEqual([first]);
  expect(one.isDone).toBe(false);
  const two = await admin.as.query(api.tasks.boardPage, { ...filters, limit: 1, cursor: one.continueCursor });
  expect(two.page).toMatchObject([{ taskId: hidden, title: "A task from a private channel", private: true }]);
  expect(two.page[0]!.description).toBeUndefined();
  expect(two.page[0]!.createdBy).toBeUndefined();
  const legacy = await admin.as.query(api.tasks.board, filters);
  expect([...one.page, ...two.page]).toEqual(legacy);
  const withClosed = await admin.as.query(api.tasks.boardPage, { ...filters, includeClosed: true, mine: true });
  expect(withClosed.page.map((c) => c.taskId)).toEqual([first, closed]);
  expect(withClosed.isDone).toBe(true);
});

test("a channel-scoped key can page only an authorized project's cards", async () => {
  const t = newRoom();
  const { teamId, admin } = await newTeam(t);
  const billing = await admin.as.mutation(api.projects.create, { teamId, name: "Billing", repos: [] });
  const payroll = await admin.as.mutation(api.projects.create, { teamId, name: "Payroll", repos: [] });
  const billingChannel = (await admin.as.query(api.projects.list, { teamId })).find((p) => p.projectId === billing)!.channelId;
  const first = await admin.as.mutation(api.tasks.create, { teamId, projectId: billing, title: "First" });
  await admin.as.mutation(api.tasks.create, { teamId, projectId: payroll, title: "Payroll only" });
  const { agentId, key } = await addAgent(t, teamId, admin, "Reader", ["room.read"]);
  const keyId = (await admin.as.query(api.agents.keys, { teamId, agentId }))[0]!.keyId;
  await admin.as.mutation(api.agents.setKeyChannels, { teamId, keyId, channelIds: [billingChannel] });

  expect(await callAsAgent(t, key, "tasks.boardPage", { mine: true })).toMatchObject({ ok: false, error: { code: "invalid" } });
  expect(await callAsAgent(t, key, "tasks.boardPage", { projectId: payroll, limit: 1 })).toMatchObject({
    ok: true, result: { page: [], isDone: true, continueCursor: "" },
  });
  expect(await callAsAgent(t, key, "tasks.boardPage", { projectId: billing, mine: true })).toMatchObject({
    ok: true, result: { page: [{ taskId: first }], isDone: true },
  });
});

test("fresh team board pages skip completed history and return every open task in order", async () => {
  const t = convexTest({ schema, modules, transactionLimits: { documentsRead: 60 } });
  const { teamId, admin } = await newTeam(t);
  const ownerId = (await admin.as.query(api.teams.members, { teamId }))[0]!.memberId;
  const { first, second } = await t.run(async (ctx) => {
    const task = { teamId, ownerId, createdBy: ownerId };
    for (let i = 0; i < 101; i++) await ctx.db.insert("tasks", { ...task, title: `Closed ${i}`, closedAt: i });
    const first = await ctx.db.insert("tasks", { ...task, title: "First open" });
    await ctx.db.insert("tasks", { ...task, title: "Another closed task", closedAt: 200 });
    const second = await ctx.db.insert("tasks", { ...task, title: "Second open" });
    return { first, second };
  });
  const page = await admin.as.query(api.tasks.boardPage, { teamId, limit: 1 });
  expect(page).toMatchObject({ page: [{ taskId: first }], isDone: false });
  const next = await admin.as.query(api.tasks.boardPage, { teamId, limit: 1, cursor: page.continueCursor });
  expect(next.page.map((card) => card.taskId)).toEqual([second]);
  const projectId = await admin.as.mutation(api.projects.create, { teamId, name: "Project", repos: [] });
  for (const filters of [{ includeClosed: true }, { mine: true }, { projectId }]) {
    await expect(admin.as.query(api.tasks.boardPage, { teamId, cursor: page.continueCursor, ...filters }))
      .rejects.toThrow(/same board filters/i);
  }
  await expect(admin.as.query(api.tasks.boardPage, { teamId, includeClosed: true, limit: 1 })).resolves.toMatchObject({
    page: [{ title: "Closed 0" }],
  });
});

test("a team board cursor issued on the old index resumes without restarting or dropping tasks", async () => {
  const t = newRoom();
  const { teamId, admin } = await newTeam(t);
  const first = await admin.as.mutation(api.tasks.create, { teamId, title: "First" });
  const second = await admin.as.mutation(api.tasks.create, { teamId, title: "Second" });
  const third = await admin.as.mutation(api.tasks.create, { teamId, title: "Third" });
  // The native reactive API still uses the exact index, order and filter and unwrapped cursor
  // that tasks.boardPage used before the team-open index optimization.
  const legacy = await admin.as.query(api.tasks.boardPaged, { teamId, paginationOpts: { numItems: 1, cursor: null } });
  expect(legacy.page.map((card) => card.taskId)).toEqual([first]);
  const next = await admin.as.query(api.tasks.boardPage, { teamId, limit: 1, cursor: legacy.continueCursor });
  expect(next.page.map((card) => card.taskId)).toEqual([second]);
  const last = await admin.as.query(api.tasks.boardPage, { teamId, limit: 1, cursor: next.continueCursor });
  expect(last.page.map((card) => card.taskId)).toEqual([third]);
});

test("sparse open pages resume without rescanning a large closed-task prefix", async () => {
  const t = convexTest({ schema, modules, transactionLimits: { documentsRead: 125 } });
  const { teamId, admin } = await newTeam(t);
  const ownerId = (await admin.as.query(api.teams.members, { teamId }))[0]!.memberId;
  const openTaskId = await t.run(async (ctx) => {
    for (let i = 0; i < 180; i++) {
      await ctx.db.insert("tasks", { teamId, ownerId, createdBy: ownerId, title: `Closed task ${i}`, closedAt: Date.now() });
    }
    return ctx.db.insert("tasks", { teamId, ownerId, createdBy: ownerId, title: "First open task" });
  });
  await expect(admin.as.query(api.tasks.board, { teamId, mine: true })).rejects.toThrow(/too many documents/i);
  const first = await admin.as.query(api.tasks.boardPage, { teamId, mine: true, limit: 25 });
  expect(first).toMatchObject({ page: [], isDone: false });
  const next = await admin.as.query(api.tasks.boardPage, { teamId, mine: true, limit: 25, cursor: first.continueCursor });
  expect(next).toMatchObject({ page: [{ taskId: openTaskId }], isDone: true });
});

test.each(["team", "project"] as const)("the legacy open %s board skips completed cards before reading", async (scope) => {
  const t = convexTest({ schema, modules, transactionLimits: { documentsRead: 60 } });
  const { teamId, admin } = await newTeam(t);
  const other = await newTeam(t, "Other owner");
  const axel = await addTeammate(t, teamId, admin, "Axel");
  const projectId = await admin.as.mutation(api.projects.create, { teamId, name: "Active project", repos: [] });
  const privateChannel = await axel.as.mutation(api.channels.createPrivate, { teamId, name: "Private source" });
  const first = await admin.as.mutation(api.tasks.create, { teamId, projectId, title: "First open" });
  const ownerId = (await admin.as.query(api.teams.members, { teamId })).find((m) => m.name === "Julio")!.memberId;
  await t.run(async (ctx) => {
    for (let i = 0; i < 101; i++) {
      await ctx.db.insert("tasks", { teamId, projectId, ownerId, createdBy: ownerId, title: `Completed ${i}`, closedAt: i });
    }
  });
  const unassigned = await admin.as.mutation(api.tasks.create, { teamId, title: "Open, no project" });
  const hidden = await axel.as.mutation(api.tasks.create, { teamId, projectId, title: "Private task", description: "Private notes" });
  await t.run((ctx) => ctx.db.patch(hidden, { directChannelId: privateChannel }));
  await other.admin.as.mutation(api.tasks.create, { teamId: other.teamId, title: "Other team's open task" });

  const args = scope === "team" ? { teamId } : { teamId, projectId };
  const board = await admin.as.query(api.tasks.board, args);
  expect(board.map((row) => row.taskId)).toEqual(scope === "team" ? [first, unassigned, hidden] : [first, hidden]);
  expect(board.at(-1)).toMatchObject({ taskId: hidden, title: "A task from a private channel", private: true });
  expect(board.at(-1)?.description).toBeUndefined();
  expect(await other.admin.as.query(api.tasks.board, { teamId: other.teamId, projectId })).toEqual([]);
});

test("a project with old completed tasks shows the first active task without paging history", async () => {
  const t = convexTest({ schema, modules, transactionLimits: { documentsRead: 60 } });
  const { teamId, admin } = await newTeam(t);
  const projectId = await admin.as.mutation(api.projects.create, { teamId, name: "Busy project", repos: [] });
  const ownerId = (await admin.as.query(api.teams.members, { teamId }))[0]!.memberId;
  const { active, newestClosed } = await t.run(async (ctx) => {
    for (let i = 0; i < 100; i++) {
      await ctx.db.insert("tasks", { teamId, projectId, ownerId, createdBy: ownerId, title: `Old ${i}`, closedAt: i + 1 });
    }
    const newestClosed = await ctx.db.insert("tasks", { teamId, projectId, ownerId, createdBy: ownerId, title: "Most recently completed", closedAt: 200 });
    const active = await ctx.db.insert("tasks", { teamId, projectId, ownerId, createdBy: ownerId, title: "Start here" });
    return { active, newestClosed };
  });
  const first = await admin.as.query(api.tasks.boardPaged, { teamId, projectId, paginationOpts: { numItems: 25, cursor: null } });
  expect(first).toMatchObject({ page: [{ taskId: active }], isDone: true });
  const history = await admin.as.query(api.tasks.boardPaged, { teamId, projectId, closedOnly: true, paginationOpts: { numItems: 1, cursor: null } });
  expect(history).toMatchObject({ page: [{ taskId: newestClosed }], isDone: false });
});

test("No project pages skip project cards, completed history, and other teams without scanning them", async () => {
  const t = convexTest({ schema, modules, transactionLimits: { documentsRead: 45 } });
  const { teamId, admin } = await newTeam(t);
  const other = await newTeam(t, "Christian");
  const projectIds = await Promise.all(["Billing", "Ops", "Release"].map((name) =>
    admin.as.mutation(api.projects.create, { teamId, name, repos: [] }),
  ));
  const projectId = projectIds[0]!;
  const [owner] = await admin.as.query(api.teams.members, { teamId });
  const [otherOwner] = await other.admin.as.query(api.teams.members, { teamId: other.teamId });
  const task = { teamId, ownerId: owner!.memberId, createdBy: owner!.memberId };
  const otherTask = { teamId: other.teamId, ownerId: otherOwner!.memberId, createdBy: otherOwner!.memberId };
  const ids = await t.run(async (ctx) => {
    for (let i = 0; i < 80; i++) {
      await ctx.db.insert("tasks", { ...task, projectId: projectIds[i % projectIds.length]!, title: `Project ${i}` });
      await ctx.db.insert("tasks", { ...otherTask, title: `A different team's task ${i}` });
      await ctx.db.insert("tasks", { ...otherTask, title: `A different team's completed task ${i}`, closedAt: 1000 + i });
      await ctx.db.insert("tasks", { ...task, title: `Old completed task ${i}`, closedAt: i + 1 });
    }
    await ctx.db.insert("tasks", { ...task, projectId, title: "A project's latest completed task", closedAt: 2000 });
    const first = await ctx.db.insert("tasks", { ...task, title: "First unassigned" });
    const second = await ctx.db.insert("tasks", { ...task, title: "Second unassigned" });
    const lastClosed = await ctx.db.insert("tasks", { ...task, title: "Latest unassigned history", closedAt: 200 });
    const previousClosed = await ctx.db.insert("tasks", { ...task, title: "Previous unassigned history", closedAt: 100 });
    return { first, second, lastClosed, previousClosed };
  });
  const noProject = { teamId, unassigned: true };
  const options = { numItems: 1, cursor: null };
  await expect(admin.as.query(api.tasks.board, { teamId })).rejects.toThrow(/too many documents/i);
  const first = await admin.as.query(api.tasks.boardPaged, { ...noProject, paginationOpts: options });
  expect(first).toMatchObject({ page: [{ taskId: ids.first }], isDone: false });
  const next = await admin.as.query(api.tasks.boardPaged, { ...noProject, paginationOpts: { ...options, cursor: first.continueCursor } });
  expect(next).toMatchObject({ page: [{ taskId: ids.second }], isDone: true });
  const history = await admin.as.query(api.tasks.boardPaged, { ...noProject, closedOnly: true, paginationOpts: options });
  expect(history).toMatchObject({ page: [{ taskId: ids.lastClosed }], isDone: false });
  const older = await admin.as.query(api.tasks.boardPaged, { ...noProject, closedOnly: true, paginationOpts: { ...options, cursor: history.continueCursor } });
  expect(older).toMatchObject({ page: [{ taskId: ids.previousClosed }], isDone: false });
  await expect(other.admin.as.query(api.tasks.boardPaged, { ...noProject, paginationOpts: options })).rejects.toThrow(/not a member of this team/i);
  await expect(admin.as.query(api.tasks.boardPaged, { ...noProject, projectId, paginationOpts: options })).rejects.toThrow(/cannot include a projectId/i);
});

test("sidebar task presence stays bounded and keeps closed history separate", async () => {
  const t = convexTest({ schema, modules, transactionLimits: { documentsRead: 40 } });
  const { teamId, admin } = await newTeam(t);
  const other = await newTeam(t, "Christian");
  await other.admin.as.mutation(api.tasks.create, { teamId: other.teamId, title: "Another team's open task" });
  const presence = () => admin.as.query(api.tasks.boardPresence, { teamId });
  expect(await presence()).toEqual({ hasAny: false, hasOpen: false });
  await expect(other.admin.as.query(api.tasks.boardPresence, { teamId })).rejects.toThrow(/not a member of this team/i);

  const ownerId = (await admin.as.query(api.teams.members, { teamId }))[0]!.memberId;
  await t.run(async (ctx) => {
    for (let i = 0; i < 120; i++) {
      await ctx.db.insert("tasks", { teamId, ownerId, createdBy: ownerId, title: `Closed task ${i}`, closedAt: i + 1 });
    }
  });
  await expect(admin.as.query(api.tasks.board, { teamId, includeClosed: true })).rejects.toThrow(/too many documents/i);
  expect(await presence()).toEqual({ hasAny: true, hasOpen: false });

  const projectId = await admin.as.mutation(api.projects.create, { teamId, name: "Older project", repos: [] });
  const taskId = await admin.as.mutation(api.tasks.create, { teamId, projectId, title: "Open project task" });
  await admin.as.mutation(api.projects.archive, { teamId, projectId });
  expect(await presence()).toEqual({ hasAny: true, hasOpen: true });
  await t.run((ctx) => ctx.db.patch(taskId, { closedAt: Date.now() }));
  expect(await presence()).toEqual({ hasAny: true, hasOpen: false });
});

test("open choices match the board's order and private titles without hydrating its runs", async () => {
  const t = convexTest({ schema, modules, transactionLimits: { documentsRead: 45 } });
  const { teamId, admin } = await newTeam(t);
  const axel = await addTeammate(t, teamId, admin, "Axel");
  const other = await newTeam(t, "Christian");
  const projectId = await admin.as.mutation(api.projects.create, { teamId, name: "Archive me", repos: [] });
  const projectTask = await admin.as.mutation(api.tasks.create, { teamId, projectId, title: "Archived project task" });
  await admin.as.mutation(api.projects.archive, { teamId, projectId });
  const directChannelId = await axel.as.mutation(api.channels.createPrivate, { teamId, name: "Test private channel" });
  const hidden = await axel.as.mutation(api.tasks.create, { teamId, title: "Private source title" });
  const open = await admin.as.mutation(api.tasks.create, { teamId, title: "Many runs" });
  const closed = await admin.as.mutation(api.tasks.create, { teamId, title: "Closed" });
  await other.admin.as.mutation(api.tasks.create, { teamId: other.teamId, title: "Other team" });
  await t.run(async (ctx) => {
    await ctx.db.patch(hidden, { directChannelId });
    await ctx.db.patch(closed, { closedAt: 1 });
  });

  const choices = () => admin.as.query(api.tasks.openChoices, { teamId });
  const legacy = (await admin.as.query(api.tasks.board, { teamId })).map(({ taskId, projectId, title }) => ({
    taskId,
    ...(projectId === undefined ? {} : { projectId }),
    title,
  }));
  expect(legacy.map((task) => task.taskId)).toEqual([projectTask, hidden, open]);
  expect(legacy[1]?.title).toBe("A task from a private channel");
  expect(await choices()).toEqual(legacy);
  expect(await axel.as.query(api.tasks.openChoices, { teamId })).toEqual([
    legacy[0],
    { taskId: hidden, title: "Private source title" },
    legacy[2],
  ]);
  await expect(other.admin.as.query(api.tasks.openChoices, { teamId })).rejects.toThrow(/not a member of this team/i);

  await t.run(async (ctx) => {
    for (let i = 0; i < 120; i++) {
      await ctx.db.insert("runs", { teamId, taskId: open, harness: "codex", state: "done", stateChangedAt: i });
    }
  });
  // Same four top-level tasks. Hydrating the many nested runs now exceeds the read ceiling.
  await expect(admin.as.query(api.tasks.board, { teamId })).rejects.toThrow(/too many documents/i);
  expect(await choices()).toEqual(legacy);

  const ownerId = (await admin.as.query(api.teams.members, { teamId }))[0]!.memberId;
  await t.run(async (ctx) => {
    for (let i = 0; i < 120; i++) {
      await ctx.db.insert("tasks", { teamId, ownerId, createdBy: ownerId, title: `History ${i}`, closedAt: i + 2 });
    }
  });
  expect(await choices()).toEqual(legacy);
});

test("open choices are not limited to a page of tasks", async () => {
  const t = newRoom();
  const { teamId, admin } = await newTeam(t);
  const ownerId = (await admin.as.query(api.teams.members, { teamId }))[0]!.memberId;
  const ids = await t.run(async (ctx) => {
    const ids = [];
    for (let i = 0; i < 65; i++) {
      ids.push(await ctx.db.insert("tasks", { teamId, ownerId, createdBy: ownerId, title: `Choice ${i}` }));
    }
    return ids;
  });
  const choices = await admin.as.query(api.tasks.openChoices, { teamId });
  expect(choices.map(({ taskId }) => taskId)).toEqual(ids);
});

test("mention choices preserve open task order, private labels and run labels without run data", async () => {
  const t = newRoom();
  const { teamId, admin } = await newTeam(t);
  const axel = await addTeammate(t, teamId, admin, "Axel");
  const other = await newTeam(t, "Christian");
  const { agentId } = await addAgent(t, teamId, admin, "Fixture agent");
  const [owner] = await admin.as.query(api.teams.members, { teamId });
  const projectId = await admin.as.mutation(api.projects.create, { teamId, name: "Fixture project", repos: [] });
  const first = await admin.as.mutation(api.tasks.create, { teamId, projectId, title: "First" });
  const directChannelId = await axel.as.mutation(api.channels.createPrivate, { teamId, name: "Fixture private" });
  const hidden = await axel.as.mutation(api.tasks.create, { teamId, title: "Private task title" });
  const closed = await admin.as.mutation(api.tasks.create, { teamId, title: "Closed" });
  await other.admin.as.mutation(api.tasks.create, { teamId: other.teamId, title: "Other team" });
  const [plain, given, a2a, unbound] = await t.run(async (ctx) => {
    await ctx.db.patch(hidden, { directChannelId });
    await ctx.db.patch(closed, { closedAt: 1 });
    const base = { teamId, taskId: first, state: "done" as const, stateChangedAt: 1 };
    const plain = await ctx.db.insert("runs", { ...base, harness: "codex", title: "Internal run title" });
    const given = await ctx.db.insert("runs", { ...base, harness: "agent", agentId });
    const a2a = await ctx.db.insert("runs", { ...base, taskId: hidden, harness: "a2a", agentId, directChannelId });
    const unbound = await ctx.db.insert("runs", { ...base, taskId: hidden, harness: "a2a", agentId, directChannelId });
    const peerId = await ctx.db.insert("a2aPeers", {
      teamId, agentId, connectedBy: owner!.memberId, cardUrl: "https://example.invalid/agent-card",
      status: "ready", cancel: "unknown", listTasks: "unknown", sendWork: "team",
      endpointGeneration: 1, checkGeneration: 1,
    });
    await ctx.db.insert("a2aBindings", {
      teamId, agentId, peerId, runId: a2a, endpointGeneration: 1,
      meta: { team: "Fixture", runId: a2a }, outbox: [], artifacts: [],
      version: 1, following: false, nextCheckAt: 1, quietPolls: 0, failures: 0, lastContactAt: 1, lastChangeAt: 1,
      lastMessage: "Private reply text",
    });
    return [plain, given, a2a, unbound];
  });

  const choices = await admin.as.query(api.tasks.mentionChoices, { teamId });
  expect(choices).toEqual([
    {
      taskId: first, projectId, title: "First", runs: [
        { runId: plain, harness: "codex" },
        { runId: given, harness: "agent", given: { agent: { name: "Fixture agent" } } },
      ],
    },
    {
      taskId: hidden, title: "A task from a private channel", runs: [
        { runId: a2a, harness: "a2a", a2a: { agent: { name: "Fixture agent" } } },
        { runId: unbound, harness: "a2a" },
      ],
    },
  ]);
  const board = await admin.as.query(api.tasks.board, { teamId });
  expect(choices).toEqual(board.map(({ taskId, projectId, title, runs }) => ({
    taskId, ...(projectId ? { projectId } : {}), title,
    runs: runs.map(({ runId, harness, a2a, given }) => ({
      runId, harness,
      ...(a2a ? { a2a: { agent: { name: a2a.agent.name } } } : {}),
      ...(given ? { given: { agent: { name: given.agent.name } } } : {}),
    })),
  })));
  expect((await axel.as.query(api.tasks.mentionChoices, { teamId }))[1]?.title).toBe("Private task title");
  await expect(other.admin.as.query(api.tasks.mentionChoices, { teamId })).rejects.toThrow(/not a member of this team/i);
});

test("mention choices skip older closed cards and do not hydrate nested run histories", async () => {
  const t = convexTest({ schema, modules, transactionLimits: { documentsRead: 50 } });
  const { teamId, admin } = await newTeam(t);
  const { agentId } = await addAgent(t, teamId, admin, "Fixture agent");
  const [owner] = await admin.as.query(api.teams.members, { teamId });
  const taskId = await admin.as.mutation(api.tasks.create, { teamId, title: "One busy task" });
  const ids = await t.run(async (ctx) => {
    const ids = [];
    for (let i = 0; i < 8; i++) {
      const messages = [];
      for (let j = 0; j < 10; j++) {
        const from = await ctx.db.insert("members", { teamId, name: `Fixture author ${i}-${j}`, kind: "person", role: "member" });
        messages.push({ kind: "reply" as const, text: `Synthetic detail ${i}-${j}`, from, at: j });
      }
      ids.push(await ctx.db.insert("runs", { teamId, taskId, agentId, harness: "agent", state: "done", stateChangedAt: i, given: { messages } }));
    }
    return ids;
  });
  const choices = () => admin.as.query(api.tasks.mentionChoices, { teamId });
  // One open task and eight short run labels fit. Reading the 80 unique message authors does not.
  await expect(admin.as.query(api.tasks.board, { teamId })).rejects.toThrow(/too many documents/i);
  expect(await choices()).toEqual([{
    taskId, title: "One busy task", runs: ids.map((runId) => ({
      runId, harness: "agent", given: { agent: { name: "Fixture agent" } },
    })),
  }]);
  await t.run(async (ctx) => {
    for (let i = 0; i < 80; i++) {
      await ctx.db.insert("tasks", { teamId, title: `Closed ${i}`, ownerId: owner!.memberId, createdBy: owner!.memberId, closedAt: i + 1 });
    }
  });
  expect((await choices()).map((task) => task.taskId)).toEqual([taskId]);
});
