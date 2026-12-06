// @vitest-environment happy-dom
import { act, Profiler } from "react";
import { createRoot, type Root } from "react-dom/client";
import { ConvexProvider, type ConvexReactClient } from "convex/react";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { FakeConvex } from "../../gym/fakeConvex";
import type { MyTeam } from "../../lib/api";
import { SessionProvider } from "../../lib/session";
import { StuckDeletes } from "./CloudMachine";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const empty = { deleting: [], notStopped: [] };
let host: HTMLDivElement;
let root: Root;
beforeEach(() => {
  vi.useFakeTimers({ toFake: ["Date", "setInterval", "clearInterval"] });
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.useRealTimers();
});

function mount(role: "admin" | "member") {
  const listeners = new Set<() => void>();
  const members = [{ memberId: "member1", name: "Fixture" }];
  let settings: { deleting: unknown[]; notStopped: unknown[] } | undefined;
  const read = vi.fn((path: string) => path === "cloudMachines:settings" ? settings : members);
  const convex = new FakeConvex(read, undefined, (listener) => {
    listeners.add(listener);
    return () => listeners.delete(listener);
  });
  const commits = vi.fn();
  function asRole(next: typeof role) {
    const team = { teamId: "team1", memberId: "member1", role: next } as MyTeam;
    act(() => root.render(
      <ConvexProvider client={convex as unknown as ConvexReactClient}>
        <SessionProvider team={team}>
          <Profiler id="warning-list" onRender={commits}><StuckDeletes /></Profiler>
        </SessionProvider>
      </ConvexProvider>,
    ));
  }
  asRole(role);
  return {
    read, asRole,
    update(value: NonNullable<typeof settings>) {
      settings = value;
      act(() => { for (const notify of listeners) notify(); });
    },
    expectAsleep() {
      commits.mockClear();
      act(() => vi.advanceTimersByTime(60_000));
      expect(commits).not.toHaveBeenCalled();
    },
  };
}

test("only admins request the cloud warning settings", () => {
  const view = mount("member");
  expect(view.read).not.toHaveBeenCalledWith("cloudMachines:settings", expect.anything());
  view.expectAsleep();
  view.asRole("admin");
  expect(view.read).toHaveBeenCalledWith("cloudMachines:settings", { teamId: "team1" });
  view.update({ ...empty, notStopped: [{ machineId: "m1", name: "Fixture", since: Date.now() }] });
  expect(host.textContent).toContain("Couldn't stop");
  view.asRole("member");
  expect(host.textContent).toBe("");
  view.expectAsleep();
});

test("no clock while settings load or after the last warning clears", () => {
  const view = mount("admin");
  view.expectAsleep();
  view.update(empty);
  view.expectAsleep();
  view.update({ ...empty, notStopped: [{ machineId: "m1", name: "Fixture", since: Date.now() - 60_000 }] });
  expect(host.textContent).toContain("1m ago");
  act(() => vi.advanceTimersByTime(60_000));
  expect(host.textContent).toContain("2m ago");
  view.update(empty);
  expect(host.textContent).toBe("");
  view.expectAsleep();
});

test("a delete with no attempts becomes visible after five minutes without a new query result", () => {
  const view = mount("admin");
  const since = Date.now();
  view.update({ ...empty, deleting: [{ machineId: "m2", name: "Fixture", since, attempts: 0 }] });
  act(() => vi.advanceTimersByTime(5 * 60_000));
  expect(host.textContent).toBe("");
  act(() => vi.advanceTimersByTime(30_000));
  expect(host.textContent).toContain("Still deleting the cloud machine Fixture");
});
