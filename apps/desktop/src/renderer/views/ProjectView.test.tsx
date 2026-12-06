// @vitest-environment happy-dom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { settle } from "@ui-sdk/core/testing";
import { getFunctionName } from "convex/server";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { Nav } from "../Shell";
import { ViewBoundary } from "../components/ViewBoundary";
import type { Id } from "../lib/api";

const mocks = vi.hoisted(() => ({
  query: vi.fn(),
  loadMore: vi.fn(),
  loadHistory: vi.fn(),
  read: vi.fn(),
  openTask: vi.fn(),
  startRun: vi.fn((_props: { taskId: string; projectId?: string; toAgent?: boolean }) => null),
}));
vi.mock("convex/react", async (importOriginal) => ({
  ...(await importOriginal<typeof import("convex/react")>()),
  usePaginatedQuery: mocks.query,
}));
vi.mock("../lib/session", () => ({
  useAct: () => vi.fn(),
  useRoomQuery: mocks.read,
  useSession: () => ({
    teamId: projectTeam,
    me: { memberId: "member-1" },
    members,
  }),
}));
vi.mock("../components/NewWork", () => ({ NewTaskDialog: () => null }));
vi.mock("../components/files/FilesView", () => ({
  FilesView: () => <div>Project files</div>,
}));
vi.mock("./TaskPanel", () => ({ StartRunDialog: mocks.startRun }));

const { ProjectView } = await import("./ProjectView");

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type Status = "LoadingFirstPage" | "CanLoadMore" | "LoadingMore" | "Exhausted";
const projectId = "project-1" as Id<"projects">;
const otherProject = "project-2" as Id<"projects">;
const task = (taskId: string, title: string, args = {}) => ({
  taskId,
  title,
  owner: { memberId: "member-1" },
  runs: [],
  column: "not_started",
  projectId,
  ...args,
});

let host: HTMLDivElement;
let root: Root;
let nav: Nav;
let projectTeam: string;
type Member = { memberId: string; name: string; kind: "person" | "agent"; agentId?: string };
let members: Member[];
type Page = { results: ReturnType<typeof task>[]; status: Status };
let page: Page;
let history: Page;
let minePage: Page;
let mineHistory: Page;
let historyError: Error | undefined;
const loading: Page = { results: [], status: "LoadingFirstPage" };
const latestBoardCall = () => mocks.query.mock.calls.findLast(([, args]) => !args.closedOnly)!;
const latestHistoryCall = () => mocks.query.mock.calls.findLast(([, args]) => args.closedOnly);
const latestMachineArgs = () =>
  mocks.read.mock.calls.findLast(([ref]) => getFunctionName(ref) === "machines:list")?.[1];

beforeEach(() => {
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
  nav = { openTask: mocks.openTask, go: vi.fn() } as unknown as Nav;
  members = [];
  projectTeam = "team-1";
  page = loading;
  history = loading;
  minePage = loading;
  mineHistory = loading;
  historyError = undefined;
  mocks.query.mockReset().mockImplementation((_ref, args) => {
    if (args === "skip") return { ...loading, loadMore: vi.fn() };
    if (args.closedOnly) {
      if (historyError && !args.mine) throw historyError;
      return { ...(args.mine ? mineHistory : history), loadMore: mocks.loadHistory };
    }
    return { ...(args.mine ? minePage : page), loadMore: mocks.loadMore };
  });
  mocks.loadMore.mockReset();
  mocks.loadHistory.mockReset();
  mocks.openTask.mockReset();
  mocks.startRun.mockClear();
  mocks.read.mockReset().mockImplementation((ref, args) => {
    if (args === "skip") return undefined;
    if (getFunctionName(ref) === "projects:list")
      return [{ projectId, name: "Miami", channelId: "chan-1", repos: [] }];
    return [];
  });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.useRealTimers();
});

async function show(project: Id<"projects"> | undefined = projectId) {
  await act(() => root.render(<ProjectView projectId={project} nav={nav} />));
  await act(() => settle());
}

const findButton = (name: string) =>
  [...host.querySelectorAll("button")].find((button) => button.textContent?.trim() === name);

