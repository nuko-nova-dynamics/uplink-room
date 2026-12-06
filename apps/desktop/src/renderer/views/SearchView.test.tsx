// @vitest-environment happy-dom
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { ConvexProvider, type ConvexReactClient } from "convex/react";
import { getFunctionName, type FunctionReference } from "convex/server";
import { afterEach, expect, test, vi } from "vitest";
import { FakeConvex } from "../gym/fakeConvex";
import * as chat from "../lib/chat";
import type { MyTeam } from "../lib/api";
import { SessionProvider } from "../lib/session";
import type { Nav } from "../Shell";
import * as Search from "./SearchView";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const roots: Root[] = [];
afterEach(() => {
  for (const root of roots.splice(0)) act(() => root.unmount());
  document.body.innerHTML = "";
  vi.restoreAllMocks();
});
const team = { teamId: "team1", memberId: "m1", role: "member", name: "Test Team" } as unknown as MyTeam;
const member = { memberId: "m1", name: "Rosa", role: "member", kind: "person" };
const members = [member];

function mount() {
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  roots.push(root);
  const subscriptions: Record<string, unknown>[] = [];
  const searchWatches = new Map<Record<string, unknown>, () => void>();
  const pending = new Set<string>();
  const active = new Set<() => void>();
  const values = new Map<string, object>();
  const bodies = new Map<string, string>();
  class ObservedConvex extends FakeConvex {
    override watchQuery(query: FunctionReference<"query">, args: Record<string, unknown> = {}) {
      const watch = super.watchQuery(query, args);
      if (getFunctionName(query) !== "messages:search") return watch;
      return {
        ...watch,
        onUpdate(callback: () => void) {
          const observed = { ...args };
          subscriptions.push(observed);
          searchWatches.set(observed, callback);
          const unsubscribe = watch.onUpdate(callback);
          return () => {
            searchWatches.delete(observed);
            unsubscribe();
          };
        },
      };
    }
  }
  const convex = new ObservedConvex(
    (path, args) => {
      if (path === "teams:members") return members;
      if (path === "channels:list") return [];
      if (path !== "messages:search") return undefined;
      const request = String(args["query"]) + (args["cursor"] ? ":more" : "");
      if (pending.has(request) || pending.has(`${args["teamId"]}:${request}`)) return undefined;
      if (args["query"] === "none" || (args["query"] === "exact" && args["cursor"])) {
        return { cursor: null, isDone: true, results: [] };
      }
      const more = Boolean(args["cursor"]);
      const middle = args["query"] === "many" && args["cursor"] === "20";
      const teamPrefix = args["teamId"] === team.teamId ? "" : `${args["teamId"]}-`;
      const messageId = `${teamPrefix}${args["query"]}-${args["cursor"] ?? "first"}`;
      const body = bodies.get(messageId) ?? `${args["query"]} ${more ? "continuation" : "first page"}`;
      const key = JSON.stringify([args, body]);
      // An unchanged cached Convex result preserves the same object reference.
      if (values.has(key)) return values.get(key);
      const page = {
        cursor: middle ? "40" : more ? null : "20",
        isDone: more && !middle,
        results: [{
          messageId,
          channelId: "c1",
          channel: { channelId: "c1", name: "general", kind: "channel" },
          author: member,
          body,
          postedAt: 1_700_000_000_000,
          attachments: [],
        }],
      };
      values.set(key, page);
      return page;
    },
    undefined,
    (listener) => {
      active.add(listener);
      return () => void active.delete(listener);
    },
  );
  const render = (content: ReactNode, scope = team) => act(() => root.render(
    <ConvexProvider client={convex as unknown as ConvexReactClient}>
      <SessionProvider team={scope}>{content}</SessionProvider>
    </ConvexProvider>,
  ));
  const more = () => act(() => [...host.querySelectorAll("button")].find((b) => b.textContent?.trim() === "More results")!.click());
  return {
    host, subscriptions, searchWatches, pending, render, more, bodies,
    update: () => act(() => [...active].forEach((f) => f())),
  };
}

