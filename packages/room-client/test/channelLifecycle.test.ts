/** A deferred filesystem, room, and notification transport. No network or harness process. */
import type { Server } from "@modelcontextprotocol/server";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { startChannel, type ChannelIo } from "../src/channel.ts";
import { RoomApiError, type RoomClient } from "../src/client.ts";
import { readJoined, type JoinedSession } from "../src/joined.ts";
import { runClient, settleTaken, take, type Taken } from "../src/joinedRun.ts";

vi.mock("../src/joined.ts", async (original) => ({
  ...(await original<typeof import("../src/joined.ts")>()),
  announceChannel: vi.fn(async () => {}),
  forgetChannel: vi.fn(async () => {}),
  readJoined: vi.fn(),
}));
vi.mock("../src/joinedRun.ts", async (original) => ({
  ...(await original<typeof import("../src/joinedRun.ts")>()),
  runClient: vi.fn(),
  take: vi.fn(),
  settleTaken: vi.fn(async () => {}),
}));

const HARNESS_PID = 123_456_789;
const session = (name: string): JoinedSession => ({
  url: "https://example.invalid",
  token: "fake-" + name,
  label: name,
  harness: "claude-code",
  sessionRef: "test-session",
  via: "channel",
  hearing: "between_turns",
  heartbeatMs: 30_000,
  harnessPid: HARNESS_PID,
  joinedAt: 100,
});
const first = session("First join");
const second = session("Next join");
const claim = (id: string, waiting = 0): Taken => ({
  claimId: "claim-" + id,
  messages: [{
    deliveryId: "delivery-" + id,
    messageId: "message-" + id,
    channelId: "general",
    place: "#general",
    text: "Synthetic message",
    from: { memberId: "person", name: "Rosa", kind: "person" },
    accountable: { memberId: "person", name: "Rosa" },
    fromDriver: false,
    at: 100,
  }],
  waiting,
});

const stops: (() => void)[] = [];
beforeEach(() => {
  vi.clearAllMocks();
  vi.useFakeTimers();
  vi.mocked(readJoined).mockReset().mockResolvedValue(first);
  vi.mocked(take).mockReset().mockResolvedValue(undefined);
});
afterEach(() => {
  for (const stop of stops.splice(0)) stop();
  vi.useRealTimers();
});
const flush = () => vi.advanceTimersByTimeAsync(0);
const poll = () => vi.advanceTimersByTimeAsync(2000);

function start(io: Pick<ChannelIo, "parents" | "sleep"> = {}) {
  const notification = vi.fn(async (_event: unknown) => {});
  const watches: {
    update: (n: number) => void;
    error: (e: RoomApiError) => void;
    unwatch: ReturnType<typeof vi.fn>;
    close: ReturnType<typeof vi.fn>;
  }[] = [];
  vi.mocked(runClient).mockImplementation(() => ({ close: vi.fn(async () => {}) }) as unknown as RoomClient);
  const stop = startChannel({ notification } as unknown as Server, { CLAUDE_CODE_SESSION_ID: first.sessionRef }, {
    parents: async () => [HARNESS_PID],
    ...io,
    watch: (client, update, error) => {
      const unwatch = vi.fn();
      watches.push({ update, error, unwatch, close: vi.mocked(client.close) });
      return unwatch;
    },
  });
  stops.push(stop);
  return { watches, notification, stop };
}

test("stopping during the join file read cannot install a watch", async () => {
  const read = Promise.withResolvers<JoinedSession>();
  vi.mocked(readJoined).mockReturnValueOnce(read.promise);
  const ch = start();
  ch.stop();
  read.resolve(first);
  await flush();
  expect(ch.watches).toEqual([]);
  expect(take).not.toHaveBeenCalled();
});

test("stopping during harness verification cannot install a watch", async () => {
  const identity = Promise.withResolvers<number[]>();
  const parents = vi.fn(() => identity.promise);
  const ch = start({ parents });
  await flush();
  expect(parents).toHaveBeenCalledOnce();
  ch.stop();
  identity.resolve([HARNESS_PID]);
  await flush();
  expect(ch.watches).toEqual([]);
  expect(take).not.toHaveBeenCalled();
});

test("a slow identity check cannot open an old join after it was replaced", async () => {
  const identity = Promise.withResolvers<number[]>();
  const parents = vi.fn(async () => [HARNESS_PID]).mockReturnValueOnce(identity.promise);
  const ch = start({ parents });
  await flush();
  vi.mocked(readJoined).mockResolvedValue(second);
  await poll();
  identity.resolve([HARNESS_PID]);
  await flush();
  await poll();
  expect(vi.mocked(runClient).mock.calls.map(([joined]) => joined.token)).toEqual([second.token]);
  expect(ch.watches).toHaveLength(1);
});