test("the project loads 25 tasks at a time and the next page keeps its earlier work visible", async () => {
  await show();
  const initial = latestBoardCall();
  expect(getFunctionName(initial[0])).toBe("tasks:boardPaged");
  expect(initial[1]).toEqual({ teamId: "team-1", projectId });
  expect(latestHistoryCall()).toBeUndefined();
  expect(initial[2]).toEqual({ initialNumItems: 25 });
  expect(mocks.read.mock.calls.some(([ref]) => getFunctionName(ref) === "tasks:board")).toBe(false);
  expect(host.querySelector('[role="status"]')?.textContent).toBe("Loading tasks…");
  expect(host.textContent).not.toContain("No open tasks in Miami.");

  const first = Array.from({ length: 25 }, (_, i) => task(`first-${i}`, `Current task ${i}`));
  page = { results: first, status: "CanLoadMore" };
  await show();
  expect(host.querySelectorAll(".task-card")).toHaveLength(25);
  expect(host.querySelector('[role="status"]')?.textContent).toBe("25 tasks shown");
  const control = findButton("Load more tasks")!;
  act(() => {
    control.focus();
    control.click();
  });
  expect(mocks.loadMore).toHaveBeenCalledExactlyOnceWith(25);

  page = { results: first, status: "LoadingMore" };
  await show();
  expect(host.querySelectorAll(".task-card")).toHaveLength(25);
  expect(control.getAttribute("aria-disabled")).toBe("true");
  expect(host.querySelector('[role="status"]')?.textContent).toBe("Loading more tasks…");
  act(() => control.click());
  expect(mocks.loadMore).toHaveBeenCalledTimes(1);

  page = {
    results: [...first, task("finished", "Finished run", { column: "done" })],
    status: "Exhausted",
  };
  await show();
  expect(host.querySelectorAll(".task-card")).toHaveLength(26);
  expect(host.querySelector('section[aria-label="Done"]')?.textContent).toContain("Finished run");
  expect(findButton("All tasks loaded")).toBe(control);
  expect(document.activeElement).toBe(control);
  act(() => findButton("Current task 0")!.click());
  expect(mocks.openTask).toHaveBeenCalledWith("first-0");
});

test("a page without visible rows isn't empty until the query is exhausted", async () => {
  page = { results: [], status: "CanLoadMore" };
  await show();
  expect(host.textContent).not.toContain("No open tasks in Miami.");
  expect(findButton("Load more tasks")).toBeDefined();

  page = { results: [], status: "Exhausted" };
  await show();
  expect(host.textContent).toContain("No open tasks in Miami.");
  expect(findButton("Load more tasks")).toBeUndefined();
});

test("the Files tab skips tasks and machine presence, and returning restores the scoped board", async () => {
  page = { results: [], status: "Exhausted" };
  await show();
  mocks.query.mockClear();
  act(() => findButton("Files")!.click());
  await act(() => settle());
  expect(host.textContent).toContain("Project files");
  expect(latestBoardCall()[1]).toBe("skip");
  expect(latestMachineArgs()).toBe("skip");
  expect(latestHistoryCall()).toBeUndefined();

  act(() => findButton("Tasks")!.click());
  await act(() => settle());
  expect(latestBoardCall()[1]).toMatchObject({ projectId });
  expect(latestMachineArgs()).toEqual({});
  await show(otherProject);
  expect(latestBoardCall()[1]).toMatchObject({ projectId: otherProject });
});

