// @vitest-environment happy-dom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { ConvexProvider, type ConvexReactClient } from "convex/react";
import { expect, test, vi } from "vitest";
import { FakeConvex } from "../../gym/fakeConvex";
import type { MyTeam } from "../../lib/api";
import { SessionProvider } from "../../lib/session";
import { Browsers } from "./Browsers";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const settings = {
  configured: true,
  envVar: "HYPERBEAM_API_KEY",
  mostOpenAccess: "open",
  maxLive: 2,
  idleMinutes: 10,
  longestMinutes: 120,
  limits: {
    maxLive: { min: 1, max: 10 },
    idleMinutes: { min: 1, max: 60 },
    longestMinutes: { min: 10, max: 480 },
  },
  live: 1,
  minutesThisMonth: 312,
};

function mount(role: "admin" | "member" = "admin") {
  const team = { teamId: "team1", memberId: "m1", role, name: "Test" } as unknown as MyTeam;
  const members = [{ memberId: "m1", name: "Julio", role, kind: "person" }];
  let current = settings;
  const listeners = new Set<() => void>();
  const mutation = vi.fn(async () => null);
  const convex = new FakeConvex(
    (path) =>
      path === "browsers:settings" ? current : path === "teams:members" ? members : undefined,
    mutation,
    (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  );
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  const draw = (currentTeam: MyTeam) =>
    act(() =>
      root.render(
        <ConvexProvider client={convex as unknown as ConvexReactClient}>
          <SessionProvider team={currentTeam}>
            <Browsers />
          </SessionProvider>
        </ConvexProvider>,
      ),
    );
  draw(team);
  return {
    host,
    mutation,
    switchTeam: () => draw({ ...team, teamId: "team2" as MyTeam["teamId"] }),
    button: (text: string) =>
      [...host.querySelectorAll("button")].find((b) => b.textContent?.trim() === text),
    update: (next: Partial<typeof settings>) =>
      act(() => {
        current = { ...current, ...next };
        for (const listener of Array.from(listeners)) listener();
      }),
    clean: () => {
      act(() => root.unmount());
      host.remove();
    },
  };
}

test("save sends only the four writable browser limits to the Room mutation", async () => {
  const h = mount();
  try {
    expect(h.button("Save")?.disabled).toBe(true);
    act(() => h.button("View")!.click());
    expect(h.button("Save")?.disabled).toBe(false);
    await act(async () => h.button("Save")!.click());
    expect(h.mutation).toHaveBeenCalledExactlyOnceWith("browsers:setSettings", {
      teamId: "team1",
      mostOpenAccess: "watch",
      maxLive: 2,
      idleMinutes: 10,
      longestMinutes: 120,
    });
  } finally {
    h.clean();
  }
});

test("usage updates don't clear a draft; changes to saved limits still reset it", () => {
  const h = mount();
  try {
    act(() => h.button("View")!.click());
    expect(h.button("View")?.getAttribute("aria-checked")).toBe("true");
    h.update({ live: 2, minutesThisMonth: 313 });
    expect(h.host.textContent).toContain("313");
    expect(h.button("View")?.getAttribute("aria-checked")).toBe("true");
    expect(h.button("Save")?.disabled).toBe(false);

    h.update({ maxLive: 3 });
    expect(h.button("Take control")?.getAttribute("aria-checked")).toBe("true");
    expect(h.button("Save")?.disabled).toBe(true);
    expect(h.mutation).not.toHaveBeenCalled();
  } finally {
    h.clean();
  }
});

test("switching teams discards the previous team's draft even with identical saved limits", () => {
  const h = mount();
  try {
    act(() => h.button("View")!.click());
    expect(h.button("Save")?.disabled).toBe(false);
    h.switchTeam();
    expect(h.button("Take control")?.getAttribute("aria-checked")).toBe("true");
    expect(h.button("Save")?.disabled).toBe(true);
    expect(h.mutation).not.toHaveBeenCalled();
  } finally {
    h.clean();
  }
});

test.each(["admin", "member"] as const)(
  "an unchanged or unauthorized form submit never sends settings (%s)",
  async (role) => {
    const h = mount(role);
    try {
      if (role === "member") expect(h.button("Save")).toBeUndefined();
      await act(async () => {
        h.host
          .querySelector("form")!
          .dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
      });
      expect(h.mutation).not.toHaveBeenCalled();
    } finally {
      h.clean();
    }
  },
);
