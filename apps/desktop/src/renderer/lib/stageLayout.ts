import { useCallback, useSyncExternalStore } from "react";

/**
 * How a viewer has arranged their call stage, on this computer only (nothing goes to the server):
 * - whether a channel's stage is minimized to a strip, per channel;
 * - the cameras' order in the strip, by member id;
 * - the tile pinned as the big one (for this window only, since a pin names a join);
 * - where the popped-out screen and a floating minimized strip sit, and their size;
 * - whether the call controls pill sits above the stage or under it.
 * Reset puts all of it back to the default: the share first, cameras in join order, pill on top.
 */
const KEY = "uplink.stageMinimized";
const LAYOUT_KEY = "uplink.callLayout";

/**
 * A floating tile's place, held from the corner it's nearest to, so a tile in the bottom right stays
 * there when the window grows. `dx` and `dy` are its distances from that corner's edges, in px.
 */
export type Float = {
  side: "left" | "right";
  edge: "top" | "bottom";
  dx: number;
  dy: number;
  w: number;
  h: number;
};
export type Rect = { x: number; y: number; w: number; h: number };
export type Bounds = { w: number; h: number };

export type CallLayout = {
  /** Member ids, in the order their cameras show; anyone missing follows in join order. */
  order: string[];
  /** `camera:<member id>` or `screen:<join>`; null is the default (the shared screen first). */
  pinned: string | null;
  /** The join whose shared screen is popped out over the conversation. */
  popped: string | null;
  screen: Float | null;
  strip: Float | null;
  pill: "top" | "bottom";
};

const DEFAULT: CallLayout = {
  order: [],
  pinned: null,
  popped: null,
  screen: null,
  strip: null,
  pill: "top",
};

/** How far a floating tile stays from the column's edges, and how near an edge it snaps to it. */
export const MARGIN = 12;
const SNAP = 48;

function readMinimized(): Set<string> {
  try {
    const saved = JSON.parse(localStorage.getItem(KEY) ?? "[]") as unknown;
    return new Set(
      Array.isArray(saved) ? saved.filter((id): id is string => typeof id === "string") : [],
    );
  } catch {
    return new Set();
  }
}

function isFloat(value: unknown): value is Float {
  if (!value || typeof value !== "object") return false;
  const f = value as Record<string, unknown>;
  return (
    (f["side"] === "left" || f["side"] === "right") &&
    (f["edge"] === "top" || f["edge"] === "bottom") &&
    ["dx", "dy", "w", "h"].every((k) => typeof f[k] === "number" && Number.isFinite(f[k]))
  );
}

function readLayout(): CallLayout {
  try {
    const saved = JSON.parse(localStorage.getItem(LAYOUT_KEY) ?? "{}") as Record<string, unknown>;
    return {
      ...DEFAULT,
      order: Array.isArray(saved["order"])
        ? saved["order"].filter((id): id is string => typeof id === "string")
        : [],
      screen: isFloat(saved["screen"]) ? saved["screen"] : null,
      strip: isFloat(saved["strip"]) ? saved["strip"] : null,
      pill: saved["pill"] === "bottom" ? "bottom" : "top",
    };
  } catch {
    return DEFAULT;
  }
}

let minimized = readMinimized();
let layout = readLayout();
const listeners = new Set<() => void>();
const notify = () => {
  for (const listener of listeners) listener();
};

export function stageMinimized(channelId: string): boolean {
  return minimized.has(channelId);
}

export function setStageMinimized(channelId: string, on: boolean): void {
  if (minimized.has(channelId) === on) return;
  minimized = new Set(minimized);
  if (on) minimized.add(channelId);
  else minimized.delete(channelId);
  try {
    localStorage.setItem(KEY, JSON.stringify([...minimized]));
  } catch {
    // Not remembered, but minimized for now.
  }
  notify();
}

export function callLayout(): CallLayout {
  return layout;
}

/** Changes the layout; the pin and the popped screen name joins, so they're kept for this window only. */
export function updateCallLayout(change: Partial<CallLayout>): void {
  layout = { ...layout, ...change };
  const { order, screen, strip, pill } = layout;
  try {
    localStorage.setItem(LAYOUT_KEY, JSON.stringify({ order, screen, strip, pill }));
  } catch {
    // Not remembered, but arranged for now.
  }
  notify();
}

/** Whether anything differs from the default, for this channel's stage. */
export function layoutChanged(channelId: string): boolean {
  return (
    minimized.has(channelId) ||
    layout.order.length > 0 ||
    layout.pinned !== null ||
    layout.popped !== null ||
    layout.screen !== null ||
    layout.strip !== null ||
    layout.pill !== "top"
  );
}

/** Back to the default: the share first, cameras in join order, nothing floating, the pill on top. */
export function resetCallLayout(channelId: string): void {
  setStageMinimized(channelId, false);
  updateCallLayout(DEFAULT);
}

/** For tests: forget what was read, as a new window would. */
export function reloadStageLayout(): void {
  minimized = readMinimized();
  layout = readLayout();
}

const subscribe = (listener: () => void) => {
  listeners.add(listener);
  return () => listeners.delete(listener);
};