test("returning to Tasks with a pending machine snapshot doesn't show an offline wait as answerable", async () => {
  page = {
    results: [task("plain", "Open task without runs"), task("active", "Machine run", {
      column: "needs_someone",
      runs: [{
        runId: "waiting", harness: "codex", state: "waiting", startedAt: 10, stateChangedAt: 15,
        driver: { memberId: "member-1", name: "Rosa", kind: "person" },
        machine: { machineId: "box", name: "Box" },
      }],
    })],
    status: "Exhausted",
  };
  let machines: { machineId: string; online: boolean }[] | undefined = [{ machineId: "box", online: true }];
  mocks.read.mockImplementation((ref, args) => {
    if (args === "skip") return undefined;
    return getFunctionName(ref) === "machines:list" ? machines : [];
  });

  await show();
  expect(host.textContent).toContain("Waiting on you");
  act(() => findButton("Files")!.click());
  await act(() => settle());
  machines = undefined;
  act(() => findButton("Tasks")!.click());
  await act(() => settle());
  const card = [...host.querySelectorAll(".task-card")]
    .find((item) => item.textContent?.includes("Machine run"))!;
  expect(card.querySelector(".card-note")?.textContent).toBe("Checking machine status…");
  expect(card.querySelector(".state-icon")?.getAttribute("title")).toBe("Checking machine status…");
  expect(host.textContent).not.toContain("Waiting on you");
  expect(host.textContent).not.toContain("Machine offline:");
  act(() => findButton("Open task without runs")!.click());
  expect(mocks.openTask).toHaveBeenCalledExactlyOnceWith("plain");

  machines = [{ machineId: "box", online: false }];
  await show();
  expect(host.querySelector(".column-divider")?.textContent).toContain("Machine offline: 1");
  expect(host.textContent).toContain("Waiting, Box offline");
  expect(host.textContent).not.toContain("Waiting on you");
  machines = [{ machineId: "box", online: true }];
  await show();
  expect(host.querySelector(".column-divider")).toBeNull();
  expect(host.textContent).toContain("Waiting on you");
});

async function showUnassigned() {
  await act(() => root.render(<ProjectView projectId={undefined} nav={nav} />));
  await act(() => settle());
}

test("No project subscribes to its own bounded open and completed pages, never the team board", async () => {
  const open = task("unassigned", "Unassigned task", { projectId: undefined });
  page = { results: [open], status: "CanLoadMore" };
  await showUnassigned();
  const openCall = latestBoardCall();
  expect(getFunctionName(openCall[0])).toBe("tasks:boardPaged");
  expect(openCall[1]).toEqual({ teamId: "team-1", unassigned: true });
  expect(latestMachineArgs()).toEqual({});
  expect(openCall[2]).toEqual({ initialNumItems: 25 });
  expect(latestHistoryCall()).toBeUndefined();
  expect(mocks.read.mock.calls.some(([ref]) => getFunctionName(ref) === "tasks:board")).toBe(false);
  expect(host.querySelectorAll(".task-card")).toHaveLength(1);
  expect(host.querySelector(".task-card")?.textContent).toContain("Unassigned task");

  act(() => findButton("Load more tasks")!.click());
  expect(mocks.loadMore).toHaveBeenCalledExactlyOnceWith(25);
  const next = task("unassigned-2", "Another unassigned task", { projectId: undefined });
  page = { results: [open, next], status: "Exhausted" };
  await showUnassigned();
  expect(host.querySelectorAll(".task-card")).toHaveLength(2);
  expect(findButton("All tasks loaded")).toBeDefined();

  act(() => findButton("Show completed history")!.click());
  expect(latestHistoryCall()?.[1]).toEqual({ teamId: "team-1", unassigned: true, closedOnly: true });
  expect(host.textContent).toContain("Loading completed tasks…");
  history = {
    results: [task("unassigned-closed", "Unassigned completed task", {
      closedAt: 1,
      column: "done",
      projectId: undefined,
    })],
    status: "CanLoadMore",
  };
  await showUnassigned();
  expect(host.querySelector('section[aria-label="Done"]')?.textContent)
    .toContain("Unassigned completed task");
  act(() => findButton("Load more completed tasks")!.click());
  expect(mocks.loadHistory).toHaveBeenCalledExactlyOnceWith(25);
  expect(mocks.loadMore).toHaveBeenCalledTimes(1);
});

