import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { api } from "@uplink-room/backend/api";
import { describe, expect, test } from "vitest";
import { main } from "../src/cli.ts";
import { RoomClient } from "../src/client.ts";
import {
  buildMultiStreamEventsScope,
  loadMultiStreamEventsState,
  MULTI_STREAM_STATE_VERSION,
  MultiStreamEventsStateStore,
  preflightLocalEventsStateFile,
  preflightMultiStreamEventsStateFile,
  type MultiStreamEventsPersistedState,
} from "../src/localEventsState.ts";
import type { EventOccurrence, RoomWatchFn } from "../src/mcpEvents.ts";
import { fetchTo, linkMachine, newBackend, newTeamWithAgent, SITE_URL } from "./support.ts";

/** Resolves once `pred` holds; a slow CI runner can take longer than a fixed sleep. */
async function waitFor(pred: () => boolean, timeoutMs = 5_000): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (!pred()) {
    if (Date.now() > deadline) throw new Error(`condition not met within ${timeoutMs} ms`);
    await new Promise((r) => setTimeout(r, 10));
  }
}

function createWatchHub(t: ReturnType<typeof newBackend>, key: string) {
  const client = new RoomClient({ url: SITE_URL, key, fetch: fetchTo(t) });
  const subs = new Set<{ fn: string; args: Record<string, unknown>; onUpdate: (v: unknown) => void }>();
  const watch: RoomWatchFn = (fn, args, onUpdate) => {
    const entry = { fn, args, onUpdate };
    subs.add(entry);
    void client
      .call(fn, args)
      .then((v) => {
        if (subs.has(entry)) onUpdate(v);
      })
      .catch(() => {});
    return () => {
      subs.delete(entry);
    };
  };
  const notify = async () => {
    for (const entry of Array.from(subs)) {
      const v = await client.call(entry.fn, entry.args);
      if (subs.has(entry)) entry.onUpdate(v);
    }
  };
  /** Whether a live subscription to `fn` is open, which a stream opens only after its starting cursor. */
  const isWatching = (fn: string) => Array.from(subs).some((entry) => entry.fn === fn);
  return { client, watch, notify, isWatching };
}

