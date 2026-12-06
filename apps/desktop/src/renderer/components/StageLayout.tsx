/**
 * Moving things around on the call stage, for this viewer only (lib/stageLayout.ts): a floating tile
 * you drag and resize inside the conversation's column, cameras you drag into another order, and the
 * handle that moves the call controls above or under the stage. Pointer events drive the drags; each
 * thing has a focusable handle that the arrow keys move.
 */
import {
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type CSSProperties,
  type KeyboardEvent,
  type PointerEvent,
  type ReactNode,
} from "react";
import {
  anchor,
  callLayout,
  fit,
  MARGIN,
  moveCamera,
  moveTo,
  ordered,
  place,
  resize,
  updateCallLayout,
  useCallLayout,
  type Bounds,
  type Float,
  type Rect,
} from "../lib/stageLayout";
import { Icon } from "./Icon";
import { Tip } from "./Tip";

/** How far a press must travel before it's a drag, so a click on a tile stays a click. */
const DRAG_START = 4;
/** The widest a docked strip starts once it's dragged out to float. */
const UNDOCKED_W = 520;

/** What a docked strip's content needs across: its tiles' row and the button beside it. */
function undockedWidth(el: HTMLElement | null): number {
  if (!el) return UNDOCKED_W;
  const style = getComputedStyle(el);
  const padding = parseFloat(style.paddingLeft) + parseFloat(style.paddingRight);
  const gap = parseFloat(style.columnGap) || 0;
  const kids = [...el.children] as HTMLElement[];
  const content = kids.reduce(
    (sum, kid) => sum + (kid.scrollWidth || kid.getBoundingClientRect().width),
    0,
  );
  return Math.min(UNDOCKED_W, Math.ceil(content + gap * Math.max(0, kids.length - 1) + padding));
}

/** One arrow key press, and one with Shift. */
const STEP = 16;
const BIG_STEP = 64;

/** Inside a tile, these keep their own pointer presses; the rest of the tile drags it. */
const OWN_PRESS = 'button, a, input, select, [role="slider"], [role="radio"], [role="combobox"]';

function arrow(event: KeyboardEvent): { x: number; y: number } | null {
  const step = event.shiftKey ? BIG_STEP : STEP;
  switch (event.key) {
    case "ArrowLeft":
      return { x: -step, y: 0 };
    case "ArrowRight":
      return { x: step, y: 0 };
    case "ArrowUp":
      return { x: 0, y: -step };
    case "ArrowDown":
      return { x: 0, y: step };
    default:
      return null;
  }
}

/**
 * Follows a press from pointerdown until it's let go, on the window, since the pressed element may
 * move in the page meanwhile (a camera taking another place) and lose a pointer capture.
 */
function follow(
  down: PointerEvent,
  on: {
    move: (dx: number, dy: number, event: globalThis.PointerEvent) => void;
    end: (dropped: boolean) => void;
  },
  threshold = DRAG_START,
) {
  const { pointerId, clientX: x0, clientY: y0 } = down;
  let dragging = threshold === 0;
  const move = (event: globalThis.PointerEvent) => {
    if (event.pointerId !== pointerId) return;
    const dx = event.clientX - x0;
    const dy = event.clientY - y0;
    if (!dragging && Math.hypot(dx, dy) < threshold) return;
    dragging = true;
    event.preventDefault();
    on.move(dx, dy, event);
  };
  const stop = (dropped: boolean) => (event: globalThis.PointerEvent) => {
    if (event.pointerId !== pointerId) return;
    window.removeEventListener("pointermove", move);
    window.removeEventListener("pointerup", up);
    window.removeEventListener("pointercancel", cancel);
    if (dragging) on.end(dropped);
  };
  const up = stop(true);
  const cancel = stop(false);
  window.addEventListener("pointermove", move);
  window.addEventListener("pointerup", up);
  window.addEventListener("pointercancel", cancel);
}

