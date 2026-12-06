// @vitest-environment happy-dom
/**
 * A run its agent's gateway didn't take says why once (ADR 0018): the reason, in full, without the
 * short "The agent didn't take it." note on top of it.
 */
import { act } from "react";
import { createRoot } from "react-dom/client";
import { ConvexProvider, type ConvexReactClient } from "convex/react";
import { expect, test, vi } from "vitest";
import { FakeConvex } from "../gym/fakeConvex";
import type { MyTeam, RunView } from "../lib/api";
import { SessionProvider } from "../lib/session";
import { A2ARunActions, A2ARunDetails } from "./A2ARun";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const REASON =
  "Icarus doesn't answer SendMessage, the A2A 1.0 method its Agent Card promises, or message/send from A2A 0.3. It said: “method not found”. Check that the address on its Agent Card is its A2A endpoint.";

function run(state: "failed" | "working", failReason?: string): RunView {
  return {
    runId: "r1",
    harness: "a2a",
    state,
    ...(failReason ? { failReason } : {}),
    private: false,
    startedAt: 0,
    stateChangedAt: 0,
    a2a: {
      agent: { agentId: "a1", memberId: "m1", name: "Icarus" },
      connected: true,
      canCancel: "unknown",
      following: false,
      delivery: "failed",
      artifacts: [],
      lastContactAt: 0,
      messages: [],
    },
  } as unknown as RunView;
}

function rendered(view: RunView): HTMLElement {
  const host = document.createElement("div");
  document.body.append(host);
  act(() => createRoot(host).render(<A2ARunDetails run={view} now={0} />));
  return host;
}

test("a refused run shows its reason once, without the short delivery note", () => {
  const notes = [...rendered(run("failed", REASON)).querySelectorAll(".note")].map(
    (n) => n.textContent,
  );
  expect(notes).toEqual([REASON]);
});

test("without a reason to show, the delivery note still says the agent didn't take it", () => {
  const notes = [...rendered(run("working")).querySelectorAll(".note")].map((n) => n.textContent);
  expect(notes).toEqual(["Agent rejected the request."]);
});

function replyHarness() {
  const team = { teamId: "team1", memberId: "m1", role: "admin", name: "Test" } as unknown as MyTeam;
  const base = run("working");
  const finished: RunView = {
    ...base, state: "done", a2a: { ...base.a2a!, delivery: "sent", replies: "conversation" },
  };
  const requests: {
    resolve: (value: { runId: string }) => void;
    reject: (reason: Error) => void;
  }[] = [];
  const mutation = vi.fn((_name: string, _args: Record<string, unknown>) =>
    new Promise<{ runId: string }>((resolve, reject) => requests.push({ resolve, reject })),
  );
  const convex = new FakeConvex((path) => path === "teams:members" ? [] : undefined, mutation);
  const openRun = vi.fn();
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  const draw = (open: boolean) => act(() => root.render(
    <ConvexProvider client={convex as unknown as ConvexReactClient}>
      <SessionProvider team={team}>
        {open ? <A2ARunActions run={finished} onOpenRun={openRun} /> : null}
      </SessionProvider>
    </ConvexProvider>,
  ));
  const box = () => host.querySelector("textarea")!;
  const button = () => host.querySelector<HTMLButtonElement>("button.primary")!;
  const type = (text: string) => act(() => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(box(), text);
    box().dispatchEvent(new Event("input", { bubbles: true }));
  });
  const key = (init: KeyboardEventInit = {}, legacy = false) => {
    const event = new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true, ...init });
    if (legacy) Object.defineProperty(event, "keyCode", { value: 229 });
    box().dispatchEvent(event);
    return event;
  };
  const cleanup = () => {
    act(() => root.unmount());
    host.remove();
  };
  draw(true);
  return { draw, box, button, type, key, cleanup, requests, mutation, openRun, runId: finished.runId };
}

test("a completed reply opens its fork only in the drawer that sent it", async () => {
  const h = replyHarness();
  try {
    h.type("first reply");
    act(() => h.button().click());
    expect(h.mutation).toHaveBeenCalledWith("runs:reply", {
      teamId: "team1", runId: h.runId, text: "first reply",
    });

    // Close, then reopen even the same run before its first reply comes back.
    h.draw(false);
    h.draw(true);
    h.type("second reply");
    await act(() => h.requests[0]!.resolve({ runId: "old-fork" }));
    expect(h.openRun).not.toHaveBeenCalled();
    expect(h.box().value).toBe("second reply");

    act(() => h.button().click());
    await act(() => h.requests[1]!.resolve({ runId: "current-fork" }));
    expect(h.mutation).toHaveBeenCalledTimes(2);
    expect(h.openRun.mock.calls).toEqual([["current-fork"]]);
    expect(h.box().value).toBe("");
  } finally {
    h.cleanup();
  }
});

test.each(["click", "shortcut"])("%s shares one pending reply; a failed send keeps the draft retryable", async (first) => {
  const h = replyHarness();
  try {
    h.type("resend me");
    act(() => {
      if (first === "click") h.button().click();
      else expect(h.key({ metaKey: true }).defaultPrevented).toBe(true);
      h.key({ ctrlKey: true });
      h.button().click();
    });
    expect(h.button().hasAttribute("data-pending")).toBe(true);
    act(() => {
      h.key({ metaKey: true });
      h.button().click();
    });
    expect(h.mutation).toHaveBeenCalledTimes(1);

    await act(() => h.requests[0]!.reject(new Error("Try again")));
    expect(h.button().hasAttribute("data-pending")).toBe(false);
    expect(h.box().value).toBe("resend me");
    act(() => h.key({ ctrlKey: true, repeat: true }));
    expect(h.mutation).toHaveBeenCalledTimes(1);
    act(() => h.key({ ctrlKey: true }));
    expect(h.mutation).toHaveBeenCalledTimes(2);
    expect(h.mutation).toHaveBeenLastCalledWith("runs:reply", {
      teamId: "team1", runId: h.runId, text: "resend me",
    });
    await act(() => h.requests[1]!.resolve({ runId: h.runId }));
    expect(h.box().value).toBe("");
    expect(h.openRun).not.toHaveBeenCalled();
  } finally {
    h.cleanup();
  }
});

test("an IME confirmation never submits the reply shortcut", () => {
  const h = replyHarness();
  try {
    h.type("明日");
    act(() => {
      expect(h.key({ ctrlKey: true, isComposing: true }).defaultPrevented).toBe(false);
      expect(h.key({ metaKey: true }, true).defaultPrevented).toBe(false);
      expect(h.key().defaultPrevented).toBe(false);
    });
    expect(h.mutation).not.toHaveBeenCalled();
    expect(h.box().value).toBe("明日");
  } finally {
    h.cleanup();
  }
});

test("a reply that creates a run does not clear or navigate away from edits made while sending", async () => {
  const h = replyHarness();
  try {
    h.type("sent");
    act(() => h.button().click());
    h.type("next draft");
    await act(() => h.requests[0]!.resolve({ runId: "fork" }));
    expect(h.box().value).toBe("next draft");
    expect(h.openRun).not.toHaveBeenCalled();
  } finally {
    h.cleanup();
  }
});
