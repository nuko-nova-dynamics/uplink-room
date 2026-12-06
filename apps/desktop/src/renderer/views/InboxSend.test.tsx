// @vitest-environment happy-dom
/**
 * The Inbox's box sends with no dialog. With a Link (ADR 0049) the message goes to the direct
 * message with that agent, which decides whether it is work. Without one, it becomes a task and a
 * Claude Code thread starts on it in T3 Code, which then opens.
 */
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { ConvexProvider, type ConvexReactClient } from "convex/react";
import { getFunctionName } from "convex/server";
import { afterEach, describe, expect, test, vi } from "vitest";
import { settle } from "@ui-sdk/core/testing";
import type { MyTeam } from "../lib/api";
import { Covered } from "../lib/covered";
import { SessionProvider, ToastProvider } from "../lib/session";
import { FakeConvex } from "../gym/fakeConvex";
import { ShellView, type Nav } from "../Shell";
import { CallContext, type CallContextValue } from "../lib/call";
import { usePreferences } from "../lib/theme";
import { Inbox } from "./Inbox";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const roots: Root[] = [];
afterEach(() => {
  for (const root of roots.splice(0)) act(() => root.unmount());
  document.body.innerHTML = "";
  localStorage.removeItem("uplink.inbox.workingOpen");
});

const team = {
  teamId: "team1",
  memberId: "m1",
  role: "admin",
  name: "Nuko Nova",
} as unknown as MyTeam;
const julio = { memberId: "m1", name: "Julio", kind: "person" as const, role: "admin" };
const grok = { memberId: "m9", name: "Grok Bot", kind: "agent" as const, role: "member" };
const link: {
  memberId: string;
  agentId: string;
  name: string;
  channelId: string;
  reach: string | null;
} = {
  memberId: "m9",
  agentId: "a9",
  name: "Grok Bot",
  channelId: "dm1",
  reach: "webhook",
};
const hopper = {
  machineId: "hopper",
  name: "hopper",
  belongsTo: { kind: "person", member: julio },
  online: true,
  tools: [],
  mostOpenAccess: "drive",
  slots: 2,
  slotsInUse: 0,
  sharingStopped: false,
  liveTerminals: 0,
  t3: { state: "connected" },
};

const unrelatedRun = {
  runId: "unfiled-run",
  title: "Unfiled run",
  state: "working",
  harness: "claude-code",
  driver: julio,
  startedAt: 1,
  stateChangedAt: 1,
};

function InboxShell() {
  const prefs = usePreferences();
  return (
    <CallContext.Provider value={{ status: "idle" } as unknown as CallContextValue}>
      <ShellView
        account={<span>Account</span>}
        prefs={prefs}
        setupStep={null}
        teams={[team]}
        onSwitch={() => {}}
        onPick={() => {}}
      />
    </CallContext.Provider>
  );
}

