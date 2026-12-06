// @vitest-environment happy-dom
import { act, Profiler } from "react";
import { createRoot } from "react-dom/client";
import { ConvexProvider, type ConvexReactClient } from "convex/react";
import { getFunctionName } from "convex/server";
import { settle } from "@ui-sdk/core/testing";
import { expect, test, vi } from "vitest";
import { FakeConvex } from "../gym/fakeConvex";
import type { Id, MyTeam } from "../lib/api";
import { SessionProvider, ToastProvider } from "../lib/session";
import type { Nav } from "../Shell";
import { RunPanel } from "./RunPanel";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

test("matches filing suggestions from the project list only for an unfiled run with a repository", () => {
  const user = { memberId: "m1", name: "Julio", kind: "person", role: "admin" };
  const team = { teamId: "team1", memberId: "m1", role: "admin", name: "Test" } as unknown as MyTeam;
  const startedAt = Date.now();
  const base = {
    runId: "r1", title: "Example run", state: "working", harness: "claude-code",
    startedAt, stateChangedAt: startedAt, private: false,
  };
  let run: (typeof base & { repo?: string; taskId?: string }) | undefined;
  const first = { name: "Example", projectId: "p1", repos: ["github.com/Owner/Example"] };
  const second = { name: "Alternative", projectId: "p2", repos: ["https://github.com/owner/example"] };
  const unrelated = { name: "Unrelated", projectId: "p3", repos: ["gitlab.example/owner/example"] };
  let projects = [unrelated, first, second];
  const listeners = new Set<() => void>();
  const convex = new FakeConvex(
    (path) => ({
      "teams:members": [user], "runs:get": run, "machines:list": [], "runs:live": [],
      "projects:list": projects,
    })[path],
    undefined, (listener) => { listeners.add(listener); return () => listeners.delete(listener); },
  );
  const watch = vi.spyOn(convex, "watchQuery");
  const watches = (path: string) => watch.mock.calls.some(([query]) => getFunctionName(query) === path);
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  const commits = vi.fn();
  vi.useFakeTimers({ toFake: ["Date", "setInterval", "clearInterval"] });
  vi.setSystemTime(startedAt);
  try {
    act(() => root.render(
      <ConvexProvider client={convex as unknown as ConvexReactClient}>
        <ToastProvider>
          <SessionProvider team={team}>
            <Profiler id="run-panel" onRender={commits}>
              <RunPanel runId={"r1" as Id<"runs">} nav={{} as Nav} onClose={() => {}} />
            </Profiler>
          </SessionProvider>
        </ToastProvider>
      </ConvexProvider>,
    ));
    expect(watches("projects:list")).toBe(false);
    commits.mockClear();
    act(() => vi.advanceTimersByTime(3_000));
    expect(commits).not.toHaveBeenCalled();

    const refresh = () => act(() => { for (const listener of Array.from(listeners)) listener(); });
    const update = (value: typeof run) => {
      watch.mockClear();
      run = value;
      refresh();
    };
    update({ ...base, taskId: "t1", repo: "owner/example" });
    expect(host.textContent).toContain("Example run");
    expect(host.querySelector(".task-state .mono")?.textContent).toBe("00:03");
    expect(watches("projects:list")).toBe(false);
    update(base);
    expect(host.textContent).toContain("File under a task");
    expect(watches("projects:list")).toBe(false);
    update({ ...base, repo: "git@github.com:OWNER/EXAMPLE.git" });
    expect(watches("runs:unfiled")).toBe(false);
    expect(watch.mock.calls.filter(([query]) => getFunctionName(query) === "projects:list")
      .map(([, args]) => args)).toContainEqual({ teamId: "team1" });
    expect(host.textContent).toContain("File in Example");
    expect(host.textContent).not.toContain("File in Alternative");

    projects = [unrelated, second];
    refresh();
    expect(host.textContent).not.toContain("File in Example");
    expect(host.textContent).toContain("File in Alternative");
    projects = [unrelated];
    refresh();
    expect(host.textContent).not.toContain("File in Alternative");
    expect(host.textContent).not.toContain("probably belongs there");

    projects = [first];
    refresh();
    expect(host.textContent).toContain("File in Example");
    update({ ...base, taskId: "t1", repo: "owner/example" });
    expect(host.textContent).not.toContain("File in Example");
    expect(host.textContent).not.toContain("probably belongs there");
    watch.mockClear();
    refresh();
    expect(watches("projects:list")).toBe(false);
  } finally {
    act(() => root.unmount());
    vi.useRealTimers();
    host.remove();
  }
});

