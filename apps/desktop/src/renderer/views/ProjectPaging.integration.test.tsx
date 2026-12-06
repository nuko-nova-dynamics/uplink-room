// @vitest-environment happy-dom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { ConvexProvider, type ConvexReactClient } from "convex/react";
import { settle } from "@ui-sdk/core/testing";
import { expect, test } from "vitest";
import { FakeConvex } from "../gym/fakeConvex";
import type { Nav } from "../Shell";
import type { Id, MyTeam } from "../lib/api";
import { SessionProvider, ToastProvider } from "../lib/session";
import { ProjectView } from "./ProjectView";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

test("switching Project to My tasks retires a pending unfiltered cursor", async () => {
  const person = { memberId: "m1", name: "Rosa", kind: "person", role: "admin" };
  const team = { teamId: "room1", memberId: "m1", role: "admin", name: "Sample" } as unknown as MyTeam;
  const project = { projectId: "project1" as Id<"projects">, name: "Sample", channelId: "channel1", repos: [] };
  const row = (id: string, title: string, owner = person) => ({
    taskId: id, title, owner, projectId: project.projectId, column: "not_started", runs: [],
  });
  const partial = (page: unknown[], continueCursor: string) => ({ page, isDone: false, continueCursor });
  const final = (page: unknown[]) => ({ page, isDone: true, continueCursor: "" });
  const pages = new Map<string, unknown>([
    ["all:null", partial([row("team-first", "Teammate task", { ...person, memberId: "m2", name: "Lee" })], "team-cursor")],
    ["mine:mine-cursor", final([row("my-next", "My later task")])],
  ]);
  const calls = new Set<string>();
  const listeners = new Set<() => void>();
  const client = new FakeConvex((path, args) => {
    if (path === "teams:members") return [person];
    if (path === "projects:list") return [project];
    if (path === "machines:list") return [];
    if (path !== "tasks:boardPaged") return;
    expect(args).toMatchObject({ teamId: "room1", projectId: project.projectId });
    const { cursor } = args.paginationOpts as { cursor: string | null };
    const key = `${args.mine ? "mine" : "all"}:${cursor}`;
    calls.add(key);
    return pages.get(key);
  }, undefined, (listener) => {
    listeners.add(listener);
    return () => { listeners.delete(listener); };
  });

  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  const button = (value: string) => Array.from(host.querySelectorAll("button"))
    .find((item) => item.textContent?.trim() === value)!;
  const refresh = () => act(() => { for (const listener of Array.from(listeners)) listener(); });

  try {
    await act(() => root.render(
      <ConvexProvider client={client as unknown as ConvexReactClient}>
        <ToastProvider>
          <SessionProvider team={team}>
            <ProjectView projectId={project.projectId} nav={{} as Nav} />
          </SessionProvider>
        </ToastProvider>
      </ConvexProvider>,
    ));
    await act(() => settle());
    expect(host.textContent).toContain("Teammate task");
    const filter = button("My tasks");
    await act(() => button("Load more tasks").click());
    expect(calls).toEqual(new Set(["all:null", "all:team-cursor"]));
    expect(host.textContent).toContain("Loading more tasks…");

    await act(() => { filter.focus(); filter.click(); });
    expect(calls).toContain("mine:null");
    expect(calls).not.toContain("mine:team-cursor");
    expect(document.activeElement).toBe(filter);
    expect(host.textContent).not.toContain("Teammate task");
    pages.set("all:team-cursor", final([row("team-next", "Late unfiltered task")]));
    await refresh();
    expect(host.textContent).not.toContain("Late unfiltered task");

    pages.set("mine:null", partial([], "mine-cursor"));
    await refresh();
    expect(host.textContent).not.toContain("No open tasks you own");
    await act(() => button("Load more tasks").click());
    expect(calls).toContain("mine:mine-cursor");
    expect(host.textContent).toContain("My later task");
    expect(host.textContent).not.toContain("Late unfiltered task");
  } finally {
    act(() => root.unmount());
    host.remove();
  }
});