function mount(
  withLink: boolean | typeof link | (() => typeof link),
  more: {
    messages?: unknown[];
    history?: { rows?: unknown[]; error?: Error };
    runs?: Record<string, unknown>;
    peers?: unknown[];
    /** Your read point in the Link conversation (channels.list readSeq). */
    readSeq?: number;
    /** How many messages past it the room counts unread, replies in threads too (channels.list). */
    unread?: number;
    /** channels.markRead waits until the test settles it. */
    holdReads?: boolean;
    /** messages.post waits until the test settles it. */
    holdPosts?: boolean;
    refuseRun?: boolean;
    noMachine?: boolean;
    holdLaunch?: "tasks:create" | "runs:start";
    realShell?: boolean;
    /** members.setLink waits until the test resolves it. */
    holdLinkSaves?: boolean;
  } = {},
) {
  const calls: { path: string; args: Record<string, unknown> }[] = [];
  const reads: Record<string, unknown>[] = [];
  const pendingReads: { accept: () => void; refuse: () => void }[] = [];
  const listeners = new Set<() => void>();
  const linkSaves: (() => void)[] = [];
  const posts: { accept: () => void; refuse: () => void }[] = [];
  const launches: (() => void)[] = [];
  const messageWatches = new Map<() => void, Record<string, unknown>>();
  class ObservedConvex extends FakeConvex {
    override watchQuery(query: Parameters<FakeConvex["watchQuery"]>[0], args: Record<string, unknown> = {}) {
      const watch = super.watchQuery(query, args);
      if (getFunctionName(query) !== "messages:list") return watch;
      return {
        ...watch,
        onUpdate(listener: () => void) {
          const unsubscribe = watch.onUpdate(listener);
          messageWatches.set(listener, args);
          return () => {
            messageWatches.delete(listener);
            unsubscribe();
          };
        },
      };
    }
  }
  const noRows: unknown[] = [];
  const noPages = { page: noRows, isDone: true, continueCursor: "" };
  const convex = new ObservedConvex(
    (udfPath, args) => {
      if (udfPath === "messages:list" && args["channelId"] === "dm1" && args["limit"] === 40 && more.history) {
        if (more.history.error) throw more.history.error;
        return more.history.rows;
      }
      const answers: Record<string, unknown> = {
        "teams:members": [julio, grok],
        "inbox:get": {
          needsYou: [],
          working: more.realShell ? [{
            runId: unrelatedRun.runId,
            title: unrelatedRun.title,
            state: "working",
            changedAt: 1,
            unfiled: true,
            waitingOn: [],
            runs: [unrelatedRun],
          }] : [],
          done: [],
        },
        "projects:list": [],
        "machines:list": more.noMachine ? [] : [hopper],
        "teams:roster": more.realShell ? noRows : [
          {
            kind: "agent",
            memberId: "m9",
            agentId: "a9",
            name: "Grok Bot",
            reach: "webhook",
            takesYourWork: true,
          },
          {
            kind: "agent",
            memberId: "m8",
            agentId: "a8",
            name: "Duet",
            reach: "checks_in",
            takesYourWork: true,
          },
          // Takes work only from the teammate who added it: offered nowhere.
          {
            kind: "agent",
            memberId: "m7",
            agentId: "a7",
            name: "Icarus",
            reach: "a2a",
            takesYourWork: false,
          },
        ],
        "channels:list": [
          {
            channelId: "dm1",
            kind: "direct",
            readSeq: more.readSeq ?? 0,
            unread: more.unread ?? 0,
          },
        ],
        "members:link": typeof withLink === "function" ? withLink() : withLink === true ? link : withLink || null,
        "messages:list": more.messages ?? [],
        "runs:get": more.realShell ? unrelatedRun : Object.values(more.runs ?? {})[0],
        "a2a:list": more.peers ?? [],
        "tasks:boardPresence": { hasAny: false, hasOpen: false },
      };
      if (udfPath in answers) return answers[udfPath];
      if ("paginationOpts" in args) return noPages;
      return more.realShell ? noRows : undefined;
    },
    (udfPath, args) => {
      if (udfPath === "members:heartbeat") return Promise.resolve(null);
      // Marking the conversation read is separate from sends.
      if (udfPath === "channels:markRead") {
        reads.push(args);
        if (more.holdReads)
          return new Promise((resolve, reject) =>
            pendingReads.push({
              accept: () => resolve({ readSeq: more.readSeq ?? 0 }),
              refuse: () => reject(new Error("The room refused the read receipt.")),
            }),
          );
        return Promise.resolve(0);
      }
      calls.push({ path: udfPath, args });
      if (udfPath === "messages:post" && more.holdPosts)
        return new Promise((resolve, reject) =>
          posts.push({
            accept: () => resolve("message1"),
            refuse: () => reject(new Error("The room refused it.")),
          }),
        );
      if (udfPath === "members:setLink" && more.holdLinkSaves)
        return new Promise((resolve) => linkSaves.push(() => resolve(null)));
      if (more.holdLaunch === udfPath)
        return new Promise((resolve) =>
          launches.push(() => resolve(udfPath === "tasks:create" ? "task1" : { runId: "run1" })),
        );
      if (udfPath === "tasks:create") return Promise.resolve("task1");
      if (udfPath === "runs:start")
        return more.refuseRun
          ? Promise.reject(new Error("No runner available"))
          : Promise.resolve({ runId: "run1", terminalId: undefined });
      return Promise.resolve("message1");
    },
    (listener) => {
      listeners.add(listener);
      return () => void listeners.delete(listener);
    },
  );
  const nav = { openThread: vi.fn(), openTask: vi.fn() } as unknown as Nav;
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  roots.push(root);
  const show = ({ covered = false, frozen = false } = {}) =>
    act(() =>
      root.render(
        <ConvexProvider client={convex as unknown as ConvexReactClient}>
          <ToastProvider>
            <SessionProvider team={team}>
              {more.realShell ? <InboxShell /> : <Covered.Provider value={covered}>
                <Inbox
                  nav={nav}
                  groupByProject={false}
                  setGroupByProject={() => {}}
                  projectFilter="all"
                  setProjectFilter={() => {}}
                  frozen={frozen}
                />
              </Covered.Provider>}
            </SessionProvider>
          </ToastProvider>
        </ConvexProvider>,
      ),
    );
  const leave = () => act(() => root.render(<p>Another screen</p>));
  if (more.realShell) localStorage.setItem("uplink.inbox.workingOpen", "1");
  show();
  const box = host.querySelector<HTMLTextAreaElement>(".inbox-ask")!;
  const type = (text: string) =>
    act(() => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(box, text);
      box.dispatchEvent(new Event("input", { bubbles: true }));
    });
  const submit = () =>
    box.form!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
  const send = async (text: string) => {
    type(text);
    // Enter in the box sends, as a person does.
    await act(async () => {
      box.dispatchEvent(
        new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }),
      );
    });
  };
  const publish = () => act(() => [...listeners].forEach((listener) => listener()));
  return { host, calls, nav, send, type, submit, box, reads, pendingReads, linkSaves, posts, launches, show, leave, publish, messageWatches };
}