test("only watches machine status when the run can display it", () => {
  const user = { memberId: "m1", name: "Julio", kind: "person", role: "admin" };
  const team = { teamId: "team1", memberId: "m1", role: "admin", name: "Test" } as unknown as MyTeam;
  const startedAt = Date.now();
  const base = {
    runId: "r1", title: "Example run", state: "working", harness: "claude-code",
    startedAt, stateChangedAt: startedAt, private: false,
  };
  const machine = { machineId: "box", name: "Example box" };
  const listeners = new Set<() => void>();
  let run: (typeof base & { machine?: typeof machine; terminalId?: string; threadRef?: string; stopConfirmation?: "pending"; stopFailure?: "refused" }) | undefined;
  let online = false;
  const convex = new FakeConvex(
    (path) => ({
      "teams:members": [user], "runs:get": run, "runs:live": [],
      "machines:list": [{ ...machine, online, t3: { state: "needs_pairing", reason: "revoked" } }],
    })[path],
    undefined, (listener) => { listeners.add(listener); return () => listeners.delete(listener); },
  );
  let machineWatches = 0;
  const watchQuery = convex.watchQuery.bind(convex);
  vi.spyOn(convex, "watchQuery").mockImplementation((query, args) => {
    const watch = watchQuery(query, args);
    if (getFunctionName(query) !== "machines:list") return watch;
    return {
      ...watch,
      onUpdate(listener) {
        const stop = watch.onUpdate(listener);
        machineWatches++;
        return () => {
          machineWatches--;
          stop();
        };
      },
    };
  });
  const refresh = () => {
    act(() => { for (const listener of Array.from(listeners)) listener(); });
  };
  const update = (value: typeof run) => {
    run = value;
    refresh();
  };
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  try {
    act(() => root.render(
      <ConvexProvider client={convex as unknown as ConvexReactClient}>
        <ToastProvider>
          <SessionProvider team={team}>
            <RunPanel runId={"r1" as Id<"runs">} nav={{} as Nav} onClose={() => {}} />
          </SessionProvider>
        </ToastProvider>
      </ConvexProvider>,
    ));
    expect(machineWatches).toBe(0);
    update(base);
    expect(machineWatches).toBe(0);
    expect(host.textContent).toContain("Working");

    update({ ...base, machine, terminalId: "terminal1" });
    expect(machineWatches).toBe(1);
    expect(host.textContent).toContain("Working, machine offline");
    expect(host.textContent).toContain("Mark stopped");

    online = true;
    refresh();
    expect(host.textContent).not.toContain("machine offline");
    expect(host.textContent).not.toContain("Mark stopped");

    const thread = { ...base, machine, threadRef: "t3-thread" };
    update({ ...thread, stopConfirmation: "pending" });
    expect(host.textContent).toContain("Stopping…");
    expect(host.querySelector(".stop-run")).toBeNull();
    online = false;
    refresh();
    expect(host.textContent).toContain("Stop pending, machine offline");
    online = true;
    update({ ...thread, stopFailure: "refused" });
    expect(host.textContent).toContain("Working");
    expect(host.textContent).toContain("The harness refused to stop this run.");
    expect(host.querySelector(".stop-run")?.textContent?.trim()).toBe("Stop");

    update({ ...base, machine, terminalId: "terminal1", state: "done" });
    expect(machineWatches).toBe(0);
    expect(host.textContent).toContain("Done");

    update({ ...base, machine, threadRef: "t3-thread", state: "done" });
    expect(machineWatches).toBe(1);
    expect(host.textContent).toContain("T3 Code needs pairing again");
  } finally {
    act(() => root.unmount());
    host.remove();
  }
});

