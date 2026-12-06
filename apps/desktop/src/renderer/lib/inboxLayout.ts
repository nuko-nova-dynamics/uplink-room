export type InboxSection = "needsYou" | "working" | "offline" | "done";

type LayoutEntry = {
  section: InboxSection;
  projectId?: string | undefined;
  row: { unfiled?: boolean };
};
type Group<T> = { key: string; name: string | null; items: { entry: T; index: number }[] };
type Section<T> = { count: number; groups: Group<T>[] };

/**
 * Arrange visible Inbox rows without changing their keyboard order. Capture the flat index while
 * visiting each row: when projects are sorted for display, J/K still use the original entries.
 */
export function inboxLayout<T extends LayoutEntry>(
  entries: readonly T[],
  projects: readonly { projectId: string; name: string }[] | undefined,
  groupByProject: boolean,
): Record<InboxSection, Section<T>> {
  const sections: Record<InboxSection, Section<T>> = {
    needsYou: { count: 0, groups: [] },
    working: { count: 0, groups: [] },
    offline: { count: 0, groups: [] },
    done: { count: 0, groups: [] },
  };
  const names = new Map(groupByProject ? projects?.map((p) => [p.projectId, p.name] as const) : []);
  const buckets: Record<InboxSection, Map<string, Group<T>>> = {
    needsYou: new Map(),
    working: new Map(),
    offline: new Map(),
    done: new Map(),
  };
  entries.forEach((entry, index) => {
    const section = sections[entry.section];
    const groups = buckets[entry.section];
    const key = !groupByProject
      ? "all"
      : entry.row.unfiled
        ? "unfiled"
        : (entry.projectId ?? "none");
    let group = groups.get(key);
    if (!group) {
      const name = !groupByProject
        ? null
        : key === "unfiled"
          ? "Unfiled"
          : key === "none"
            ? "No project"
            : (names.get(key) ?? "Project");
      group = { key, name, items: [] };
      section.groups.push(group);
      groups.set(key, group);
    }
    group.items.push({ entry, index });
    section.count++;
  });
  if (groupByProject) {
    const rank = (key: string) => (key === "unfiled" ? 2 : key === "none" ? 1 : 0);
    for (const section of Object.values(sections)) {
      section.groups.sort(
        (a, b) =>
          rank(a.key) - rank(b.key) ||
          (names.get(a.key) ?? "").localeCompare(names.get(b.key) ?? ""),
      );
    }
  }
  return sections;
}