describe("multi-stream durable --state-file (schema v2)", () => {
  test("persists canonical scope, validates v1/v2 separation, and rejects mismatched scopes before network", async () => {
    const dir = await mkdtemp(join(tmpdir(), "uplink-multi-state-unit-"));
    try {
      const statePath = join(dir, "multi.json");
      // Different input order (`runs,messages` vs `messages,runs`) normalizes to identical scope.
      const scopeA = buildMultiStreamEventsScope({
        url: `${SITE_URL}/`,
        names: ["room.run.changed", "room.message.addressed"],
        memberId: "m_1",
        teamId: "t_1",
        channelId: "ch_general",
      });
      const scopeB = buildMultiStreamEventsScope({
        url: SITE_URL,
        names: ["room.message.addressed", "room.run.changed"],
        memberId: "m_1",
        teamId: "t_1",
        channelId: "ch_general",
      });
      const store = new MultiStreamEventsStateStore(statePath, scopeA);
      await store.save(() => ({
        cursors: { "room.message.addressed": "addr:4", "room.run.changed": "run:5000" },
        seenEventIds: {
          "room.message.addressed": ["evt_m4"],
          "room.run.changed": ["evt_r1"],
        },
      }));

      const loaded = await loadMultiStreamEventsState(statePath, scopeB);
      expect(loaded?.version).toBe(MULTI_STREAM_STATE_VERSION);
      expect(loaded?.cursors).toEqual({
        "room.message.addressed": "addr:4",
        "room.run.changed": "run:5000",
      });
      expect(loaded?.seenEventIds).toEqual({
        "room.message.addressed": ["evt_m4"],
        "room.run.changed": ["evt_r1"],
      });

      // Single-stream v1 preflight rejects v2 file cleanly before any network call.
      await expect(
        preflightLocalEventsStateFile(statePath, { url: SITE_URL, name: "room.message.addressed" }),
      ).rejects.toThrow(/multi-stream/i);

      // Multi-stream preflight rejects a v1 file cleanly before any network call.
      const v1Path = join(dir, "v1.json");
      await writeFile(
        v1Path,
        JSON.stringify({
          version: 1,
          scope: { url: SITE_URL, name: "room.message.addressed", memberId: "m_1", filterKey: "{}" },
          cursor: "addr:1",
          seenEventIds: [],
          updatedAt: new Date().toISOString(),
        }),
      );
      await expect(
        preflightMultiStreamEventsStateFile(v1Path, {
          url: SITE_URL,
          names: ["room.message.addressed", "room.run.changed"],
        }),
      ).rejects.toThrow(/single-stream/i);

      // Different memberId or stream set rejected.
      const otherMemberScope = buildMultiStreamEventsScope({
        url: SITE_URL,
        names: ["room.message.addressed", "room.run.changed"],
        memberId: "m_2",
        teamId: "t_1",
        channelId: "ch_general",
      });
      await expect(loadMultiStreamEventsState(statePath, otherMemberScope)).rejects.toThrow(/member=m_1/);
    } finally {
      await rm(dir, { recursive: true, force: true });
    }
  });

  test("wait --event messages,runs --state-file resumes across offline bursts, preserves same-ms siblings, and supports per-stream --after rewind", async () => {
    const dir = await mkdtemp(join(tmpdir(), "uplink-multi-state-wait-"));
    try {
      const stateFile = join(dir, "wait-multi.json");
      const t = newBackend();
      const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
        "room.read",
        "messages.post",
        "runs.start",
        "terminals.drive",
      ]);
      const { machineId } = await linkMachine(t, admin, teamId);
      const hub = createWatchHub(t, key);
      const { memberId: agentMemberId } = (await hub.client.call("members.me")) as { memberId: string };
      const { runId: runA } = (await hub.client.call("runs.start", {
        machineId,
        harness: "shell",
        title: "Worker A",
      })) as { runId: string };
      const { runId: runB } = (await hub.client.call("runs.start", {
        machineId,
        harness: "shell",
        title: "Worker B",
      })) as { runId: string };

      const runWait = async (extraArgs: string[]) => {
        let out = "";
        let errOut = "";
        const code = await main(
          ["--json", "wait", "--event", "messages,runs", "--channel", generalId, "--state-file", stateFile, ...extraArgs],
          {
            env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key },
            fetch: fetchTo(t),
            watchEvents: hub.watch,
            stdout: (s) => {
              out += s;
            },
            stderr: (s) => {
              errOut += s;
            },
          },
        );
        return { code, out, errOut };
      };

      // Turn 1: timeout establishes baseline cursors for both streams on disk.
      const turn1 = await runWait(["--timeout", "120ms"]);
      expect(turn1.code).toBe(0);
      const saved1 = JSON.parse(await readFile(stateFile, "utf8")) as MultiStreamEventsPersistedState;
      expect(saved1.version).toBe(2);
      expect(saved1.scope.memberId).toBe(agentMemberId);
      expect(saved1.cursors["room.message.addressed"]).toBe("addr:0");
      expect(saved1.cursors["room.run.changed"]).toMatch(/^run:\d+$/);

      // While offline, post TWO messages AND transition BOTH runs at the EXACT SAME millisecond!
      const msg1Id = await admin.mutation(api.messages.post, {
        teamId,
        channelId: generalId,
        body: `<@${agentMemberId}> offline msg 1`,
      });
      const msg2Id = await admin.mutation(api.messages.post, {
        teamId,
        channelId: generalId,
        body: `<@${agentMemberId}> offline msg 2`,
      });
      const sameTs = Date.now() + 25_000;
      await t.run(async (ctx) => {
        await ctx.db.patch(runA as never, { state: "done", stateChangedAt: sameTs });
        await ctx.db.patch(runB as never, { state: "done", stateChangedAt: sameTs });
      });

      // Drain offline events across repeated `wait --state-file` calls with NO manual `--after`!
      // Every single event (msg1, msg2, runA, runB) must be delivered exactly once with zero loss.
      const seenMessageIds: string[] = [];
      const seenRunIds: string[] = [];
      for (let i = 0; i < 6; i++) {
        const res = await runWait(["--timeout", "150ms"]);
        expect(res.code).toBe(0);
        const parsed = JSON.parse(res.out) as { stopped: string; events: EventOccurrence[] };
        if (parsed.stopped === "timeout") break;
        for (const ev of parsed.events) {
          if (ev.name === "room.message.addressed") seenMessageIds.push(String(ev.data.messageId));
          if (ev.name === "room.run.changed") seenRunIds.push(String(ev.data.runId));
        }
      }
      expect(seenMessageIds).toEqual([msg1Id, msg2Id]);
      expect(new Set(seenRunIds)).toEqual(new Set([runA, runB]));
      expect(seenRunIds.length).toBe(2);

      // Rewind ONLY `messages` via `--after addr:0` while keeping `runs` resumed from state-file!
      // Verify msg1 & msg2 replay cleanly across turns while runA & runB are NOT replayed!
      const rewind1 = await runWait(["--after", "addr:0", "--timeout", "150ms"]);
      expect(rewind1.code).toBe(0);
      const rewind1Parsed = JSON.parse(rewind1.out) as { stopped: string; events: EventOccurrence[] };
      expect(rewind1Parsed.stopped).toBe("events");
      expect(rewind1Parsed.events.every((e) => e.name === "room.message.addressed")).toBe(true);
      const replayedMsgIds = rewind1Parsed.events.map((e) => String(e.data.messageId));
      // If rewind1 collected only msg1, the next turn (without --after) must still deliver msg2 (proving per-stream seenEventIds reset cleanly)!
      if (replayedMsgIds.length < 2) {
        const rewind2 = await runWait(["--timeout", "150ms"]);
        expect(rewind2.code).toBe(0);
        const rewind2Parsed = JSON.parse(rewind2.out) as { stopped: string; events: EventOccurrence[] };
        for (const ev of rewind2Parsed.events) {
          expect(ev.name).toBe("room.message.addressed");
          replayedMsgIds.push(String(ev.data.messageId));
        }
      }
      expect(replayedMsgIds).toEqual([msg1Id, msg2Id]);

      // Subsequent wait times out cleanly (0 duplicates on either stream).
      const quiet = await runWait(["--timeout", "100ms"]);
      expect(quiet.code).toBe(0);
      expect((JSON.parse(quiet.out) as { stopped: string }).stopped).toBe("timeout");
    } finally {
      await rm(dir, { recursive: true, force: true });
    }
  });

  test("enforces member identity, --after-message channel scope, --timeout on stalled setup, and Pair viewer binding", async () => {
    const dir = await mkdtemp(join(tmpdir(), "uplink-multi-state-guards-"));
    try {
      const t = newBackend();
      const { teamId, admin, key: key1 } = await newTeamWithAgent(t, [
        "room.read",
        "messages.post",
        "runs.start",
        "terminals.drive",
        "pairs.join",
      ]);
      const agent2Id = await admin.mutation(api.agents.add, { teamId, name: "OtherAgent", connection: "cli" });
      const { secret: key2 } = await admin.mutation(api.agents.createKey, {
        teamId,
        agentId: agent2Id,
        name: "other-key",
        scopes: ["room.read", "messages.post"],
      });
      const opsId = await admin.mutation(api.channels.create, { teamId, name: "ops" });
      const anchorInOps = await admin.mutation(api.messages.post, {
        teamId,
        channelId: opsId,
        body: "Anchor inside ops",
      });
      const hub1 = createWatchHub(t, key1);
      const hub2 = createWatchHub(t, key2);

      // 1. `--after-message <anchorInOps>` without `--channel` persists `scope.channelId = opsId`.
      const opsState = join(dir, "ops-anchor.json");
      let out = "";
      expect(
        await main(
          [
            "--json",
            "wait",
            "--event",
            "messages,runs",
            "--after-message",
            anchorInOps,
            "--state-file",
            opsState,
            "--timeout",
            "120ms",
          ],
          {
            env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key1 },
            fetch: fetchTo(t),
            watchEvents: hub1.watch,
            stdout: (s) => {
              out += s;
            },
            stderr: () => {},
          },
        ),
      ).toBe(0);
      const savedOps = JSON.parse(await readFile(opsState, "utf8")) as MultiStreamEventsPersistedState;
      expect(savedOps.scope.channelId).toBe(opsId);

      // Reusing without `--channel` fails scope check.
      let errNoChan = "";
      expect(
        await main(["--json", "wait", "--event", "messages,runs", "--state-file", opsState, "--timeout", "120ms"], {
          env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key1 },
          fetch: fetchTo(t),
          watchEvents: hub1.watch,
          stdout: () => {},
          stderr: (s) => {
            errNoChan += s;
          },
        }),
      ).not.toBe(0);
      expect(errNoChan).toContain(`channel=${opsId}`);

      // Reusing with a different agent key fails member identity check.
      let errOtherMember = "";
      expect(
        await main(
          [
            "--json",
            "wait",
            "--event",
            "messages,runs",
            "--channel",
            opsId,
            "--state-file",
            opsState,
            "--timeout",
            "120ms",
          ],
          {
            env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key2 },
            fetch: fetchTo(t),
            watchEvents: hub2.watch,
            stdout: () => {},
            stderr: (s) => {
              errOtherMember += s;
            },
          },
        ),
      ).not.toBe(0);
      expect(errOtherMember).toContain("member=");

      // 2. Stalled pre-stream setup (`members.me`) aborts promptly at `--timeout`.
      const stallState = join(dir, "stall.json");
      let stallAborted = false;
      const stalledFetch: typeof fetch = async (_input, init) =>
        await new Promise<Response>((_resolve, reject) => {
          init?.signal?.addEventListener(
            "abort",
            () => {
              stallAborted = true;
              reject(init.signal?.reason ?? new DOMException("Aborted", "AbortError"));
            },
            { once: true },
          );
        });
      let stallErr = "";
      const started = Date.now();
      expect(
        await main(
          ["--json", "wait", "--event", "messages,runs", "--state-file", stallState, "--timeout", "120ms"],
          {
            env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key1 },
            fetch: stalledFetch,
            watchEvents: hub1.watch,
            stdout: () => {},
            stderr: (s) => {
              stallErr += s;
            },
          },
        ),
      ).not.toBe(0);
      expect(Date.now() - started).toBeLessThan(2_000);
      expect(stallAborted).toBe(true);
      expect(stallErr).toContain("Timed out");

      // 3. `--event messages,pair --pair <pairId> --state-file` binds BOTH `memberId` and `pairMemberId`.
      const pair = await admin.mutation(api.pairs.create, {});
      const pairId = pair.pairId as string;
      const { code: joinCode } = await admin.mutation(api.pairs.code, { pairId: pair.pairId });
      await hub1.client.call("pairs.join", { code: joinCode });
      const pairState = join(dir, "pair-multi.json");
      expect(
        await main(
          [
            "--json",
            "wait",
            "--event",
            "messages,pair",
            "--pair",
            pairId,
            "--state-file",
            pairState,
            "--timeout",
            "120ms",
          ],
          {
            env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key1 },
            fetch: fetchTo(t),
            watchEvents: hub1.watch,
            stdout: () => {},
            stderr: () => {},
          },
        ),
      ).toBe(0);
      const savedPair = JSON.parse(await readFile(pairState, "utf8")) as MultiStreamEventsPersistedState;
      expect(savedPair.scope.pairId).toBe(pairId);
      expect(savedPair.scope.pairMemberId).toMatch(/^pair-agent:/);

      await admin.mutation(api.pairs.post, { pairId: pair.pairId as never, text: "Offline Pair ping" });
      let pairOut = "";
      expect(
        await main(
          [
            "--json",
            "wait",
            "--event",
            "messages,pair",
            "--pair",
            pairId,
            "--state-file",
            pairState,
            "--timeout",
            "150ms",
          ],
          {
            env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key1 },
            fetch: fetchTo(t),
            watchEvents: hub1.watch,
            stdout: (s) => {
              pairOut += s;
            },
            stderr: () => {},
          },
        ),
      ).toBe(0);
      const pairRes = JSON.parse(pairOut) as { stopped: string; events: EventOccurrence[] };
      expect(pairRes.stopped).toBe("events");
      expect(pairRes.events[0]!.name).toBe("room.pair.message");
      expect(pairRes.events[0]!.data.body).toBe("Offline Pair ping");
    } finally {
      await rm(dir, { recursive: true, force: true });
    }
  });

  test("listen --event messages,runs --state-file --fail-on-exec-error leaves cursor untouched on exec error and resumes cleanly", async () => {
    const dir = await mkdtemp(join(tmpdir(), "uplink-multi-state-listen-"));
    try {
      const stateFile = join(dir, "listen-multi.json");
      const t = newBackend();
      const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
        "room.read",
        "messages.post",
        "runs.start",
        "terminals.drive",
      ]);
      const { machineId } = await linkMachine(t, admin, teamId);
      const hub = createWatchHub(t, key);
      const { memberId: agentMemberId } = (await hub.client.call("members.me")) as { memberId: string };
      const { runId } = (await hub.client.call("runs.start", {
        machineId,
        harness: "shell",
        title: "Listen Run",
      })) as { runId: string };

      // Seed baseline via wait
      expect(
        await main(
          ["--json", "wait", "--event", "messages,runs", "--channel", generalId, "--state-file", stateFile, "--timeout", "100ms"],
          {
            env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key },
            fetch: fetchTo(t),
            watchEvents: hub.watch,
            stdout: () => {},
            stderr: () => {},
          },
        ),
      ).toBe(0);
      const beforeFail = JSON.parse(await readFile(stateFile, "utf8")) as MultiStreamEventsPersistedState;

      // Post offline mention + stop run
      const msgId = await admin.mutation(api.messages.post, {
        teamId,
        channelId: generalId,
        body: `<@${agentMemberId}> retryable listen event`,
      });

      // Run 1: failing `--exec` with `--fail-on-exec-error` -> exits non-zero, leaves state untouched!
      const failCmd = `${JSON.stringify(process.execPath)} -e "process.exit(7)"`;
      let failErr = "";
      const failCode = await main(
        [
          "--json",
          "listen",
          "--event",
          "messages,runs",
          "--channel",
          generalId,
          "--state-file",
          stateFile,
          "--fail-on-exec-error",
          "--once",
          "--exec",
          failCmd,
        ],
        {
          env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key },
          fetch: fetchTo(t),
          watchEvents: hub.watch,
          stdout: () => {},
          stderr: (s) => {
            failErr += s;
          },
        },
      );
      expect(failCode).not.toBe(0);
      expect(failErr).toContain("exited with code 7");
      const afterFail = JSON.parse(await readFile(stateFile, "utf8")) as MultiStreamEventsPersistedState;
      expect(afterFail.cursors["room.message.addressed"]).toBe(beforeFail.cursors["room.message.addressed"]);
      expect(afterFail.seenEventIds["room.message.addressed"]).toEqual([]);

      // Also transition run while offline before retry!
      await t.run(async (ctx) => {
        await ctx.db.patch(runId as never, { state: "done", stateChangedAt: Date.now() + 30_000 });
      });

      // Run 2: succeeding `--exec` with `--max-events 2` catches BOTH the retried mention and the run change!
      const okCmd = `${JSON.stringify(process.execPath)} -e "process.stdout.write(process.env.UPLINK_EVENT_NAME + ':' + (process.env.UPLINK_MESSAGE_ID || process.env.UPLINK_RUN_ID))"`;
      let okOut = "";
      const okCode = await main(
        [
          "--json",
          "listen",
          "--event",
          "messages,runs",
          "--channel",
          generalId,
          "--state-file",
          stateFile,
          "--max-events",
          "2",
          "--exec",
          okCmd,
        ],
        {
          env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key },
          fetch: fetchTo(t),
          watchEvents: hub.watch,
          stdout: (s) => {
            okOut += s;
          },
          stderr: () => {},
        },
      );
      expect(okCode).toBe(0);
      const handled = okOut
        .trim()
        .split("\n")
        .map((l) => JSON.parse(l) as { type: string; stdout?: string })
        .filter((l) => l.type === "handled")
        .map((l) => l.stdout);
      expect(new Set(handled)).toEqual(new Set([`room.message.addressed:${msgId}`, `room.run.changed:${runId}`]));

      // Confirm next `wait --state-file` times out with 0 duplicate deliveries!
      let afterOut = "";
      expect(
        await main(
          ["--json", "wait", "--event", "messages,runs", "--channel", generalId, "--state-file", stateFile, "--timeout", "100ms"],
          {
            env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key },
            fetch: fetchTo(t),
            watchEvents: hub.watch,
            stdout: (s) => {
              afterOut += s;
            },
            stderr: () => {},
          },
        ),
      ).toBe(0);
      expect((JSON.parse(afterOut) as { stopped: string }).stopped).toBe("timeout");
    } finally {
      await rm(dir, { recursive: true, force: true });
    }
  });

  test("tail --event messages,runs --state-file persists per-stream cursors and resumes without duplicates", async () => {
    const dir = await mkdtemp(join(tmpdir(), "uplink-multi-state-tail-"));
    try {
      const stateFile = join(dir, "tail-multi.json");
      const t = newBackend();
      const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
        "room.read",
        "messages.post",
        "runs.start",
        "terminals.drive",
      ]);
      const { machineId } = await linkMachine(t, admin, teamId);
      const hub = createWatchHub(t, key);
      const { memberId: agentMemberId } = (await hub.client.call("members.me")) as { memberId: string };
      const { runId } = (await hub.client.call("runs.start", {
        machineId,
        harness: "shell",
        title: "Tail Run",
      })) as { runId: string };

      // Run 1: live tail catches a mention and persists both stream cursors on disk.
      const tailAc1 = new AbortController();
      let tailOut1 = "";
      const tailPromise1 = main(
        ["--json", "tail", "--event", "messages,runs", "--channel", generalId, "--state-file", stateFile],
        {
          env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key },
          fetch: fetchTo(t),
          watchEvents: hub.watch,
          signal: tailAc1.signal,
          stdout: (s) => {
            tailOut1 += s;
          },
          stderr: () => {},
        },
      );
      // Post only once the tail is live: a message posted before its starting cursor counts as history.
      await waitFor(() => hub.isWatching("messages.addressed"));
      const msg1Id = await admin.mutation(api.messages.post, {
        teamId,
        channelId: generalId,
        body: `<@${agentMemberId}> live tail msg 1`,
      });
      await hub.notify();
      // At least the old 80 ms, so a duplicate delivery still shows up before the tail stops.
      await Promise.all([waitFor(() => tailOut1.includes(msg1Id)), new Promise((r) => setTimeout(r, 80))]);
      tailAc1.abort();
      expect(await tailPromise1).toBe(0);
      const lines1 = tailOut1
        .trim()
        .split("\n")
        .filter(Boolean)
        .map((l) => JSON.parse(l) as EventOccurrence);
      expect(lines1.map((e) => e.data.messageId)).toEqual([msg1Id]);

      // While offline, transition run AND post msg 2!
      const msg2Id = await admin.mutation(api.messages.post, {
        teamId,
        channelId: generalId,
        body: `<@${agentMemberId}> offline tail msg 2`,
      });
      await t.run(async (ctx) => {
        await ctx.db.patch(runId as never, { state: "done", stateChangedAt: Date.now() + 40_000 });
      });

      // Run 2: restart tail with same `--state-file` (reversed `--event runs,messages` order!) -> catches BOTH offline events, 0 dupes!
      const tailAc2 = new AbortController();
      let tailOut2 = "";
      const tailPromise2 = main(
        ["--json", "tail", "--event", "runs,messages", "--channel", generalId, "--state-file", stateFile],
        {
          env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key },
          fetch: fetchTo(t),
          watchEvents: hub.watch,
          signal: tailAc2.signal,
          stdout: (s) => {
            tailOut2 += s;
          },
          stderr: () => {},
        },
      );
      // At least the old 150 ms, so a duplicate delivery still shows up before the tail stops.
      await Promise.all([
        waitFor(() => tailOut2.includes(msg2Id) && tailOut2.includes(runId)),
        new Promise((r) => setTimeout(r, 150)),
      ]);
      tailAc2.abort();
      expect(await tailPromise2).toBe(0);
      const lines2 = tailOut2
        .trim()
        .split("\n")
        .filter(Boolean)
        .map((l) => JSON.parse(l) as EventOccurrence);
      expect(lines2.filter((e) => e.name === "room.message.addressed").map((e) => e.data.messageId)).toEqual([msg2Id]);
      expect(lines2.filter((e) => e.name === "room.run.changed").map((e) => e.data.runId)).toEqual([runId]);
    } finally {
      await rm(dir, { recursive: true, force: true });
    }
  });

  test("establishes durable baselines for all unanchored streams before saving initial state on immediate sibling win", async () => {
    const dir = await mkdtemp(join(tmpdir(), "uplink-multi-state-baseline-"));
    try {
      const stateFile = join(dir, "initial-baseline.json");
      const t = newBackend();
      const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
        "room.read",
        "messages.post",
        "runs.start",
        "terminals.drive",
      ]);
      const { machineId } = await linkMachine(t, admin, teamId);
      const baseFetch = fetchTo(t);
      const hub = createWatchHub(t, key);
      const { memberId: agentMemberId } = (await hub.client.call("members.me")) as { memberId: string };
      const { runId } = (await hub.client.call("runs.start", {
        machineId,
        harness: "shell",
        title: "Delayed Baseline Run",
      })) as { runId: string };

      // Post an existing addressed message so `--after addr:0` replays immediately on Turn 1!
      const msg1Id = await admin.mutation(api.messages.post, {
        teamId,
        channelId: generalId,
        body: `<@${agentMemberId}> immediate replay on turn 1`,
      });

      // Delay `runs.changes` HTTP responses so a naive implementation would let `messages` win and
      // abort `runs` before its baseline was ever established (persisting `null`!).
      const delayedRunsFetch: typeof fetch = async (input, init) => {
        const bodyStr = typeof init?.body === "string" ? init.body : "";
        if (bodyStr.includes('"fn":"runs.changes"')) {
          await new Promise((r) => setTimeout(r, 80));
        }
        return await baseFetch(input, init);
      };

      // Turn 1: fresh state file + `--after addr:0` -> wakes on msg1 AND persists non-null run baseline!
      let out1 = "";
      expect(
        await main(
          [
            "--json",
            "wait",
            "--event",
            "messages,runs",
            "--channel",
            generalId,
            "--after",
            "addr:0",
            "--state-file",
            stateFile,
            "--timeout",
            "5s",
          ],
          {
            env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key },
            fetch: delayedRunsFetch,
            watchEvents: hub.watch,
            stdout: (s) => {
              out1 += s;
            },
            stderr: () => {},
          },
        ),
      ).toBe(0);
      const res1 = JSON.parse(out1) as { stopped: string; events: EventOccurrence[] };
      expect(res1.stopped).toBe("events");
      expect(res1.events.map((e) => e.data.messageId)).toEqual([msg1Id]);

      const saved1 = JSON.parse(await readFile(stateFile, "utf8")) as MultiStreamEventsPersistedState;
      expect(saved1.cursors["room.message.addressed"]).toMatch(/^addr:[1-9]\d*$/);
      expect(saved1.cursors["room.run.changed"]).toMatch(/^run:\d+$/);

      // Run transitions between Turn 1 and Turn 2 -> Turn 2 MUST replay it (zero silent loss)!
      await t.run(async (ctx) => {
        await ctx.db.patch(runId as never, { state: "done", stateChangedAt: Date.now() + 50_000 });
      });

      let out2 = "";
      expect(
        await main(
          [
            "--json",
            "wait",
            "--event",
            "messages,runs",
            "--channel",
            generalId,
            "--state-file",
            stateFile,
            "--timeout",
            "2s",
          ],
          {
            env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key },
            fetch: baseFetch,
            watchEvents: hub.watch,
            stdout: (s) => {
              out2 += s;
            },
            stderr: () => {},
          },
        ),
      ).toBe(0);
      const res2 = JSON.parse(out2) as { stopped: string; events: EventOccurrence[] };
      expect(res2.stopped).toBe("events");
      expect(res2.events.map((e) => e.name)).toEqual(["room.run.changed"]);
      expect(res2.events[0]!.data.runId).toBe(runId);
    } finally {
      await rm(dir, { recursive: true, force: true });
    }
  });
});
