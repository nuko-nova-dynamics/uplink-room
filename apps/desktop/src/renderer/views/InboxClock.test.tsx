// @vitest-environment happy-dom
import { act, Profiler, type ComponentProps } from "react";
import { createRoot } from "react-dom/client";
import { ConvexProvider, type ConvexReactClient } from "convex/react";
import { expect, test, vi } from "vitest";
import { FakeConvex } from "../gym/fakeConvex";
import type { MyTeam } from "../lib/api";
import { SessionProvider, ToastProvider } from "../lib/session";
import type { Nav } from "../Shell";
import { Inbox } from "./Inbox";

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

const origin = 1_800_000_000_000;
const jul = { memberId: "m1", name: "Julio", kind: "person", role: "admin" };
const team = { teamId: "team1", memberId: "m1", role: "admin", name: "Test" } as unknown as MyTeam;

function task(
  name: string,
  state: "waiting" | "working" | "done" | "stopped",
  extra: Record<string, unknown> = {},
) {
  return {
    taskId: name,
    title: name,
    state,
    changedAt: origin - 42_000,
    waitingOn: [],
    owner: jul,
    runs: [
      {
        runId: `${name}-run`,
        harness: "claude-code",
        driver: jul,
        state,
        startedAt: origin,
        stateChangedAt: origin - 42_000,
        ...extra,
      },
    ],
  };
}

function mount({
  needsYou = [],
  working = [],
  done = [],
  folded = false,
}: {
  needsYou?: ReturnType<typeof task>[];
  working?: ReturnType<typeof task>[];
  done?: ReturnType<typeof task>[];
  folded?: boolean;
} = {}) {
  const fixture: Record<string, unknown> = {
    "teams:members": [jul],
    "inbox:get": { needsYou, working, done },
    "projects:list": [],
    "machines:list": [],
    "teams:roster": [],
    "channels:list": [],
    "members:link": null,
    "tasks:boardPresence": { hasAny: false, hasOpen: false },
  };
  const mutation = vi.fn(() => Promise.resolve(null));
  const convex = new FakeConvex((path) => fixture[path], mutation);
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  const commits = vi.fn();
  vi.useFakeTimers({ toFake: ["Date", "setInterval", "clearInterval"] });
  vi.setSystemTime(origin);
  localStorage.setItem("uplink.inbox.doneOpen", folded ? "0" : "1");
  localStorage.setItem("uplink.inbox.workingOpen", folded ? "0" : "1");
  act(() =>
    root.render(
      <ConvexProvider client={convex as unknown as ConvexReactClient}>
        <ToastProvider>
          <SessionProvider team={team}>
            <Profiler id="inbox" onRender={commits}>
              <Inbox
                nav={{} as Nav}
                groupByProject={false}
                setGroupByProject={() => {}}
                projectFilter="all"
                setProjectFilter={() => {}}
                frozen={false}
              />
            </Profiler>
          </SessionProvider>
        </ToastProvider>
      </ConvexProvider>,
    ),
  );
  commits.mockClear();
  renderState.mockClear();
  return {
    host,
    commits,
    mutation,
    advance: (ms: number) => act(() => vi.advanceTimersByTime(ms)),
    clean: () => {
      act(() => root.unmount());
      host.remove();
      vi.useRealTimers();
      localStorage.clear();
    },
  };
}

test("an empty or fully folded Inbox has no idle clock commits", () => {
  for (const rows of [
    {},
    { done: [task("finished", "done")], working: [task("building", "working")], folded: true },
  ]) {
    const h = mount(rows);
    try {
      expect(h.host.querySelector(".inbox-row")).toBeNull();
      expect(vi.getTimerCount()).toBe(0);
      h.advance(3_000);
      expect(h.commits).not.toHaveBeenCalled();
      if (rows.folded) {
        const expand = [...h.host.querySelectorAll<HTMLButtonElement>("button")].find(
          (button) =>
            button.classList.contains("working-fold") && button.textContent?.includes("working"),
        );
        expect(expand).toBeDefined();
        act(() => expand!.click());
        expect(h.host.querySelector(".row-state .mono")?.textContent).toBe("00:03");
        expect(vi.getTimerCount()).toBe(1);
        const fold = [...h.host.querySelectorAll("button")].find(
          (b) => b.textContent?.trim() === "Fold",
        )!;
        act(() => fold.click());
        expect(vi.getTimerCount()).toBe(0);
      }
    } finally {
      h.clean();
    }
  }
});

test("working clocks tick without repainting unchanged finished rows, and relative ages still advance", () => {
  const h = mount({
    working: [task("building", "working")],
    done: Array.from({ length: 30 }, (_, i) => task(`finished-${i}`, "done")),
  });
  try {
    const active = h.host.querySelector('[aria-label="building"] .row-state')!;
    const stopped = h.host.querySelector('[aria-label="finished-0"] .row-state')!;
    expect(vi.getTimerCount()).toBe(1);
    expect(active.textContent).toContain("00:00");
    expect(stopped.textContent).toContain("just now");
    h.advance(1_000);
    h.advance(1_000);
    expect(active.textContent).toContain("00:02");
    expect(renderState.mock.calls).toEqual([["working"], ["working"]]);
    h.advance(1_000);
    expect(stopped.textContent).toContain("1m ago");
  } finally {
    h.clean();
  }
});