test("approval waits for the machine snapshot when a run starts waiting", () => {
  const user = { memberId: "m1", name: "Julio", kind: "person", role: "admin" };
  const team = { teamId: "team1", memberId: "m1", role: "admin", name: "Test" } as unknown as MyTeam;
  const machine = { machineId: "box", name: "Example box" };
  const startedAt = Date.now();
  const base = { runId: "r1", title: "Example run", harness: "claude-code", startedAt, stateChangedAt: startedAt, private: false, machine };
  let run = { ...base, state: "done" } as typeof base & {
    state: string;
    prompt?: { kind: "approval"; promptId: string; text: string };
  };
  let machines: { machineId: string; name: string; online: boolean }[] | undefined;
  const listeners = new Set<() => void>();
  const mutation = vi.fn(async () => null);
  const convex = new FakeConvex(
    (path) => ({
      "teams:members": [user], "runs:get": run, "runs:live": [], "machines:list": machines,
    })[path],
    mutation, (listener) => { listeners.add(listener); return () => listeners.delete(listener); },
  );
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  const refresh = () => act(() => { for (const listener of Array.from(listeners)) listener(); });
  const approvalButtons = () => Array.from(host.querySelectorAll(".prompt-box button"), (b) => b.textContent);
  try {
    act(() => root.render(
      <ConvexProvider client={convex as unknown as ConvexReactClient}>
        <ToastProvider>
          <SessionProvider team={team}>
            <RunPanel runId={"r1" as Id<"runs">} nav={{} as Nav} onClose={() => {}} />
          </SessionProvider>
        </ToastProvider>
      </ConvexProvider>,
    ));
    expect(approvalButtons()).toEqual([]);
    run = { ...base, state: "waiting", prompt: { kind: "approval", promptId: "prompt1", text: "Approve sample action?" } };
    refresh();
    expect(approvalButtons()).toEqual([]);
    expect(host.textContent).toContain("Checking whether Example box is online");

    machines = [{ ...machine, online: false }];
    refresh();
    expect(approvalButtons()).toEqual([]);
    expect(host.textContent).toContain("Example box is offline, so an answer can't reach it.");

    machines = [{ ...machine, online: true }];
    refresh();
    expect(approvalButtons()).toEqual(["Allow", "Deny"]);
    expect(mutation).not.toHaveBeenCalled();
  } finally {
    act(() => root.unmount());
    host.remove();
  }
});

