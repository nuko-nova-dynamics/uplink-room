import { afterEach, expect, test, vi } from "vitest";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { HermesTerminal, type HermesHost } from "../src/hermesTerminal.ts";
import { HermesRefusal, type HermesEvent, type HermesEvents } from "../src/hermesGateway.ts";

const cleanups: (() => Promise<void>)[] = [];
afterEach(async () => {
  for (const cleanup of cleanups.splice(0)) await cleanup();
});

async function setup(images?: string[]) {
  const home = await mkdtemp(join(tmpdir(), "hermes-target-"));
  let events: HermesEvents;
  let available = true;
  let snapshot: any = { running: true };
  let waiting = false;
  let resumeGate: { started: () => void; wait: Promise<void> } | undefined;
  const host: HermesHost = {
    claim: vi.fn(async () => {
      waiting = false;
      return { ack: "one", text: "hello", images };
    }),
    settle: vi.fn(),
    waiting: () => waiting,
    waitAgain: vi.fn(),
    report: vi.fn(),
    heard: vi.fn(),
  };
  const call = vi.fn(async (method: string) => {
    if (method === "session.resume") {
      if (!available) throw new HermesRefusal("not_found");
      const response = snapshot;
      const gate = resumeGate;
      resumeGate = undefined;
      gate?.started();
      await gate?.wait;
      return response;
    }
    return { status: "queued" };
  });
  const terminal = new HermesTerminal({
    home,
    tty: "/dev/test",
    host,
    pollMs: 10,
    open: async (_home, callbacks) => {
      events = callbacks;
      return { call, close() {} };
    },
  });
  await mkdir(dirname(terminal.breadcrumb), { recursive: true });
  const crumb = (id: string) => writeFile(terminal.breadcrumb, JSON.stringify({ session_id: id }));
  await crumb("old");
  terminal.start();
  cleanups.push(async () => {
    terminal.close();
    await rm(home, { recursive: true, force: true });
  });
  await expect.poll(() => terminal.session).toBe("old");
  return {
    terminal,
    host,
    call,
    crumb,
    unavailable: () => {
      available = false;
    },
    available: () => {
      available = true;
    },
    post: () => {
      waiting = true;
      terminal.kick();
    },
    emit: (event: HermesEvent & { seq?: number; replay_epoch?: string }) => events.onEvent(event),
    setSnapshot: (next: any) => {
      snapshot = next;
    },
    pauseReconnect: async (next: any) => {
      let release!: () => void;
      let started!: () => void;
      const wait = new Promise<void>((ok) => (release = ok));
      const begins = new Promise<void>((ok) => (started = ok));
      snapshot = next;
      resumeGate = { started, wait };
      events.onClose();
      await begins;
      return release;
    },
    reconnect: (next: any) => {
      snapshot = next;
      events.onClose();
    },
    gap: (next: any) => {
      snapshot = next;
      events.onEvent({ type: "session.replay_gap", session_id: "old" });
    },
  };
}

test("a changed breadcrumb suspends delivery until the new session is confirmed", async () => {
  const f = await setup();
  f.unavailable();
  await f.crumb("new");
  f.post();
  await expect
    .poll(() => f.call.mock.calls.filter(([m]) => m === "session.resume").length)
    .toBeGreaterThan(2);
  expect(f.host.claim).not.toHaveBeenCalled();
  expect(f.terminal.session).toBeUndefined();
  f.available();
  await expect.poll(() => f.host.settle).toHaveBeenCalledWith("one", "delivered", "mid_task");
  expect(f.call).toHaveBeenCalledWith(
    "session.steer",
    expect.objectContaining({ session_id: "new" }),
  );
});

// Hold one gateway call across a terminal change, without depending on poll timing.
function hold(f: Awaited<ReturnType<typeof setup>>, method: string) {
  const original = f.call.getMockImplementation()!;
  const started = Promise.withResolvers<void>();
  const result = Promise.withResolvers<Awaited<ReturnType<typeof original>>>();
  let held = false;
  f.call.mockImplementation(async (name) => {
    if (name !== method || held) return original(name);
    held = true;
    started.resolve();
    return result.promise;
  });
  return { started: started.promise, result };
}

