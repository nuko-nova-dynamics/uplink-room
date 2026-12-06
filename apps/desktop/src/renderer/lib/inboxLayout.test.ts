import { expect, test } from "vitest";
import { inboxLayout, type InboxSection } from "./inboxLayout";

function row(id: string, section: InboxSection, projectId?: string, unfiled = false) {
  return { id, section, projectId, row: { unfiled } };
}

const projects = [
  { projectId: "a", name: "Alpha" },
  { projectId: "z", name: "Zulu" },
];
const rows = [
  row("one", "needsYou", "z"),
  row("two", "needsYou", "a"),
  row("three", "needsYou", undefined, true),
  row("four", "needsYou"),
  row("five", "needsYou", "z"),
  row("six", "done", "a"),
];

test("project groups preserve keyboard indexes and the source order within each group", () => {
  const layout = inboxLayout(rows, projects, true);
  expect(layout.needsYou.count).toBe(5);
  expect(
    layout.needsYou.groups.map(({ name, items }) => [name, items.map((i) => i.index)]),
  ).toEqual([
    ["Alpha", [1]],
    ["Zulu", [0, 4]],
    ["No project", [3]],
    ["Unfiled", [2]],
  ]);
  expect(layout.done.groups[0]?.items).toEqual([{ entry: rows[5], index: 5 }]);
  expect(layout.working).toEqual({ count: 0, groups: [] });
});

test("ungrouped sections keep their flat order without a project lookup", () => {
  const layout = inboxLayout(rows, undefined, false);
  expect(layout.needsYou.groups).toHaveLength(1);
  expect(layout.needsYou.groups[0]?.name).toBeNull();
  expect(layout.needsYou.groups[0]?.items.map(({ entry }) => entry)).toEqual(rows.slice(0, 5));
  expect(layout.done.groups[0]?.items[0]?.index).toBe(5);
});

test("missing or identical names do not collapse distinct projects", () => {
  const rows = ["p", "q", "missing"].map((id) => row(id, "offline", id));
  const layout = inboxLayout(
    rows,
    [
      { projectId: "p", name: "Twins" },
      { projectId: "q", name: "Twins" },
    ],
    true,
  );
  expect(layout.offline.groups.map(({ key, name }) => [key, name])).toEqual([
    ["missing", "Project"],
    ["p", "Twins"],
    ["q", "Twins"],
  ]);
});
