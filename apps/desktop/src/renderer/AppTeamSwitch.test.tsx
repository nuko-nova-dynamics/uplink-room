// @vitest-environment happy-dom
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { ConvexProvider, type ConvexReactClient } from "convex/react";
import { settle } from "@ui-sdk/core/testing";
import { afterEach, expect, test, vi } from "vitest";
import { App } from "./App";
import { FakeConvex } from "./gym/fakeConvex";
import type { CallContextValue } from "./lib/call";
import { clearOpen, pendingLinks, receive } from "./lib/deepLinks";

vi.mock("@clerk/electron/react", () => ({
  useAuth: () => ({ isLoaded: true, isSignedIn: true, sessionId: "fixture-session" }),
  SignIn: () => null,
  UserButton: () => null,
}));
vi.mock("convex/react", async (importOriginal) => ({
  ...(await importOriginal<typeof import("convex/react")>()),
  useConvexAuth: () => ({ isLoading: false, isAuthenticated: true }),
}));
vi.mock("./lib/analytics", () => ({ analytics: { identify: () => {} }, track: () => {} }));
vi.mock("./lib/telemetry", () => ({ setTelemetryMember: () => {} }));
vi.mock("./lib/call", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./lib/call")>();
  const idle = { status: "idle" } as CallContextValue;
  return {
    ...actual,
    CallProvider: ({ children }: { children: ReactNode }) => (
      <actual.CallContext.Provider value={idle}>{children}</actual.CallContext.Provider>
    ),
  };
});
vi.mock("./views/Settings", () => ({
  SettingsView: ({ section }: { section: string }) => <div>Linked settings: {section}</div>,
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const first = {
  teamId: "fixture-alpha",
  name: "Alpha room",
  memberId: "member-alpha",
  role: "member",
};
const second = {
  teamId: "fixture-beta",
  name: "Beta room",
  memberId: "member-beta",
  role: "member",
};
const teams = [first, second];
const roots: Root[] = [];
afterEach(() => {
  for (const root of roots.splice(0)) act(() => root.unmount());
  clearOpen();
  document.body.replaceChildren();
  localStorage.clear();
});

test.each(["project", "task"] as const)(
  "a warm cross-team link opens its target without carrying the old team's %s dialog",
  async (kind) => {
    localStorage.setItem("uplink.team", first.teamId);
    localStorage.setItem("uplink.onboarded", "yes");
    const create = `${kind}s:create`;
    const pendingCreate = Promise.withResolvers<string>();
    const mutate = vi.fn(async (path: string, _args: Record<string, unknown>) =>
      path === create ? pendingCreate.promise : null,
    );
    const fake = new FakeConvex((path, args) => {
      if (path === "teams:mine") return teams;
      if (path === "teams:members") {
        // Both teams are already warm: SessionProvider never shows its loading fallback.
        return teams
          .filter((t) => t.teamId === args["teamId"])
          .map((t) => ({
            memberId: t.memberId,
            kind: "person",
            name: t.name,
          }));
      }
      if (path === "inbox:get") return { needsYou: [], working: [], done: [] };
      if (path === "github:accounts") return { accounts: [] };
      if (path === "tasks:boardPresence") return { hasAny: false, hasOpen: false };
      if (path === "members:link") return null;
      if ("paginationOpts" in args) return { page: [], isDone: true, continueCursor: "" };
      return [];
    }, mutate);
    const host = document.createElement("div");
    document.body.append(host);
    const root = createRoot(host);
    roots.push(root);
    await act(async () => {
      root.render(
        <ConvexProvider client={fake as unknown as ConvexReactClient}>
          <App />
        </ConvexProvider>,
      );
      await settle();
    });

    const field = () =>
      document.querySelector<HTMLInputElement>(
        kind === "project" ? "#project-name" : "#task-title",
      );
    const button = (label: string) =>
      [...document.querySelectorAll("button")].find(
        (node) => (node.getAttribute("aria-label") || node.textContent?.trim()) === label,
      )!;
    const click = async (label: string) => {
      await act(async () => {
        button(label).click();
        await settle();
      });
    };
    const type = (value: string) =>
      act(async () => {
        const input = field()!;
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(
          input,
          value,
        );
        input.dispatchEvent(new Event("input", { bubbles: true }));
        await settle();
      });
    const openLink = async (...path: string[]) => {
      await act(async () => {
        receive({ kind: "open", path: ["team", ...path] });
        await settle();
      });
      expect(pendingLinks().open).toBeNull();
    };
    await click(`New ${kind}`);
    await type("Only for Alpha");
    await openLink(first.teamId);
    expect(field()?.value).toBe("Only for Alpha");

    await click(`Create ${kind}`);
    expect(mutate.mock.calls.filter(([path]) => path === create)).toEqual([
      [
        create,
        {
          teamId: first.teamId,
          ...(kind === "project"
            ? { name: "Only for Alpha", repos: [] }
            : { title: "Only for Alpha" }),
        },
      ],
    ]);
    await openLink(second.teamId, "settings", "privacy");
    expect(host.querySelector(".team-btn")?.textContent).toContain(second.name);
    expect(document.body.textContent).toContain("Linked settings: privacy");
    expect(field()).toBeNull();
    await act(async () => {
      pendingCreate.resolve(`old-alpha-${kind}`);
    });
    expect(document.body.textContent).toContain("Linked settings: privacy");
    expect(host.querySelector(".drawer-scrim")).toBeNull();
    expect(field()).toBeNull();

    await click("Close settings");
    await click(`New ${kind}`);
    expect(field()?.value).toBe("");
    expect(mutate.mock.calls.filter(([path]) => path === create)).toHaveLength(1);
  },
);
