// @vitest-environment happy-dom
/**
 * Settling from the task panel: one press sends one settle, and once the room has it the panel
 * shows the task as settled instead of offering Settle again. The panel is a modal side panel
 * (UI SDK's Dialog, inline) that Escape closes. Its owner can keep a task's only
 * run, which closes it. Giving a task to a roster agent
 * (ADR 0044): Start a run lists every agent in the roster and sends runs.start via "agent".
 */
import { act, Profiler, type ComponentProps } from "react";
import { createRoot, type Root } from "react-dom/client";
import { ConvexProvider, type ConvexReactClient } from "convex/react";
import { getFunctionName, type FunctionReference } from "convex/server";
import { afterEach, expect, test, vi } from "vitest";
import { settle } from "@ui-sdk/core/testing";
import type { Id, MyTeam } from "../lib/api";
import { SessionProvider, ToastProvider } from "../lib/session";
import { FakeConvex } from "../gym/fakeConvex";
import type { Nav } from "../Shell";
import { StartRunDialog, TaskPanel } from "./TaskPanel";

const { renderRunState } = vi.hoisted(() => ({ renderRunState: vi.fn() }));
vi.mock("../components/Faces", async (original) => {
  const faces = await original<typeof import("../components/Faces")>();
  const StateIcon = (props: ComponentProps<typeof faces.StateIcon>) => {
    if (props.withLabel) renderRunState(props.state);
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

const team = { teamId: "team1", memberId: "m1", role: "admin", name: "Nuko Nova" } as unknown as MyTeam;
const julio = { memberId: "m1", name: "Julio", kind: "person" as const, role: "admin" };
const axel = { memberId: "m2", name: "Axel", kind: "person" as const, role: "member" };
const dayAgo = Date.now() - 86_400_000;

function run(runId: string, state: "done" | "failed") {
  return {
    runId,
    harness: "claude-code",
    state,
    private: false,
    driver: axel,
    startedAt: dayAgo,
    stateChangedAt: dayAgo,
    endedAt: dayAgo,
    canReply: false,
    settled: false,
    ...(state === "failed" ? { failReason: "Agent error" } : {}),
  };
}

/** "Fix Agent error", owned by Axel: 3 runs, 1 failed a day ago and 2 done. */
function task(settled: boolean) {
  return {
    taskId: "task1",
    title: "Fix Agent error",
    private: false,
    owner: axel,
    createdBy: julio,
    createdAt: dayAgo,
    state: "failed",
    settled,
    column: settled ? "done" : "needs_someone",
    waitingOn: [],
    runs: [run("r1", "failed"), run("r2", "done"), run("r3", "done")],
  };
}

function mount(
  fixture: (settled: boolean) => unknown = task,
  activity: (args: Record<string, unknown>) => unknown = () => undefined,
) {
  let settled = false;
  const listeners = new Set<() => void>();
  const settles: { args: Record<string, unknown>; resolve: () => void }[] = [];
  const historyWatches = new Map<() => void, Record<string, unknown>>();
  class ObservedConvex extends FakeConvex {
    override watchQuery(query: FunctionReference<"query">, args: Record<string, unknown> = {}) {
      const watch = super.watchQuery(query, args);
      if (getFunctionName(query) !== "activity:list") return watch;
      return {
        ...watch,
        onUpdate(listener: () => void) {
          const stop = watch.onUpdate(listener);
          historyWatches.set(listener, args);
          return () => { historyWatches.delete(listener); stop(); };
        },
      };
    }
  }
  const convex = new ObservedConvex(
    (udfPath, args) => udfPath === "activity:list" ? activity(args) :
      ({ "teams:members": [julio, axel], "tasks:get": fixture(settled), "projects:list": [], "machines:list": [] })[udfPath],
    (udfPath, args) => {
      if (udfPath !== "inbox:settle") return Promise.resolve(null);
      return new Promise((resolve) =>
        settles.push({
          args,
          // The room stores it and the subscription updates before the mutation answers, as Convex does.
          resolve: () => {
            settled = true;
            for (const listener of listeners) listener();
            resolve(null);
          },
        }),
      );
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
  act(() =>
    root.render(
      <ConvexProvider client={convex as unknown as ConvexReactClient}>
        <ToastProvider>
          <SessionProvider team={team}>
            <TaskPanel taskId={"task1" as Id<"tasks">} nav={{} as Nav} onClose={() => {}} />
          </SessionProvider>
        </ToastProvider>
      </ConvexProvider>,
    ),
  );
  const settleButton = () =>
    [...host.querySelectorAll<HTMLButtonElement>(".drawer-head button")].find((b) => b.textContent?.trim() === "Settle");
  const toasts = () => [...document.querySelectorAll(".toast")].map((t) => t.textContent?.trim());
  return {
    host, settles, settleButton, toasts, historyWatches,
    refresh: () => act(() => { for (const listener of listeners) listener(); }),
  };
}

function historyTrigger(host: HTMLElement) {
  return [...host.querySelectorAll("button")].find((button) => button.textContent === "Task handoff history");
}

test("handoff history watches only when opened and labels only recent events about this visible task", () => {
  type Event = { action: string; target: string; at: number; details: object };
  let recent: Event[] | undefined;
  let hidden = false;
  const { host, historyWatches, refresh } = mount(
    (settled) => ({ ...task(settled), private: hidden }),
    () => recent,
  );
  const trigger = historyTrigger(host);
  expect(trigger?.getAttribute("aria-expanded")).toBe("false");
  expect(historyWatches.size).toBe(0);
  act(() => { trigger!.focus(); trigger!.click(); });
  expect(document.activeElement).toBe(trigger);
  expect(trigger?.getAttribute("aria-expanded")).toBe("true");
  expect([...historyWatches.values()]).toEqual([{ teamId: "team1", target: "task1", limit: 30 }]);
  expect(host.textContent).toContain("Loading handoff history");

  recent = [
    { action: "task.run_kept", target: "task1", at: dayAgo + 6, details: { prompt: "not heading text" } },
    { action: "task.title_changed", target: "task1", at: dayAgo + 5, details: {} },
    { action: "task.queued", target: "other", at: dayAgo + 4, details: {} },
    { action: "task.queue_started", target: "task1", at: dayAgo + 3, details: {} },
    { action: "task.unqueued", target: "task1", at: dayAgo + 2, details: {} },
    { action: "task.queued", target: "task1", at: dayAgo + 1, details: {} },
  ];
  refresh();
  const history = host.querySelector('[aria-label="Recent handoffs"]');
  expect(history).not.toBeNull();
  expect([...history!.querySelectorAll("li")].map((row) => row.lastChild?.textContent)).toEqual([
    "Task closed, run kept", "Run launch requested", "Removed from the queue", "Queued for a machine",
  ]);
  expect(host.textContent).toContain("Older handoffs may not appear");
  expect(host.textContent).not.toContain("not heading text");
  expect(host.textContent).not.toContain("task.title_changed");
  act(() => trigger!.click());
  expect(historyWatches.size).toBe(0);
  expect(host.querySelector('[aria-label="Recent handoffs"]')).toBeNull();

  act(() => trigger!.click());
  expect(historyWatches.size).toBe(1);
  hidden = true;
  refresh();
  expect(historyTrigger(host)).toBeUndefined();
  expect(historyWatches.size).toBe(0);
  expect(host.querySelector('[aria-label="Recent handoffs"]')).toBeNull();
});

test("a partial or unavailable handoff history does not replace the task", () => {
  let unavailable = false;
  const { host, refresh } = mount(task, () => {
    if (unavailable) throw new Error("Raw backend details about the missing history index");
    return Array.from({ length: 30 }, (_, i) => ({
      action: "task.other", target: "task1", at: dayAgo + i, details: {},
    }));
  });
  act(() => historyTrigger(host)!.click());
  expect(host.textContent).toContain("No handoff events in recent task activity.");
  expect(host.textContent).toContain("Older handoffs may not appear.");

  unavailable = true;
  refresh();
  expect(host.textContent).toContain("Couldn't load handoff history.");
  expect(host.textContent).not.toContain("Raw backend details");
  expect(host.textContent).toContain("Fix Agent error");
});

test("the task clock sleeps while loading or empty and wakes with the first run", () => {
  vi.useFakeTimers({ toFake: ["Date", "setInterval", "clearInterval"] });
  try {
    const startedAt = Date.now();
    const listeners = new Set<() => void>();
    const answers: Record<string, unknown> = {
      "teams:members": [julio, axel], "projects:list": [], "machines:list": [],
    };
    const convex = new FakeConvex(
      (path) => answers[path], undefined,
      (listener) => { listeners.add(listener); return () => listeners.delete(listener); },
    );
    const update = (runs: unknown[]) => {
      answers["tasks:get"] = { ...task(false), state: "working", runs };
      act(() => { for (const listener of listeners) listener(); });
    };
    const host = document.createElement("div");
    document.body.append(host);
    const root = createRoot(host);
    roots.push(root);
    const commits = vi.fn();
    act(() =>
      root.render(
        <ConvexProvider client={convex as unknown as ConvexReactClient}>
          <ToastProvider>
            <SessionProvider team={team}>
              <Profiler id="task-panel" onRender={commits}>
                <TaskPanel taskId={"task1" as Id<"tasks">} nav={{} as Nav} onClose={() => {}} />
              </Profiler>
            </SessionProvider>
          </ToastProvider>
        </ConvexProvider>,
      ),
    );
    const expectNoTicks = () => {
      commits.mockClear();
      act(() => vi.advanceTimersByTime(3_000));
      expect(commits).not.toHaveBeenCalled();
    };
    expectNoTicks(); // no task result yet
    update([]);
    expect(host.textContent).toContain("No runs yet");
    expectNoTicks();

    update([{ ...run("r1", "done"), state: "working", startedAt, stateChangedAt: startedAt, endedAt: undefined }]);
    const elapsed = () => host.querySelector(".run-card-state .mono")?.textContent;
    expect(elapsed()).toBe("00:06"); // fresh immediately, before the first interval
    act(() => vi.advanceTimersByTime(1_000));
    expect(elapsed()).toBe("00:07");
    update([]);
    expectNoTicks(); // remove the interval when the last run disappears
  } finally {
    vi.useRealTimers();
  }
});

test("task card clocks redraw only changed age labels and approval delivery", () => {
  vi.useFakeTimers({ toFake: ["Date", "setInterval", "clearInterval"] });
  try {
    const start = Date.now();
    renderRunState.mockClear();
    const historic = Array.from({ length: 40 }, (_, i) => run(`old-${i}`, "done"));
    let currentRuns: unknown[] = historic;
    const { host, refresh } = mount(() => ({ ...task(false), state: "done", runs: currentRuns }));
    const count = () => renderRunState.mock.calls.filter(([state]) => state === "done").length;
    expect(count()).toBeGreaterThanOrEqual(40);
    expect(host.querySelector(".run-card-state")?.textContent).toContain("1d ago");
    renderRunState.mockClear();
    for (let i = 0; i < 6; i++) act(() => vi.advanceTimersByTime(1000));
    expect(count()).toBe(0);

    const now = start + 6_000;
    const recent = { ...run("recent", "done"), endedAt: now - 44_000 };
    const waiting = {
      ...run("waiting", "done"), state: "waiting", endedAt: undefined, stateChangedAt: now,
      prompt: { kind: "approval", promptId: "prompt-one", text: "Review this step" },
      lastAnswer: { at: now, answer: "allow", by: julio },
    };
    currentRuns = [...historic, recent, waiting];
    refresh();
    const recentTime = () => host.querySelectorAll(".run-card-state")[40]?.textContent;
    const prompt = () => host.querySelector(".prompt-box")?.textContent;
    const button = () =>
      [...host.querySelectorAll("button")].find((b) => b.textContent?.trim() === "Allow");
    expect(recentTime()).toContain("just now");
    expect(prompt()).toContain("Waiting for the machine to go on");
    expect(button()).toBeUndefined();

    renderRunState.mockClear();
    act(() => vi.advanceTimersByTime(1000));
    expect(recentTime()).toContain("1m ago");
    expect(count()).toBe(1); // Only the recently finished card changes.
    act(() => vi.advanceTimersByTime(13_999));
    expect(button()).toBeUndefined();
    act(() => vi.advanceTimersByTime(1));
    expect(prompt()).toContain("Couldn't deliver your answer");
    expect(button()).toBeDefined();
  } finally {
    vi.useRealTimers();
  }
});

test("an agent-only task leaves the clock to its chat", () => {
  vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
  const intervals = vi.spyOn(globalThis, "setInterval");
  try {
    const chat = {
      ...run("agent-run", "done"),
      harness: "a2a",
      a2a: {
        agent: { agentId: "agent-one", name: "Fixture agent" },
        artifacts: [], messages: [], delivery: "sent", externalState: "TASK_STATE_COMPLETED",
        following: false,
      },
    };
    const { host } = mount(() => ({ ...task(false), state: "done", runs: [chat] }));
    expect(host.querySelector(".a2a-chat")?.textContent).toContain("Fixture agent");
    expect(host.querySelector(".run-card")).toBeNull();
    expect(intervals.mock.calls.map(([, delay]) => delay)).toEqual([60_000]);
  } finally {
    intervals.mockRestore();
    vi.useRealTimers();
  }
});

test("only a live run with a machine subscribes the task drawer to machine presence", () => {
  const listeners = new Set<() => void>();
  const answers: Record<string, unknown> = {
    "teams:members": [julio, axel], "projects:list": [],
    "machines:list": [{ machineId: "box", name: "Box", online: false }],
  };
  let active = 0;
  class CountedConvex extends FakeConvex {
    override watchQuery(query: FunctionReference<"query">, args: Record<string, unknown> = {}) {
      const watch = super.watchQuery(query, args);
      if (getFunctionName(query) !== "machines:list") return watch;
      return {
        ...watch,
        onUpdate: (listener: () => void) => {
          active++;
          const stop = watch.onUpdate(listener);
          return () => { active--; stop(); };
        },
      };
    }
  }
  const convex = new CountedConvex(
    (path) => answers[path], undefined,
    (listener) => { listeners.add(listener); return () => listeners.delete(listener); },
  );
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  roots.push(root);
  act(() =>
    root.render(
      <ConvexProvider client={convex as unknown as ConvexReactClient}>
        <ToastProvider>
          <SessionProvider team={team}>
            <TaskPanel taskId={"task1" as Id<"tasks">} nav={{} as Nav} onClose={() => {}} />
          </SessionProvider>
        </ToastProvider>
      </ConvexProvider>,
    ),
  );
  const update = (runs: unknown[]) => {
    answers["tasks:get"] = { ...task(false), waitingOn: [julio], runs };
    act(() => { for (const notify of listeners) notify(); });
  };
  const local = { ...run("r1", "done"), machine: { machineId: "box", name: "Box" } };
  expect(active).toBe(0); // no task result yet
  update([]);
  expect(active).toBe(0);
  update([{ ...run("r2", "done"), state: "working", endedAt: undefined }, local]);
  expect(active).toBe(0); // machine-less active run, finished machine-backed run
  const waiting = {
    ...local, state: "waiting", endedAt: undefined,
    prompt: { kind: "approval", promptId: "prompt-one", text: "Review this step" },
  };
  const hasButton = (label: string) =>
    [...host.querySelectorAll("button")].some((button) => button.textContent?.trim() === label);
  answers["machines:list"] = undefined;
  update([waiting]);
  expect(active).toBe(1);
  expect(host.querySelector('[role="status"]')?.textContent).toBe("Checking machine status…");
  expect(host.querySelector(".prompt-box")?.textContent).toContain("Review this step");
  expect(host.querySelector(".task-state")?.textContent).not.toContain("on you");
  expect(hasButton("Allow")).toBe(false);
  expect(hasButton("Deny")).toBe(false);
  expect(host.querySelector(".stop-run")).toBeNull();

  // A separate machine-less approval is unaffected by the pending machine query.
  update([waiting, { ...waiting, runId: "r2", machine: undefined }]);
  expect(hasButton("Allow")).toBe(true);
  expect(host.querySelectorAll(".stop-run")).toHaveLength(1);

  answers["machines:list"] = [{ machineId: "box", name: "Box", online: false }];
  update([waiting]);
  expect(host.textContent).not.toContain("Checking machine status");
  expect(host.textContent).toContain("Box is offline, so an answer can't reach it.");
  expect(host.querySelector(".stop-run")?.textContent).toContain("Mark stopped");
  expect(hasButton("Allow")).toBe(false);

  for (const state of ["working", "waiting", "unknown"]) {
    update([{ ...local, state, endedAt: undefined }]);
    expect(active).toBe(1);
    expect(host.textContent).toContain("machine offline");
    expect(host.querySelector(".stop-run")?.textContent).toContain("Mark stopped");
  }
  answers["machines:list"] = [{ machineId: "box", name: "Box", online: true }];
  update([waiting]);
  expect(host.textContent).not.toContain("machine offline");
  expect(host.querySelector(".task-state")?.textContent).toContain("on you");
  expect(hasButton("Allow")).toBe(true);
  expect(hasButton("Deny")).toBe(true);
  expect(host.querySelector(".stop-run")?.textContent?.trim()).toBe("Stop");
  update([{ ...waiting, threadRef: "t3", stopConfirmation: "pending" }]);
  expect(host.querySelector(".run-card-state")?.textContent).toContain("Stopping…");
  expect(host.querySelector(".task-state")?.textContent).not.toContain("on you");
  expect(hasButton("Allow")).toBe(false);
  expect(host.querySelector(".stop-run")).toBeNull();
  update([{ ...waiting, threadRef: "t3", stopFailure: "refused" }]);
  expect(host.querySelector(".run-card")?.textContent).toContain("The harness refused to stop this run.");
  expect(host.querySelector(".stop-run")).not.toBeNull();
  for (const state of ["done", "failed", "stopped"]) {
    update([{ ...local, state }]);
    expect(active).toBe(0);
    expect(host.querySelector(".stop-run")).toBeNull();
  }
});

test("Settle sends once however often it's pressed, then the panel shows the task settled", async () => {
  const { host, settles, settleButton, toasts } = mount();
  expect(host.querySelector(".task-summary")?.textContent).toBe("3 runs: 1 failed, 2 done");
  const button = settleButton()!;
  expect(button).toBeDefined();

  act(() => {
    for (let i = 0; i < 7; i++) button.click();
  });
  expect(settles).toHaveLength(1);
  expect(settles[0]!.args).toMatchObject({ taskId: "task1" });
  // Pending on UI SDK's Button: busy and ignoring presses, not natively disabled.
  expect(settleButton()?.getAttribute("aria-busy")).toBe("true");

  await act(async () => settles[0]!.resolve());

  expect(settleButton()).toBeUndefined();
  expect(host.querySelector(".task-settled")?.textContent?.trim()).toBe("Settled");
  expect(toasts()).toEqual(["Settled"]);
});

test("The panel is a modal side panel over the view: Escape and its close button close it, and only the scrim beside it stays usable", async () => {
  const convex = new FakeConvex(
    (udfPath) =>
      ({ "teams:members": [julio, axel], "tasks:get": task(false), "projects:list": [], "machines:list": [] })[udfPath],
    async () => null,
  );
  const sidebar = document.createElement("nav");
  const host = document.createElement("main");
  document.body.append(sidebar, host);
  const root = createRoot(host);
  roots.push(root);
  const closes = vi.fn();
  act(() =>
    root.render(
      <ConvexProvider client={convex as unknown as ConvexReactClient}>
        <ToastProvider>
          <SessionProvider team={team}>
            <div className="drawer-scrim" />
            <TaskPanel taskId={"task1" as Id<"tasks">} nav={{} as Nav} onClose={closes} />
          </SessionProvider>
        </ToastProvider>
      </ConvexProvider>,
    ),
  );
  await act(() => settle());
  const panel = host.querySelector<HTMLElement>("aside.drawer")!;
  expect(panel.getAttribute("role")).toBe("dialog");
  expect(panel.getAttribute("aria-modal")).toBe("true");
  expect(panel.getAttribute("aria-label")).toBe("Task");
  // Focus starts on the panel, so no control shows a ring before a key is pressed.
  expect(document.activeElement).toBe(panel);
  expect(sidebar.inert).toBe(true);
  expect(host.querySelector<HTMLElement>(".drawer-scrim")!.inert).toBe(false);

  act(() => {
    panel.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  });
  expect(closes).toHaveBeenCalledTimes(1);
  closes.mockClear();
  act(() => host.querySelector<HTMLButtonElement>('button[aria-label="Close task"]')!.click());
  expect(closes).toHaveBeenCalledTimes(1);
});

test("The owner can keep a task's only run, which closes the task", async () => {
  const keeps: Record<string, unknown>[] = [];
  const only = { ...task(false), owner: julio, state: "done", runs: [run("r1", "done")] };
  const convex = new FakeConvex(
    (udfPath) =>
      ({ "teams:members": [julio, axel], "tasks:get": only, "projects:list": [], "machines:list": [] })[udfPath],
    async (udfPath, args) => {
      if (udfPath === "tasks:keepRun") keeps.push(args);
      return null;
    },
  );
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  roots.push(root);
  act(() =>
    root.render(
      <ConvexProvider client={convex as unknown as ConvexReactClient}>
        <ToastProvider>
          <SessionProvider team={team}>
            <TaskPanel taskId={"task1" as Id<"tasks">} nav={{} as Nav} onClose={() => {}} />
          </SessionProvider>
        </ToastProvider>
      </ConvexProvider>,
    ),
  );
  const keep = [...host.querySelectorAll<HTMLButtonElement>("button")].find(
    (b) => b.textContent?.trim() === "Keep this run",
  );
  expect(keep).toBeDefined();

  await act(async () => keep!.click());

  expect(keeps).toEqual([{ teamId: "team1", taskId: "task1", runId: "r1" }]);
});

/** The roster: Icarus over A2A, Grok Bot at its routine webhook, Duet checking in, and a harness that isn't an agent. */
const roster = [
  {
    kind: "agent",
    memberId: "m3",
    agentId: "a-icarus",
    name: "Icarus",
    state: "idle",
    runs: 0,
    reach: "a2a",
  },
  {
    kind: "agent",
    memberId: "m4",
    agentId: "a-grok",
    name: "Grok Bot",
    state: "idle",
    runs: 0,
    reach: "webhook",
  },
  {
    kind: "agent",
    memberId: "m4b",
    agentId: "a-dot",
    name: "Dot",
    state: "idle",
    runs: 0,
    reach: "mcp_events",
  },
  {
    kind: "agent",
    memberId: "m5",
    agentId: "a-duet",
    name: "Duet",
    state: "working",
    runs: 1,
    reach: "checks_in",
  },
  { kind: "harness", name: "claude-code", state: "working", runs: 1, joined: 0 },
];

const readyMachine = {
  machineId: "machine-one" as Id<"machines">,
  name: "Shared box",
  belongsTo: { kind: "team" as const },
  online: true,
  slots: 1,
  slotsInUse: 0,
  mostOpenAccess: "drive" as const,
  sharingStopped: false,
};

function mountStart(
  props: Pick<ComponentProps<typeof StartRunDialog>, "agentId" | "from"> = {},
  machines?: readonly unknown[],
) {
  const listeners = new Set<() => void>();
  const starts: Record<string, unknown>[] = [];
  const answers: Record<string, unknown> = {
    "teams:members": [julio, axel],
    "teams:roster": roster,
    "a2a:list": [
      {
        agentId: "a-icarus",
        agent: { name: "Icarus" },
        status: "ready",
        cardUrl: "https://icarus.example.com",
        cancel: "unsupported",
      },
    ],
    "machines:list": machines,
    "projects:list": [],
    "profiles:mine": [],
  };
  const convex = new FakeConvex(
    (udfPath) => answers[udfPath],
    async (udfPath, args) => {
      if (udfPath === "runs:start") starts.push(args);
      return { runId: "r9", terminalId: undefined };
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
  let closed = false;
  act(() =>
    root.render(
      <ConvexProvider client={convex as unknown as ConvexReactClient}>
        <ToastProvider>
          <SessionProvider team={team}>
            <StartRunDialog
              taskId={"task1" as Id<"tasks">}
              projectId={undefined}
              onClose={() => (closed = true)}
              nav={{} as Nav}
              {...props}
            />
          </SessionProvider>
        </ToastProvider>
      </ConvexProvider>,
    ),
  );
  const buttons = () => [...document.querySelectorAll<HTMLButtonElement>(".dialog button")];
  const button = (text: string) => buttons().find((b) => b.textContent?.trim() === text);
  const updateMachines = (rows: readonly unknown[]) => {
    answers["machines:list"] = rows;
    act(() => {
      for (const listener of listeners) listener();
    });
  };
  return { starts, buttons, button, updateMachines, closed: () => closed };
}

test("Start a run gives the task to any agent in the roster, said by how the room reaches it", async () => {
  const { starts, buttons, button, closed } = mountStart();
  act(() => button("An agent from the roster")!.click());
  const options = buttons().filter((b) => b.classList.contains("machine-option"));
  // Every roster agent, and no harness.
  expect(options.map((o) => o.querySelector(":scope > .face + span")?.textContent)).toEqual([
    "Icarus",
    "Grok Bot",
    "Dot",
    "Duet",
  ]);
  expect(options.map((o) => o.querySelector(".sub")?.textContent)).toEqual([
    "It runs on its own gateway. The room follows its task and shows what it reports. Its gateway can't be asked to stop.",
    "Its routine gets the task. It reports back here.",
    "The room wakes it over MCP Events with the task. It reports back here.",
    "It sees the task when it checks the room.",
  ]);
  expect(button("Give to an agent")?.disabled).toBe(true);

  act(() => options[3]!.click());
  await act(async () => button("Give to Duet")!.click());
  expect(starts).toEqual([{ teamId: "team1", taskId: "task1", via: "agent", agentId: "a-duet" }]);
  expect(closed()).toBe(true);
});

test("Start a run opened for an agent has it picked, and sends what to tell it", async () => {
  const { starts, button } = mountStart({ agentId: "a-grok" as Id<"agents"> });
  expect(
    document.querySelector(".dialog [aria-checked=true].machine-option")?.textContent,
  ).toContain("Grok Bot");
  const box = document.querySelector<HTMLTextAreaElement>("#a2a-prompt")!;
  act(() => {
    const set = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!;
    set.call(box, "Only the CSV export, please.");
    box.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await act(async () => button("Give to Grok Bot")!.click());
  expect(starts).toEqual([
    {
      teamId: "team1",
      taskId: "task1",
      via: "agent",
      agentId: "a-grok",
      prompt: "Only the CSV export, please.",
    },
  ]);
});

test("Start exposes the machine status while loading and when none are linked", () => {
  const { button, updateMachines } = mountStart();
  const start = button("Start run")!;
  const reason = document.querySelector(".dialog-foot [role=status]")!;
  expect(start.disabled).toBe(true);
  expect(reason?.textContent).toBe("Loading machines…");
  expect(start.getAttribute("aria-describedby")).toBe(reason.id);

  updateMachines([]);
  expect(start.disabled).toBe(true);
  expect(document.querySelector(".dialog-foot [role=status]")).toBe(reason);
  expect(reason.textContent).toBe("Pair a machine in Settings to start a run.");

  updateMachines([readyMachine]);
  expect(start.disabled).toBe(false);
  expect(start.hasAttribute("aria-describedby")).toBe(false);
  expect(reason.textContent).toBe("");
});

test.each([
  ["goes offline", { online: false }, "Its bridge is offline."],
  ["fills its last slot", { slotsInUse: 1 }, "No free slot. Pick another machine or ask whoever it belongs to."],
] as const)("Start follows eligibility when the selected machine %s", async (_reason, change, message) => {
  const { starts, button, updateMachines } = mountStart({}, [readyMachine]);
  expect(button("Start run")?.disabled).toBe(false);
  updateMachines([{ ...readyMachine, ...change }]);
  await act(async () => button("Start run")!.click());
  expect(starts).toEqual([]);
  expect(button("Start run")?.disabled).toBe(true);
  expect(document.querySelector(".dialog .machine-option.selected")).toBeNull();
  const reason = document.querySelector(".dialog-foot [role=status]")!;
  expect(reason?.textContent).toBe(`${readyMachine.name}: ${message}`);
  expect(button("Start run")?.getAttribute("aria-describedby")).toBe(reason.id);

  updateMachines([readyMachine]);
  expect(button("Start run")?.disabled).toBe(false);
  expect(button("Start run")?.hasAttribute("aria-describedby")).toBe(false);
  await act(async () => button("Start run")!.click());
  expect(starts).toHaveLength(1);
  expect(starts[0]).toMatchObject({ machineId: readyMachine.machineId, via: "terminal" });
});

test("Run again can't start on the previous machine if it is now offline", async () => {
  const { starts, button } = mountStart(
    { from: { machineId: readyMachine.machineId, harness: "claude-code", via: "terminal", repo: undefined } },
    [{ ...readyMachine, online: false }],
  );
  expect(button("Run again")?.disabled).toBe(true);
  await act(async () => button("Run again")!.click());
  expect(starts).toEqual([]);
});


test("linked project file opens by exact ID; unlinking edits this task, never the source file", async () => {
  const initial = { fileId: "brief-id", name: "Brief.pdf", format: "pdf", size: 2048 };
  const mutate = vi.fn(async () => null);
  const go = vi.fn();
  const client = new FakeConvex((path) => ({
    "teams:members": [julio, axel], "tasks:get": { ...task(false), projectId: "p1", projectFiles: [initial] },
    "projects:list": [{ projectId: "p1", name: "Release" }], "machines:list": [],
  })[path], mutate);
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  roots.push(root);
  act(() => root.render(
    <ConvexProvider client={client as unknown as ConvexReactClient}>
      <ToastProvider><SessionProvider team={team}>
        <TaskPanel taskId={"task1" as Id<"tasks">} nav={{ go } as unknown as Nav} onClose={() => {}} />
      </SessionProvider></ToastProvider>
    </ConvexProvider>,
  ));
  await act(() => settle());
  const linked = host.querySelector<HTMLElement>('section[aria-label="Linked project files"]')!;
  act(() => linked.querySelector("button")!.click());
  expect(go).toHaveBeenCalledExactlyOnceWith({ name: "project", projectId: "p1", fileId: "brief-id" });
  act(() => [...host.querySelectorAll("button")].find((b) => b.textContent?.trim() === "Edit")!.click());
  await act(() => settle());
  act(() => document.querySelector<HTMLButtonElement>('[aria-label="Unlink Brief.pdf"]')!.click());
  await act(async () => [...document.querySelectorAll("button")].find((b) => b.textContent?.trim() === "Save task")!.click());
  expect(mutate).toHaveBeenCalledExactlyOnceWith("tasks:update", {
    teamId: team.teamId, taskId: "task1", title: "Fix Agent error", description: "", removeProjectFileIds: ["brief-id"],
  });
});