/** The column's size, kept current as the window or the column changes size. */
function useColumnBounds(ref: React.RefObject<HTMLElement | null>): Bounds | null {
  const [bounds, setBounds] = useState<Bounds | null>(null);
  useLayoutEffect(() => {
    const column = ref.current?.parentElement;
    if (!column) return;
    const read = () => {
      const w = column.clientWidth;
      const h = column.clientHeight;
      setBounds((b) => (w === 0 || h === 0 ? null : b && b.w === w && b.h === h ? b : { w, h }));
    };
    read();
    const observer = typeof ResizeObserver === "function" ? new ResizeObserver(read) : null;
    observer?.observe(column);
    window.addEventListener("resize", read);
    return () => {
      observer?.disconnect();
      window.removeEventListener("resize", read);
    };
  }, [ref]);
  return bounds;
}

/**
 * A tile that floats over the conversation (the popped-out screen, the minimized strip once moved):
 * drag it by its handle or its body, resize it from the corner away from the one it's held from,
 * and it snaps to an edge or corner it's dropped near. It stays inside the column as the window
 * changes size. Unplaced, it sits where CSS puts it, or in the column's flow while `docked`.
 */
export function Floating({
  value,
  onChange,
  min,
  docked = false,
  className,
  moveLabel,
  resizeLabel,
  region,
  children,
}: {
  value: Float | null;
  onChange: (float: Float) => void;
  min: Bounds;
  docked?: boolean;
  className: string;
  moveLabel: string;
  resizeLabel: string;
  /** Names it as a region for screen readers. */
  region?: string;
  children: ReactNode;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const bounds = useColumnBounds(ref);
  const [live, setLive] = useState<Rect | null>(null);
  const rect = live ?? (value && bounds ? place(value, bounds, min) : null);
  const placed = rect !== null;

  /** Where it is now, in the column's terms. */
  const measure = (): Rect | null => {
    const el = ref.current;
    const column = el?.parentElement;
    if (!el || !column) return null;
    const a = el.getBoundingClientRect();
    const c = column.getBoundingClientRect();
    return { x: a.left - c.left, y: a.top - c.top, w: a.width, h: a.height };
  };

  const startMove = (down: PointerEvent, threshold = DRAG_START) => {
    const now = measure();
    if (!now || !bounds) return;
    // Out of the column's flow, a docked strip starts as wide as its tiles need, at most UNDOCKED_W.
    const start = docked && !value ? { ...now, w: Math.min(now.w, undockedWidth(ref.current)) } : now;
    let last: Rect = start;
    follow(
      down,
      {
        move: (dx, dy) => {
          last = {
            ...start,
            x: Math.min(Math.max(start.x + dx, MARGIN), bounds.w - MARGIN - start.w),
            y: Math.min(Math.max(start.y + dy, MARGIN), bounds.h - MARGIN - start.h),
          };
          setLive(last);
        },
        end: (dropped) => {
          setLive(null);
          if (dropped) onChange(anchor(last, bounds));
        },
      },
      threshold,
    );
  };

  /** The place a resize starts from: as shown, not as saved, which may lie outside a smaller column. */
  const resizeFrom = (): Float | null => {
    if (!bounds) return null;
    if (value) return fit(value, bounds, min);
    const now = measure();
    return now ? anchor(now, bounds, { snap: false }) : null;
  };

  const startResize = (down: PointerEvent) => {
    const from = resizeFrom();
    if (!from || !bounds) return;
    let last = from;
    follow(
      down,
      {
        move: (dx, dy) => {
          last = resize(from, dx, dy, bounds, min);
          setLive(place(last, bounds, min));
        },
        end: (dropped) => {
          setLive(null);
          if (dropped) onChange(last);
        },
      },
      0,
    );
  };

  const onPointerDown = (event: PointerEvent<HTMLDivElement>) => {
    if (event.button !== 0 || event.defaultPrevented) return;
    const target = event.target as Element;
    if (target.closest(".float-resize")) {
      event.preventDefault();
      startResize(event);
    } else if (target.closest(".float-move")) {
      event.preventDefault();
      startMove(event, 0);
    } else if (!target.closest(OWN_PRESS)) {
      startMove(event);
    }
  };

  const moveKey = (event: KeyboardEvent) => {
    const step = arrow(event);
    const now = rect ?? measure();
    if (!step || !now || !bounds) return;
    event.preventDefault();
    onChange(anchor({ ...now, x: now.x + step.x, y: now.y + step.y }, bounds, { snap: false }));
  };
  const resizeKey = (event: KeyboardEvent) => {
    const step = arrow(event);
    const from = resizeFrom();
    if (!step || !from || !bounds) return;
    event.preventDefault();
    onChange(resize(from, step.x, step.y, bounds, min));
  };

  const style = rect
    ? ({
        "--float-x": `${Math.round(rect.x)}px`,
        "--float-y": `${Math.round(rect.y)}px`,
        "--float-w": `${Math.round(rect.w)}px`,
        "--float-h": `${Math.round(rect.h)}px`,
      } as CSSProperties)
    : undefined;
  return (
    <div
      ref={ref}
      className={`stage-floating ${className} ${placed ? "is-placed" : docked ? "is-docked" : ""} ${live ? "is-moving" : ""}`}
      style={style}
      data-side={value?.side ?? "right"}
      data-edge={value?.edge ?? "bottom"}
      onPointerDown={onPointerDown}
      {...(region ? { role: "region", "aria-label": region } : {})}
    >
      {children}
      <Tip label={moveLabel}>
        <button
          type="button"
          className="btn icon float-grip float-move"
          aria-label={moveLabel}
          onKeyDown={moveKey}
        >
          <Icon name="grip" size={14} />
        </button>
      </Tip>
      {docked && !placed ? null : (
        <Tip label={resizeLabel}>
          <button
            type="button"
            className="btn icon float-grip float-resize"
            aria-label={resizeLabel}
            onKeyDown={resizeKey}
          >
            <span className="float-resize-mark" aria-hidden="true" />
          </button>
        </Tip>
      )}
    </div>
  );
}

/** The handle a camera that's moved by keys gets focus back on, once React has moved its tile. */
let focusMoved: string | null = null;

/**
 * Cameras in the viewer's order, dragged into another one: the tile follows the pointer through the
 * others as it's dragged (the order shown changes live), and the order is saved when it's let go.
 * `ids` are the cameras that can move, so not a pinned one.
 */
export function useCameraOrder(ids: string[]) {
  const layout = useCallLayout();
  const [drag, setDrag] = useState<{ id: string; over: number } | null>(null);
  const order = (
    drag ? moveTo(ids, layout.order, drag.id, drag.over) : ordered(ids, layout.order)
  ).filter((id) => ids.includes(id));
  const shown = useRef(order);
  shown.current = order;

  useEffect(() => {
    if (!focusMoved) return;
    const handle = document.querySelector<HTMLElement>(
      `[data-move-camera="${CSS.escape(focusMoved)}"]`,
    );
    focusMoved = null;
    handle?.focus();
  });

  const bind = (id: string) => ({
    "data-camera": id,
    onPointerDown: (event: PointerEvent<HTMLElement>) => {
      if (event.button !== 0 || ids.length < 2) return;
      const target = event.target as Element;
      if (target.closest(OWN_PRESS) && !target.closest("[data-move-camera]")) return;
      const container = event.currentTarget.parentElement;
      if (!container) return;
      // The camera's drag owns this press: the floating strip around it doesn't move as well.
      event.stopPropagation();
      let over = shown.current.indexOf(id);
      follow(event, {
        move: (_dx, _dy, move) => {
          // The camera nearest the pointer takes this one's place: it works the same for one strip
          // and for a grid of cameras.
          let nearest: string | null = null;
          let best = Infinity;
          for (const el of container.querySelectorAll<HTMLElement>(":scope > [data-camera]")) {
            const r = el.getBoundingClientRect();
            const d = Math.hypot(
              move.clientX - (r.left + r.width / 2),
              move.clientY - (r.top + r.height / 2),
            );
            if (d < best) {
              best = d;
              nearest = el.dataset["camera"] ?? null;
            }
          }
          const to = nearest ? shown.current.indexOf(nearest) : -1;
          if (to < 0 || to === over) return;
          over = to;
          setDrag({ id, over });
        },
        end: (dropped) => {
          setDrag(null);
          if (dropped) updateCallLayout({ order: moveTo(ids, callLayout().order, id, over) });
        },
      });
    },
  });

  const move = (id: string, delta: -1 | 1) => {
    focusMoved = id;
    moveCamera(ids, id, delta);
  };

  return { order, dragging: drag?.id ?? null, bind, move };
}

/** A camera's handle: the arrow keys move it a place left or right, and it drags like the tile. */
export function CameraMoveHandle({
  id,
  label,
  onMove,
}: {
  id: string;
  label: string;
  onMove: (delta: -1 | 1) => void;
}) {
  return (
    <Tip label={label}>
      <button
        type="button"
        className="btn icon tile-move-btn"
        aria-label={label}
        data-move-camera={id}
        onKeyDown={(event) => {
          const delta =
            event.key === "ArrowLeft" || event.key === "ArrowUp"
              ? -1
              : event.key === "ArrowRight" || event.key === "ArrowDown"
                ? 1
                : 0;
          if (!delta) return;
          event.preventDefault();
          onMove(delta);
        }}
      >
        <Icon name="grip" size={14} />
      </button>
    </Tip>
  );
}

/** Whether the pill's handle takes focus when it mounts: it moved, so its call bar is a new one. */
let focusPill = false;

/**
 * The call controls pill's handle: drag the pill to the top or the bottom of the stage, or press the
 * up and down arrow keys. It lands where it's let go: under the stage once past the stage's middle.
 */
export function PillHandle({
  bar,
}: {
  /** The call bar the handle moves, for its look while dragged. */
  bar: React.RefObject<HTMLElement | null>;
}) {
  const button = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (!focusPill) return;
    focusPill = false;
    button.current?.focus();
  }, []);
  const put = (pill: "top" | "bottom") => {
    if (pill === callLayout().pill) return;
    focusPill = true;
    updateCallLayout({ pill });
  };
  const label = "Move the call controls";
  return (
    <Tip label={label}>
      <button
        ref={button}
        type="button"
        className="btn icon pill-grip"
        aria-label={label}
        onKeyDown={(event) => {
          if (event.key === "ArrowUp") put("top");
          else if (event.key === "ArrowDown") put("bottom");
          else return;
          event.preventDefault();
        }}
        onPointerDown={(event) => {
          if (event.button !== 0) return;
          event.preventDefault();
          const el = bar.current;
          follow(
            event,
            {
              move: (_dx, dy) => {
                el?.classList.add("is-moving");
                el?.style.setProperty("--pill-dy", `${Math.round(dy)}px`);
              },
              end: (dropped) => {
                // Where the pill was let go, before it's put back to measure the stage.
                const b = el?.getBoundingClientRect();
                el?.classList.remove("is-moving");
                el?.style.removeProperty("--pill-dy");
                const stage = el?.parentElement?.querySelector(":scope > .call-stage");
                if (!dropped || !b || !stage) return;
                const s = stage.getBoundingClientRect();
                put(b.top + b.height / 2 > s.top + s.height / 2 ? "bottom" : "top");
              },
            },
            0,
          );
        }}
      >
        <Icon name="grip" size={14} />
      </button>
    </Tip>
  );
}
