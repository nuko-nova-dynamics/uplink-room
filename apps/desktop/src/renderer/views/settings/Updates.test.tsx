// @vitest-environment happy-dom
/**
 * Settings, Updates: "Restart to update" beside "Check for updates" once a version is ready, during
 * a call too. It asks first (UI SDK Alert Dialog) when restarting would end a call or terminals,
 * and restarts at once when it would end nothing.
 */
import { settle } from "@ui-sdk/core/testing";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { RestartCost, UpdateState } from "../../../main/updateSpec";
import type { RestartActions } from "../../components/UpdateReady";
import { UpdatesView } from "./Updates";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const base: UpdateState = { phase: "idle", version: "0.2.29", channel: "latest", off: null, inCall: false };
const ready: UpdateState = { ...base, phase: "ready", next: "0.2.30" };

let root: Root;
let host: HTMLDivElement;
/** What happened, in order. */
let calls: string[];

beforeEach(() => {
  calls = [];
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  document.body.replaceChildren();
});

function actions(cost: RestartCost): RestartActions {
  return {
    cost: async () => cost,
    leaveCall: async () => void calls.push("leave"),
    restart: async () => {
      calls.push("restart");
      return true;
    },
  };
}

async function render(state: UpdateState, cost: RestartCost = { call: null, terminals: 0 }) {
  act(() => root.render(<UpdatesView state={state} onCheck={async () => {}} restart={actions(cost)} />));
  await act(() => settle());
}

function button(label: string, within: ParentNode = document): HTMLButtonElement | undefined {
  return Array.from(within.querySelectorAll("button")).find((b) => b.textContent?.trim() === label);
}

async function click(target: HTMLButtonElement) {
  await act(async () => target.click());
  await act(() => settle());
}

const dialog = () => document.querySelector('[role="alertdialog"]');

test("Restart to update shows beside Check for updates once a version is ready, in a call too", async () => {
  await render({ ...base, phase: "downloading", next: "0.2.30", percent: 40 });
  expect(button("Check for updates")).toBeDefined();
  expect(button("Restart to update")).toBeUndefined();

  await render({ ...ready, inCall: true });
  expect(button("Check for updates")).toBeDefined();
  expect(button("Restart to update")).toBeDefined();
  expect(host.querySelector('[role="status"]')?.textContent).toBe("0.2.30 is ready.");
});

test("in a call it asks first, and Not now does nothing", async () => {
  await render({ ...ready, inCall: true }, { call: { name: "#general", direct: false }, terminals: 0 });
  await click(button("Restart to update")!);
  expect(dialog()?.textContent).toContain("This ends your call in #general.");
  expect(dialog()?.textContent).not.toContain("terminal");

  await click(button("Not now", dialog()!)!);
  expect(dialog()).toBeNull();
  expect(calls).toEqual([]);
});

test("in a call, Restart now leaves the call before it restarts", async () => {
  await render({ ...ready, inCall: true }, { call: { name: "#general", direct: false }, terminals: 0 });
  await click(button("Restart to update")!);
  await click(button("Restart now", dialog()!)!);
  expect(calls).toEqual(["leave", "restart"]);
});

test("with terminals running it asks first, and says how many stop", async () => {
  await render(ready, { call: null, terminals: 2 });
  await click(button("Restart to update")!);
  expect(dialog()?.textContent).toContain("2 terminals stop.");
  expect(dialog()?.textContent).not.toContain("call");

  await click(button("Restart now", dialog()!)!);
  expect(calls).toEqual(["restart"]);
});

test("with nothing to lose it restarts at once", async () => {
  await render(ready, { call: null, terminals: 0 });
  await click(button("Restart to update")!);
  expect(dialog()).toBeNull();
  expect(calls).toEqual(["restart"]);
  await vi.waitFor(() => expect(button("Restarting")).toBeDefined());
});
