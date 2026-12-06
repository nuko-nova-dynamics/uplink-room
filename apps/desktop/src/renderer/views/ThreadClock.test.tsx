// @vitest-environment happy-dom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { ConvexProvider, type ConvexReactClient } from "convex/react";
import { expect, test, vi } from "vitest";
import { FakeConvex } from "../gym/fakeConvex";
import type { Id, MyTeam } from "../lib/api";
import { SessionProvider, ToastProvider } from "../lib/session";
import type { Nav } from "../Shell";
import { ThreadView } from "./ThreadView";

const { markdown } = vi.hoisted(() => ({
  markdown: vi.fn(({ source }: { source: string }) => source),
}));
vi.mock("../components/MessageBody", async (load) => ({
  ...(await load<typeof import("../components/MessageBody")>()),
  Markdown: markdown,
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const me = { memberId: "m1", name: "Julio", kind: "person", role: "admin" };
const team = { teamId: "t1", memberId: me.memberId, role: "admin", name: "Test" } as unknown as MyTeam;
const runId = "r1" as Id<"runs">;
const nav = {} as Nav;
const startedAt = 1_000_000;
const message = (order: number) => ({
  itemId: `message-${order}`,
  kind: "message",
  order,
  role: "assistant",
  text: `Assistant message ${order}.`,
});

function mount({
  history,
  canLoadMore = false,
  takesMessages = false,
}: {
  history?: { status: "loading"; at: number };
  canLoadMore?: boolean;
  takesMessages?: boolean;
} = {}) {
  const listeners = new Set<() => void>();
  const members = [me];
  const empty: unknown[] = [];
  const base = { runId, harness: "codex", state: "working", startedAt, stateChangedAt: startedAt };
  let run: typeof base & { stopConfirmation?: "pending"; stopFailure?: "refused" } = base;
  const thread = {
    open: true, access: "drive", showsConversation: true, takesMessages, driver: me, older: Boolean(history), history,
  };
  let page = {
    page: Array.from({ length: 80 }, (_, index) => message(index + 1)),
    isDone: !canLoadMore,
    continueCursor: canLoadMore ? "older-page" : "",
  };
  const olderPage = { page: [message(0)], isDone: true, continueCursor: "" };
  const mutation = vi.fn(async (_path: string, _args: Record<string, unknown>) => null);
  const convex = new FakeConvex(
    (path, args) => {
      if (path === "threads:items") {
        const pagination = args.paginationOpts as { cursor: string | null };
        return pagination.cursor === "older-page" ? olderPage : page;
      }
      return ({
        "teams:members": members, "runs:get": run, "threads:get": thread, "machines:list": empty,
        "threads:wheelRequests": empty, "threads:suggestions": empty,
      })[path];
    },
    mutation,
    (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  );
  markdown.mockClear();
  vi.useFakeTimers({ toFake: ["Date", "setInterval", "clearInterval"] });
  vi.setSystemTime(startedAt);
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  act(() => root.render(
    <ConvexProvider client={convex as unknown as ConvexReactClient}>
      <ToastProvider>
        <SessionProvider team={team}>
          <ThreadView runId={runId} nav={nav} />
        </SessionProvider>
      </ToastProvider>
    </ConvexProvider>,
  ));
  return {
    host,
    mutation,
    updateStop: (fields: { stopConfirmation?: "pending"; stopFailure?: "refused" }) => {
      run = { ...base, ...fields };
      act(() => { for (const listener of Array.from(listeners)) listener(); });
    },
    tick: (ms: number) => act(() => vi.advanceTimersByTime(ms)),
    addMessage: () => {
      page = { ...page, page: [...page.page.slice(1), message(81)] };
      // Notify a snapshot so changing subscriptions can't reenter this delivery.
      const subscribed = Array.from(listeners);
      act(() => { for (const listener of subscribed) listener(); });
    },
    cleanup: () => {
      act(() => root.unmount());
      host.remove();
      vi.useRealTimers();
    },
  };
}

test("the working clock ticks without rerendering 80 unchanged transcript messages", () => {
  const view = mount();
  try {
    const clock = () => view.host.querySelector(".thread-state .mono")?.textContent;
    expect(clock()).toBe("00:00");
    expect(view.host.querySelectorAll(".thread-msg")).toHaveLength(80);
    markdown.mockClear(); // Ignore mount commits; only measure renders caused by the clock.
    const renders: number[] = [];
    for (let second = 0; second < 3; second++) {
      view.tick(1_000);
      renders.push(markdown.mock.calls.length);
    }
    expect(clock()).toBe("00:03");
    expect(renders).toEqual([0, 0, 0]);

    view.addMessage();
    expect(view.host.querySelector(".thread-column")?.textContent).toContain("Assistant message 81.");
    expect(view.host.querySelector(".thread-column")?.textContent).not.toContain("Assistant message 1.");
  } finally {
    view.cleanup();
  }
});

test("the earlier-messages retry still unlocks when the bridge stops responding", async () => {
  const view = mount({ history: { status: "loading", at: startedAt } });
  try {
    const earlier = view.host.querySelector<HTMLButtonElement>(".thread-earlier button")!;
    expect(earlier.disabled).toBe(true);
    view.tick(29_000);
    expect(earlier.disabled).toBe(true);
    expect(earlier.textContent).toBe("Loading earlier messages…");
    view.tick(1_000);
    expect(earlier.disabled).toBe(false);
    expect(earlier.textContent).toBe("Show earlier messages");
    await act(() => earlier.click());
    expect(view.mutation).toHaveBeenCalledWith("threads:loadOlder", { teamId: team.teamId, runId });
  } finally {
    view.cleanup();
  }
});

test("the thread can still load an earlier room page without asking the bridge", async () => {
  const view = mount({ canLoadMore: true });
  try {
    const earlier = view.host.querySelector<HTMLButtonElement>(".thread-earlier button")!;
    expect(earlier.textContent).toBe("Show earlier messages");
    expect(view.host.querySelectorAll(".thread-msg")).toHaveLength(80);
    await act(() => earlier.click());
    expect(view.host.querySelectorAll(".thread-msg")).toHaveLength(81);
    expect(view.host.querySelector(".thread-msg")?.textContent).toBe("Assistant message 0.");
    expect(view.host.querySelector(".thread-earlier")).toBeNull();
    expect(view.mutation).not.toHaveBeenCalledWith("threads:loadOlder", { teamId: team.teamId, runId });
  } finally {
    view.cleanup();
  }
});

test("stopping pauses the composer, not the transcript; a refused stop restores it", () => {
  const view = mount({ takesMessages: true });
  try {
    expect(view.host.querySelector(".thread-composer")).not.toBeNull();
    view.updateStop({ stopConfirmation: "pending" });
    expect(view.host.querySelector(".thread-state")?.textContent).toContain("Stopping…");
    expect(view.host.querySelector(".thread-composer")).toBeNull();
    view.addMessage();
    expect(view.host.querySelector(".thread-column")?.textContent).toContain("Assistant message 81.");
    view.updateStop({ stopFailure: "refused" });
    expect(view.host.querySelector(".thread-composer")).not.toBeNull();
    expect(view.host.querySelector(".thread-foot-note")?.textContent).toBe("The harness refused to stop this run.");
  } finally { view.cleanup(); }
});