test("switching sessions during an image attachment releases the claim before another image or prompt", async () => {
  const f = await setup(["first.png", "second.png"]);
  const gate = hold(f, "image.attach");
  f.post();
  await gate.started;
  await f.crumb("new");
  await expect.poll(() => f.terminal.session).toBe("new");
  gate.result.resolve({});
  await expect.poll(() => f.host.settle).toHaveBeenCalledOnce();
  expect(f.host.settle).toHaveBeenCalledWith("one", "released");
  expect(f.call.mock.calls.filter(([m]) => m === "image.attach")).toHaveLength(1);
  expect(f.call.mock.calls.some(([m]) => m === "prompt.submit")).toBe(false);
});

test("a refused steer after closing the terminal does not fall through to a new turn", async () => {
  const f = await setup();
  const gate = hold(f, "session.steer");
  f.post();
  await gate.started;
  f.terminal.close();
  gate.result.reject(new HermesRefusal("stale_generation"));
  await expect.poll(() => f.host.settle).toHaveBeenCalledOnce();
  expect(f.host.settle).toHaveBeenCalledWith("one", "released");
  expect(f.call.mock.calls.some(([m]) => m === "prompt.submit")).toBe(false);
  expect(f.host.waitAgain).not.toHaveBeenCalled();
});

test("a lost submit response stays unsure if the breadcrumb now names another session", async () => {
  const f = await setup();
  f.emit({ type: "session.info", session_id: "old", payload: { running: false } });
  const gate = hold(f, "prompt.submit");
  f.post();
  await gate.started;
  await f.crumb("new");
  await expect.poll(() => f.terminal.session).toBe("new");
  const resumes = f.call.mock.calls.filter(([m]) => m === "session.resume").length;
  gate.result.reject(new Error("lost response"));
  await expect.poll(() => f.host.settle).toHaveBeenCalledOnce();
  expect(f.host.settle).toHaveBeenCalledWith("one", "unsure");
  expect(f.call.mock.calls.filter(([m]) => m === "prompt.submit")).toHaveLength(1);
  expect(f.call.mock.calls.filter(([m]) => m === "session.resume")).toHaveLength(resumes);
});

test("a lost response on the same session retries only the original submission ID", async () => {
  const f = await setup();
  f.emit({ type: "session.info", session_id: "old", payload: { running: false } });
  const gate = hold(f, "prompt.submit");
  f.post();
  await gate.started;
  f.reconnect({ running: false, prompts: [] });
  gate.result.reject(new Error("lost response"));
  await expect.poll(() => f.host.settle).toHaveBeenCalledWith("one", "delivered", "next_turn");
  const sends = f.call.mock.calls.filter(([method]) => method === "prompt.submit");
  expect(sends).toEqual([
    ["prompt.submit", { session_id: "old", text: "hello", submission_id: "one" }],
    ["prompt.submit", { session_id: "old", text: "hello", submission_id: "one" }],
  ]);
});

test("a steer confirmed after the terminal closes remains delivered, without a second send", async () => {
  const f = await setup();
  const gate = hold(f, "session.steer");
  f.post();
  await gate.started;
  f.terminal.close();
  gate.result.resolve({ status: "queued" });
  await expect.poll(() => f.host.settle).toHaveBeenCalledWith("one", "delivered", "mid_task");
  expect(f.call.mock.calls.filter(([m]) => m === "session.steer")).toHaveLength(1);
  expect(f.call.mock.calls.some(([m]) => m === "prompt.submit")).toBe(false);
});

test.each(["reconnect", "gap"] as const)(
  "%s applies a pending question from the same session snapshot",
  async (kind) => {
    const f = await setup();
    vi.mocked(f.host.report).mockClear();
    f[kind]({
      running: true,
      prompts: [{ kind: "clarify", question: "Which branch?", prompt_id: "q1" }],
    });
    await expect
      .poll(() => f.host.report)
      .toHaveBeenCalledWith(expect.objectContaining({ state: "waiting" }));
  },
);

test.each(["reconnect", "gap"] as const)(
  "%s clears an obsolete Waiting prompt when the full snapshot is idle",
  async (kind) => {
    const f = await setup();
    f.emit({ type: "clarify.request", session_id: "old", payload: { question: "Which branch?" } });
    expect(f.host.report).toHaveBeenLastCalledWith(expect.objectContaining({ state: "waiting" }));
    vi.mocked(f.host.report).mockClear();
    f[kind]({ running: false, prompts: [] });
    await expect.poll(() => f.host.report).toHaveBeenLastCalledWith({ state: "unknown" });
  },
);