test("with a Link, Enter sends the message to the direct message with it, and nothing else", async () => {
  const { host, calls, send } = mount(true);
  expect(host.querySelector<HTMLTextAreaElement>(".inbox-ask")!.placeholder).toBe(
    "Message Grok Bot",
  );
  await send("should we drop Safari 16?");
  expect(calls.map((c) => c.path)).toEqual(["messages:post"]);
  expect(calls[0]!.args).toMatchObject({
    channelId: "dm1",
    body: "should we drop Safari 16?",
    format: "markdown",
  });
  expect(document.querySelector('[role="dialog"]')).toBeNull();
});

test("without a Link, Enter makes a task and starts a Claude Code thread on it, then opens it", async () => {
  const { calls, nav, send } = mount(false);
  await send("the checkout page crashes on Safari, can someone look");
  expect(calls.map((c) => c.path)).toEqual(["tasks:create", "runs:start"]);
  expect(calls[0]!.args).toMatchObject({
    title: "the checkout page crashes on Safari, can someone look",
  });
  expect(calls[1]!.args).toMatchObject({
    taskId: "task1",
    harness: "claude-code",
    machineId: "hopper",
    via: "thread",
    prompt: "the checkout page crashes on Safari, can someone look",
  });
  expect(nav.openThread).toHaveBeenCalledWith("run1");
  expect(document.querySelector('[role="dialog"]')).toBeNull();
});

/** A message in the conversation with Grok Bot, as messages.list returns it. */
function said(n: number, author: typeof julio | typeof grok, body: string, more: object = {}) {
  return {
    messageId: `msg${n}`,
    channelId: "dm1",
    seq: n,
    author,
    format: "markdown",
    body,
    replyCount: 0,
    repliers: [],
    mentionedTasks: [],
    mentionedRuns: [],
    addressedRuns: [],
    a2aRuns: [],
    reactions: [],
    attachments: [],
    deliveries: [],
    postedAt: n,
    ...more,
  };
}

const status = (host: HTMLElement) =>
  [...host.querySelectorAll(".link-status")].map((line) => line.textContent);

test("a failed send to the Link's webhook says why under each message it failed on, even after a reply", () => {
  const failed = {
    to: grok,
    via: "webhook",
    status: "failed",
    reason: "The webhook answered HTTP 502.",
    at: 3,
  };
  const { host } = mount(true, {
    messages: [
      said(1, julio, "is the CSV export done?", { deliveries: [{ ...failed, at: 1 }] }),
      said(2, grok, "Almost."),
      said(3, julio, "and the Bayview feed?", { deliveries: [failed] }),
    ],
  });
  // A later reply doesn't mean the earlier message arrived.
  expect(status(host)).toEqual([
    "Sending to Grok Bot failed. The webhook answered HTTP 502.",
    "Sending to Grok Bot failed. The webhook answered HTTP 502.",
  ]);
  const under = [...host.querySelectorAll(".link-status")].map(
    (line) => line.closest(".link-msg")!.textContent,
  );
  expect(under[0]).toContain("is the CSV export done?");
  expect(under[1]).toContain("and the Bayview feed?");
});