test("a submitted search never subscribes to the previous query's rank cursors", () => {
  const { host, render, subscriptions, pending, more, update } = mount();
  const go = vi.fn();
  render(<Search.SearchView initial="rollback" nav={{ go } as unknown as Nav} />);
  more();
  expect(host.textContent).toContain("rollback continuation");
  expect(subscriptions.some((args) => args["query"] === "rollback" && args["cursor"] === "20")).toBe(true);

  const input = host.querySelector<HTMLInputElement>('input[type="search"]')!;
  const setValue = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
  pending.add("deployment");
  act(() => {
    setValue.call(input, "deployment");
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  expect(subscriptions.every((args) => args["query"] === "rollback")).toBe(true);
  expect(host.textContent).toContain("rollback continuation");

  act(() => input.form!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
  expect(subscriptions.filter((args) => args["query"] === "deployment").map((args) => args["cursor"])).toEqual([null]);
  expect(host.textContent).toContain("Searching…");
  expect(host.textContent).not.toContain("rollback continuation");
  pending.delete("deployment");
  update();
  expect(host.textContent).toContain("deployment first page");
  act(() => host.querySelector<HTMLButtonElement>(".search-result")!.click());
  expect(go).toHaveBeenCalledWith(expect.objectContaining({ messageId: "deployment-first", search: { query: "deployment" } }));
});

test("compact results keep pages across an equivalent spec and reset before a filter or order change subscribes", () => {
  const { host, render, subscriptions, more } = mount();
  const open = vi.fn();
  const names = new Map<string, string>();
  const pages = (spec: Search.SearchSpec) => render(<Search.SearchPages spec={spec} compact names={names} onOpen={open} />);
  pages({ query: "rollback", has: "link" });
  more();
  pages({ has: "link", query: "rollback" });
  expect(host.textContent).toContain("rollback continuation");

  subscriptions.length = 0;
  pages({ query: "rollback", has: "attachment", sort: "newest" });
  expect(subscriptions).toEqual([expect.objectContaining({ query: "rollback", has: "attachment", sort: "newest", cursor: null })]);
  expect(host.textContent).not.toContain("rollback continuation");
  expect(host.querySelector(".search-result.compact")).not.toBeNull();
});

test("switching teams with a pending search page retires the old cursors and late updates", () => {
  const { host, render, subscriptions, searchWatches, pending, more, bodies, update } = mount();
  const names = new Map<string, string>();
  const onOpen = vi.fn();
  const view = () => <Search.SearchPages spec={{ query: "rollback" }} names={names} onOpen={onOpen} compact />;
  const other = { ...team, teamId: "team2" as MyTeam["teamId"], name: "Other Team" };
  const rows = () => [...searchWatches.keys()].map((args) => [args["teamId"], args["cursor"]]);
  pending.add("team1:rollback:more");
  pending.add("team2:rollback");
  bodies.set("rollback-first", "rollback from previous team");
  bodies.set("team2-rollback-first", "rollback from current team");

  render(view());
  more();
  expect(rows()).toEqual([["team1", null], ["team1", "20"]]);
  expect(host.textContent).toContain("rollback from previous team");
  expect(host.textContent).toContain("Loading more results…");
  const late = [...searchWatches].find(([args]) => args["cursor"] === "20")![1];

  render(view(), other);
  expect(rows()).toEqual([["team2", null]]);
  expect(host.querySelector(".search-result")).toBeNull();
  expect(host.textContent).toContain("Searching…");

  pending.delete("team1:rollback:more");
  bodies.set("rollback-20", "rollback late reply from previous team");
  act(() => late());
  expect(host.querySelector(".search-result")).toBeNull();
  expect(host.textContent).not.toContain("previous team");
  expect(onOpen).not.toHaveBeenCalled();

  pending.delete("team2:rollback");
  update();
  expect(host.textContent).toContain("rollback from current team");
  expect(host.textContent).not.toContain("previous team");
  act(() => host.querySelector<HTMLButtonElement>(".search-result")!.click());
  expect(onOpen).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ messageId: "team2-rollback-first" }));
  expect(subscriptions.map((args) => [args["teamId"], args["cursor"]])).toEqual([
    ["team1", null], ["team1", "20"], ["team2", null],
  ]);
});

test("loading another search page keeps the first page and shows loading feedback", () => {
  const { host, render, pending, more, update } = mount();
  pending.add("rollback:more");
  render(<Search.SearchPages spec={{ query: "rollback" }} names={new Map()} onOpen={vi.fn()} />);
  more();
  let status = host.querySelector('[role="status"]');
  expect(status?.textContent ?? "").toContain("Loading more");
  expect(host.textContent).toContain("rollback first page");
  pending.delete("rollback:more");
  update();
  expect(host.textContent).toContain("rollback continuation");
  status = host.querySelector('[role="status"]');
  expect(status?.textContent ?? "").not.toContain("Loading more");
});

