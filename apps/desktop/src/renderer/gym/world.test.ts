import { expect, test } from "vitest";
import { World } from "./world";

type Page = { page: { taskId: string }[]; isDone: boolean; continueCursor: string };

test("the captured project board answers a native query with its fixture task", () => {
  const world = new World();
  const args = { projectId: world.projectId, paginationOpts: { numItems: 25, cursor: null } };
  const page = world.get<Page>("tasks:boardPaged", args);
  expect(page.page).toEqual(world.get("tasks:board", { projectId: world.projectId }));
  expect(page.page).toHaveLength(1);
  expect(page.isDone).toBe(true);
  expect(world.get<Page>("tasks:boardPaged", args)).toBe(page);
});

test("the gym pages current fixture rows and separates open work from closed history", () => {
  const world = new World();
  const scoped = { projectId: world.projectId, includeClosed: true };
  world.set("tasks:board", scoped, [
    { taskId: "old", closedAt: 1 },
    { taskId: "first" },
    { taskId: "newest", closedAt: 2 },
    { taskId: "second" },
  ]);

  const read = (cursor: string | null, closedOnly = false) =>
    world.get<Page>("tasks:boardPaged", {
      projectId: world.projectId,
      closedOnly,
      paginationOpts: { numItems: 1, cursor },
    });

  const open = read(null);
  expect(open.page.map((row) => row.taskId)).toEqual(["first"]);
  expect(open.isDone).toBe(false);
  expect(read(open.continueCursor)).toMatchObject({
    page: [{ taskId: "second" }],
    isDone: true,
  });
  const history = read(null, true);
  expect(history.page).toEqual([{ taskId: "newest", closedAt: 2 }]);
  expect(history.isDone).toBe(false);
  expect(read(history.continueCursor, true)).toMatchObject({
    page: [{ taskId: "old", closedAt: 1 }],
    isDone: true,
  });
  world.set("tasks:board", scoped, [{ taskId: "changed" }]);
  expect(read(null).page).toEqual([{ taskId: "changed" }]);
});

test("the gym bounds No project pages before counting entries, independently of project cards", () => {
  const world = new World();
  world.set("tasks:board", { includeClosed: true }, [
    { taskId: "project-first", projectId: world.projectId },
    { taskId: "unassigned-open" },
    { taskId: "project-closed", projectId: world.projectId, closedAt: 30 },
    { taskId: "unassigned-old", closedAt: 10 },
    { taskId: "unassigned-new", closedAt: 20 },
  ]);
  const read = (cursor: string | null, closedOnly = false) =>
    world.get<Page>("tasks:boardPaged", {
      unassigned: true,
      closedOnly,
      paginationOpts: { numItems: 1, cursor },
    });
  const open = read(null);
  expect(open.page).toEqual([{ taskId: "unassigned-open" }]);
  expect(open.isDone).toBe(true);
  const closed = read(null, true);
  expect(closed.page).toEqual([{ taskId: "unassigned-new", closedAt: 20 }]);
  expect(closed.isDone).toBe(false);
  expect(read(closed.continueCursor, true).page).toEqual([{ taskId: "unassigned-old", closedAt: 10 }]);
});

test("gym task presence follows the current fixture, including closed-only history", () => {
  const world = new World();
  const read = () => world.get("tasks:boardPresence");
  expect(read()).toEqual({ hasAny: true, hasOpen: true });
  expect(read()).toBe(read());
  world.set("tasks:board", { includeClosed: true }, [{ taskId: "past", closedAt: 1 }]);
  expect(read()).toEqual({ hasAny: true, hasOpen: false });
  world.set("tasks:board", { includeClosed: true }, []);
  expect(read()).toEqual({ hasAny: false, hasOpen: false });
});

test("gym open choices preserve labels and project IDs but never hydrate fixture runs", () => {
  const world = new World();
  world.set("tasks:board", {}, [
    { taskId: "open", title: "Project task", projectId: world.projectId, runs: [{ text: "not a choice" }] },
    { taskId: "private", title: "Private task", description: "not a choice" },
    { taskId: "closed", title: "Closed task", closedAt: 1 },
  ]);
  const choices = world.get("tasks:openChoices");
  expect(choices).toEqual([
    { taskId: "open", title: "Project task", projectId: world.projectId },
    { taskId: "private", title: "Private task" },
  ]);
  expect(world.get("tasks:openChoices")).toBe(choices);
});

test("gym mention choices keep run IDs and labels in order without hydrating their bodies", () => {
  const world = new World();
  world.set("tasks:board", {}, [
    { taskId: "open", title: "Project task", projectId: world.projectId, runs: [
      { runId: "r1", harness: "codex", description: "unneeded" },
      { runId: "r2", harness: "agent", given: { agent: { name: "Agent", key: "unneeded" } } },
      { runId: "r3", harness: "a2a", a2a: { agent: { name: "Peer" }, body: "unneeded" } },
    ] },
    { taskId: "private", title: "Private task", runs: [] },
    { taskId: "closed", title: "Closed task", closedAt: 1, runs: [] },
  ]);
  const mentions = world.get("tasks:mentionChoices");
  expect(mentions).toEqual([
    { taskId: "open", title: "Project task", projectId: world.projectId, runs: [
      { runId: "r1", harness: "codex" },
      { runId: "r2", harness: "agent", given: { agent: { name: "Agent" } } },
      { runId: "r3", harness: "a2a", a2a: { agent: { name: "Peer" } } },
    ] },
    { taskId: "private", title: "Private task", runs: [] },
  ]);
  expect(world.get("tasks:mentionChoices")).toBe(mentions);
  expect(world.get("tasks:openChoices")).toEqual([
    { taskId: "open", title: "Project task", projectId: world.projectId },
    { taskId: "private", title: "Private task" },
  ]);
});


test("task file picker fixtures keep each project's filtered result stable and bounded", () => {
  const world = new World();
  const projectId = world.projectId;
  world.set("files:list", { projectId }, Array.from({ length: 12 }, (_, i) => ({ fileId: String(i), name: `Reference-${i}.png`, size: i })));
  const get = (prefix: string) => world.get<{more: boolean; files: unknown[]}>("tasks:projectFileChoices", { projectId, prefix });
  const all = get("");
  expect(all.more).toBe(true);
  expect(all.files).toHaveLength(10);
  expect(get("")).toBe(all);
  expect(get("Reference-11")).toEqual({more: false, files: [{ fileId: "11", name: "Reference-11.png", size: 11 }]});
  expect(get("absent")).toEqual({more: false, files: []});
  world.set("files:list", { projectId }, []);
  expect(get("")).toEqual({more: false, files: []});
});