function runDrawer(live = false) {
  const user = { memberId: "m1", name: "Julio", kind: "person", role: "admin" };
  const team = { teamId: "team1", memberId: "m1", role: "admin", name: "Test" } as unknown as MyTeam;
  const startedAt = Date.now();
  const run = {
    runId: "r1", title: "Example run", state: live ? "working" : "done", harness: "claude-code",
    repo: "owner/example", startedAt, stateChangedAt: startedAt, private: false,
    ...(live ? { driver: user, joined: true } : {}),
  };
  type Result = null | { channelId: string };
  const attempts: { reject: (error: Error) => void; resolve: (value: Result) => void }[] = [];
  const mutation = vi.fn((_path: string, _args: Record<string, unknown>) =>
    new Promise<Result>((resolve, reject) => attempts.push({ reject, resolve })),
  );
  const nextRun = { ...run, runId: "r2", title: "Next run" };
  const project = { name: "Example", projectId: "p1", repos: ["https://github.com/Owner/Example"] };
  const liveRuns = live ? [run, nextRun].map(({ runId, title }) => ({
    runId, label: title, driver: user, hears: "anyone", hearsYou: true, hearing: "mid_task",
  })) : [];
  const convex = new FakeConvex((path, args) => ({
    "teams:members": [user], "runs:get": args.runId === "r2" ? nextRun : run,
    "machines:list": [], "runs:live": liveRuns, "runs:inbox": { waiting: 0 }, "projects:list": [project], "tasks:openChoices": [],
  })[path], mutation);
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  const close = vi.fn(() => show(null));
  const go = vi.fn();
  // Shell unmounts the drawer on close and keys each open drawer by run ID.
  function show(runId: string | null) {
    root.render(
      <ConvexProvider client={convex as unknown as ConvexReactClient}>
        <ToastProvider>
          <SessionProvider team={team}>
            {runId && <RunPanel key={runId} runId={runId as Id<"runs">} nav={{ go } as unknown as Nav} onClose={close} />}
          </SessionProvider>
        </ToastProvider>
      </ConvexProvider>,
    );
  }
  const button = (label: string) => [...document.querySelectorAll("button")].find((b) => b.textContent?.trim() === label)!;
  return { show, close, go, attempts, mutation, host, button, cleanup: () => { act(() => root.unmount()); host.remove(); } };
}

test("quick filing from the run drawer sends one request and closes only after success", async () => {
  const { show, close, attempts, mutation, button, cleanup } = runDrawer();
  try {
    await act(() => show("r1"));
    const quick = button("File in Example");
    expect(quick).toBeDefined();
    await act(() => { quick.click(); quick.click(); });
    expect(mutation).toHaveBeenCalledTimes(1);
    expect(mutation).toHaveBeenCalledWith("runs:file", {
      teamId: "team1", runId: "r1", newTask: { title: "Example run", projectId: "p1" },
    });
    expect(quick.hasAttribute("data-pending")).toBe(true);
    expect(close).not.toHaveBeenCalled();

    await act(() => attempts[0]!.reject(new Error("Try again")));
    expect(quick.hasAttribute("data-pending")).toBe(false);
    expect(close).not.toHaveBeenCalled();
    await act(() => quick.click());
    expect(mutation).toHaveBeenCalledTimes(2);
    await act(() => attempts[1]!.resolve(null));
    expect(close).toHaveBeenCalledTimes(1);
  } finally {
    cleanup();
  }
});

test.each([
  ["suggestion", "r1"],
  ["suggestion", "r2"],
  ["dialog", "r2"],
])("late %s filing cannot dismiss a replacement drawer (%s)", async (via, replacement) => {
  const { show, close, attempts, mutation, host, button, cleanup } = runDrawer();
  const title = () => host.querySelector(".drawer-title")?.textContent;
  async function click(label: string) {
    await act(() => button(label).click());
    await act(() => settle());
  }
  async function submit() {
    if (via === "dialog") {
      await click("File under a task…");
      await click("New task");
      await click("File run");
    } else {
      await click("File in Example");
    }
  }
  try {
    await act(() => show("r1"));
    await submit();
    expect(mutation).toHaveBeenCalledTimes(1);
    await act(() => show(null));
    await act(() => show(replacement));
    const expected = replacement === "r1" ? "Example run" : "Next run";
    expect(title()).toBe(expected);
    await act(() => attempts[0]!.resolve(null));
    expect(title()).toBe(expected);
    expect(close).not.toHaveBeenCalled();

    await submit();
    expect(mutation).toHaveBeenCalledTimes(2);
    expect(mutation.mock.calls[1]?.[1].runId).toBe(replacement);
    if (via === "dialog") expect(mutation.mock.calls[1]?.[1].newTask).toMatchObject({ projectId: "p1" });
    await act(() => attempts[1]!.resolve(null));
    expect(title()).toBeUndefined();
    expect(close).toHaveBeenCalledTimes(1);
  } finally {
    cleanup();
  }
});

