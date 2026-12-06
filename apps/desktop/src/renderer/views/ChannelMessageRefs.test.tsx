// @vitest-environment happy-dom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { ConvexProvider, type ConvexReactClient } from "convex/react";
import { getFunctionName, type FunctionReference } from "convex/server";
import { expect, test, vi } from "vitest";
import { marked } from "marked";
import { FakeConvex } from "../gym/fakeConvex";
import type { Id, MyTeam } from "../lib/api";
import { CallContext, type CallContextValue } from "../lib/call";
import { SessionProvider, ToastProvider } from "../lib/session";
import type { Nav } from "../Shell";
import { ChannelView } from "./ChannelView";

const mocks = vi.hoisted(() => ({ paged: vi.fn() }));
vi.mock("convex/react", async (original) => ({
  ...(await original<typeof import("convex/react")>()),
  usePaginatedQuery: mocks.paged,
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

test("the channel, replies, and pins share the current visible channel reference lookup", () => {
  const me = { memberId: "m1", name: "Ana", kind: "person", role: "admin" };
  const team = { teamId: "t1", name: "Sample", role: "admin", memberId: "m1" } as unknown as MyTeam;
  const general = { channelId: "c1", kind: "channel", name: "general", unread: 0, mentions: 0, readSeq: 40, lastSeq: 40 };
  const design = { ...general, channelId: "c2", kind: "private", name: "Design" };
  const direct = { ...general, channelId: "c3", kind: "direct", name: "chat" };
  let channels = [general, design, direct];
  const body = "See #DeSiGn, #release and #chat.";
  const message = (n: number) => ({
    messageId: `m${n}`, channelId: "c1", author: me, format: "markdown",
    body, postedAt: 1_700_000_000_000 + n,
    seq: n, replyCount: n === 1 ? 1 : 0, repliers: [], mentionedTasks: [], mentionedRuns: [],
    addressedRuns: [], a2aRuns: [], reactions: [], attachments: [], previews: [], deliveries: [],
  });
  const history = Array.from({ length: 40 }, (_, i) => message(i + 1));
  const reply = { ...message(41), replyTo: "m1" };
  const pinned = { ...message(2), pinned: { by: me, at: 1_700_000_000_002 } };
  const list = { results: [...history].reverse(), status: "Exhausted", loadMore: vi.fn() };
  mocks.paged.mockReturnValue(list);
  const noRows: unknown[] = [];
  const subscriptions = new Set<() => void>();
  class ObservedConvex extends FakeConvex {
    override watchQuery(query: FunctionReference<"query">, args: Record<string, unknown> = {}) {
      const watch = super.watchQuery(query, args);
      if (getFunctionName(query) !== "channels:list") return watch;
      return {
        ...watch,
        onUpdate(listener: () => void) {
          const stop = watch.onUpdate(listener);
          subscriptions.add(listener);
          return () => { subscriptions.delete(listener); stop(); };
        },
      };
    }
  }
  const client = new ObservedConvex((path, args) => {
    if (path === "teams:members") return [me];
    if (path === "channels:list") return channels;
    if (path === "messages:get") return history.find((m) => m.messageId === args["messageId"]);
    if (path === "messages:replies") return [reply];
    if (path === "messages:unreadThreads") return { page: [], isDone: true, continueCursor: "" };
    if (path === "channels:pins") return [pinned];
    return noRows;
  });
  const go = vi.fn();
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  const references = (area: ParentNode = host) => [...area.querySelectorAll<HTMLButtonElement>(".channel-ref")];
  const click = (selector: string) => act(() => host.querySelector<HTMLButtonElement>(selector)!.click());
  const publish = () => act(() => { for (const listener of subscriptions) listener(); });
  const parse = vi.spyOn(marked, "parse");
  const setting = localStorage.getItem("uplink.channel.people");
  localStorage.setItem("uplink.channel.people", "0");
  try {
    act(() => root.render(
      <ConvexProvider client={client as unknown as ConvexReactClient}>
        <ToastProvider>
          <SessionProvider team={team}>
            <CallContext.Provider value={{ status: "idle" } as unknown as CallContextValue}>
              <ChannelView channelId={"c1" as Id<"channels">} nav={{ go } as unknown as Nav} />
            </CallContext.Provider>
          </SessionProvider>
        </ToastProvider>
      </ConvexProvider>,
    ));
    expect(references()).toHaveLength(40);
    expect(references().every((ref) => ref.textContent === "#DeSiGn" && ref.dataset["channel"] === "c2")).toBe(true);
    expect(subscriptions.size).toBe(1);
    expect(parse.mock.calls.filter(([source]) => source === body).length).toBeGreaterThanOrEqual(40);
    parse.mockClear();
    // A read/mention count update replaces the current row, too, as the optimistic mark does.
    channels = [
      { ...general, unread: 1, readSeq: 39 },
      { ...design, unread: 3, mentions: 1 },
      { ...direct, unread: 2 },
    ];
    publish();
    expect.soft(parse.mock.calls.filter(([source]) => source === body)).toHaveLength(0);
    expect(references()).toHaveLength(40);
    expect(subscriptions.size).toBe(1);
    act(() => references()[0]!.click());
    expect(go).toHaveBeenCalledExactlyOnceWith({ name: "channel", channelId: "c2" });

    click(".replies-btn");
    expect(references(host.querySelector(".replies-panel")!)).toHaveLength(2);
    expect(subscriptions.size).toBe(1);
    click('button[aria-label="Pinned messages"]');
    const pins = () => host.querySelector(".pinned-panel")!;
    expect(references(pins()).map((ref) => ref.textContent)).toEqual(["#DeSiGn"]);
    expect(subscriptions.size).toBe(1);

    channels = [general, { ...design, name: "release" }, direct];
    publish();
    expect(references(pins()).map((ref) => ref.textContent)).toEqual(["#release"]);
    expect(references().every((ref) => ref.textContent === "#release")).toBe(true);
    // The last visible channel with a colliding name wins, so order belongs in the lookup key.
    const duplicate = { ...design, channelId: "c4" };
    channels = [general, design, duplicate, direct];
    publish();
    expect(new Set(references().map((ref) => ref.dataset["channel"]))).toEqual(new Set(["c4"]));
    act(() => references(pins())[0]!.click());
    expect(go).toHaveBeenLastCalledWith({ name: "channel", channelId: "c4" });
    channels = [general, duplicate, design, direct];
    publish();
    expect(new Set(references().map((ref) => ref.dataset["channel"]))).toEqual(new Set(["c2"]));
    channels = [general, direct];
    publish();
    expect(references()).toHaveLength(0);
    expect(pins().textContent).toContain("#release");
  } finally {
    parse.mockRestore();
    act(() => root.unmount());
    host.remove();
    if (setting === null) localStorage.removeItem("uplink.channel.people");
    else localStorage.setItem("uplink.channel.people", setting);
  }
  expect(subscriptions.size).toBe(0);
});