test.each(["project", "unassigned"] as const)(
  "%s My tasks filters the whole board, keeps focus, and starts pagination over",
  async (place) => {
    const render = place === "project" ? show : showUnassigned;
    const scope = place === "project" ? { projectId } : { unassigned: true };
    const base = { teamId: "team-1", ...scope };
    page = { results: [task("teammate", "Teammate task", { owner: { memberId: "member-2", name: "Lee" } })], status: "CanLoadMore" };
    await render();
    const toggle = findButton("My tasks");
    expect(toggle).toBeDefined();
    expect(toggle?.getAttribute("aria-pressed")).toBe("false");
    expect(latestBoardCall()[1]).toEqual(base);
    expect(latestHistoryCall()).toBeUndefined();
    act(() => findButton("Load more tasks")!.click());
    expect(mocks.loadMore).toHaveBeenCalledExactlyOnceWith(25);
    page = { ...page, status: "LoadingMore" };
    await render();
    expect(host.textContent).toContain("Loading more tasks…");
    expect(host.textContent).toContain("Teammate task");

    act(() => {
      toggle!.focus();
      toggle!.click();
    });
    expect(document.activeElement).toBe(toggle);
    expect(findButton("My tasks")).toBe(toggle);
    expect(toggle?.getAttribute("aria-pressed")).toBe("true");
    expect(latestBoardCall()[1]).toEqual({ ...base, mine: true });
    expect(latestBoardCall()[2]).toEqual({ initialNumItems: 25 });
    expect(latestHistoryCall()).toBeUndefined();
    expect(host.textContent).toContain("Loading tasks…");
    expect(host.textContent).not.toContain("Teammate task");

    minePage = { results: [], status: "CanLoadMore" };
    await render();
    expect(host.textContent).not.toContain("No open tasks you own");
    act(() => findButton("Load more tasks")!.click());
    expect(mocks.loadMore).toHaveBeenCalledTimes(2);
    minePage = { results: [], status: "LoadingMore" };
    await render();
    expect(host.textContent).toContain("Loading more tasks…");
    minePage = { results: [task("mine", "My matching task on a later page")], status: "Exhausted" };
    await render();
    expect(findButton("My matching task on a later page")).toBeDefined();

    page = { ...page, status: "Exhausted" };
    act(() => toggle!.click());
    expect(latestBoardCall()[1]).toEqual(base);
    expect(toggle?.getAttribute("aria-pressed")).toBe("false");
    expect(findButton("All tasks loaded")).toBeUndefined();
    expect(host.textContent).toContain("Teammate task");
  },
);

test.each(["project", "unassigned"] as const)(
  "%s My tasks scopes optional history and clears another filter's history failure",
  async (place) => {
    const render = place === "project" ? show : showUnassigned;
    const scope = place === "project" ? { projectId } : { unassigned: true };
    page = { results: [], status: "Exhausted" };
    minePage = page;
    historyError = new Error("Synthetic unfiltered history failure");
    const log = vi.spyOn(console, "error").mockImplementation(() => {});
    try {
      await render();
      act(() => findButton("Show completed history")!.click());
      expect(findButton("Retry completed history")).toBeDefined();
      act(() => findButton("My tasks")!.click());
    } finally {
      log.mockRestore();
    }
    expect(findButton("Retry completed history")).toBeUndefined();
    expect(latestHistoryCall()?.[1]).toEqual({ teamId: "team-1", ...scope, mine: true, closedOnly: true });
    expect(host.textContent).toContain("Loading completed tasks…");
    mineHistory = { results: [], status: "Exhausted" };
    await render();
    expect(host.textContent).toContain("No completed tasks you own in history.");

    act(() => findButton("Hide completed history")!.click());
    expect(host.textContent).toContain(place === "project"
      ? "No open tasks you own in Miami."
      : "No open tasks you own without a project.");
  },
);