test("stop during take releases the actual claim without notifying", async () => {
  const inFlight = Promise.withResolvers<Taken>();
  vi.mocked(take).mockReturnValueOnce(inFlight.promise);
  const ch = start();
  await flush();
  ch.watches[0]!.update(1);
  expect(take).toHaveBeenCalledWith(first, "next_turn", expect.anything());
  ch.stop();
  inFlight.resolve(claim("old"));
  await flush();
  expect(ch.notification).not.toHaveBeenCalled();
  expect(settleTaken).toHaveBeenCalledExactlyOnceWith(first, "claim-old", "release", expect.anything());
  expect(ch.watches[0]!.unwatch).toHaveBeenCalledOnce();
});

test("take sees a disk rejoin before the next poll and releases only with the old session", async () => {
  const inFlight = Promise.withResolvers<Taken>();
  vi.mocked(take).mockReturnValueOnce(inFlight.promise).mockResolvedValueOnce(claim("new"));
  const ch = start();
  await flush();
  ch.watches[0]!.update(1);
  vi.mocked(readJoined).mockResolvedValue(second);
  inFlight.resolve(claim("old"));
  await flush();
  expect(ch.notification).not.toHaveBeenCalled();
  expect(settleTaken).toHaveBeenCalledExactlyOnceWith(first, "claim-old", "release", expect.anything());
  await poll();
  ch.watches[1]!.update(1);
  await flush();
  expect(ch.notification).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
    params: expect.objectContaining({ meta: { message_ids: "message-new", run: second.label } }),
  }));
  expect(settleTaken).toHaveBeenNthCalledWith(2, second, "claim-new", "ack", expect.anything());
});

test("late ended results and callbacks from the old watch leave the replacement alive", async () => {
  const inFlight = Promise.withResolvers<"ended">();
  vi.mocked(take).mockReturnValueOnce(inFlight.promise).mockResolvedValueOnce(claim("new"));
  const ch = start();
  await flush();
  ch.watches[0]!.update(1);
  vi.mocked(readJoined).mockResolvedValue(second);
  await poll();
  expect(ch.watches).toHaveLength(2);
  ch.watches[0]!.error(new RoomApiError("unauthenticated", "Old watch ended", 401));
  ch.watches[1]!.update(1);
  inFlight.resolve("ended");
  await flush();
  expect(ch.watches[1]!.close).not.toHaveBeenCalled();
  expect(ch.notification).toHaveBeenCalledOnce();
  expect(settleTaken).toHaveBeenCalledExactlyOnceWith(second, "claim-new", "ack", expect.anything());
  ch.watches[0]!.update(1);
  await flush();
  expect(take).toHaveBeenCalledTimes(2);
});

test("an unverifiable join releases its claim and can deliver after the join file is readable", async () => {
  const inFlight = Promise.withResolvers<Taken>();
  vi.mocked(take).mockReturnValueOnce(inFlight.promise).mockResolvedValueOnce(claim("recover"));
  const ch = start();
  await flush();
  ch.watches[0]!.update(1);
  vi.mocked(readJoined).mockRejectedValueOnce(new Error("test join read failed"));
  inFlight.resolve(claim("recover"));
  await flush();
  expect(ch.notification).not.toHaveBeenCalled();
  expect(settleTaken).toHaveBeenCalledExactlyOnceWith(first, "claim-recover", "release", expect.anything());
  await poll();
  ch.watches[1]!.update(1);
  await flush();
  expect(ch.notification).toHaveBeenCalledOnce();
  expect(settleTaken).toHaveBeenNthCalledWith(2, first, "claim-recover", "ack", expect.anything());
});

test("stop does not undo a notice already sent to the transport", async () => {
  vi.mocked(take).mockResolvedValueOnce(claim("sent", 1));
  const sent = Promise.withResolvers<void>();
  const ch = start();
  ch.notification.mockReturnValueOnce(sent.promise);
  await flush();
  ch.watches[0]!.update(1);
  await flush();
  expect(ch.notification).toHaveBeenCalledOnce();
  expect(settleTaken).not.toHaveBeenCalled();
  ch.stop();
  sent.resolve();
  await flush();
  expect(settleTaken).toHaveBeenCalledExactlyOnceWith(first, "claim-sent", "ack", expect.anything());
  expect(take).toHaveBeenCalledOnce();
});

test("stable delivery releases a failed notice, retries, and acks each successful batch", async () => {
  vi.mocked(take)
    .mockResolvedValueOnce(claim("retry"))
    .mockResolvedValueOnce(claim("retry", 1))
    .mockResolvedValueOnce(claim("tail"));
  const delay = Promise.withResolvers<void>();
  const sleep = vi.fn(() => delay.promise);
  const ch = start({ sleep });
  ch.notification.mockRejectedValueOnce(new Error("fake transport failure"));
  await flush();
  ch.watches[0]!.update(3);
  await flush();
  expect(settleTaken).toHaveBeenCalledExactlyOnceWith(first, "claim-retry", "release", expect.anything());
  expect(sleep).toHaveBeenCalledExactlyOnceWith(1000);
  delay.resolve();
  await flush();
  expect(ch.notification).toHaveBeenCalledTimes(3);
  expect(settleTaken).toHaveBeenNthCalledWith(2, first, "claim-retry", "ack", expect.anything());
  expect(settleTaken).toHaveBeenNthCalledWith(3, first, "claim-tail", "ack", expect.anything());
});