test("a message waiting for a Link that checks in says it sees it when it next checks", () => {
  const { host } = mount(
    { ...link, reach: "checks_in" },
    {
      messages: [
        said(1, julio, "and the Bayview feed?", {
          deliveries: [{ to: grok, via: "check_in", status: "waiting", at: 1 }],
        }),
      ],
    },
  );
  expect(status(host)).toEqual([
    "Grok Bot checks in on its own schedule and sees this when it next checks.",
  ]);
});

test("a message the Link refused over A2A says so, from its run", () => {
  const run = {
    runId: "run7",
    harness: "a2a",
    state: "failed",
    failReason: "Unsupported operation.",
    a2a: {
      agent: { agentId: "a9", memberId: "m9", name: "Grok Bot" },
      delivery: "failed",
      messages: [
        { kind: "start", text: "hi", at: 1, status: "failed", error: "Unsupported operation." },
      ],
    },
  };
  const { host } = mount(
    { ...link, reach: "a2a" },
    {
      messages: [
        said(1, julio, "and the Bayview feed?", { a2aRuns: ["run7"], mentionedRuns: ["run7"] }),
      ],
      runs: { run7: run },
    },
  );
  expect(status(host)).toEqual(["Grok Bot didn't take this message: Unsupported operation."]);
  // The run it was sent to isn't a card under your own message.
  expect(host.querySelector(".link-run")).toBeNull();
});

test("with a Link the room can't reach, the box says so and Enter starts a thread instead", async () => {
  const { host, calls, nav, send } = mount(
    { ...link, reach: null },
    { messages: [said(1, julio, "and the Bayview feed?")] },
  );
  expect(host.querySelector(".composer-note")!.textContent).toBe(
    "The room can't reach Grok Bot, your Link, so messages start a thread until it can.",
  );
  expect(status(host)).toEqual(["The room can't reach Grok Bot, so it didn't get this."]);
  expect(host.querySelector<HTMLTextAreaElement>(".inbox-ask")!.placeholder).toBe(
    "Tell an agent what to do",
  );
  await send("check the Bayview feed");
  expect(calls.map((c) => c.path)).toEqual(["tasks:create", "runs:start"]);
  expect(nav.openThread).toHaveBeenCalledWith("run1");
});

test("a pasted message keeps its line breaks, and its first line is the task's title", async () => {
  const { calls, send } = mount(false);
  await send("Fix the Safari checkout crash\n1. Add ten items\n2. Apply a coupon");
  expect(calls[0]!.args).toMatchObject({
    title: "Fix the Safari checkout crash",
    description: "Fix the Safari checkout crash\n1. Add ten items\n2. Apply a coupon",
  });
  expect(calls[1]!.args).toMatchObject({
    prompt: "Fix the Safari checkout crash\n1. Add ten items\n2. Apply a coupon",
  });
});

test("an A2A answer names its own conversation run: no work card, and it still offers Make it a task", () => {
  const { host } = mount(
    { ...link, reach: "a2a" },
    {
      messages: [
        said(1, julio, "should we drop Safari 16?", { mentionedRuns: ["run7"], a2aRuns: ["run7"] }),
        said(2, grok, "About 3% of checkouts still use it.", {
          mentionedRuns: ["run7"],
          a2a: { runId: "run7" },
        }),
      ],
    },
  );
  expect(host.querySelector(".link-run")).toBeNull();
  expect(host.querySelector(".link-make-task")?.textContent).toBe("Make it a task");
});

test("while two Link changes save, the box stays shut until the last one is saved", async () => {
  const { host, linkSaves } = mount(true, { holdLinkSaves: true });
  // The Send to menu (UI SDK Menu) opens in the body, its choices menu items.
  const pick = async (label: string) => {
    act(() => host.querySelector<HTMLButtonElement>(".send-target-chip")!.click());
    await act(() => settle());
    const items = [...document.querySelectorAll<HTMLElement>('.send-target-menu [role^="menuitem"]')];
    act(() =>
      items
        .filter((b) => b.textContent?.includes(label))
        .at(-1)!
        .click(),
    );
  };
  const box = host.querySelector<HTMLTextAreaElement>(".inbox-ask")!;
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(box, "hi");
    box.dispatchEvent(new Event("input", { bubbles: true }));
  });
  const sendButton = () => host.querySelector<HTMLButtonElement>(".composer-send")!;
  await pick("No Link");
  await pick("Duet");
  expect(sendButton().disabled).toBe(true);
  // The first save (clearing) finishes first: the second is still out, so the box stays shut.
  await act(async () => linkSaves[0]!());
  expect(sendButton().disabled).toBe(true);
  await act(async () => linkSaves[1]!());
  expect(sendButton().disabled).toBe(false);
});

