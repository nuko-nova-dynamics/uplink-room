// @vitest-environment happy-dom
import { act, Profiler, type ProfilerOnRenderCallback } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { Id } from "../../lib/api";
import { TypingLine } from "./Typing";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const query = vi.hoisted(() => vi.fn());
vi.mock("../../lib/session", () => ({ useRoomQuery: query }));

let root: Root;
let host: HTMLDivElement;
const commits = vi.fn<ProfilerOnRenderCallback>();
const channelId = "channel1" as Id<"channels">;
const thread = "thread1" as Id<"messages">;
const row = (name: string, at: number, extra: { replyTo?: string; working?: boolean } = {}) => ({
  member: { memberId: name, name, kind: extra.working ? "agent" : "person" }, at, ...extra,
});
function show(rows: ReturnType<typeof row>[] | undefined, replyTo?: Id<"messages">) {
  query.mockReturnValue(rows);
  act(() => root.render(
    <Profiler id="typing" onRender={commits}>
      <TypingLine channelId={channelId} replyTo={replyTo} />
    </Profiler>,
  ));
}
function advance(ms: number) {
  act(() => vi.advanceTimersByTime(ms));
}
function expectAsleep(ms: number) {
  commits.mockClear();
  advance(ms);
  expect(commits).not.toHaveBeenCalled();
}
beforeEach(() => {
  vi.useFakeTimers({ toFake: ["Date", "setInterval", "clearInterval", "setTimeout", "clearTimeout"] });
  vi.setSystemTime(1_800_000_000_000);
  host = document.createElement("div");
  root = createRoot(host);
  commits.mockClear();
});
afterEach(() => {
  act(() => root.unmount());
  vi.useRealTimers();
});

test("no timer renders for loading, empty, stale, other-thread or persistent working rows", () => {
  show(undefined);
  expectAsleep(61_000);
  show([]);
  expectAsleep(61_000);
  show([row("Ana", Date.now() - 12_000), row("Mia", Date.now(), { replyTo: thread })]);
  expect(host.textContent).toBe("");
  expectAsleep(10_000);

  const agent = row("Theo", Date.now() - 86_400_000, { working: true });
  show([agent]);
  expect(host.textContent).toBe("Theo is writing…");
  expectAsleep(61_000);
  show([]);
  expect(host.textContent).toBe("");
});

test("staggered typing expires at each deadline and a fresh ping postpones only its own expiry", () => {
  const ana = row("Ana", Date.now());
  show([ana]);
  expectAsleep(2_340);
  const mia = row("Mia", Date.now());
  show([ana, mia]);
  expect(host.textContent).toBe("Ana and Mia are typing…");
  expectAsleep(3_659);
  advance(1);
  expect(host.textContent).toBe("Mia is typing…");
  expectAsleep(900);
  const fresh = row("Mia", Date.now());
  show([ana, fresh]);
  expectAsleep(5_999);
  advance(1);
  expect(host.textContent).toBe("");
  expectAsleep(60_000);
});

test("changing threads cancels the previous deadline and does not restart an expired row", () => {
  const ana = row("Ana", Date.now());
  const mia = row("Mia", Date.now(), { replyTo: thread });
  show([ana, mia]);
  advance(1_000);
  show([ana, mia], "other" as Id<"messages">);
  expect(host.textContent).toBe("");
  expectAsleep(6_000);
  show([ana, mia], thread);
  expect(host.textContent).toBe("");
  const fresh = row("Mia", Date.now(), { replyTo: thread });
  show([ana, fresh], thread);
  expect(host.textContent).toBe("Mia is typing…");
  show([], thread);
  expectAsleep(7_000);
});
