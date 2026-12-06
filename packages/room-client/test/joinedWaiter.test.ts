import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, expect, test } from "vitest";
import { saveJoined, writeWaiting, type JoinedSession } from "../src/joined.ts";
import { claudeHook, type RunIo, type Taken } from "../src/joinedRun.ts";

const homes: string[] = [];
afterEach(async () => {
  for (const home of homes.splice(0)) await rm(home, { recursive: true, force: true });
});

function signal() {
  let send!: () => void;
  const promise = new Promise<void>((resolve) => (send = resolve));
  return { send, promise };
}

async function setup() {
  const home = await mkdtemp(join(tmpdir(), "uplink-idle-waiter-"));
  homes.push(home);
  const env = { UPLINK_HOME: home };
  const session: JoinedSession = {
    url: "https://room.invalid",
    token: "fixture-run-only",
    label: "Claude Code (fixture)",
    harness: "claude-code",
    sessionRef: "fixture-session",
    hearing: "mid_task",
    via: "hooks",
    heartbeatMs: 30_000,
    harnessPid: 42_424,
    joinedAt: 1,
  };
  const hookInput = { session_id: session.sessionRef };
  const key = await saveJoined(env, session);
  await writeWaiting(env, key, 1);
  const oldStarted = signal();
  const oldRespond = signal();
  const newStarted = signal();
  const released = signal();
  const actions: [string, unknown][] = [];
  let mappedTakes = 0;
  let live = true;
  const other = { memberId: "member1", name: "Fixture teammate" };
  const done = (claimId: string) =>
    Response.json({
      ok: true,
      result: {
        claimId,
        waiting: 0,
        messages: [{
          deliveryId: "delivery1",
          messageId: "message1",
          channelId: "channel1",
          place: "#fixture",
          text: "Here is the next test task.",
          from: { ...other, kind: "person" },
          accountable: other,
          fromDriver: false,
          at: 1,
        }],
      } satisfies Taken,
    });
  const io: RunIo = {
    parents: async () => [session.harnessPid!],
    isRunning: () => live,
    fetch: async (_url, init) => {
      const { fn, args } = JSON.parse(String(init?.body));
      actions.push([fn, args.claimId]);
      if (fn === "joined.take") {
        if (++mappedTakes === 1) {
          oldStarted.send();
          await oldRespond.promise;
          return done("old-claim");
        }
        newStarted.send();
        await released.promise;
        return done("new-claim");
      }
      if (fn === "joined.release") released.send();
      return Response.json({ ok: true });
    },
  };
  const old = claudeHook("stop", hookInput, env, io);
  await oldStarted.promise;
  return { env, key, session, hookInput, io, old, oldRespond, newStarted, actions, endHarness: () => (live = false) };
}

test("an idle waiter that is still current wakes the session and acknowledges the delivered message", async () => {
  const f = await setup();
  f.oldRespond.send();
  const answer = await f.old;
  expect(answer.code).toBe(2);
  expect(answer.stderr).toContain("Here is the next test task.");
  expect(f.actions).toEqual([["joined.take", undefined]]);
  await answer.ack?.();
  expect(f.actions.at(-1)).toEqual(["joined.ack", "old-claim"]);
});

test("a replaced in-flight waiter releases its claim for the newer idle waiter", async () => {
  const f = await setup();
  const newer = claudeHook("session-start", f.hookInput, f.env, f.io);
  await f.newStarted.promise;
  f.oldRespond.send();
  // Expect immediately, before awaiting the newer hook that needs the claim relinquished.
  expect(await f.old).toEqual({ code: 0 });
  const answer = await newer;
  expect(answer.code).toBe(2);
  expect(answer.stderr).toContain("Here is the next test task.");
  await answer.ack?.();
  expect(f.actions.slice(-2)).toEqual([
    ["joined.release", "old-claim"],
    ["joined.ack", "new-claim"],
  ]);
});

test("an idle claim never wakes Claude after a new user prompt starts its turn", async () => {
  const f = await setup();
  await writeWaiting(f.env, f.key, 0);
  expect(await claudeHook("user-prompt-submit", f.hookInput, f.env, f.io)).toEqual({ code: 0 });
  f.oldRespond.send();
  expect(await f.old).toEqual({ code: 0 });
  expect(f.actions.at(-1)).toEqual(["joined.release", "old-claim"]);
});

test("an idle take does not wake a session that rejoined or exited during its request", async () => {
  const rejoined = await setup();
  await saveJoined(rejoined.env, { ...rejoined.session, token: "fixture-rejoined" });
  rejoined.oldRespond.send();
  expect(await rejoined.old).toEqual({ code: 0 });
  expect(rejoined.actions.at(-1)).toEqual(["joined.release", "old-claim"]);

  const stopped = await setup();
  stopped.endHarness();
  stopped.oldRespond.send();
  expect(await stopped.old).toEqual({ code: 0 });
  expect(stopped.actions.at(-1)).toEqual(["joined.release", "old-claim"]);
});