test("Send to offers only agents that take your work", async () => {
  const { host } = mount(true);
  act(() => host.querySelector<HTMLButtonElement>(".send-target-chip")!.click());
  await act(() => settle());
  const menu = document.querySelector(".send-target-menu")!.textContent!;
  expect(menu).toContain("Duet");
  expect(menu).not.toContain("Icarus");
});

describe("reading the Link conversation in the Inbox", () => {
  const six = (from: number) =>
    Array.from({ length: 6 }, (_, i) =>
      said(from + i, i % 2 ? grok : julio, `message ${from + i}`),
    );
  const touch = (host: HTMLElement) =>
    act(() => {
      host
        .querySelector(".link-conversation")!
        .dispatchEvent(new Event("pointerdown", { bubbles: true }));
    });

  test("earlier history keeps the current Link messages and keyboard focus while loading", () => {
    const state = { messages: six(10), history: {} as { rows?: unknown[] }, readSeq: 4, unread: 11 };
    const { host, reads, publish, messageWatches } = mount(true, state);
    const timeline = host.querySelector(".link-conversation")!;
    const rows = () => [...timeline.querySelectorAll(".link-msg")];
    const limits = () => [...messageWatches.values()].map((args) => Number(args["limit"])).sort((a, b) => a - b);
    const recent = rows();
    const button = timeline.querySelector<HTMLButtonElement>(".link-earlier button")!;
    const status = timeline.querySelector('[role="status"]');
    expect(limits()).toEqual([6]);

    act(() => { button.focus(); button.click(); button.click(); });
    expect(rows()).toEqual(recent);
    expect(document.activeElement).toBe(button);
    expect(button.getAttribute("aria-disabled")).toBe("true");
    expect(timeline.querySelector('[role="status"]')).toBe(status);
    expect(status?.textContent).toBe("Loading earlier messages…");
    expect(limits()).toEqual([6, 40]);
    touch(host);
    expect(reads).toEqual([]);

    state.history.rows = [...six(4), ...state.messages];
    publish();
    expect(rows()).toHaveLength(12);
    expect(rows().slice(-6)).toEqual(recent);
    expect(document.activeElement).toBe(button);
    expect(status?.textContent).toBe("Earlier messages loaded.");
    expect(limits()).toEqual([40]);
    act(() => button.dispatchEvent(new KeyboardEvent("keydown", { key: "Tab", bubbles: true })));
    expect(reads).toEqual([]);
    touch(host);
    expect(reads.map((args) => args["upTo"])).toEqual(["msg15"]);
  });

  test("a denied Link history query does not fall back to earlier private messages", () => {
    const state = { messages: six(10), history: {} as { error?: Error } };
    const { host, reads, publish, messageWatches } = mount(true, state);
    act(() => host.querySelector<HTMLButtonElement>(".link-earlier button")!.click());
    expect(host.textContent).toContain("message 10");

    state.history.error = new Error("Link conversation access denied");
    expect(() => publish()).toThrow("Link conversation access denied");
    expect(host.querySelector(".link-conversation")).toBeNull();
    expect(host.textContent).not.toContain("message 10");
    expect(messageWatches.size).toBe(0);
    expect(reads).toEqual([]);
  });

  test("switching Links cancels the previous history request", () => {
    let current = link;
    const state = { messages: six(10), history: {} as { rows?: unknown[] } };
    const { host, publish, messageWatches } = mount(() => current, state);
    act(() => host.querySelector<HTMLButtonElement>(".link-earlier button")!.click());
    current = { ...link, channelId: "dm2", name: "New Link" };
    state.history.rows = six(4);
    state.messages = six(80);
    publish();

    const timeline = host.querySelector(".link-conversation")!;
    expect(timeline.getAttribute("aria-label")).toBe("Your conversation with New Link");
    expect(timeline.textContent).toContain("message 80");
    expect(timeline.textContent).not.toContain("message 4");
    expect([...messageWatches.values()].map((a) => [a["channelId"], a["limit"]])).toEqual([["dm2", 6]]);
  });

  test("opening the Inbox marks nothing read: you may not have looked", () => {
    const { reads } = mount(true, { messages: six(10), readSeq: 12, unread: 3 });
    expect(reads).toEqual([]);
  });

  test("a click in the conversation marks it read up to the newest when every unread message is shown", () => {
    const { host, reads } = mount(true, { messages: six(10), readSeq: 12, unread: 3 });
    touch(host);
    expect(reads).toEqual([expect.objectContaining({ channelId: "dm1", upTo: "msg15" })]);
  });

  test("interacting with already-read Link history sends no read receipt", () => {
    const { host, reads } = mount(true, { messages: six(10), readSeq: 15, unread: 0 });
    for (let i = 0; i < 20; i++) touch(host);
    expect(reads).toEqual([]);
  });

  test("sends one in-flight receipt per target, and can retry after a refusal", async () => {
    const state = { messages: six(10), readSeq: 12, unread: 3, holdReads: true };
    const { host, reads, pendingReads, publish } = mount(true, state);
    const target = host.querySelector(".link-conversation")!;
    act(() => {
      target.dispatchEvent(new Event("pointerdown", { bubbles: true }));
      target.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    });
    expect(reads.map((args) => args["upTo"])).toEqual(["msg15"]);
    state.messages = six(11);
    state.unread = 4;
    publish();
    touch(host);
    expect(reads.map((args) => args["upTo"])).toEqual(["msg15", "msg16"]);
    await act(async () => pendingReads[1]!.refuse());
    touch(host);
    expect(reads.map((args) => args["upTo"])).toEqual(["msg15", "msg16", "msg16"]);
    await act(async () => {
      pendingReads[0]!.accept();
      pendingReads[2]!.accept();
    });
    state.readSeq = 16;
    state.unread = 0;
    publish();
    touch(host);
    expect(reads).toHaveLength(3);
    // An explicit Mark unread can move the observed point backwards again.
    state.readSeq = 15;
    state.unread = 1;
    publish();
    touch(host);
    expect(reads.map((args) => args["upTo"])).toEqual(["msg15", "msg16", "msg16", "msg16"]);
    await act(async () => pendingReads[3]!.accept());
  });

  test("still marks a newer visible message when the unread count hasn't caught up", () => {
    const { host, reads } = mount(true, { messages: six(10), readSeq: 14, unread: 0 });
    touch(host);
    expect(reads.map((args) => args["upTo"])).toEqual(["msg15"]);
  });

  test("a click leaves it unread when an unread reply in a thread isn't shown here", () => {
    // Three unread messages are listed (13 to 15); the room counts a fourth, a thread reply.
    const { host, reads } = mount(true, { messages: six(10), readSeq: 12, unread: 4 });
    touch(host);
    expect(reads).toEqual([]);
  });

  test("a deleted message still listed for its replies doesn't count toward what's shown", () => {
    // 13 was deleted (the room no longer counts it unread) but stays for its replies; one of them
    // is unread and not shown here. 14 and 15 are listed: two of the room's three unread.
    const messages = six(10).map((m) => (m.seq === 13 ? { ...m, deletedAt: 1 } : m));
    const { host, reads } = mount(true, { messages, readSeq: 12, unread: 3 });
    touch(host);
    expect(reads).toEqual([]);
  });

  test("a click leaves it unread when older unread messages aren't shown", () => {
    const { host, reads } = mount(true, { messages: six(10), readSeq: 2, unread: 13 });
    touch(host);
    expect(reads).toEqual([]);
  });

  test("what's done in a file's viewer over the conversation doesn't mark it read", () => {
    const { host, reads } = mount(true, { messages: six(10), readSeq: 12, unread: 3 });
    // The image and PDF viewers open as dialogs from inside the list.
    const viewer = document.createElement("div");
    viewer.setAttribute("role", "dialog");
    const close = document.createElement("button");
    viewer.append(close);
    host.querySelector(".link-conversation li")!.append(viewer);
    act(() => {
      close.dispatchEvent(new Event("pointerdown", { bubbles: true }));
      close.dispatchEvent(new KeyboardEvent("keydown", { key: "Tab", bubbles: true }));
    });
    expect(reads).toEqual([]);
  });

  test("closing a PDF viewer by its backdrop doesn't mark the conversation read", () => {
    const { host, reads } = mount(true, { messages: six(10), readSeq: 12, unread: 3 });
    // The shared Dialog puts its backdrop (.overlay) outside the element with role="dialog".
    const backdrop = document.createElement("div");
    backdrop.className = "overlay";
    host.querySelector(".link-conversation li")!.append(backdrop);
    act(() => {
      backdrop.dispatchEvent(new Event("pointerdown", { bubbles: true }));
    });
    expect(reads).toEqual([]);
  });

  test("a reply from the box leaves reading to the room, which counts it read when it posts", async () => {
    const { reads, send } = mount(true, { messages: six(10), readSeq: 2, unread: 13 });
    await send("thanks, go ahead");
    expect(reads).toEqual([]);
  });
});