test("an empty first page shows no match without a result count or more button", () => {
  const { host, render, subscriptions } = mount();
  render(<Search.SearchPages spec={{ query: "none" }} names={new Map()} onOpen={vi.fn()} />);
  expect(host.textContent).toContain('No messages match "none".');
  expect(host.querySelector('.search-count:not([role="status"])')).toBeNull();
  expect(host.textContent).not.toContain("More results");
  expect(subscriptions.map((args) => args["cursor"])).toEqual([null]);
});

test("an empty last page keeps the known count and reports that the search ran out", () => {
  const { host, render, pending, more, update } = mount();
  pending.add("exact:more");
  render(<Search.SearchPages spec={{ query: "exact", sort: "newest" }} compact names={new Map()} onOpen={vi.fn()} />);
  const count = host.querySelector('.search-count:not([role="status"])');
  more();
  expect(host.querySelector('[role="status"]')?.textContent).toBe("Loading more results…");
  const countWhileLoading = count?.textContent;
  pending.delete("exact:more");
  update();
  expect(host.querySelector('.search-count:not([role="status"])')).toBe(count);
  expect(count?.textContent).toBe("1 result shown, newest first");
  expect(countWhileLoading).toBe(count?.textContent);
  expect(host.querySelector('[role="status"]')?.textContent).toBe("1 result shown. No more results.");
  expect(host.textContent).toContain("exact first page");
  expect(host.textContent).not.toContain("No messages match");
  expect(host.textContent).not.toContain("More than");
});

test.each([["rollback", false], ["exact", true]] as const)("keeps the same focused search control and status across paging %s", (query, compact) => {
  const { host, render, pending, subscriptions, update } = mount();
  pending.add(query + ":more");
  render(<Search.SearchPages spec={{ query }} compact={compact} names={new Map()} onOpen={vi.fn()} />);
  const button = [...host.querySelectorAll("button")].find((b) => b.textContent?.trim() === "More results")!;
  const status = host.querySelector('[role="status"]');
  const first = host.querySelector(".search-result");
  act(() => { button.focus(); button.click(); button.click(); });
  expect(document.activeElement).toBe(button);
  expect(button.getAttribute("aria-disabled")).toBe("true");
  expect(status).not.toBeNull();
  expect(host.querySelector('[role="status"]')).toBe(status);
  expect(status?.textContent).toContain("Loading more");
  act(() => button.click());
  pending.delete(query + ":more");
  update();
  expect(document.activeElement).toBe(button);
  expect(button.getAttribute("aria-disabled")).toBe("true");
  expect(host.querySelector('[role="status"]')).toBe(status);
  expect(status?.textContent).toContain("No more results");
  expect(host.querySelector(".search-result")).toBe(first);
  expect(host.querySelectorAll(".search-result")).toHaveLength(compact ? 1 : 2);
  act(() => button.click());
  expect(subscriptions.map((s) => s["cursor"])).toEqual([null, "20"]);
});


test("the focused search control can request a third page without restarting earlier watches", () => {
  const { host, render, subscriptions, more } = mount();
  render(<Search.SearchPages spec={{ query: "many" }} names={new Map()} onOpen={vi.fn()} />);
  const control = [...host.querySelectorAll("button")].find((b) => b.textContent === "More results")!;
  act(() => control.focus());
  more();
  expect(document.activeElement).toBe(control);
  expect(control.getAttribute("aria-disabled")).toBe("false");
  expect(host.querySelector('[role="status"]')?.textContent).toBe("2 results shown.");
  expect(host.querySelector('.search-count:not([role="status"])')?.textContent).toBe("2 results shown, best match first");
  more();
  expect(document.activeElement).toBe(control);
  expect(control.textContent).toBe("End of results");
  expect(host.querySelector('[role="status"]')?.textContent).toBe("3 results shown. No more results.");
  expect(host.querySelector('.search-count:not([role="status"])')?.textContent).toBe("3 results shown, best match first");
  expect(subscriptions.map((s) => [s["teamId"], s["cursor"]])).toEqual([
    ["team1", null], ["team1", "20"], ["team1", "40"],
  ]);
});

test("only an updated search page recomputes its result excerpts", () => {
  const { host, render, more, bodies, update } = mount();
  const excerpt = vi.spyOn(chat, "searchExcerpt");
  render(<Search.SearchPages spec={{ query: "many" }} names={new Map()} onOpen={vi.fn()} />);
  more();
  more();
  expect(host.querySelectorAll(".search-result")).toHaveLength(3);
  excerpt.mockClear();

  bodies.set("many-20", "many revised second page");
  update();

  expect(host.textContent).toContain("many revised second page");
  expect(excerpt.mock.calls.map(([body]) => body)).toEqual(["many revised second page"]);
});
