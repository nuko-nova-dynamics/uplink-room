// @vitest-environment happy-dom
/** A channel's call stage stays minimized as you left it, per channel, across windows. */
import { beforeEach, expect, test } from "vitest";
import {
  anchor,
  callLayout,
  fit,
  layoutChanged,
  moveTo,
  ordered,
  place,
  reloadStageLayout,
  resetCallLayout,
  resize,
  setStageMinimized,
  stageMinimized,
  updateCallLayout,
} from "./stageLayout";

beforeEach(() => {
  localStorage.clear();
  reloadStageLayout();
});

test("minimizing one channel's stage is remembered for that channel only, and survives a new window", () => {
  setStageMinimized("cgeneral", true);
  expect(stageMinimized("cgeneral")).toBe(true);
  expect(stageMinimized("cdesign")).toBe(false);

  reloadStageLayout();
  expect(stageMinimized("cgeneral")).toBe(true);

  setStageMinimized("cgeneral", false);
  reloadStageLayout();
  expect(stageMinimized("cgeneral")).toBe(false);
});

test("storage holding something else reads as nothing minimized", () => {
  localStorage.setItem("uplink.stageMinimized", "{oops");
  reloadStageLayout();
  expect(stageMinimized("cgeneral")).toBe(false);
});

test("a camera order persists across windows, and people it doesn't know follow in join order", () => {
  const ids = ["mrosa", "mana", "mben"];
  updateCallLayout({ order: moveTo(ids, callLayout().order, "mben", 0) });
  reloadStageLayout();
  expect(callLayout().order).toEqual(["mben", "mrosa", "mana"]);
  // Chloe joins: after the cameras the viewer placed.
  expect(ordered(["mrosa", "mchloe", "mana", "mben"], callLayout().order)).toEqual([
    "mben",
    "mrosa",
    "mana",
    "mchloe",
  ]);
  // Moving among today's cameras keeps someone placed in an earlier call in the saved order.
  expect(moveTo(["mana", "mrosa"], ["mben", "mrosa", "mana"], "mana", 0)).toEqual([
    "mana",
    "mrosa",
    "mben",
  ]);
});

test("a pin is kept for this window only; the order, the floating tiles and the pill are remembered", () => {
  const float = { side: "left", edge: "top", dx: 12, dy: 12, w: 320, h: 180 } as const;
  updateCallLayout({ pinned: "camera:mana", screen: float, pill: "bottom" });
  reloadStageLayout();
  expect(callLayout()).toMatchObject({ pinned: null, screen: float, pill: "bottom" });
});

test("a floating tile stays inside its column when the window shrinks, and comes back when it grows", () => {
  const min = { w: 160, h: 90 };
  // Held 12 px from the bottom right corner of a wide column.
  const float = { side: "right", edge: "bottom", dx: 12, dy: 12, w: 320, h: 180 } as const;
  expect(place(float, { w: 1000, h: 700 }, min)).toEqual({ x: 668, y: 508, w: 320, h: 180 });
  // Narrower and shorter than the tile: it shrinks to fit and stays inside.
  const small = place(float, { w: 300, h: 150 }, min);
  expect(small.x).toBeGreaterThanOrEqual(12);
  expect(small.y).toBeGreaterThanOrEqual(12);
  expect(small.x + small.w).toBeLessThanOrEqual(288);
  expect(small.y + small.h).toBeLessThanOrEqual(138);
  // Held from the corner, so when the window grows back it's in the corner again, at its size.
  expect(place(float, { w: 1400, h: 900 }, min)).toEqual({ x: 1068, y: 708, w: 320, h: 180 });
  // A saved place from a bigger window is pulled back inside.
  const far = { side: "left", edge: "top", dx: 900, dy: 600, w: 320, h: 180 } as const;
  expect(place(far, { w: 800, h: 500 }, min)).toEqual({ x: 468, y: 308, w: 320, h: 180 });
});

test("a tile dropped near an edge snaps to it, near two to their corner, and elsewhere stays put", () => {
  const bounds = { w: 1000, h: 700 };
  expect(anchor({ x: 30, y: 40, w: 320, h: 180 }, bounds)).toEqual({
    side: "left",
    edge: "top",
    dx: 12,
    dy: 12,
    w: 320,
    h: 180,
  });
  expect(anchor({ x: 640, y: 300, w: 320, h: 180 }, bounds)).toMatchObject({
    side: "right",
    dx: 12,
    edge: "bottom",
    dy: 220,
  });
  expect(anchor({ x: 300, y: 250, w: 320, h: 180 }, bounds)).toMatchObject({ dx: 300, dy: 250 });
  // Dropped past the edge, it comes back inside.
  expect(anchor({ x: -200, y: 900, w: 320, h: 180 }, bounds)).toMatchObject({
    side: "left",
    dx: 12,
    edge: "bottom",
    dy: 12,
  });
});

test("resizing keeps the corner it's held from and stays within the column and its smallest size", () => {
  const bounds = { w: 1000, h: 700 };
  const min = { w: 160, h: 90 };
  const float = { side: "right", edge: "bottom", dx: 12, dy: 12, w: 320, h: 180 } as const;
  // The handle is at its top left: dragging up and left grows it.
  expect(resize(float, -100, -50, bounds, min)).toMatchObject({ w: 420, h: 230, dx: 12, dy: 12 });
  expect(resize(float, 1000, 1000, bounds, min)).toMatchObject({ w: 160, h: 90 });
  expect(resize(float, -5000, -5000, bounds, min)).toMatchObject({ w: 976, h: 676 });
});

test("Reset layout puts everything back to the default", () => {
  setStageMinimized("cgeneral", true);
  updateCallLayout({
    order: ["mben"],
    pinned: "screen:mana.j1",
    popped: "mana.j1",
    strip: { side: "left", edge: "top", dx: 12, dy: 12, w: 400, h: 72 },
    pill: "bottom",
  });
  expect(layoutChanged("cgeneral")).toBe(true);
  resetCallLayout("cgeneral");
  expect(layoutChanged("cgeneral")).toBe(false);
  expect(stageMinimized("cgeneral")).toBe(false);
  reloadStageLayout();
  expect(callLayout()).toEqual({
    order: [],
    pinned: null,
    popped: null,
    screen: null,
    strip: null,
    pill: "top",
  });
});

test("a resize after the column shrank starts from the tile as shown, so it moves by the pointer only", () => {
  const bounds = { w: 800, h: 500 };
  const min = { w: 160, h: 90 };
  // Saved in a wide window: 900 px from the left. In 800 px it's shown pulled back, at x 468.
  const far = { side: "left", edge: "top", dx: 900, dy: 600, w: 320, h: 180 } as const;
  expect(place(far, bounds, min)).toEqual({ x: 468, y: 308, w: 320, h: 180 });
  // Narrowing it by 10 px from its free corner keeps it where it's shown, 10 px narrower.
  expect(place(resize(fit(far, bounds, min), -10, -10, bounds, min), bounds, min)).toEqual({
    x: 468,
    y: 308,
    w: 310,
    h: 170,
  });
  // Widening past the column's edge holds it at what fits, still in place.
  expect(place(resize(fit(far, bounds, min), 1, 1, bounds, min), bounds, min)).toEqual({
    x: 468,
    y: 308,
    w: 320,
    h: 180,
  });
});
