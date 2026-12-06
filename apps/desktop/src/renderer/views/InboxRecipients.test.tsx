// @vitest-environment happy-dom
import { act, type ComponentProps } from "react";
import { createRoot } from "react-dom/client";
import { ConvexProvider, type ConvexReactClient } from "convex/react";
import { expect, test, vi } from "vitest";
import type { SendTarget } from "../components/LinkConversation";
import { FakeConvex } from "../gym/fakeConvex";
import type { MyTeam } from "../lib/api";
import { SessionProvider, ToastProvider } from "../lib/session";
import type { Nav } from "../Shell";
import { Inbox } from "./Inbox";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type Choices = ComponentProps<typeof SendTarget>;
const { capture } = vi.hoisted(() => ({ capture: vi.fn<(choices: Choices) => void>() }));
vi.mock("../components/LinkConversation", async (original) => ({
  ...(await original<typeof import("../components/LinkConversation")>()),
  SendTarget: (choices: Choices) => {
    capture(choices);
    return null;
  },
}));

function mount(initial: unknown[]) {
  const me = { memberId: "m1", name: "Owner", kind: "person", role: "admin" };
  const team = {
    teamId: "team1",
    memberId: "m1",
    name: "Test",
    role: "admin",
  } as unknown as MyTeam;
  const fixture: Record<string, unknown> = {
    "teams:members": [me],
    "inbox:get": { needsYou: [], working: [], done: [] },
    "projects:list": [],
    "machines:list": [],
    "teams:roster": initial,
    "channels:list": [],
    "members:link": null,
    "tasks:boardPresence": { hasAny: false, hasOpen: false },
  };
  const listeners = new Set<() => void>();
  const convex = new FakeConvex(
    (path) => fixture[path],
    undefined,
    (notify) => {
      listeners.add(notify);
      return () => listeners.delete(notify);
    },
  );
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  capture.mockClear();
  act(() =>
    root.render(
      <ConvexProvider client={convex as unknown as ConvexReactClient}>
        <ToastProvider>
          <SessionProvider team={team}>
            <Inbox
              nav={{} as Nav}
              groupByProject={false}
              setGroupByProject={() => {}}
              projectFilter="all"
              setProjectFilter={() => {}}
              frozen={false}
            />
          </SessionProvider>
        </ToastProvider>
      </ConvexProvider>,
    ),
  );
  return {
    host,
    choices: () => capture.mock.lastCall![0],
    replace: (rows: unknown[]) =>
      act(() => {
        fixture["teams:roster"] = rows;
        for (const notify of listeners) notify();
      }),
    clean: () => {
      act(() => root.unmount());
      host.remove();
    },
  };
}

function agent(id: string, takesYourWork: boolean, reach: string | null) {
  return { kind: "agent", name: id, agentId: id, memberId: "m-" + id, takesYourWork, reach };
}

test("the Inbox only derives recipients once per roster, in linear reads, not per keystroke", () => {
  let reads = 0;
  const roster = Array.from({ length: 80 }, (_, i) => ({
    ...agent(String(i), true, "webhook"),
    get memberId() {
      reads++;
      return "m-" + i;
    },
  }));
  const h = mount(roster);
  try {
    expect(h.choices().agents).toHaveLength(80);
    expect(reads).toBeLessThanOrEqual(4 * roster.length);
    const before = reads;
    const box = h.host.querySelector<HTMLTextAreaElement>(".inbox-ask")!;
    act(() => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(
        box,
        "draft",
      );
      box.dispatchEvent(new Event("input", { bubbles: true }));
    });
    expect(h.host.querySelector<HTMLButtonElement>(".composer-send")!.disabled).toBe(false);
    expect(reads).toBe(before);
  } finally {
    h.clean();
  }
});

test("task and Link choices follow permission, member reach, roster order and live changes", () => {
  const offline = agent("offline", true, null);
  const mirrored = agent("mirrored", true, null);
  const online = agent("online", true, "webhook");
  // Reach belongs to the member, even if a duplicate row is not itself assignable.
  const mirror = { ...agent("alias", false, "webhook"), memberId: mirrored.memberId };
  const human = { ...agent("human", true, "webhook"), kind: "person", memberId: offline.memberId };
  const h = mount([offline, mirrored, online, mirror, human, { ...online, agentId: null }]);
  const names = () => ({
    tasks: h.choices().taskAgents!.map((a) => a.name),
    links: h.choices().agents.map((a) => a.name),
  });
  try {
    expect(names()).toEqual({
      tasks: ["offline", "mirrored", "online"],
      links: ["mirrored", "online"],
    });
    h.replace([online, { ...offline, reach: "checks_in" }, { ...mirrored, takesYourWork: false }]);
    expect(names()).toEqual({ tasks: ["online", "offline"], links: ["online", "offline"] });
    h.replace([]);
    expect(names()).toEqual({ tasks: [], links: [] });
  } finally {
    h.clean();
  }
});