test.each([null, "r1", "r2"])("a late direct chat cannot navigate after the drawer closes (replacement: %s)", async (replacement) => {
  const { show, go, attempts, mutation, button, cleanup } = runDrawer(true);
  try {
    await act(() => show("r1"));
    await act(() => button("Message this run").click());
    expect(mutation).toHaveBeenCalledWith("channels:openDirect", {
      teamId: "team1", memberIds: [], runIds: ["r1"],
    });
    await act(() => show(null));
    if (replacement) await act(() => show(replacement));
    await act(() => attempts[0]!.resolve({ channelId: "old-chat" }));
    expect(go).not.toHaveBeenCalled();
    if (replacement) {
      await act(() => button("Message this run").click());
      expect(mutation.mock.calls[1]?.[1].runIds).toEqual([replacement]);
      await act(() => attempts[1]!.resolve({ channelId: "new-chat" }));
      expect(go).toHaveBeenCalledExactlyOnceWith({ name: "channel", channelId: "new-chat" });
    }
  } finally {
    cleanup();
  }
});

test("direct chat ignores repeat clicks in flight and can retry after failure", async () => {
  const { show, go, attempts, mutation, button, cleanup } = runDrawer(true);
  try {
    await act(() => show("r1"));
    const open = button("Message this run");
    await act(() => { open.click(); open.click(); });
    expect(mutation).toHaveBeenCalledTimes(1);
    expect(open.hasAttribute("data-pending")).toBe(true);
    await act(() => attempts[0]!.reject(new Error("Try again")));
    expect(open.hasAttribute("data-pending")).toBe(false);
    expect(go).not.toHaveBeenCalled();
    await act(() => open.click());
    expect(mutation).toHaveBeenCalledTimes(2);
    await act(() => attempts[1]!.resolve({ channelId: "retry-chat" }));
    expect(go).toHaveBeenCalledExactlyOnceWith({ name: "channel", channelId: "retry-chat" });
  } finally {
    cleanup();
  }
});

test("watches live chat only when the run could be addressed", () => {
  const user = { memberId: "m1", name: "Julio", kind: "person", role: "admin" };
  const team = { teamId: "team1", memberId: "m1", role: "admin", name: "Test" } as unknown as MyTeam;
  const now = Date.now();
  const base = {
    runId: "r1", title: "Example run", harness: "claude-code", state: "done",
    startedAt: now, stateChangedAt: now, private: false, driver: user,
  };
  let run: (Omit<typeof base, "driver"> & {
    driver?: typeof user; joined?: boolean; endedAt?: number; threadRef?: string; terminalId?: string;
  }) | undefined;
  const listeners = new Set<() => void>();
  const convex = new FakeConvex(
    (path) => ({ "teams:members": [user], "runs:get": run, "runs:live": [] })[path],
    undefined, (listener) => { listeners.add(listener); return () => listeners.delete(listener); },
  );
  let liveWatches = 0;
  const watchQuery = convex.watchQuery.bind(convex);
  vi.spyOn(convex, "watchQuery").mockImplementation((query, args) => {
    const watch = watchQuery(query, args);
    if (getFunctionName(query) !== "runs:live") return watch;
    return {
      ...watch,
      onUpdate(listener) {
        const stop = watch.onUpdate(listener);
        liveWatches++;
        return () => { liveWatches--; stop(); };
      },
    };
  });
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  const update = (value: typeof run, expected: number) => {
    run = value;
    act(() => { for (const listener of Array.from(listeners)) listener(); });
    expect(liveWatches).toBe(expected);
  };
  try {
    act(() => root.render(
      <ConvexProvider client={convex as unknown as ConvexReactClient}>
        <ToastProvider>
          <SessionProvider team={team}>
            <RunPanel runId={"r1" as Id<"runs">} nav={{} as Nav} onClose={() => {}} />
          </SessionProvider>
        </ToastProvider>
      </ConvexProvider>,
    ));
    expect(liveWatches).toBe(0);
    update(base, 0);
    const { driver: _driver, ...withoutDriver } = base;
    update({ ...withoutDriver, joined: true, state: "unknown" }, 0);
    update({ ...base, joined: true, endedAt: now, terminalId: "terminal" }, 0);
    update({ ...base, state: "stopped", threadRef: "t3" }, 0);
    update({ ...base, harness: "a2a", joined: true }, 0);
    update({ ...base, joined: true, state: "unknown" }, 1);
    update({ ...base, joined: true, endedAt: now }, 0);
    update({ ...base, threadRef: "t3" }, 1);
    update({ ...base, terminalId: "terminal", state: "failed", private: true }, 1);
    update(undefined, 0);
  } finally {
    act(() => root.unmount());
    host.remove();
  }
});