test("My tasks persists through Files but not another project or team", async () => {
  page = { results: [], status: "Exhausted" };
  minePage = page;
  await show();
  act(() => findButton("My tasks")!.click());
  act(() => findButton("Show completed history")!.click());
  mocks.query.mockClear();
  act(() => findButton("Files")!.click());
  await act(() => settle());
  expect(findButton("My tasks")).toBeUndefined();
  expect(latestBoardCall()[1]).toBe("skip");
  expect(latestHistoryCall()).toBeUndefined();

  act(() => findButton("Tasks")!.click());
  await act(() => settle());
  expect(findButton("My tasks")?.getAttribute("aria-pressed")).toBe("true");
  expect(latestBoardCall()[1]).toEqual({ teamId: "team-1", projectId, mine: true });
  expect(latestHistoryCall()?.[1]).toEqual({ teamId: "team-1", projectId, mine: true, closedOnly: true });

  mocks.query.mockClear();
  await show(otherProject);
  expect(findButton("My tasks")?.getAttribute("aria-pressed")).toBe("false");
  expect(latestBoardCall()[1]).toEqual({ teamId: "team-1", projectId: otherProject });
  expect(latestHistoryCall()).toBeUndefined();
  act(() => findButton("My tasks")!.click());
  projectTeam = "team-2";
  await show(otherProject);
  expect(findButton("My tasks")?.getAttribute("aria-pressed")).toBe("false");
  expect(latestBoardCall()[1]).toEqual({ teamId: "team-2", projectId: otherProject });
});

test("No project distinguishes loading, an unfinished empty page and no open tasks", async () => {
  await showUnassigned();
  expect(host.textContent).toContain("Loading tasks…");
  page = { results: [], status: "CanLoadMore" };
  await showUnassigned();
  expect(host.textContent).not.toContain("No open tasks without a project.");
  expect(findButton("Load more tasks")).toBeDefined();
  page = { results: [], status: "Exhausted" };
  await showUnassigned();
  expect(host.textContent).toContain("No open tasks without a project.");
  expect(findButton("Load more tasks")).toBeUndefined();
});

test("old closed tasks cannot hide open work and load only when completed history is opened", async () => {
  const active = task("active", "New active task");
  const closed = Array.from({ length: 25 }, (_, i) =>
    task(`old-${i}`, `Old completed task ${i}`, { column: "done", closedAt: i + 1 }),
  );
  page = { results: [active], status: "Exhausted" };
  await show();
  const activeCall = latestBoardCall();
  expect(activeCall[1]).toEqual({ teamId: "team-1", projectId });
  expect(latestHistoryCall()).toBeUndefined();
  expect(host.querySelectorAll(".task-card")).toHaveLength(1);
  expect(findButton("New active task")).toBeDefined();
  const toggle = findButton("Show completed history")!;
  expect(toggle.getAttribute("aria-expanded")).toBe("false");

  act(() => toggle.click());
  expect(toggle.getAttribute("aria-expanded")).toBe("true");
  expect(latestHistoryCall()?.[1]).toEqual({ teamId: "team-1", projectId, closedOnly: true });
  expect(host.textContent).toContain("Loading completed tasks…");
  history = { results: closed, status: "CanLoadMore" };
  await show();
  expect(host.querySelectorAll('section[aria-label="Done"] .task-card')).toHaveLength(25);
  expect(findButton("New active task")).toBeDefined();
  act(() => findButton("Load more completed tasks")!.click());
  expect(mocks.loadMore).not.toHaveBeenCalled();
  expect(mocks.loadHistory).toHaveBeenCalledExactlyOnceWith(25);

  mocks.query.mockClear();
  act(() => toggle.click());
  expect(host.querySelector('[aria-label="Completed history"]')).toBeNull();
  expect(latestHistoryCall()).toBeUndefined();
  expect(findButton("New active task")).toBeDefined();
});

test("the completed history query also stops while the Files tab is open", async () => {
  page = { results: [], status: "Exhausted" };
  history = { results: [], status: "Exhausted" };
  await show();
  act(() => findButton("Show completed history")!.click());
  expect(host.textContent).toContain("No completed tasks in history.");
  mocks.query.mockClear();
  act(() => findButton("Files")!.click());
  await act(() => settle());
  expect(host.textContent).toContain("Project files");
  expect(latestBoardCall()[1]).toBe("skip");
  expect(latestHistoryCall()).toBeUndefined();
});

