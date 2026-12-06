// @vitest-environment happy-dom
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { ConvexProvider, type ConvexReactClient } from "convex/react";
import { settle } from "@ui-sdk/core/testing";
import { afterEach, expect, test } from "vitest";
import { ShellView, type Nav } from "../Shell";
import { FakeConvex } from "../gym/fakeConvex";
import type { MyTeam } from "../lib/api";
import { CallContext, type CallContextValue } from "../lib/call";
import { SessionProvider, ToastProvider } from "../lib/session";
import { usePreferences } from "../lib/theme";
import { Inbox } from "./Inbox";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const roots: Root[] = [];

afterEach(() => {
  for (const root of roots.splice(0)) act(() => root.unmount());
  document.body.innerHTML = "";
  localStorage.clear();
});

const team = { teamId: "team1", memberId: "m1", role: "admin", name: "Harbor Labs" } as unknown as MyTeam;
const person = { memberId: "m1", kind: "person", name: "Rosa" };
const project = { projectId: "project1", channelId: "chan1", name: "Harbor" };
const videoState = { status: "idle" } as unknown as CallContextValue;
const empty = { needsYou: [], working: [], done: [] };
const closed = { hasAny: true, hasOpen: false };
const open = { hasAny: true, hasOpen: true };
const nothing = { hasAny: false, hasOpen: false };
const nav = {} as Nav;
const noRows: unknown[] = [];
const noPages = { page: [], isDone: true, continueCursor: "" };

function Sidebar() {
  const prefs = usePreferences();
  return (
    <CallContext.Provider value={videoState}>
      <ShellView
        account={<span>Account</span>}
        prefs={prefs}
        setupStep={null}
        teams={[team]}
        onSwitch={() => {}}
        onPick={() => {}}
        initialRoute={{ name: "pairs" }}
      />
    </CallContext.Provider>
  );
}

const Home = () => (
  <Inbox nav={nav} groupByProject={false} setGroupByProject={() => {}}
    projectFilter="all" setProjectFilter={() => {}} frozen={false} />
);

async function mount(component: ReactNode, overrides: Record<string, unknown> = {}) {
  const listeners = new Set<() => void>();
  const queries: { path: string; args: Record<string, unknown> }[] = [];
  const answers: Record<string, unknown> = {
    "teams:members": [person],
    "projects:list": noRows,
    "inbox:get": empty,
    "tasks:boardPresence": nothing,
    ...overrides,
  };
  const fake = new FakeConvex(
    (path, args) => {
      queries.push({ path, args });
      if (path in answers) return answers[path];
      if ("paginationOpts" in args) return noPages;
      return noRows;
    },
    async () => null,
    (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  );
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  roots.push(root);
  await act(() => root.render(
    <ConvexProvider client={fake as unknown as ConvexReactClient}>
      <ToastProvider>
        <SessionProvider team={team}>{component}</SessionProvider>
      </ToastProvider>
    </ConvexProvider>,
  ));
  await act(() => settle());

  return {
    host,
    queries,
    async answer(key: string, value: unknown) {
      answers[key] = value;
      await act(() => { for (const listener of listeners) listener(); });
      await act(() => settle());
    },
    button(label: string) {
      return [...host.querySelectorAll("button")].find((item) => item.textContent?.trim() === label);
    },
  };
}

test("folded and already populated Projects do not query task presence; expanding an empty section needs hasOpen", async () => {
  const fixture = await mount(<Sidebar />, { "tasks:boardPresence": closed });
  expect(fixture.queries.some(({ path }) => path === "tasks:boardPresence" || path === "tasks:board"))
    .toBe(false);
  await act(() => fixture.button("Projects")!.click());
  expect(fixture.queries).toContainEqual({ path: "tasks:boardPresence", args: { teamId: "team1" } });
  expect(fixture.button("No project")).toBeUndefined();
  await fixture.answer("tasks:boardPresence", open);
  expect(fixture.button("No project")).toBeDefined();

  await fixture.answer("projects:list", [project]);
  fixture.queries.length = 0;
  await fixture.answer("tasks:boardPresence", nothing);
  expect(fixture.queries.some(({ path }) => path === "tasks:boardPresence")).toBe(false);
  expect(fixture.button("No project")).toBeDefined();
});

test("an initially expanded sidebar still skips presence while its lists load", async () => {
  localStorage.setItem("uplink.sidebar.projectsOpen", "1");
  const fixture = await mount(<Sidebar />, { "projects:list": undefined });
  expect(fixture.button("Projects")).toBeUndefined();
  expect(fixture.queries.some(({ path }) => path === "tasks:boardPresence")).toBe(false);
  await fixture.answer("projects:list", [project]);
  expect(fixture.button("No project")).toBeDefined();
  expect(fixture.queries.some(({ path }) => path === "tasks:boardPresence" || path === "tasks:board"))
    .toBe(false);
});

test("Inbox setup waits for the projects list, counts closed history and unsubscribes when hidden", async () => {
  const fixture = await mount(<Home />, {
    "projects:list": undefined,
    "tasks:boardPresence": closed,
    "members:link": null,
  });
  expect(fixture.host.querySelector('[aria-label="Get started"]')).toBeNull();
  expect(fixture.queries.some(({ path }) => path === "tasks:boardPresence")).toBe(false);
  await fixture.answer("projects:list", noRows);
  const make = [...fixture.host.querySelectorAll(".get-started-row")]
    .find((row) => row.querySelector("b")?.textContent === "Create a task");
  expect(make?.classList.contains("done")).toBe(true);
  expect(fixture.queries).toContainEqual({ path: "tasks:boardPresence", args: { teamId: "team1" } });
  expect(fixture.queries.some(({ path }) => path === "tasks:board")).toBe(false);

  await fixture.answer("projects:list", [project]);
  fixture.queries.length = 0;
  await fixture.answer("tasks:boardPresence", nothing);
  expect(fixture.host.querySelector('[aria-label="Get started"]')).toBeNull();
  expect(fixture.queries.some(({ path }) => path === "tasks:boardPresence")).toBe(false);
});
