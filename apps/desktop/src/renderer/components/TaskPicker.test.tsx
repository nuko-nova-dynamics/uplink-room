// @vitest-environment happy-dom
/**
 * The task menu (the composer's "Mention a task or run", a roster agent's "Give it a task"): it
 * opens where it's rendered with the keys on its first task once the tasks arrive, picks with
 * Enter, and closes on Escape.
 */
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { settle } from "@ui-sdk/core/testing";
import { afterEach, expect, test, vi } from "vitest";

const board = vi.hoisted(() => ({
  mentions: undefined as unknown[] | null | undefined,
  choices: undefined as unknown[] | null | undefined,
  queries: [] as string[],
}));
vi.mock("../lib/session", async () => {
  const { getFunctionName } = await import("convex/server");
  const read = (ref: never, args: unknown) => {
    if (args === "skip") return undefined;
    const path = getFunctionName(ref);
    board.queries.push(path);
    return path === "tasks:openChoices" ? board.choices : board.mentions;
  };
  return { useRoomQuery: read, useSoftRoomQuery: read };
});

const { TaskPicker } = await import("./TaskPicker");

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const roots: Root[] = [];
afterEach(() => {
  for (const root of roots.splice(0)) act(() => root.unmount());
  document.body.innerHTML = "";
  board.mentions = undefined;
  board.choices = undefined;
  board.queries.length = 0;
});

const tasks = [
  { taskId: "t1", title: "Fix the Safari checkout", runs: [{ runId: "r1", harness: "codex" }] },
  { taskId: "t2", title: "Compress hero images", runs: [] },
];

async function press(key: string) {
  act(() => {
    document.activeElement!.dispatchEvent(
      new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }),
    );
  });
  await act(() => settle());
}

function mount(runs = true) {
  const onClose = vi.fn();
  const onPick = vi.fn();
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  roots.push(root);
  const render = () =>
    act(() =>
      root.render(
        <div className="composer-tool">
          <TaskPicker
            focus
            title={runs ? "Mention a task or run" : "Give it a task"}
            runs={runs}
            empty="No tasks yet."
            onClose={onClose}
            onPick={onPick}
          />
        </div>,
      ),
    );
  render();
  return { render, onClose, onPick };
}

test("it opens while the tasks load, puts the keys on the first task once they arrive, and Enter picks", async () => {
  const { render, onPick } = mount();
  await act(() => settle());
  const menu = document.querySelector('[role="menu"][aria-label="Mention a task or run"]');
  expect(menu?.textContent).toContain("Loading tasks");
  expect(new Set(board.queries)).toEqual(new Set(["tasks:mentionChoices"]));
  board.mentions = tasks;
  render();
  await act(() => settle());
  expect(document.activeElement?.textContent).toContain("Fix the Safari checkout");
  await press("ArrowDown");
  expect(document.activeElement?.textContent).toContain("run");
  await press("Enter");
  expect(onPick).toHaveBeenCalledWith(
    { kind: "run", id: "r1", label: "Codex run" },
    expect.objectContaining({ taskId: "t1" }),
  );
});

test("Escape closes it through onClose", async () => {
  board.mentions = tasks;
  const { onClose } = mount();
  await act(() => settle());
  await press("Escape");
  expect(onClose).toHaveBeenCalled();
});

test("Give it a task subscribes only to slim choices and keyboard pick preserves the task's project", async () => {
  board.mentions = tasks;
  const { render, onPick } = mount(false);
  await act(() => settle());
  const menu = document.querySelector('[role="menu"][aria-label="Give it a task"]');
  expect(menu?.textContent).toContain("Loading tasks");
  expect(new Set(board.queries)).toEqual(new Set(["tasks:openChoices"]));
  const choices = [
    { taskId: "t1", title: "Fix the Safari checkout", projectId: "p1" },
    { taskId: "t2", title: "Private task" },
  ];
  board.choices = choices;
  render();
  await act(() => settle());
  expect(menu?.textContent).not.toContain("Codex run");
  expect(document.activeElement?.textContent).toContain("Fix the Safari checkout");
  expect([...menu!.querySelectorAll('[role="menuitem"]')].map((item) => item.textContent?.trim()))
    .toEqual(["Fix the Safari checkout", "Private task"]);
  await press("Enter");
  expect(onPick).toHaveBeenCalledExactlyOnceWith(
    { kind: "task", id: "t1", label: "Fix the Safari checkout" },
    choices[0],
  );
});

test("the task-only menu reports a failed read without falling back to full tasks", async () => {
  board.mentions = tasks;
  board.choices = null;
  mount(false);
  await act(() => settle());
  const menu = document.querySelector('[role="menu"][aria-label="Give it a task"]');
  expect(menu?.querySelector('[role="status"]')?.textContent).toBe("Couldn’t load tasks");
  expect(menu?.querySelectorAll('[role="menuitem"]')).toHaveLength(0);
  expect(new Set(board.queries)).toEqual(new Set(["tasks:openChoices"]));
});

test("the composer preserves harness, delegated-agent and A2A labels with original keyboard order", async () => {
  board.mentions = [
    { ...tasks[0], runs: [
      { runId: "r1", harness: "codex" },
      { runId: "r2", harness: "agent", given: { agent: { name: "Grok Bot" } } },
      { runId: "r3", harness: "a2a", a2a: { agent: { name: "Fixture peer" } } },
    ] },
    { taskId: "t2", title: "Private task", runs: [] },
  ];
  const { onPick } = mount();
  await act(() => settle());
  const menu = document.querySelector('[role="menu"][aria-label="Mention a task or run"]')!;
  expect([...menu.querySelectorAll('[role="menuitem"]')].map((item) => item.textContent?.trim()))
    .toEqual(["Fix the Safari checkout", "Codex run", "Grok Bot run", "Fixture peer run", "Private task"]);
  expect(new Set(board.queries)).toEqual(new Set(["tasks:mentionChoices"]));
  await press("End");
  expect(document.activeElement?.textContent?.trim()).toBe("Private task");
  await press("ArrowUp");
  expect(document.activeElement?.textContent?.trim()).toBe("Fixture peer run");
  await press("Enter");
  expect(onPick).toHaveBeenCalledWith(
    { kind: "run", id: "r3", label: "Fixture peer run" },
    expect.objectContaining({ taskId: "t1" }),
  );
});

test("a refused composer read never falls back to full cards or task-only choices", async () => {
  board.mentions = null;
  board.choices = [{ taskId: "hide", title: "Irrelevant" }];
  mount();
  await act(() => settle());
  const menu = document.querySelector('[role="menu"][aria-label="Mention a task or run"]')!;
  expect(menu.querySelector('[role="status"]')?.textContent).toBe("Couldn’t load tasks");
  expect(menu.querySelectorAll('[role="menuitem"]')).toHaveLength(0);
  expect(new Set(board.queries)).toEqual(new Set(["tasks:mentionChoices"]));
});