test("an unfinished run in completed history checks machine status without hiding open tasks", async () => {
  page = { results: [task("plain", "Open task without runs")], status: "Exhausted" };
  history = {
    results: [task("history", "Completed task with pending machine status", {
      closedAt: 20,
      column: "done",
      runs: [{
        runId: "working", harness: "codex", state: "working", startedAt: 10, stateChangedAt: 15,
        machine: { machineId: "box", name: "Box" },
      }],
    })],
    status: "Exhausted",
  };
  let machines: { machineId: string; online: boolean }[] | undefined;
  mocks.read.mockImplementation((ref, args) => {
    if (args === "skip") return undefined;
    return getFunctionName(ref) === "machines:list" ? machines : [];
  });

  await show();
  act(() => findButton("Show completed history")!.click());
  const completed = host.querySelector('[aria-label="Completed history"]')!;
  expect(findButton("Open task without runs")).toBeDefined();
  expect(completed.querySelector(".card-note")?.textContent?.trim()).toBe("Closed");
  expect(completed.querySelector(".state-icon")?.getAttribute("title")).toBe("Checking machine status…");

  machines = [{ machineId: "box", online: false }];
  await show();
  expect(findButton("Open task without runs")).toBeDefined();
  expect(completed.querySelector(".card-note")?.textContent?.trim()).toBe("Closed");
  expect(completed.querySelector(".state-icon")?.getAttribute("title")).toBe("Working, machine offline");
});

test.each([
  ["waiting", false, "Waiting", "Waiting on you"],
  ["waiting", true, "Waiting, machine offline", "Waiting, Box offline"],
  ["failed", false, "Failed", "The run failed"],
] as const)("closed history prioritizes closure over a %s run (offline: %s), but keeps its chip", async (
  state, offline, chipLabel, openNote,
) => {
  const run = {
    runId: "run-kept", harness: "codex", state, startedAt: 10, stateChangedAt: 15,
    driver: { memberId: "member-1", name: "Rosa", kind: "person" },
    machine: { machineId: "box", name: "Box" },
  };
  const card = { state, column: "needs_someone", runs: [run] };
  if (offline) {
    mocks.read.mockImplementation((ref) => getFunctionName(ref) === "machines:list"
      ? [{ machineId: "box", online: false }] : []);
  }
  page = {
    results: [task("open", "Open task", { ...card, runs: [{ ...run, runId: "open-run" }] })],
    status: "Exhausted",
  };
  history = {
    results: [task("closed", "Closed task", { ...card, closedAt: 20, keptRunId: run.runId })],
    status: "Exhausted",
  };
  await show();
  act(() => findButton("Show completed history")!.click());

  const historical = host.querySelector<HTMLButtonElement>('[aria-label="Completed history"] .task-card')!;
  expect(historical.querySelector(".card-note")?.textContent?.trim()).toBe("Closed");
  expect(historical.querySelector(".run-chip.kept .state-icon")?.getAttribute("title")).toBe(chipLabel);
  expect(host.querySelector('section[aria-label="Needs someone"] .card-note')?.textContent).toContain(openNote);
  act(() => historical.click());
  expect(mocks.openTask).toHaveBeenCalledExactlyOnceWith("closed");
});

test("a resumed run keeps its elapsed time from start and ticks only while shown", async () => {
  vi.useFakeTimers({ toFake: ["Date", "setInterval", "clearInterval"] });
  vi.setSystemTime(10_000);
  const run = {
    runId: "run-live", harness: "codex", state: "waiting", startedAt: Date.now(),
    stateChangedAt: Date.now(),
    driver: { memberId: "member-1", name: "Rosa", kind: "person" },
    machine: { machineId: "online", name: "Box" },
  };
  page = {
    results: [task("open", "Open task", { column: "needs_someone", runs: [run] })],
    status: "Exhausted",
  };
  await show();
  expect(host.querySelector(".task-working-line")).toBeNull();

  act(() => vi.advanceTimersByTime(65_000));
  page = {
    results: [task("open", "Open task", {
      column: "working",
      runs: [{ ...run, state: "working", stateChangedAt: Date.now() }],
    })],
    status: "Exhausted",
  };
  await show();
  const elapsed = () => host.querySelector(".task-working-line .mono")?.textContent;
  expect(elapsed()).toBe("01:05");
  expect(vi.getTimerCount()).toBe(1);
  act(() => vi.advanceTimersByTime(1_000));
  expect(elapsed()).toBe("01:06");

  vi.setSystemTime(run.startedAt + 65 * 60_000);
  act(() => vi.advanceTimersByTime(1_000));
  expect(elapsed()).toBe("1h 5m");

  page = {
    results: [task("open", "Open task", { column: "done", runs: [{ ...run, state: "done" }] })],
    status: "Exhausted",
  };
  await show();
  expect(host.querySelector(".task-working-line")).toBeNull();
  expect(vi.getTimerCount()).toBe(0);
});

