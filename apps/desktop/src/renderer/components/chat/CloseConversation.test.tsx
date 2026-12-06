// @vitest-environment happy-dom
/** Closing a direct message from its sidebar row, and which conversations the sidebar shows. */
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { getFunctionName } from "convex/server";
import { settle } from "@ui-sdk/core/testing";
import { afterEach, beforeEach, expect, test, vi } from "vitest";

const calls: [string, unknown][] = [];

vi.mock("../../lib/session", () => ({
  useAct: (ref: never) => async (args: unknown) => {
    calls.push([getFunctionName(ref), args]);
    return null;
  },
}));

const { DirectMessageMenu, showsConversation } = await import("./CloseConversation");

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const roots: Root[] = [];
beforeEach(() => {
  calls.length = 0;
});
afterEach(() => {
  for (const root of roots.splice(0)) act(() => root.unmount());
  document.body.innerHTML = "";
});

async function mount(node: React.ReactNode) {
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  roots.push(root);
  act(() => root.render(node));
  await act(() => settle());
}

async function rightClick(el: Element) {
  await act(async () => {
    el.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 20, clientY: 20 }));
  });
  await act(() => settle());
}

const item = (text: string) =>
  [...document.querySelectorAll<HTMLElement>('[data-slot="menu-item"]')].find((el) => el.textContent?.trim() === text);

const quiet = { unread: 0, mentions: 0, notify: "all" };

test("a closed direct message stays out of the sidebar, even under All conversations, unless it's open", () => {
  expect(showsConversation({ ...quiet }, { open: false, all: true })).toBe(true);
  expect(showsConversation({ ...quiet, closed: true }, { open: false, all: true })).toBe(false);
  expect(showsConversation({ ...quiet, closed: true }, { open: true, all: false })).toBe(true);
  // channels.list reports it open again once a message arrives, and unread shows as before.
  expect(showsConversation({ ...quiet, closed: false, unread: 1 }, { open: false, all: false })).toBe(true);
});

test("right-clicking a direct message's row offers Close conversation, which closes it for you", async () => {
  const leave = vi.fn();
  await mount(
    <DirectMessageMenu channelId={"cana" as never} open={false} onLeave={leave}>
      <button type="button">Ana</button>
    </DirectMessageMenu>,
  );
  await rightClick(document.querySelector("button")!);
  await act(async () => item("Close conversation")!.click());
  expect(calls).toEqual([["channels:close", { channelId: "cana" }]]);
  expect(leave).not.toHaveBeenCalled();
});

test("closing the direct message on screen moves away from it first", async () => {
  const order: string[] = [];
  await mount(
    <DirectMessageMenu channelId={"cana" as never} open onLeave={() => order.push("leave")}>
      <button type="button">Ana</button>
    </DirectMessageMenu>,
  );
  await rightClick(document.querySelector("button")!);
  await act(async () => item("Close conversation")!.click());
  order.push(...calls.map(([name]) => name));
  expect(order).toEqual(["leave", "channels:close"]);
});