test("same-timestamp approval replacement does not inherit the previous answer or its in-flight UI", async () => {
  const user = { memberId: "m1", name: "Julio", kind: "person", role: "admin" };
  const team = { teamId: "team1", memberId: "m1", role: "admin", name: "Test" } as unknown as MyTeam;
  const now = Date.now();
  const view = (promptId: string, attempt?: "pending" | "unknown" | "refused") => ({
    runId: "r1", harness: "codex", state: "waiting", startedAt: now, stateChangedAt: now, private: false,
    prompt: { kind: "approval", promptId, text: `Review ${promptId}` },
    approvalAttempt: attempt && { promptId, answer: "allow", status: attempt },
  });
  let run = view("first");
  const listeners = new Set<() => void>();
  const calls: (() => void)[] = [];
  const mutation = vi.fn((_path: string, _args: Record<string, unknown>) =>
    new Promise<null>((resolve) => calls.push(() => resolve(null))),
  );
  const convex = new FakeConvex(
    (path) => ({ "teams:members": [user], "runs:get": run })[path],
    mutation,
    (listener) => { listeners.add(listener); return () => listeners.delete(listener); },
  );
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  const button = (label: string) =>
    [...host.querySelectorAll<HTMLButtonElement>(".prompt-box button")].find((b) => b.textContent?.trim() === label);
  const update = (next: typeof run) => {
    run = next;
    act(() => { for (const listener of Array.from(listeners)) listener(); });
  };
  try {
    await act(() => root.render(
      <ConvexProvider client={convex as unknown as ConvexReactClient}>
        <ToastProvider>
          <SessionProvider team={team}>
            <RunPanel runId={"r1" as Id<"runs">} nav={{} as Nav} onClose={() => {}} />
          </SessionProvider>
        </ToastProvider>
      </ConvexProvider>,
    ));
    const allow = button("Allow")!, deny = button("Deny")!;
    await act(() => { allow.click(); deny.click(); });
    expect(mutation).toHaveBeenCalledExactlyOnceWith("inbox:answer", {
      teamId: "team1", runId: "r1", answer: "allow", promptId: "first",
    });
    update(view("first", "unknown"));
    expect(button("Allow")).toBeUndefined();
    expect(host.textContent).toContain("Check it in T3 Code");

    update(view("second"));
    expect(host.textContent).not.toContain("Check it in T3 Code");
    await act(() => button("Deny")!.click());
    expect(mutation).toHaveBeenNthCalledWith(2, "inbox:answer", {
      teamId: "team1", runId: "r1", answer: "deny", promptId: "second",
    });
    await act(() => calls[0]!());
    expect(button("Allow")?.disabled).toBe(true);
    await act(() => calls[1]!());
    update(view("second", "refused"));
    expect(host.textContent).toContain("T3 Code refused");
    expect(button("Allow")?.disabled).toBe(false);
  } finally {
    act(() => root.unmount());
    host.remove();
  }
});