test("task cards with no visible working clock start no timers", async () => {
  vi.useFakeTimers({ toFake: ["Date", "setInterval", "clearInterval"] });
  vi.setSystemTime(10_000);
  const run = {
    runId: "live", harness: "codex", state: "working", startedAt: 1_000,
    stateChangedAt: 2_000, machine: { machineId: "online", name: "Box" },
  };
  const waiting = {
    ...run, runId: "waiting", state: "waiting",
    driver: { memberId: "member-1", name: "Rosa", kind: "person" },
  };
  mocks.read.mockImplementation((ref) => getFunctionName(ref) === "machines:list"
    ? [{ machineId: "offline", online: false }]
    : []);
  page = {
    results: [
      task("idle", "Not started"),
      task("done", "Completed", { column: "done", runs: [{ ...run, state: "done" }] }),
      task("settled", "Settled", { column: "done", settled: true, runs: [{ ...run, state: "failed" }] }),
      task("waiting", "Waiting", { column: "needs_someone", runs: [waiting, run] }),
      task("offline", "Offline", { column: "working", runs: [{
        ...run, machine: { machineId: "offline", name: "Offline box" },
      }] }),
    ],
    status: "Exhausted",
  };
  history = {
    results: [task("closed", "Closed", { column: "done", closedAt: 9_000, runs: [run] })],
    status: "Exhausted",
  };
  await show();
  act(() => findButton("Show completed history")!.click());
  expect(host.querySelectorAll(".task-card")).toHaveLength(6);
  expect(host.querySelector(".task-working-line")).toBeNull();
  expect(vi.getTimerCount()).toBe(0);
});

test.each(["first page", "later page"] as const)(
  "an error in the %s of completed history leaves the board usable and retries locally",
  async (stage) => {
    page = {
      results: [
        task("active", "Active task"),
        task("done-open", "Done but not closed", { column: "done" }),
      ],
      status: "CanLoadMore",
    };
    history = {
      results: [task("closed", "Completed task", { column: "done", closedAt: 1 })],
      status: "CanLoadMore",
    };
    const showInShell = async () => {
      await act(() => root.render(
        <ViewBoundary onLeave={() => {}}>
          <ProjectView projectId={projectId} nav={nav} />
        </ViewBoundary>,
      ));
      await act(() => settle());
    };
    if (stage === "first page") historyError = new Error("Synthetic history page refusal");
    await showInShell();
    const active = findButton("Active task");
    const done = findButton("Done but not closed");
    const moreOpen = findButton("Load more tasks");
    act(() => findButton("Show completed history")!.click());
    if (stage === "later page") {
      act(() => findButton("Load more completed tasks")!.click());
      expect(mocks.loadHistory).toHaveBeenCalledExactlyOnceWith(25);
      history = { ...history, status: "LoadingMore" };
      await showInShell();
      expect(host.textContent).toContain("Loading more completed tasks…");
      historyError = new Error("Synthetic history page refusal");
      await showInShell();
    }
    const failed = host.querySelector('[aria-label="Completed history"] [role="alert"]');
    expect(failed?.textContent).toBe("Couldn't load completed tasks.");
    expect(host.textContent).not.toContain("Synthetic history page refusal");
    expect(findButton("Files")).toBeDefined();
    expect(findButton("Active task")).toBe(active);
    expect(findButton("Done but not closed")).toBe(done);
    expect(findButton("Load more tasks")).toBe(moreOpen);
    act(() => active!.click());
    expect(mocks.openTask).toHaveBeenCalledExactlyOnceWith("active");
    act(() => moreOpen!.click());
    expect(mocks.loadMore).toHaveBeenCalledExactlyOnceWith(25);

    mocks.query.mockClear();
    act(() => findButton("Hide completed history")!.click());
    expect(host.querySelector('[aria-label="Completed history"]')).toBeNull();
    expect(latestHistoryCall()).toBeUndefined();
    act(() => findButton("Show completed history")!.click());
    expect(host.querySelector('[aria-label="Completed history"] [role="alert"]')).not.toBeNull();

    historyError = undefined;
    history = { ...history, status: "Exhausted" };
    act(() => findButton("Retry completed history")!.click());
    expect(host.querySelector('[aria-label="Completed history"] [role="alert"]')).toBeNull();
    expect(host.querySelector('[aria-label="Completed history"]')?.textContent).toContain("Completed task");
    expect(host.querySelector('[aria-label="Completed history"] [role="status"]')?.textContent).toBe("1 completed task shown");
    expect(host.querySelector('section[aria-label="Done"] .project-column-head .badge')?.textContent).toBe("1");
    expect(findButton("Active task")).toBe(active);
  },
);