test("an idle snapshot clears Working without inventing a successful outcome", async () => {
  const f = await setup();
  expect(f.host.report).toHaveBeenLastCalledWith({ state: "working" });
  vi.mocked(f.host.report).mockClear();
  f.reconnect({ running: false, prompts: [] });
  await expect.poll(() => f.host.report).toHaveBeenLastCalledWith({ state: "unknown" });
});

test("a partial idle snapshot doesn't clear the last known run state", async () => {
  const f = await setup();
  vi.mocked(f.host.report).mockClear();
  vi.mocked(f.host.heard).mockClear();
  f.reconnect({ running: false });
  await expect.poll(() => f.host.heard).toHaveBeenCalledOnce();
  expect(f.host.report).not.toHaveBeenCalled();
});

test("an idle snapshot doesn't replace an observed final outcome", async () => {
  const f = await setup();
  f.emit({ type: "message.complete", session_id: "old", payload: { outcome: "failed" } });
  expect(f.host.report).toHaveBeenLastCalledWith({ state: "failed" });
  vi.mocked(f.host.report).mockClear();
  vi.mocked(f.host.heard).mockClear();
  f.reconnect({ running: false, prompts: [] });
  await expect.poll(() => f.host.heard).toHaveBeenCalledOnce();
  expect(f.host.report).not.toHaveBeenCalled();
});

const idle = { running: false, prompts: [], replay_epoch: "epoch", last_sequence: 4 };
const complete = (seq: number | undefined) => ({
  type: "message.complete",
  session_id: "old",
  replay_epoch: "epoch",
  seq,
  payload: { outcome: "failed" },
});
const question = {
  type: "clarify.request",
  session_id: "old",
  replay_epoch: "epoch",
  seq: 6,
  payload: { question: "Which branch?" },
};

test.each([
  { label: "later completion", frames: [complete(5)], state: "failed" },
  { label: "later question", frames: [complete(4), question], state: "waiting" },
  { label: "completion already included in snapshot", frames: [complete(4)], state: "unknown" },
  {
    label: "message for a different session",
    frames: [{ ...complete(5), session_id: "different" }],
    state: "unknown",
  },
  { label: "unsequenced frame", frames: [complete(undefined)], state: undefined },
])("resume merges frames in snapshot order: $label", async ({ frames, state }) => {
  const f = await setup();
  vi.mocked(f.host.report).mockClear();
  vi.mocked(f.host.heard).mockClear();
  const release = await f.pauseReconnect(idle);
  for (const frame of frames) f.emit(frame);
  release();
  await expect.poll(() => f.host.heard).toHaveBeenCalledOnce();
  if (state) {
    expect(f.host.report).toHaveBeenCalledTimes(1);
    expect(f.host.report).toHaveBeenLastCalledWith(expect.objectContaining({ state }));
  } else {
    expect(f.host.report).not.toHaveBeenCalled();
  }
  vi.mocked(f.host.report).mockClear();
  f.emit(complete(2));
  expect(f.host.report).not.toHaveBeenCalled();
});

test.each(["gap", "overflow", "epoch change"] as const)(
  "a %s during resume retries the snapshot without reporting stale idle",
  async (kind) => {
    const f = await setup();
    vi.mocked(f.host.report).mockClear();
    vi.mocked(f.host.heard).mockClear();
    const release = await f.pauseReconnect(idle);
    if (kind === "gap") {
      f.emit({ type: "session.replay_gap", session_id: "old" });
    } else if (kind === "overflow") {
      for (let i = 5; i < 134; i++) f.emit(complete(i));
    } else {
      f.emit({ ...complete(5), replay_epoch: "fresh" });
    }
    release();
    // The first response captured idle; only the retry receives the newer snapshot.
    f.setSnapshot({ running: true, prompts: [], replay_epoch: "fresh", last_sequence: 200 });
    await expect.poll(() => f.host.heard).toHaveBeenCalledOnce();
    expect(f.host.report).toHaveBeenCalledTimes(1);
    expect(f.host.report).toHaveBeenLastCalledWith({ state: "working" });
  },
);
