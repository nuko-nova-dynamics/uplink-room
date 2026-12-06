// @vitest-environment happy-dom
import { act, type ComponentProps } from "react";
import { createRoot, type Root } from "react-dom/client";
import { ConvexProvider, type ConvexReactClient } from "convex/react";
import { settle } from "@ui-sdk/core/testing";
import { afterEach, expect, test, vi } from "vitest";
import type { MyTeam } from "../lib/api";
import { SessionProvider, ToastProvider } from "../lib/session";
import { FakeConvex } from "../gym/fakeConvex";
import type { Nav } from "../Shell";
import { Unfiled } from "./Unfiled";

const { renderState } = vi.hoisted(() => ({ renderState: vi.fn() }));
vi.mock("../components/Faces", async (original) => {
  const faces = await original<typeof import("../components/Faces")>();
  const StateIcon = (props: ComponentProps<typeof faces.StateIcon>) => {
    renderState(props.state);
    return <faces.StateIcon {...props} />;
  };
  return { ...faces, StateIcon };
});

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const roots: Root[] = [];
afterEach(() => {
  for (const root of roots.splice(0)) act(() => root.unmount());
  document.body.innerHTML = "";
});

const me = { memberId: "me", kind: "person", name: "Rosa" };
const team = { teamId: "team1", memberId: "me", role: "admin", name: "Harbor Labs" } as unknown as MyTeam;
const rows = [{
  runId: "run1",
  title: "Check the tide gauge",
  harness: "codex",
  state: "done",
  startedAt: 1,
  stateChangedAt: 2,
  suggestedProjects: [],
  driver: me,
}];
const choices = [
  { taskId: "existing", title: "Publish gauge data", projectId: "p1" },
  { taskId: "other", title: "Calibrate gauge" },
];

type FixtureRun = typeof rows[number] & {
  endedAt?: number;
  machine?: { machineId: string; name: string };
};
type FixtureMachine = { machineId: string; online: boolean };