test("the board uses session agents for Give without subscribing to the live roster", async () => {
  const otherMembers: Member[] = [
    { memberId: "member-1", name: "Rosa", kind: "person" },
    { memberId: "person", name: "Not an agent", kind: "person", agentId: "not-an-agent" },
    { memberId: "missing-id", name: "Agent without an ID", kind: "agent" },
  ];
  members = otherMembers;
  page = {
    results: [
      task("active", "Open task"),
      task("offline", "Offline task", {
        column: "working",
        runs: [{
          runId: "run-offline", harness: "codex", state: "working", startedAt: 10,
          stateChangedAt: 10, machine: { machineId: "box", name: "Box" },
        }],
      }),
    ],
    status: "Exhausted",
  };
  history = {
    results: [task("closed", "Closed task", { column: "done", closedAt: 1 })],
    status: "Exhausted",
  };
  const read = mocks.read.getMockImplementation()!;
  mocks.read.mockImplementation((ref, args) =>
    getFunctionName(ref) === "machines:list" ? [{ machineId: "box", online: false }] : read(ref, args),
  );

  const giveFor = (title: string) =>
    [...host.querySelectorAll<HTMLButtonElement>('button[aria-label="Give to an agent"]')]
      .find((button) => button.closest(".card-wrap")?.querySelector(".task-card .t")?.textContent === title);
  await show();
  act(() => findButton("Show completed history")!.click());
  expect(host.textContent).toContain("Closed task");
  expect(giveFor("Open task")).toBeUndefined();
  expect(giveFor("Offline task")).toBeUndefined();

  const agent: Member = { memberId: "agent", name: "Agent", kind: "agent", agentId: "agent-1" };
  members = [...otherMembers, agent];
  await show();
  expect(giveFor("Open task")).toBeDefined();
  expect(giveFor("Offline task")).toBeDefined();
  expect(giveFor("Closed task")).toBeUndefined();
  expect(host.textContent).toContain("Machine offline:");

  members = otherMembers;
  await show();
  expect(giveFor("Open task")).toBeUndefined();
  expect(giveFor("Offline task")).toBeUndefined();

  members = [...otherMembers, agent];
  await show();
  expect(mocks.read.mock.calls.some(([ref]) => getFunctionName(ref) === "teams:roster")).toBe(false);
  act(() => giveFor("Offline task")!.click());
  expect(mocks.startRun.mock.lastCall?.[0]).toMatchObject({ taskId: "offline", projectId, toAgent: true });
});

test("unverified closures are not counted as confirmed stops or folded into the stopped chip", async () => {
  const base = { harness: "codex", state: "stopped", startedAt: 10, stateChangedAt: 15 };
  page = { results: [task("mixed", "Mixed outcomes", {
    column: "done", runs: [
      { ...base, runId: "a", stopConfirmation: "unverified" },
      { ...base, runId: "b" }, { ...base, runId: "c" },
    ],
  })], status: "Exhausted" };
  await show();
  expect(host.querySelector(".run-chip.folded")?.getAttribute("title")).toBe("2 stopped runs");
  expect(host.querySelector('.run-chip[title*="Closed in Room"]')).not.toBeNull();
});
