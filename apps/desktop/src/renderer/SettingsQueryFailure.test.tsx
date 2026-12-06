// @vitest-environment happy-dom
/**
 * A Room API query that fails must not blank the window (UPLINK-ROOM-DESKTOP-7). In 0.2.29,
 * Settings, Agents asked production for `connectors:subscriptions` before that backend was
 * deployed; the query failed, nothing caught it (Settings opens in an overlay outside the view's
 * boundary), React removed the whole tree, and the only way back was to quit the app, which ended
 * the call. The failed query now stays in the Settings section that asked for it, with a way to try
 * again, the sidebar stays, and the error still goes to Sentry.
 */
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { ConvexProvider, type ConvexReactClient } from "convex/react";
import { settle } from "@ui-sdk/core/testing";
import { afterEach, expect, test, vi } from "vitest";
import { App } from "./App";
import { FakeConvex } from "./gym/fakeConvex";
import type { CallContextValue } from "./lib/call";

const reported = vi.hoisted(() => [] as unknown[]);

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
vi.mock("./lib/telemetry", () => ({
  setTelemetryMember: () => {},
  reportCaught: (error: unknown) => reported.push(error),
}));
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

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const team = { teamId: "fixture-alpha", name: "Alpha room", memberId: "member-alpha", role: "member" };
const members = [
  { memberId: "member-alpha", kind: "person", name: "Rosa", role: "member" },
  { memberId: "member-dot", agentId: "agent-dot", kind: "agent", name: "Dot", role: "member" },
];
/** What convex/browser throws from `localQueryResult` for a query the deployment doesn't have. */
const missingFunction = () =>
  new Error(
    "[CONVEX Q(connectors:subscriptions)] [Request ID: fixture] Server Error\nCould not find public function for 'connectors:subscriptions'. Did you forget to run `npx convex dev` or `npx convex deploy`?",
  );

const roots: Root[] = [];
afterEach(() => {
  for (const root of roots.splice(0)) act(() => root.unmount());
  document.body.replaceChildren();
  localStorage.clear();
  reported.length = 0;
});

test("a query that fails in Settings, Agents shows an error there, keeps the sidebar, retries, and is reported", async () => {
  localStorage.setItem("uplink.team", team.teamId);
  localStorage.setItem("uplink.onboarded", "yes");
  let deployed = false;
  const fake = new FakeConvex((path, args) => {
    if (path === "teams:mine") return [team];
    if (path === "teams:members") return members;
    if (path === "connectors:subscriptions") {
      if (!deployed) throw missingFunction();
      return [];
    }
    if (path === "inbox:get") return { needsYou: [], working: [], done: [] };
    if (path === "github:accounts") return { accounts: [] };
    if (path === "tasks:boardPresence") return { hasAny: false, hasOpen: false };
    if (path === "members:link" || path === "webhooks:get") return null;
    if ("paginationOpts" in args) return { page: [], isDone: true, continueCursor: "" };
    return [];
  });
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  roots.push(root);
  // React logs a caught error with console.error; that's expected here.
  const quiet = vi.spyOn(console, "error").mockImplementation(() => {});
  await act(async () => {
    root.render(
      <ConvexProvider client={fake as unknown as ConvexReactClient}>
        <App />
      </ConvexProvider>,
    );
    await settle();
  });
  const button = (label: string) =>
    [...document.querySelectorAll("button")].find(
      (node) => (node.getAttribute("aria-label") || node.textContent?.trim()) === label,
    );
  const click = (label: string) =>
    act(async () => {
      button(label)!.click();
      await settle();
    });

  // The sidebar roster's +, as in the report.
  await click("Add an agent");

  const pane = () => document.querySelector(".settings-pane");
  expect(pane()?.textContent).toContain("couldn't load");
  // The rest of the window is still there: the sidebar, and Settings' own sections.
  expect(host.querySelector(".team-btn")?.textContent).toContain(team.name);
  expect(document.querySelector(".settings-nav")).not.toBeNull();
  expect(reported).toHaveLength(1);
  expect(String((reported[0] as Error).message)).toContain("connectors:subscriptions");

  // The backend is deployed now: Try again shows the section.
  deployed = true;
  await click("Try again");
  expect(pane()?.textContent).not.toContain("hit an error");
  expect(pane()?.textContent).toContain("Dot");
  quiet.mockRestore();
});