test("simultaneous form submits send once and a successful send leaves the newer draft", async () => {
  const { calls, type, submit, box, posts } = mount(true, { holdPosts: true });
  type(" check Safari ");
  await act(async () => {
    submit();
    submit();
  });
  expect(calls.map((c) => c.path)).toEqual(["messages:post"]);
  expect(calls[0]!.args.body).toBe("check Safari");
  expect(box.value).toBe("");
  type("\n  next  ");
  await act(async () => posts[0]!.accept());
  expect(box.value).toBe("\n  next  ");
  await act(async () => {
    submit();
  });
  expect(calls.map((c) => c.args.body)).toEqual(["check Safari", "next"]);
  await act(async () => posts[1]!.accept());
});

test("Make it a task and a simultaneous composer submit share one in-flight operation", async () => {
  const { host, calls, type, submit, box } = mount(true, {
    messages: [said(1, julio, "Check Safari"), said(2, grok, "I think this is CSS.")],
  });
  type("also check Firefox");
  await act(async () => {
    host.querySelector<HTMLButtonElement>(".link-make-task")!.click();
    submit();
  });
  expect(calls.map((c) => c.path)).toEqual(["tasks:create", "runs:start"]);
  expect(calls[0]!.args.title).toBe("Check Safari");
  expect(box.value).toBe("also check Firefox");
  await act(async () => {
    submit();
  });
  expect(calls.map((c) => c.path)).toEqual(["tasks:create", "runs:start", "messages:post"]);
});

