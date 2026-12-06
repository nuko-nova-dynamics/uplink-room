import { Fragment, useEffect, useRef, useState, type CSSProperties } from "react";
import {
  createMenuController,
  Menu,
  MenuContent,
  MenuGroup,
  MenuGroupLabel,
  MenuItem,
} from "@ui-sdk/react/menu";
import { api, type Id } from "../lib/api";
import { runLabel } from "../lib/format";
import { useSoftRoomQuery } from "../lib/session";
import { Icon } from "./Icon";

type TaskChoice = {
  taskId: Id<"tasks">;
  title: string;
  projectId?: Id<"projects"> | undefined;
};
type MentionRun = Parameters<typeof runLabel>[0] & { runId: Id<"runs"> };
type PickerTask = TaskChoice & { runs?: MentionRun[] };

export type TaskOrRun =
  | { kind: "task"; id: Id<"tasks">; label: string }
  | { kind: "run"; id: Id<"runs">; label: string };

/** Renders a menu item as a native button, so the app's `.pop button` and composer rows style it. */
const asButton = (props: Record<string, unknown>) => <button type="button" {...props} />;

/**
 * Where the menu opens. A caller that places it in the window (`style` with `left`, and `top` or
 * `bottom`, as `placeNear` gives) gets that point; otherwise it opens above the element it's
 * rendered in, as the composer's menus do.
 */
function placement(style: CSSProperties | undefined) {
  const left = typeof style?.left === "number" ? style.left : undefined;
  if (left !== undefined && typeof style?.top === "number")
    return { point: { x: left, y: style.top }, side: "bottom" as const, offset: 0 };
  if (left !== undefined && typeof style?.bottom === "number")
    return {
      point: { x: left, y: window.innerHeight - style.bottom },
      side: "top" as const,
      offset: 0,
    };
  return { point: undefined, side: "top" as const, offset: 6 };
}

/**
 * The team's open tasks as a menu: the composer's "Mention a task or run" reads each task's run
 * references, while a roster agent's "Give it a task" reads just tasks (`runs` false). It's a
 * UI SDK Menu, open while it's rendered: Escape, a press outside or Tab close it through `onClose`.
 * `focus` puts the keys on its first item when it opens; the arrows, Home, End and typing move
 * through the items.
 */
export function TaskPicker({
  title,
  empty,
  runs = true,
  focus = false,
  className = "",
  style,
  onClose,
  onPick,
}: {
  title: string;
  /** What it says with no open tasks. */
  empty: string;
  runs?: boolean;
  focus?: boolean;
  className?: string;
  style?: CSSProperties;
  onClose: () => void;
  onPick: (item: TaskOrRun, task: TaskChoice) => void;
}) {
  const mentions = useSoftRoomQuery(api.tasks.mentionChoices, runs ? {} : "skip", null);
  const choices = useSoftRoomQuery(api.tasks.openChoices, runs ? "skip" : {}, null);
  const tasks: PickerTask[] | null | undefined = runs ? mentions : choices;
  const [menu] = useState(() => createMenuController());
  // Marks where the menu was rendered, so it can open against the element around it.
  const spot = useRef<HTMLSpanElement>(null);
  const close = useRef(onClose);
  close.current = onClose;
  const { point, side, offset } = placement(style);
  const loaded = tasks != null;
  // Opens on mount, and again once the tasks arrive, so the keys land on the first one.
  useEffect(() => {
    void menu.open({
      anchor: point ?? spot.current?.parentElement ?? undefined,
      focus: focus && loaded ? "first" : "none",
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [loaded, runs]);
  return (
    <>
      <span ref={spot} hidden />
      <Menu
        controller={menu}
        // A press outside closes it and still reaches what it pressed, as the composer's box.
        modal={false}
        onOpenChange={(open) => {
          if (!open) close.current();
        }}
      >
        <MenuContent
          className={`pop task-picker ${className}`}
          aria-label={title}
          side={side}
          align="start"
          sideOffset={offset}
          collisionPadding={8}
          // The caller decides where focus goes after a pick, such as back to the message box.
          finalFocus="none"
          style={style?.maxHeight !== undefined ? { maxHeight: style.maxHeight } : undefined}
        >
          <MenuGroup>
            <MenuGroupLabel className="pop-title">{title}</MenuGroupLabel>
            {tasks === null ? (
              <div className="muted pop-note" role="status">Couldn’t load tasks</div>
            ) : tasks === undefined ? (
              <div className="muted pop-note">Loading tasks</div>
            ) : null}
            {tasks?.length === 0 ? <div className="muted pop-note">{empty}</div> : null}
            {(tasks ?? []).map((task) => (
              <Fragment key={task.taskId}>
                <MenuItem
                  render={asButton}
                  label={task.title}
                  onSelect={() =>
                    onPick({ kind: "task", id: task.taskId, label: task.title }, task)
                  }
                >
                  <Icon name="board" /> <span className="truncate">{task.title}</span>
                </MenuItem>
                {runs
                  ? task.runs?.map((run) => {
                      const label = `${runLabel(run)} run`;
                      return (
                        <MenuItem
                          key={run.runId}
                          render={asButton}
                          className="sub"
                          label={label}
                          onSelect={() => onPick({ kind: "run", id: run.runId, label }, task)}
                        >
                          <Icon name="terminal" /> {label}
                        </MenuItem>
                      );
                    })
                  : null}
              </Fragment>
            ))}
          </MenuGroup>
        </MenuContent>
      </Menu>
    </>
  );
}
