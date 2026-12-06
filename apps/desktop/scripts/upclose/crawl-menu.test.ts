// @vitest-environment happy-dom
import { expect, it, vi } from "vitest";
import type { Locator } from "@playwright/test";
import { markOverlayStep, MENU_ITEMS, menuLabel, visitMenuChoices } from "./crawl-menu.ts";

const overlay = (role: string) => {
  const el = document.createElement("div");
  el.setAttribute("role", role);
  return el;
};
it("detects a replacement and a newly visible portal even if the visible overlay count is unchanged", () => {
  const kept = overlay("dialog"), menu = overlay("menu"), replacement = overlay("alertdialog");
  markOverlayStep([kept, menu], { phase: "before", token: "1" });
  expect(markOverlayStep([kept, replacement], { phase: "after", token: "1" })).toBe(1);
  expect(kept.hasAttribute("data-gym-opened")).toBe(false);
  expect(replacement.getAttribute("data-gym-opened")).toBe("1");
  markOverlayStep([replacement], { phase: "before", token: "2" });
  expect(markOverlayStep([replacement], { phase: "after", token: "2" })).toBe(0);
  expect(replacement.getAttribute("data-gym-opened")).not.toBe("2");
});
it("detects a surviving node repurposed from a menu to a dialog", () => {
  const node = overlay("menu");
  markOverlayStep([node], { phase: "before", token: "1" });
  node.setAttribute("role", "dialog");
  expect(markOverlayStep([node], { phase: "after", token: "1" })).toBe(1);
});
it("uses enabled menu roles and button fallback, keeping duplicate labels in distinct positions", () => {
  const menu = overlay("menu");
  menu.innerHTML = '<button disabled>Dead</button><div role="menuitem" aria-disabled="true">Dead</div><button title="First">…</button><span role="menuitem" aria-label="Delete">…</span><div role="menuitemradio"> Delete </div><i role="menuitemcheckbox">Mark</i>';
  expect(Array.from(menu.querySelectorAll(MENU_ITEMS), menuLabel)).toEqual(["First", "Delete", "Delete", "Mark"]);
});
it("reopens once per sibling, reports a changed choice without clicking it, and never activates a child dialog", async () => {
  const menu = overlay("menu");
  menu.innerHTML = '<button>Changed</button><button>Delete</button><button>Close</button>';
  const controls = [...menu.querySelectorAll("button")].map((el) => ({
    count: async () => 1, evaluate: async (f: typeof menuLabel) => f(el),
  } as unknown as Locator));
  const reopen = vi.fn(async () => ({ nth: (i: number) => controls[i]! }));
  const open = vi.fn(async (item: Locator) => item === controls[1] ? "#child-dialog" : null);
  const capture = vi.fn(async () => {}), missed = vi.fn();
  const choices = ["Original", "Delete", "Close"].map((label, index) => ({ label, index }));
  await visitMenuChoices(choices, reopen, open, capture, missed);
  expect(reopen).toHaveBeenCalledTimes(3);
  expect(open.mock.calls).toEqual([[controls[1]], [controls[2]]]);
  expect(missed).toHaveBeenCalledWith(choices[0], expect.objectContaining({ message: "The menu choice changed on reload." }));
  expect(capture.mock.calls).toEqual([[choices[1], "#child-dialog"]]);
});