test.each(["and Safari 15", "\n  ", ""])(
  "a refused send restores the exact draft ahead of newer text %j and can be retried",
  async (newer) => {
    const { send, type, submit, box, posts, calls } = mount(true, { holdPosts: true });
    const original = "  should we drop Safari 16? \n";
    await send(original);
    type(newer);
    await act(async () => posts[0]!.refuse());
    const restored = newer ? `${original}\n${newer}` : original;
    expect(box.value).toBe(restored);
    await act(async () => {
      submit();
    });
    expect(calls.map((c) => c.args.body)).toEqual([original.trim(), restored.trim()]);
    await act(async () => posts[1]!.accept());
    expect(box.value).toBe("");
  },
);

test("when a task is saved but starting its run fails, the composer does not ask to send it again", async () => {
  const { calls, box, nav, send } = mount(false, { refuseRun: true });
  await send("  check Safari ");
  expect(calls.map((c) => c.path)).toEqual(["tasks:create", "runs:start"]);
  expect(nav.openTask).toHaveBeenCalledWith("task1");
  expect(box.value).toBe("");
});

test("starting a thread can finish after leaving the Inbox, but cannot navigate back to it", async () => {
  const { nav, calls, send, launches, leave } = mount(false, { holdLaunch: "runs:start" });
  await send("Check Safari");
  expect(calls.map((c) => c.path)).toEqual(["tasks:create", "runs:start"]);
  leave();
  await act(async () => launches[0]!());
  expect(nav.openThread).not.toHaveBeenCalled();
  expect(nav.openTask).not.toHaveBeenCalled();
  expect(calls[1]!.args.prompt).toBe("Check Safari");
});

