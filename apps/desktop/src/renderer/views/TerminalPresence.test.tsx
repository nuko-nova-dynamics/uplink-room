// @vitest-environment happy-dom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { ConvexProvider, type ConvexReactClient } from "convex/react";
import { afterEach, expect, test, vi } from "vitest";
import { FakeConvex } from "../gym/fakeConvex";
import type { Id, MyTeam } from "../lib/api";
import { SessionProvider, ToastProvider } from "../lib/session";
import type { Nav } from "../Shell";
import { TerminalView } from "./TerminalView";

const { drawn } = vi.hoisted(() => ({ drawn: vi.fn() }));
// Capture only replayed output. The fake screen cannot generate keystrokes or replies.
vi.mock("@xterm/xterm", () => {
  const subscription = () => ({ dispose() {} });
  return {
    Terminal: class {
      parser = { registerCsiHandler: subscription };
      onResize = subscription;
      onKey = subscription;
      onData = subscription;
      loadAddon() {}
      open() {}
      dispose() {}
      write = drawn;
    },
  };
});
vi.mock("@xterm/addon-fit", () => ({ FitAddon: class { fit() {} } }));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root | undefined;
afterEach(() => {
  if (root) act(() => root?.unmount());
  root = undefined;
  document.body.replaceChildren();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  drawn.mockClear();
});

type Status = "starting" | "live" | "failed" | "ended";

async function mount(initial?: Status) {
  vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
  if (!globalThis.ResizeObserver) {
    vi.stubGlobal("ResizeObserver", class {
      observe() {}
      disconnect() {}
    });
  }
  const viewer = { memberId: "viewer", name: "Rosa", kind: "person" };
  const driver = { memberId: "driver", name: "Ana", kind: "person" };
  const team = { teamId: "team", memberId: viewer.memberId, role: "member", name: "Room" } as unknown as MyTeam;
  const terminalId = "recorded-terminal" as Id<"terminals">;
  const listeners = new Set<() => void>();
  const mutations = vi.fn(async (_path: string, _args: unknown) => null);
  let status = initial;
  const fake = new FakeConvex(
    (path, args) => {
      switch (path) {
        case "teams:members": return [viewer, driver];
        case "terminals:get":
          return status
            ? { title: "Terminal history", tool: "codex", status, access: "watch", driver, startedBy: driver, watching: [] }
            : undefined;
        case "terminals:output":
          return { chunks: args["afterSeq"] === 0 ? [{ seq: 1, data: "Saved output" }] : [], outputSeq: 1 };
        case "terminals:inputLog":
          return { page: [{ at: 1, by: driver, data: "recorded input", kind: "typed" }], isDone: true, continueCursor: "" };
        default: return [];
      }
    },
    mutations,
    (notify) => {
      listeners.add(notify);
      return () => listeners.delete(notify);
    },
  );
  const host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
  await act(() => root?.render(
    <ConvexProvider client={fake as unknown as ConvexReactClient}>
      <ToastProvider>
        <SessionProvider team={team}><TerminalView terminalId={terminalId} nav={{} as Nav} /></SessionProvider>
      </ToastProvider>
    </ConvexProvider>,
  ));
  return {
    host, mutations,
    expectedCall: ["terminals:watch", { teamId: team.teamId, terminalId }],
    async transition(next: Status) {
      await act(() => {
        status = next;
        Array.from(listeners).forEach((notify) => notify());
      });
    },
    async wait(milliseconds: number) {
      await act(() => { vi.advanceTimersByTime(milliseconds); });
    },
    async unmount() {
      await act(() => root?.unmount());
      root = undefined;
    },
  };
}

test("sends one terminal heartbeat when starting, keeps its cadence into live, and stops on end", async () => {
  const ui = await mount();
  await ui.wait(30_000);
  expect(ui.mutations).not.toHaveBeenCalled();
  await ui.transition("starting");
  expect(ui.mutations.mock.calls).toEqual([ui.expectedCall]);
  await ui.wait(10_000);
  await ui.transition("live");
  expect(ui.mutations.mock.calls).toEqual([ui.expectedCall]);
  await ui.wait(5_000);
  expect(ui.mutations.mock.calls).toEqual([ui.expectedCall, ui.expectedCall]);
  await ui.transition("ended");
  await ui.wait(30_000);
  expect(ui.mutations).toHaveBeenCalledTimes(2);
  expect(ui.host.querySelector(".ended-note")?.textContent).toContain("Terminal ended.");
});

test.each(["ended", "failed"] as const)("%s terminal: replays output and activity without a heartbeat", async (status) => {
  const ui = await mount(status);
  const activity = ui.host.querySelector<HTMLButtonElement>(".rail-toggle")!;
  expect(activity.textContent).toContain("Activity");
  await act(() => activity.click());
  expect(ui.host.querySelector(".terminal-side")?.textContent).toContain("recorded input");
  expect(drawn).toHaveBeenCalledWith("Saved output", expect.any(Function));
  await ui.wait(30_000);
  expect(ui.mutations).not.toHaveBeenCalled();
});

test("unmount clears the heartbeat even for a live terminal", async () => {
  const ui = await mount("live");
  expect(ui.mutations.mock.calls).toEqual([ui.expectedCall]);
  await ui.unmount();
  await ui.wait(30_000);
  expect(ui.mutations.mock.calls).toEqual([ui.expectedCall]);
});