test("each approval stays blocked until its own retry deadline, then the buttons and focused key work", async () => {
  const h = mount({
    needsYou: [
      task("earlier", "waiting", {
        prompt: { kind: "approval", promptId: "earlier-id", text: "Earlier review" },
        lastAnswer: { at: origin - 13_000, by: jul, answer: "allow" },
      }),
      task("later", "waiting", {
        prompt: { kind: "approval", promptId: "later-id", text: "Later review" },
        lastAnswer: { at: origin - 12_000, by: jul, answer: "allow" },
      }),
    ],
  });
  const row = (name: string) => h.host.querySelector(`[aria-label="${name}"]`)!;
  const press = () =>
    act(async () => {
      row("later")
        .querySelector(".inbox-open")!
        .dispatchEvent(new KeyboardEvent("keydown", { key: "a", bubbles: true, cancelable: true }));
    });
  try {
    const allow = (name: string) =>
      [...row(name).querySelectorAll("button")].find((b) => b.textContent?.trim() === "Allow");
    expect(allow("earlier")).toBeUndefined();
    expect(allow("later")).toBeUndefined();
    h.advance(2_000);
    expect(allow("earlier")).toBeDefined();
    await press();
    expect(h.mutation).not.toHaveBeenCalled();
    expect(allow("later")).toBeUndefined();
    h.advance(1_000);
    expect(allow("later")).toBeDefined();
    expect(row("later").textContent).toContain("Couldn't deliver your answer");
    await press();
    expect(h.mutation).toHaveBeenCalledExactlyOnceWith("inbox:answer", {
      teamId: "team1",
      runId: "later-run",
      promptId: "later-id",
      answer: "allow",
    });
  } finally {
    h.clean();
  }
});

test("a pending stop does not offer the previous approval by button or shortcut", async () => {
  const h = mount({ needsYou: [task("pending", "waiting", {
    stopConfirmation: "pending", prompt: { kind: "approval", promptId: "p", text: "Review this" },
  })] });
  try {
    const row = h.host.querySelector('[aria-label="pending"]')!;
    expect(row.textContent).toContain("Stopping…");
    expect(row.textContent).not.toContain("Review this");
    expect(row.querySelector(".actions")).toBeNull();
    await act(async () => {
      row.querySelector(".inbox-open")!.dispatchEvent(new KeyboardEvent("keydown", { key: "a", bubbles: true }));
    });
    expect(h.mutation).not.toHaveBeenCalled();
  } finally { h.clean(); }
});

test("the finished summary distinguishes a Room-only mark from a machine stop", () => {
  const h = mount({ folded: true, done: [
    task("unverified", "stopped", { stopConfirmation: "unverified" }),
    task("confirmed", "stopped"),
  ] });
  try {
    expect(h.host.querySelector(".working-fold")?.textContent).toContain("1 stopped, 1 closed in Room");
  } finally { h.clean(); }
});

test("modern approval outcomes gate both buttons and the shortcut, not the clock", async () => {
  const h = mount({
    needsYou: (["pending", "delivered", "unknown", "obsolete", "refused", "unavailable"] as const)
      .map((status) => task(status, "waiting", {
        stateChangedAt: origin,
        prompt: { kind: "approval", promptId: status, text: `Review ${status}` },
        approvalAttempt: { promptId: status, answer: "deny", status },
      })),
  });
  const row = (name: string) => h.host.querySelector(`[aria-label="${name}"]`)!;
  const allow = (name: string) =>
    [...row(name).querySelectorAll("button")].find((b) => b.textContent?.trim() === "Allow");
  const press = (name: string) => act(async () => {
    row(name).querySelector(".inbox-open")!
      .dispatchEvent(new KeyboardEvent("keydown", { key: "a", bubbles: true, cancelable: true }));
  });
  try {
    for (const locked of ["pending", "delivered", "unknown", "obsolete"]) {
      expect(allow(locked)).toBeUndefined();
      await press(locked);
    }
    expect(h.mutation).not.toHaveBeenCalled();
    expect(row("pending").textContent).toContain("Waiting for T3 Code to confirm");
    expect(row("delivered").textContent).toContain(
      "T3 Code accepted the answer. Room hasn't verified that the coding agent received it.",
    );
    expect(row("unknown").textContent).toContain("Check it in T3 Code");
    expect(allow("refused")).toBeDefined();
    expect(allow("unavailable")).toBeDefined();
    expect(row("refused").textContent).toContain("T3 Code refused");
    await press("refused");
    expect(h.mutation).toHaveBeenCalledExactlyOnceWith("inbox:answer", {
      teamId: "team1", runId: "refused-run", promptId: "refused", answer: "allow",
    });
    h.advance(60_000);
    expect(allow("pending")).toBeUndefined();
    expect(allow("unknown")).toBeUndefined();
  } finally {
    h.clean();
  }
});