test("visiting Settings retires the old open even when the same Inbox is uncovered", async () => {
  const { host, box, nav, send, calls, launches, show } = mount(false, {
    holdLaunch: "tasks:create",
  });
  await send("Check Safari");
  show({ covered: true });
  expect(host.querySelector(".inbox-ask")).toBe(box);
  show();
  await act(async () => launches[0]!());
  // Moving away only retires navigation. The requested run still starts.
  expect(calls.map((c) => c.path)).toEqual(["tasks:create", "runs:start"]);
  expect(nav.openThread).not.toHaveBeenCalled();
  expect(nav.openTask).not.toHaveBeenCalled();

  // A new launch from the now-visible Inbox can open its thread normally.
  await send("Check Firefox");
  await act(async () => launches[1]!());
  expect(nav.openThread).toHaveBeenCalledExactlyOnceWith("run1");
});

test.each([false, true])(
  "the saved-task fallback respects a foreground drawer (frozen=%s)",
  async (frozen) => {
    const { host, box, nav, send, calls, launches, show } = mount(false, {
      holdLaunch: "tasks:create",
      noMachine: true,
    });
    await send("Check Safari");
    show({ frozen });
    expect(host.querySelector(".inbox-ask")).toBe(box);
    await act(async () => launches[0]!());
    expect(calls.map((c) => c.path)).toEqual(["tasks:create"]);
    if (frozen) expect(nav.openTask).not.toHaveBeenCalled();
    else expect(nav.openTask).toHaveBeenCalledExactlyOnceWith("task1");
    expect(nav.openThread).not.toHaveBeenCalled();
  },
);

test.each([false, true])(
  "giving to another agent doesn't replace a foreground drawer (frozen=%s)",
  async (frozen) => {
    const { host, nav, send, calls, launches, show } = mount(true, { holdLaunch: "runs:start" });
    act(() => host.querySelector<HTMLButtonElement>(".send-target-chip")!.click());
    await act(() => settle());
    const choices = document.querySelectorAll<HTMLElement>('.send-target-menu [role^="menuitem"]');
    const duet = [...choices].find(
      (choice) =>
        choice.textContent?.includes("Duet") &&
        choice.querySelector(".pick-line")?.textContent === "Gets it as a task",
    );
    expect(duet).toBeDefined();
    await act(async () => duet!.click());
    await send("Check Safari");
    expect(calls.map((c) => c.path)).toEqual(["tasks:create", "runs:start"]);
    expect(calls[1]!.args).toMatchObject({ via: "agent", agentId: "a8" });
    show({ frozen });
    await act(async () => launches[0]!());
    if (frozen) expect(nav.openTask).not.toHaveBeenCalled();
    else expect(nav.openTask).toHaveBeenCalledExactlyOnceWith("task1");
    expect(nav.openThread).not.toHaveBeenCalled();
  },
);

test.each([false, true])(
  "opening a real run-only drawer retires the Inbox launch's automatic navigation (closed=%s)",
  async (closed) => {
    const { host, box, calls, send, launches } = mount(false, {
      holdLaunch: "runs:start",
      realShell: true,
    });
    await send("Check Safari");
    expect(calls.map((c) => c.path)).toEqual(["tasks:create", "runs:start"]);
    await act(async () => host.querySelector<HTMLButtonElement>(".inbox-open")!.click());
    await act(() => settle());
    const drawer = host.querySelector(".run-panel");
    expect(drawer?.textContent).toContain("Unfiled run");
    expect(host.querySelector(".inbox-ask")).toBe(box);
    if (closed) {
      await act(async () => drawer!.querySelector<HTMLButtonElement>('[aria-label="Close run"]')!.click());
      await act(() => settle());
      expect(host.querySelector(".run-panel")).toBeNull();
    }

    await act(async () => launches[0]!());
    expect(host.querySelector(".run-panel")).toBe(closed ? null : drawer);
    expect(host.querySelector(".inbox-ask")).toBe(box);
  },
);

test("a line the room wrote for the Link's run, such as a message it didn't send, shows in the conversation", () => {
  const { host } = mount(
    { ...link, reach: "a2a" },
    {
      messages: [
        said(1, julio, "and the Bayview feed?"),
        said(2, grok, "", {
          system: {
            kind: "run",
            runId: "run7",
            text: "Grok Bot has 5 messages waiting to go out, so this one wasn't sent. Send it again once it answers.",
            tone: "warn",
          },
        }),
      ],
    },
  );
  expect(host.querySelector(".link-msg.room")?.textContent).toBe(
    "Grok Bot has 5 messages waiting to go out, so this one wasn't sent. Send it again once it answers.",
  );
});