async function mount(options: { suggested?: boolean; runs?: FixtureRun[]; write?: () => Promise<null> } = {}) {
  let runs = options.runs ?? rows;
  let machines: FixtureMachine[] = [];
  let available: typeof choices | Error | undefined;
  let projects: { projectId: string; name: string }[] | undefined;
  const listeners = new Set<() => void>();
  const reads: { path: string; args: unknown }[] = [];
  const writes: { path: string; args: unknown }[] = [];
  const fake = new FakeConvex(
    (path, args) => {
      reads.push({ path, args });
      if (path === "runs:unfiled") {
        return options.suggested
          ? rows.map((row) => ({ ...row, suggestedProjects: [{ projectId: "p1", name: "Harbor" }] }))
          : runs;
      }
      if (path === "machines:list") return machines;
      if (path === "teams:members") return [me];
      if (path === "projects:list") return projects;
      if (path === "tasks:openChoices") {
        if (available instanceof Error) throw available;
        return available;
      }
      return [];
    },
    async (path, args) => {
      writes.push({ path, args });
      return options.write ? options.write() : null;
    },
    (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  );
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  roots.push(root);
  await act(() => root.render(
    <ConvexProvider client={fake as unknown as ConvexReactClient}>
      <ToastProvider>
        <SessionProvider team={team}><Unfiled nav={{} as Nav} /></SessionProvider>
      </ToastProvider>
    </ConvexProvider>,
  ));
  return {
    host,
    reads,
    writes,
    setRuns(next: FixtureRun[]) {
      runs = next;
      act(() => { for (const listener of Array.from(listeners)) listener(); });
    },
    setMachines(next: FixtureMachine[]) {
      machines = next;
      act(() => { for (const listener of Array.from(listeners)) listener(); });
    },
    async setProjects(next: NonNullable<typeof projects>) {
      projects = next;
      await act(() => { for (const listener of listeners) listener(); });
      await act(() => settle());
    },
    async answer(next: typeof choices | Error) {
      available = next;
      await act(() => { for (const listener of listeners) listener(); });
      await act(() => settle());
    },
  };
}

const findButton = (name: string) =>
  [...document.querySelectorAll<HTMLButtonElement>("button")].find((b) => b.textContent?.trim() === name)!;

async function click(element: HTMLElement) {
  await act(() => element.click());
  await act(() => settle());
}

async function choose(title: string, selector = "#file-task") {
  const trigger = document.querySelector<HTMLElement>(selector)!;
  await click(trigger);
  const option = [...document.querySelectorAll<HTMLElement>('[role="option"]')]
    .find((item) => item.textContent === title);
  expect(option).toBeDefined();
  await click(option!);
}

test("filing subscribes only while the Existing task picker is open and never submits a removed choice", async () => {
  const file = await mount();
  expect(file.reads.some(({ path }) => path.startsWith("tasks:"))).toBe(false);
  await click(findButton("File under a task…"));
  expect(document.querySelector("#file-task")?.textContent).toBe("Loading tasks");
  expect(file.reads.some(({ path }) => path === "tasks:board")).toBe(false);
  expect(file.reads).toContainEqual({ path: "tasks:openChoices", args: { teamId: "team1" } });
  await file.answer(choices);
  await choose("Publish gauge data");
  expect(document.querySelector("#file-task")?.textContent).toBe("Publish gauge data");
  expect(findButton("File run").disabled).toBe(false);

  await file.answer(choices.slice(1));
  expect(document.querySelector("#file-task")?.textContent).toBe("Choose a task");
  expect(findButton("File run").disabled).toBe(true);
  await click(findButton("File run"));
  expect(file.writes).toEqual([]);

  await choose("Calibrate gauge");
  await click(findButton("File run"));
  expect(file.writes).toEqual([{
    path: "runs:file",
    args: { teamId: "team1", runId: "run1", taskId: "other" },
  }]);
  expect(document.querySelector("#file-task")).toBeNull();
});

test.each([
  { reopen: "same run", index: 0, dismiss: "Cancel" },
  { reopen: "another run", index: 1, dismiss: "Close" },
])("a late filing cannot close the reopened picker for $reopen", async ({ index, dismiss }) => {
  const pending: ((value: null) => void)[] = [];
  const runs = [rows[0]!, { ...rows[0]!, runId: "run2", title: "Check the spare gauge" }];
  const file = await mount({
    runs,
    write: () => new Promise<null>((resolve) => pending.push(resolve)),
  });
  const openers = [...file.host.querySelectorAll<HTMLButtonElement>(".unfiled-actions button")];
  await click(openers[0]!);
  await file.answer(choices);
  await choose("Publish gauge data");
  await click(findButton("File run"));
  expect(pending).toHaveLength(1);
  await click(dismiss === "Cancel"
    ? findButton("Cancel")
    : document.querySelector<HTMLButtonElement>('button[aria-label="Close"]')!);
  await click(openers[index]!);
  await choose("Calibrate gauge");
  await act(() => pending[0]!(null));
  expect(document.querySelector("#file-task")?.textContent).toBe("Calibrate gauge");

  await click(findButton("File run"));
  expect(file.writes).toEqual([
    { path: "runs:file", args: { teamId: "team1", runId: "run1", taskId: "existing" } },
    { path: "runs:file", args: { teamId: "team1", runId: runs[index]!.runId, taskId: "other" } },
  ]);
  await act(() => pending[1]!(null));
  expect(document.querySelector("#file-task")).toBeNull();
});

test("switching to a new task drops the choices query and files under the new title", async () => {
  const file = await mount();
  await click(findButton("File under a task…"));
  await file.answer(choices);
  await choose("Publish gauge data");
  await click(findButton("New task"));
  expect(document.querySelector("#file-title")).not.toBeNull();
  file.reads.length = 0;
  await file.answer(choices.slice(1));
  expect(file.reads.some(({ path }) => path === "tasks:openChoices")).toBe(false);
  await click(findButton("File run"));
  expect(file.writes).toEqual([{
    path: "runs:file",
    args: { teamId: "team1", runId: "run1", newTask: { title: "Check the tide gauge" } },
  }]);
});

test("projects are read only in new-task mode and the chosen project survives switching tabs", async () => {
  const file = await mount({ suggested: true });
  await click(findButton("File under a task…"));
  expect(file.reads.some(({ path }) => path === "projects:list")).toBe(false);
  await click(findButton("New task"));
  expect(file.reads).toContainEqual({ path: "projects:list", args: { teamId: "team1" } });
  expect(findButton("File run").disabled).toBe(true);
  await file.setProjects([{ projectId: "p1", name: "Harbor" }, { projectId: "p2", name: "Dock" }]);
  expect(document.querySelector("#file-project")?.textContent).toBe("Harbor");
  await choose("Dock", "#file-project");
  await click(findButton("Existing task"));
  file.reads.length = 0;
  await file.answer(choices);
  expect(file.reads.some(({ path }) => path === "projects:list")).toBe(false);
  await click(findButton("New task"));
  expect(document.querySelector("#file-project")?.textContent).toBe("Dock");
  await click(findButton("File run"));
  expect(file.writes).toEqual([{
    path: "runs:file",
    args: { teamId: "team1", runId: "run1", newTask: { title: "Check the tide gauge", projectId: "p2" } },
  }]);
});

test("an unavailable suggested project must be replaced before filing the new task", async () => {
  const file = await mount({ suggested: true });
  await click(findButton("File under a task…"));
  await click(findButton("New task"));
  await file.setProjects([]);
  expect(document.querySelector("#file-project")?.textContent).toBe("Choose a project");
  expect(findButton("File run").disabled).toBe(true);
  await click(findButton("File run"));
  expect(file.writes).toEqual([]);
  await choose("No project", "#file-project");
  await click(findButton("File run"));
  expect(file.writes).toEqual([{
    path: "runs:file",
    args: { teamId: "team1", runId: "run1", newTask: { title: "Check the tide gauge" } },
  }]);
});

test("a refused choices query leaves the filing dialog usable without fetching full cards", async () => {
  const file = await mount();
  await click(findButton("File under a task…"));
  await file.answer(new Error("The backend does not have this query yet."));
  expect(document.querySelector("#file-task")?.textContent).toBe("Couldn’t load tasks");
  expect(findButton("File run").disabled).toBe(true);
  expect(file.reads.some(({ path }) => path === "tasks:board")).toBe(false);
  await click(findButton("New task"));
  expect(document.querySelector("#file-title")).not.toBeNull();
});

test("suggested project filing sends only one request while pending and can retry after an error", async () => {
  const attempts: { reject: (error: Error) => void; resolve: (value: null) => void }[] = [];
  const file = await mount({
    suggested: true,
    write: () => new Promise<null>((resolve, reject) => attempts.push({ reject, resolve })),
  });
  const quickFile = findButton("File in Harbor");
  expect(quickFile).toBeDefined();
  await act(() => { quickFile.click(); quickFile.click(); });
  expect(file.writes).toEqual([{
    path: "runs:file",
    args: { teamId: "team1", runId: "run1", newTask: { title: "Check the tide gauge", projectId: "p1" } },
  }]);
  expect(quickFile.hasAttribute("data-pending")).toBe(true);
  await act(() => attempts[0]!.reject(new Error("Try again")));
  expect(quickFile.hasAttribute("data-pending")).toBe(false);

  await act(() => quickFile.click());
  expect(file.writes).toHaveLength(2);
  await act(() => attempts[1]!.resolve(null));
  expect(quickFile.hasAttribute("data-pending")).toBe(false);
});

test("one shared clock changes the time label without redrawing finished run rows", async () => {
  vi.useFakeTimers({ toFake: ["Date", "setInterval", "clearInterval"] });
  const intervals = vi.spyOn(globalThis, "setInterval");
  try {
    const now = Date.now();
    const historic = Array.from({ length: 40 }, (_, i) => ({
      ...rows[0]!, runId: `old-${i}`, endedAt: now - 86_400_000,
    }));
    const live = { ...rows[0]!, runId: "live", state: "working", startedAt: now, stateChangedAt: now,
      machine: { machineId: "box", name: "Box" } };
    const { host, setRuns, setMachines } = await mount({ runs: [] });
    const clockStarts = () => intervals.mock.calls.filter(([, delay]) => delay === 1000).length;
    expect.soft(clockStarts()).toBe(0);
    setRuns([...historic, live]);

    const statuses = () => [...host.querySelectorAll(".unfiled-row .right")];
    const liveStatus = () => statuses()[40]!.textContent;
    const finishedRenders = () => renderState.mock.calls.filter(([state]) => state === "done").length;
    expect(statuses()).toHaveLength(41);
    expect(statuses()[0]?.textContent).toContain("1d ago");
    expect(liveStatus()).toContain("00:00");
    expect.soft(clockStarts()).toBe(1);
    renderState.mockClear();
    for (let i = 0; i < 6; i++) act(() => vi.advanceTimersByTime(1000));
    expect.soft(finishedRenders()).toBe(0);
    expect(liveStatus()).toContain("00:06");

    const recent = { ...rows[0]!, runId: "recent", endedAt: now + 6000 - 44_000 };
    setRuns([...historic, live, recent]);
    expect(statuses()[41]?.textContent).toContain("just now");
    renderState.mockClear();
    act(() => vi.advanceTimersByTime(1000));
    expect(statuses()[41]?.textContent).toContain("1m ago");
    expect.soft(finishedRenders()).toBe(1);
    setMachines([{ machineId: "box", online: false }]);
    expect(liveStatus()).toContain("Working, machine offline");
    expect(statuses()[40]!.querySelector(".mono")).toBeNull();

    setRuns([]);
    expect(host.querySelectorAll(".unfiled-row")).toHaveLength(0);
    expect.soft(vi.getTimerCount()).toBe(0);
    // Adding rows after idle starts a single fresh interval instead of reusing the last tick.
    act(() => vi.advanceTimersByTime(6000));
    setMachines([{ machineId: "box", online: true }]);
    setRuns([live]);
    expect(statuses()[0]?.textContent).toContain("00:13");
    expect.soft(clockStarts()).toBe(2);
  } finally {
    intervals.mockRestore();
    vi.useRealTimers();
  }
});