export function useStageMinimized(channelId: string): [boolean, (on: boolean) => void] {
  const on = useSyncExternalStore(subscribe, () => minimized.has(channelId));
  const set = useCallback((next: boolean) => setStageMinimized(channelId, next), [channelId]);
  return [on, set];
}

export function useCallLayout(): CallLayout {
  return useSyncExternalStore(subscribe, () => layout);
}

export function useLayoutChanged(channelId: string): boolean {
  return useSyncExternalStore(subscribe, () => layoutChanged(channelId));
}

/** The ids in the saved order; ids it doesn't know keep the order they came in, after the rest. */
export function ordered(ids: string[], order: string[]): string[] {
  const rank = new Map(order.map((id, i) => [id, i]));
  return ids
    .map((id, i) => ({ id, i, r: rank.get(id) ?? order.length + i }))
    .sort((a, b) => a.r - b.r)
    .map((x) => x.id);
}

/**
 * The order after moving `id` to `to` among the ids shown now (as `ordered` lays them out). Ids saved
 * from earlier calls keep their places relative to each other after the ones shown.
 */
export function moveTo(ids: string[], order: string[], id: string, to: number): string[] {
  const shown = ordered(ids, order).filter((x) => x !== id);
  const at = Math.max(0, Math.min(to, shown.length));
  shown.splice(at, 0, id);
  return [...shown, ...order.filter((x) => !ids.includes(x))];
}

/** Moves the camera `id` one place left (-1) or right (+1) in the saved order. */
export function moveCamera(ids: string[], id: string, delta: -1 | 1): void {
  const now = ordered(ids, layout.order);
  const from = now.indexOf(id);
  if (from < 0) return;
  updateCallLayout({ order: moveTo(ids, layout.order, id, from + delta) });
}

/** A floating tile's rectangle in its column, kept inside it (and no larger than it). */
export function place(float: Float, bounds: Bounds, min: Bounds): Rect {
  const room = { w: Math.max(0, bounds.w - 2 * MARGIN), h: Math.max(0, bounds.h - 2 * MARGIN) };
  const w = Math.min(Math.max(float.w, Math.min(min.w, room.w)), room.w);
  const h = Math.min(Math.max(float.h, Math.min(min.h, room.h)), room.h);
  const x = float.side === "left" ? float.dx : bounds.w - float.dx - w;
  const y = float.edge === "top" ? float.dy : bounds.h - float.dy - h;
  return {
    x: Math.min(Math.max(x, MARGIN), bounds.w - MARGIN - w),
    y: Math.min(Math.max(y, MARGIN), bounds.h - MARGIN - h),
    w,
    h,
  };
}

/**
 * The saved place as it's shown now: held from the same corner, but at the clamped place and size
 * `place` gives in these bounds. Resizing starts from this, so a place saved in a bigger window
 * doesn't make the first move of a resize jump.
 */
export function fit(float: Float, bounds: Bounds, min: Bounds): Float {
  const rect = place(float, bounds, min);
  return {
    ...float,
    dx: float.side === "left" ? rect.x : bounds.w - rect.x - rect.w,
    dy: float.edge === "top" ? rect.y : bounds.h - rect.y - rect.h,
    w: rect.w,
    h: rect.h,
  };
}

/**
 * Where a tile dropped at `rect` stays: inside the column, snapped to an edge it was dropped near
 * (to a corner when near two), and held from the nearest corner. `snap: false` for arrow keys, which
 * move it a step at a time and would otherwise be pulled back to the edge they're leaving.
 */
export function anchor(rect: Rect, bounds: Bounds, { snap = true } = {}): Float {
  const maxX = Math.max(MARGIN, bounds.w - MARGIN - rect.w);
  const maxY = Math.max(MARGIN, bounds.h - MARGIN - rect.h);
  let x = Math.min(Math.max(rect.x, MARGIN), maxX);
  let y = Math.min(Math.max(rect.y, MARGIN), maxY);
  if (snap) {
    if (x - MARGIN < SNAP) x = MARGIN;
    else if (maxX - x < SNAP) x = maxX;
    if (y - MARGIN < SNAP) y = MARGIN;
    else if (maxY - y < SNAP) y = maxY;
  }
  const side = x + rect.w / 2 < bounds.w / 2 ? "left" : "right";
  const edge = y + rect.h / 2 < bounds.h / 2 ? "top" : "bottom";
  return {
    side,
    edge,
    dx: side === "left" ? x : bounds.w - x - rect.w,
    dy: edge === "top" ? y : bounds.h - y - rect.h,
    w: rect.w,
    h: rect.h,
  };
}

/**
 * Resizing from the corner away from the one it's held from: that corner stays put. `dw` and `dh`
 * are the pointer's movement in screen terms (right and down are positive).
 */
export function resize(float: Float, dw: number, dh: number, bounds: Bounds, min: Bounds): Float {
  const grow = {
    w: float.side === "right" ? -dw : dw,
    h: float.edge === "bottom" ? -dh : dh,
  };
  const maxW = bounds.w - float.dx - MARGIN;
  const maxH = bounds.h - float.dy - MARGIN;
  return {
    ...float,
    w: Math.max(min.w, Math.min(float.w + grow.w, maxW)),
    h: Math.max(min.h, Math.min(float.h + grow.h, maxH)),
  };
}
