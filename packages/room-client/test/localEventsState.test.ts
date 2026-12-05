import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { api } from "@uplink-room/backend/api";
import { afterEach, describe, expect, test } from "vitest";
import { main } from "../src/cli.ts";
import { RoomClient } from "../src/client.ts";
import {
  buildLocalEventsScope,
  durableReplayCursorForEvent,
  loadLocalEventsState,
  LocalEventsStateStore,
  recordLocalSeenEventId,
  shouldAdvanceLocalCursor,
  type LocalEventsPersistedState,
} from "../src/localEventsState.ts";
import type { RoomWatchFn } from "../src/mcpEvents.ts";
import { fetchTo, linkMachine, newBackend, newTeamWithAgent, SITE_URL } from "./support.ts";

const tempDirs: string[] = [];

afterEach(async () => {
  while (tempDirs.length > 0) {
    const dir = tempDirs.pop()!;
    await rm(dir, { recursive: true, force: true }).catch(() => {});
  }
});

async function makeTempStateFile(name = "local-events-state.json"): Promise<string> {
  const dir = await mkdtemp(join(tmpdir(), "uplink-local-events-state-"));
  tempDirs.push(dir);
  return join(dir, name);
}

function createWatchHub(t: ReturnType<typeof newBackend>, key: string) {
  const client = new RoomClient({ url: SITE_URL, key, fetch: fetchTo(t) });
  const subs = new Set<{
    fn: string;
    args: Record<string, unknown>;
    onUpdate: (value: unknown) => void;
  }>();

  const watch: RoomWatchFn = (fn, args, onUpdate) => {
    const entry = { fn, args, onUpdate };
    subs.add(entry);
    void client.call(fn, args).then((v) => {
      if (subs.has(entry)) onUpdate(v);
    });
    return () => {
      subs.delete(entry);
    };
  };

  const notify = async () => {
    for (const entry of Array.from(subs)) {
      const value = await client.call(entry.fn, entry.args);
      if (subs.has(entry)) entry.onUpdate(value);
    }
  };

  return { client, watch, notify };
}

describe("local events --state-file persistence (wait, tail, listen)", () => {
  test("uplink wait --state-file persists baseline on timeout, catches offline messages across turns, and supports --after rewind", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
    ]);
    const hub = createWatchHub(t, key);
    const { memberId: agentMemberId } = (await hub.client.call("members.me")) as { memberId: string };
    const stateFile = await makeTempStateFile("wait.json");

    const runWait = async (extraArgs: string[], stdoutOverride?: (s: string) => void) => {
      let stdout = "";
      let stderr = "";
      const code = await main(
        ["--json", "wait", "--channel", generalId, "--state-file", stateFile, ...extraArgs],
        {
          env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key },
          fetch: fetchTo(t),
          watchEvents: hub.watch,
          stdout:
            stdoutOverride ??
            ((s) => {
              stdout += s;
            }),
          stderr: (s) => {
            stderr += s;
          },
        },
      );
      return { code, stdout, stderr };
    };

    // Turn 1: times out with zero messages -> persists baseline cursor `addr:0`
    const turn1 = await runWait(["--timeout", "40ms"]);
    expect(turn1.code).toBe(0);
    expect(turn1.stderr).toBe("");
    const res1 = JSON.parse(turn1.stdout) as { stopped: string; cursor: string; events: unknown[] };
    expect(res1.stopped).toBe("timeout");
    expect(res1.cursor).toBe("addr:0");

    const saved1 = JSON.parse(await readFile(stateFile, "utf8")) as LocalEventsPersistedState;
    expect(saved1.cursor).toBe("addr:0");
    expect(saved1.seenEventIds).toEqual([]);

    // Post mention 1 while NO wait is running!
    const m1 = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: `<@${agentMemberId}> offline turn one`,
    });

    // Broken pipe (EPIPE) on stdout MUST NOT advance --state-file!
    const epipeTurn = await runWait(["--timeout", "2s"], () => {
      const err = new Error("write EPIPE") as NodeJS.ErrnoException;
      err.code = "EPIPE";
      throw err;
    });
    expect(epipeTurn.code).not.toBe(0);
    const afterEpipe = JSON.parse(await readFile(stateFile, "utf8")) as LocalEventsPersistedState;
    expect(afterEpipe.cursor).toBe("addr:0");
    expect(afterEpipe.seenEventIds).toEqual([]);

    // Turn 2: auto-resumes from addr:0 -> immediately catches m1 and advances cursor!
    const turn2 = await runWait(["--timeout", "2s"]);
    expect(turn2.code).toBe(0);
    const res2 = JSON.parse(turn2.stdout) as {
      stopped: string;
      cursor: string;
      events: Array<{ eventId: string; data: { messageId: string } }>;
    };
    expect(res2.stopped).toBe("events");
    expect(res2.events.map((e) => e.data.messageId)).toEqual([m1]);
    expect(res2.cursor).not.toBe("addr:0");

    // Post mention 2 while offline!
    const m2 = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: `<@${agentMemberId}> offline turn two`,
    });

    // Turn 3: auto-resumes -> catches ONLY m2 (never replays m1)!
    const turn3 = await runWait(["--timeout", "2s"]);
    expect(turn3.code).toBe(0);
    const res3 = JSON.parse(turn3.stdout) as {
      events: Array<{ data: { messageId: string } }>;
    };
    expect(res3.events.map((e) => e.data.messageId)).toEqual([m2]);

    // Turn 4: explicit --after addr:0 overrides saved cursor, replays from m1, and persists rewound cursor
    const rewind = await runWait(["--after", "addr:0", "--timeout", "2s"]);
    expect(rewind.code).toBe(0);
    const resRewind = JSON.parse(rewind.stdout) as {
      events: Array<{ data: { messageId: string } }>;
    };
    const rewoundIds = resRewind.events.map((e) => e.data.messageId);
    expect(rewoundIds[0]).toBe(m1);
    if (rewoundIds.length === 1) {
      // Subsequent wait resumes seamlessly from the rewound cursor and delivers m2
      const afterRewind = await runWait(["--timeout", "2s"]);
      expect(afterRewind.code).toBe(0);
      const resAfterRewind = JSON.parse(afterRewind.stdout) as {
        events: Array<{ data: { messageId: string } }>;
      };
      expect(resAfterRewind.events.map((e) => e.data.messageId)).toEqual([m2]);
    } else {
      expect(rewoundIds).toEqual([m1, m2]);
    }
  });

  test("uplink listen --state-file refuses to advance on --fail-on-exec-error and catches offline messages across restarts", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
    ]);
    const hub = createWatchHub(t, key);
    const { memberId: agentMemberId } = (await hub.client.call("members.me")) as { memberId: string };
    const stateFile = await makeTempStateFile("listen.json");

    // Post mention 1 before Run 1 starts
    const m1 = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: `<@${agentMemberId}> retry after exec failure`,
    });

    // Seed state file at addr:0 so Run 1 replays m1 immediately
    const scope = buildLocalEventsScope({
      url: SITE_URL,
      name: "room.message.addressed",
      memberId: agentMemberId,
      teamId,
      channelId: generalId,
    });
    const seeder = new LocalEventsStateStore(stateFile, scope);
    await seeder.save(() => ({ cursor: "addr:0", seenEventIds: [] }));

    // Run 1: --exec exits 2 with --fail-on-exec-error -> non-zero exit AND state file MUST stay at addr:0!
    let stderr1 = "";
    const code1 = await main(
      [
        "--json",
        "listen",
        "--channel",
        generalId,
        "--state-file",
        stateFile,
        "--fail-on-exec-error",
        "--exec",
        `${JSON.stringify(process.execPath)} -e "process.exit(2)"`,
      ],
      {
        env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key },
        fetch: fetchTo(t),
        watchEvents: hub.watch,
        stdout: () => {},
        stderr: (s) => {
          stderr1 += s;
        },
      },
    );
    expect(code1).not.toBe(0);
    expect(stderr1).toContain("exited with code 2");

    const afterFail = JSON.parse(await readFile(stateFile, "utf8")) as LocalEventsPersistedState;
    expect(afterFail.cursor).toBe("addr:0");
    expect(afterFail.seenEventIds).toEqual([]);

    // Run 2: succeeding --exec with --once processes m1 and persists cursor + eventId!
    const okExec = `${JSON.stringify(process.execPath)} -e "const ev = JSON.parse(process.env.UPLINK_EVENT_JSON); process.stdout.write(ev.data.messageId)"`;
    let out2 = "";
    const code2 = await main(
      [
        "--json",
        "listen",
        "--channel",
        generalId,
        "--state-file",
        stateFile,
        "--once",
        "--exec",
        okExec,
      ],
      {
        env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key },
        fetch: fetchTo(t),
        watchEvents: hub.watch,
        stdout: (s) => {
          out2 += s;
        },
        stderr: () => {},
      },
    );
    expect(code2).toBe(0);
    const handled2 = out2
      .trim()
      .split("\n")
      .map((l) => JSON.parse(l) as { type: string; stdout?: string })
      .filter((l) => l.type === "handled")
      .map((l) => l.stdout);
    expect(handled2).toEqual([m1]);

    // Post mention 2 while offline!
    const m2 = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: `<@${agentMemberId}> offline listen wake two`,
    });

    // Run 3: restarts with ONLY --state-file --once -> wakes ONLY on m2!
    let out3 = "";
    const code3 = await main(
      [
        "--json",
        "listen",
        "--channel",
        generalId,
        "--state-file",
        stateFile,
        "--once",
        "--exec",
        okExec,
      ],
      {
        env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key },
        fetch: fetchTo(t),
        watchEvents: hub.watch,
        stdout: (s) => {
          out3 += s;
        },
        stderr: () => {},
      },
    );
    expect(code3).toBe(0);
    const handled3 = out3
      .trim()
      .split("\n")
      .map((l) => JSON.parse(l) as { type: string; stdout?: string })
      .filter((l) => l.type === "handled")
      .map((l) => l.stdout);
    expect(handled3).toEqual([m2]);
  });

  test("uplink tail --state-file flushes stdout before committing state and resumes without duplicates", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
    ]);
    const hub = createWatchHub(t, key);
    const { memberId: agentMemberId } = (await hub.client.call("members.me")) as { memberId: string };
    const stateFile = await makeTempStateFile("tail.json");

    const scope = buildLocalEventsScope({
      url: SITE_URL,
      name: "room.message.addressed",
      memberId: agentMemberId,
      teamId,
      channelId: generalId,
    });
    await new LocalEventsStateStore(stateFile, scope).save(() => ({ cursor: "addr:0", seenEventIds: [] }));

    const m1 = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: `<@${agentMemberId}> tail one`,
    });

    // Attempt 1: EPIPE on stdout -> exits non-zero and does NOT advance state file!
    const codeFail = await main(
      ["--json", "tail", "--channel", generalId, "--state-file", stateFile],
      {
        env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key },
        fetch: fetchTo(t),
        watchEvents: hub.watch,
        stdout: () => {
          const err = new Error("write EPIPE") as NodeJS.ErrnoException;
          err.code = "EPIPE";
          throw err;
        },
        stderr: () => {},
      },
    );
    expect(codeFail).not.toBe(0);
    expect((await loadLocalEventsState(stateFile, scope))?.cursor).toBe("addr:0");

    // Attempt 2: streams m1 cleanly, aborts after m1 is printed -> state advances past m1!
    const ac = new AbortController();
    let out = "";
    const codeOk = await main(
      ["--json", "tail", "--channel", generalId, "--state-file", stateFile],
      {
        env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key },
        fetch: fetchTo(t),
        watchEvents: hub.watch,
        signal: ac.signal,
        stdout: (s) => {
          out += s;
          if (out.includes(m1)) {
            setTimeout(() => ac.abort(), 20);
          }
        },
        stderr: () => {},
      },
    );
    expect(codeOk).toBe(0);
    const saved = await loadLocalEventsState(stateFile, scope);
    expect(saved?.seenEventIds).toHaveLength(1);
    expect(saved?.cursor).not.toBe("addr:0");
  });

  test("validates scopes, normalizes equivalent filter/runId aliases, rejects --tasks --state-file, and rejects corrupt JSON", async () => {
    expect(shouldAdvanceLocalCursor("addr:5", "addr:4")).toBe(false);
    expect(shouldAdvanceLocalCursor("addr:5", "addr:6")).toBe(true);
    expect(shouldAdvanceLocalCursor(null, "addr:0")).toBe(true);

    // Equivalent alias/orderings produce identical scopes
    const s1 = buildLocalEventsScope({
      url: "https://example.convex.site/",
      name: "room.message.addressed",
      memberId: "m_1",
      channelId: "ch_1",
      filter: { from: "@Alice", reasons: ["reply", "mention"], text: "Deploy" },
    });
    const s2 = buildLocalEventsScope({
      url: "https://example.convex.site",
      name: "room.message.addressed",
      memberId: "m_1",
      channelId: "ch_1",
      filter: { from: "<@alice>", reasons: ["mention", "reply"], text: "deploy" },
    });
    expect(s1).toEqual(s2);

    const r1 = buildLocalEventsScope({
      url: SITE_URL,
      name: "room.run.changed",
      memberId: "m_1",
      runIds: ["r2", "r1", "r2"],
    });
    const r2 = buildLocalEventsScope({
      url: SITE_URL,
      name: "room.run.changed",
      memberId: "m_1",
      runIds: ["r1", "r2"],
    });
    expect(r1).toEqual(r2);

    // Rejects --tasks --state-file before any network call
    let fetched = false;
    const noNet: typeof fetch = async () => {
      fetched = true;
      return new Response("unexpected", { status: 500 });
    };
    const stateFile = await makeTempStateFile("validate.json");
    let errTasks = "";
    const codeTasks = await main(
      ["wait", "--tasks", "--state-file", stateFile],
      {
        env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: "uk_test" },
        fetch: noNet,
        stdout: () => {},
        stderr: (s) => {
          errTasks += s;
        },
      },
    );
    expect(codeTasks).not.toBe(0);
    expect(fetched).toBe(false);
    expect(errTasks).toContain("not supported with --tasks");

    // Rejects mismatched scope before any network call
    await new LocalEventsStateStore(stateFile, r1).save(() => ({ cursor: "run:100", seenEventIds: [] }));
    let errMismatch = "";
    const codeMismatch = await main(
      ["wait", "--channel", "ch_other", "--state-file", stateFile],
      {
        env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: "uk_test" },
        fetch: noNet,
        stdout: () => {},
        stderr: (s) => {
          errMismatch += s;
        },
      },
    );
    expect(codeMismatch).not.toBe(0);
    expect(fetched).toBe(false);
    expect(errMismatch).toContain("Use a separate --state-file");

    // Rejects corrupt JSON before any network call
    const corrupt = await makeTempStateFile("corrupt.json");
    await writeFile(corrupt, "{bad json", "utf8");
    let errCorrupt = "";
    const codeCorrupt = await main(
      ["wait", "--state-file", corrupt],
      {
        env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: "uk_test" },
        fetch: noNet,
        stdout: () => {},
        stderr: (s) => {
          errCorrupt += s;
        },
      },
    );
    expect(codeCorrupt).not.toBe(0);
    expect(fetched).toBe(false);
    expect(errCorrupt).toContain("Invalid JSON");
  });

  test("preserves unhandled room.run.changed sibling events sharing the same stateChangedAt across --once, --fail-on-exec-error, and wait", async () => {
    expect(durableReplayCursorForEvent("room.run.changed", "run:5000")).toBe("run:4999");
    expect(durableReplayCursorForEvent("room.run.changed", "run:0")).toBe("run:0");
    expect(durableReplayCursorForEvent("room.message.addressed", "addr:5")).toBe("addr:5");

    const t = newBackend();
    const { teamId, admin, key } = await newTeamWithAgent(t, [
      "room.read",
      "runs.start",
      "terminals.drive",
    ]);
    const { machineId } = await linkMachine(t, admin, teamId);
    const hub = createWatchHub(t, key);
    const { runId: runA } = (await hub.client.call("runs.start", {
      machineId,
      harness: "shell",
      title: "Run A",
    })) as { runId: string };
    const { runId: runB } = (await hub.client.call("runs.start", {
      machineId,
      harness: "shell",
      title: "Run B",
    })) as { runId: string };

    // Give both runs the EXACT SAME stateChangedAt millisecond.
    const sharedTs = Date.now() + 50_000;
    await t.run(async (ctx) => {
      await ctx.db.patch(runA as never, { state: "done", stateChangedAt: sharedTs });
      await ctx.db.patch(runB as never, { state: "done", stateChangedAt: sharedTs });
    });

    const stateFile = await makeTempStateFile("runs-same-ts.json");
    const okExec = `${JSON.stringify(process.execPath)} -e "const ev = JSON.parse(process.env.UPLINK_EVENT_JSON); process.stdout.write(ev.data.runId)"`;
    const runListenOnce = async (extraArgs: string[] = []) => {
      let stdout = "";
      let stderr = "";
      const code = await main(
        [
          "--json",
          "listen",
          "--runs",
          "--state-file",
          stateFile,
          "--once",
          "--exec",
          okExec,
          ...extraArgs,
        ],
        {
          env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key },
          fetch: fetchTo(t),
          watchEvents: hub.watch,
          stdout: (s) => {
            stdout += s;
          },
          stderr: (s) => {
            stderr += s;
          },
        },
      );
      const handled = stdout
        .trim()
        .split("\n")
        .filter(Boolean)
        .map((l) => JSON.parse(l) as { type: string; stdout?: string })
        .filter((l) => l.type === "handled")
        .map((l) => l.stdout!);
      return { code, handled, stderr };
    };

    // Run 1: handles the first run at `sharedTs` and exits via --once.
    // Saved cursor MUST stay at `sharedTs - 1` so the second run at `sharedTs` is not skipped!
    const r1 = await runListenOnce(["--after", `run:${sharedTs - 10}`]);
    expect(r1.code).toBe(0);
    expect(r1.handled).toHaveLength(1);
    const saved1 = JSON.parse(await readFile(stateFile, "utf8")) as LocalEventsPersistedState;
    expect(saved1.cursor).toBe(`run:${sharedTs - 1}`);
    expect(saved1.seenEventIds).toHaveLength(1);

    // Run 2: restarts without --after -> skips first run via seenEventIds and delivers the second run!
    const r2 = await runListenOnce();
    expect(r2.code).toBe(0);
    expect(r2.handled).toHaveLength(1);
    expect(r2.handled[0]).not.toBe(r1.handled[0]);
    expect(new Set([r1.handled[0], r2.handled[0]])).toEqual(new Set([runA, runB]));
    const saved2 = JSON.parse(await readFile(stateFile, "utf8")) as LocalEventsPersistedState;
    expect(saved2.cursor).toBe(`run:${sharedTs - 1}`);
    expect(saved2.seenEventIds).toHaveLength(2);

    // Run 3: a newer run transition advances the persisted replay boundary past `sharedTs`!
    const laterTs = sharedTs + 500;
    await t.run(async (ctx) => {
      await ctx.db.patch(runA as never, { state: "failed", stateChangedAt: laterTs });
    });
    const r3 = await runListenOnce();
    expect(r3.code).toBe(0);
    expect(r3.handled).toEqual([runA]);
    const saved3 = JSON.parse(await readFile(stateFile, "utf8")) as LocalEventsPersistedState;
    expect(saved3.cursor).toBe(`run:${laterTs - 1}`);
    expect(saved3.seenEventIds).toHaveLength(3);

    // Also verify `uplink wait --runs --state-file` preserves same-ms siblings across consecutive turns!
    const waitState = await makeTempStateFile("wait-runs-same-ts.json");
    const runWaitRuns = async (extraArgs: string[] = []) => {
      let stdout = "";
      const code = await main(
        ["--json", "wait", "--runs", "--state-file", waitState, "--timeout", "2s", ...extraArgs],
        {
          env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key },
          fetch: fetchTo(t),
          watchEvents: hub.watch,
          stdout: (s) => {
            stdout += s;
          },
          stderr: () => {},
        },
      );
      return {
        code,
        res: JSON.parse(stdout) as { events: Array<{ data: { runId: string } }>; stopped: string },
      };
    };
    const sameTs2 = laterTs + 1000;
    await t.run(async (ctx) => {
      await ctx.db.patch(runA as never, { state: "working", stateChangedAt: sameTs2 });
      await ctx.db.patch(runB as never, { state: "working", stateChangedAt: sameTs2 });
    });
    const w1 = await runWaitRuns(["--after", `run:${sameTs2 - 10}`]);
    expect(w1.code).toBe(0);
    const seenRunIds = new Set(w1.res.events.map((e) => e.data.runId));
    if (seenRunIds.size < 2) {
      const w2 = await runWaitRuns();
      expect(w2.code).toBe(0);
      for (const ev of w2.res.events) seenRunIds.add(ev.data.runId);
    }
    expect(seenRunIds).toEqual(new Set([runA, runB]));

    // Also verify `--fail-on-exec-error` failing on the second run in a same-ms group:
    // the first run is recorded in seenEventIds, the cursor stays at `ts - 1`, and restart
    // skips the first run and retries ONLY the failed second run!
    const failGroupTs = sameTs2 + 1000;
    await t.run(async (ctx) => {
      await ctx.db.patch(runA as never, { state: "done", stateChangedAt: failGroupTs });
      await ctx.db.patch(runB as never, { state: "done", stateChangedAt: failGroupTs });
    });
    const failState = await makeTempStateFile("runs-fail-second.json");
    const firstHandled: string[] = [];
    const secondRunId = runA > runB ? runA : runB;
    const failSecondCmd = `${JSON.stringify(process.execPath)} -e "const ev = JSON.parse(process.env.UPLINK_EVENT_JSON); const id = ev.data.runId; process.stdout.write(id); if (id === '${secondRunId}') process.exit(3);"`;
    const codeFailSecond = await main(
      [
        "--json",
        "listen",
        "--runs",
        "--after",
        `run:${failGroupTs - 10}`,
        "--state-file",
        failState,
        "--fail-on-exec-error",
        "--exec",
        failSecondCmd,
      ],
      {
        env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key },
        fetch: fetchTo(t),
        watchEvents: hub.watch,
        stdout: (s) => {
          for (const line of s.trim().split("\n").filter(Boolean)) {
            const parsed = JSON.parse(line) as { type: string; exitCode?: number; stdout?: string };
            if (parsed.type === "handled" && parsed.exitCode === 0 && parsed.stdout) {
              firstHandled.push(parsed.stdout);
            }
          }
        },
        stderr: () => {},
      },
    );
    expect(codeFailSecond).not.toBe(0);
    expect(firstHandled).toEqual([runA < runB ? runA : runB]);
    const afterSecondFail = JSON.parse(await readFile(failState, "utf8")) as LocalEventsPersistedState;
    expect(afterSecondFail.cursor).toBe(`run:${failGroupTs - 1}`);
    expect(afterSecondFail.seenEventIds).toHaveLength(1);

    // Restart with succeeding --exec and --once -> skips the already-handled first run and delivers the second!
    let retryOut = "";
    const codeRetry = await main(
      ["--json", "listen", "--runs", "--state-file", failState, "--once", "--exec", okExec],
      {
        env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key },
        fetch: fetchTo(t),
        watchEvents: hub.watch,
        stdout: (s) => {
          retryOut += s;
        },
        stderr: () => {},
      },
    );
    expect(codeRetry).toBe(0);
    const retried = retryOut
      .trim()
      .split("\n")
      .filter(Boolean)
      .map((l) => JSON.parse(l) as { type: string; stdout?: string })
      .filter((l) => l.type === "handled")
      .map((l) => l.stdout!);
    expect(retried).toEqual([runA > runB ? runA : runB]);
  });

  test("binds persisted state scope to the authenticated member and rejects credential switches", async () => {
    const t = newBackend();
    const { teamId, admin, key: keyA, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
    ]);
    const agentBId = await admin.mutation(api.agents.add, {
      teamId,
      name: "Second bot",
      connection: "http",
    });
    const { secret: keyB } = await admin.mutation(api.agents.createKey, {
      teamId,
      agentId: agentBId,
      name: "second",
      scopes: ["room.read", "messages.post"],
    });
    const hubA = createWatchHub(t, keyA);
    const hubB = createWatchHub(t, keyB);
    const stateFile = await makeTempStateFile("member-bound.json");

    // Agent A creates and advances the state file.
    const codeA = await main(
      ["--json", "wait", "--channel", generalId, "--state-file", stateFile, "--timeout", "40ms"],
      {
        env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: keyA },
        fetch: fetchTo(t),
        watchEvents: hubA.watch,
        stdout: () => {},
        stderr: () => {},
      },
    );
    expect(codeA).toBe(0);
    const savedA = JSON.parse(await readFile(stateFile, "utf8")) as LocalEventsPersistedState;
    expect(savedA.scope.memberId).toBeTruthy();

    // Agent B tries to reuse the exact same URL, channel, and --state-file -> rejected!
    let stderrB = "";
    const codeB = await main(
      ["--json", "wait", "--channel", generalId, "--state-file", stateFile, "--timeout", "40ms"],
      {
        env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: keyB },
        fetch: fetchTo(t),
        watchEvents: hubB.watch,
        stdout: () => {},
        stderr: (s) => {
          stderrB += s;
        },
      },
    );
    expect(codeB).not.toBe(0);
    expect(stderrB).toContain("member=");
    expect(stderrB).toContain("Use a separate --state-file");
  });

  test("persists channel resolved from --after-message in scope across wait, tail, and listen", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
    ]);
    const otherId = await admin.mutation(api.channels.create, {
      teamId,
      name: "ops",
    });
    const hub = createWatchHub(t, key);
    const { memberId: agentMemberId } = (await hub.client.call("members.me")) as { memberId: string };

    // Anchor in `otherId` (without passing --channel!).
    const anchorId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: otherId,
      body: "anchor in ops",
    });
    const reply1 = await admin.mutation(api.messages.post, {
      teamId,
      channelId: otherId,
      body: `<@${agentMemberId}> ops reply one`,
    });

    const stateFile = await makeTempStateFile("anchor-scope.json");
    let out1 = "";
    const code1 = await main(
      ["--json", "wait", "--after-message", anchorId, "--state-file", stateFile, "--timeout", "2s"],
      {
        env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key },
        fetch: fetchTo(t),
        watchEvents: hub.watch,
        stdout: (s) => {
          out1 += s;
        },
        stderr: () => {},
      },
    );
    expect(code1).toBe(0);
    expect(JSON.parse(out1).events.map((e: { data: { messageId: string } }) => e.data.messageId)).toEqual([reply1]);

    // Saved scope MUST record the anchor's resolved channel (`otherId`)!
    const saved = JSON.parse(await readFile(stateFile, "utf8")) as LocalEventsPersistedState;
    expect(saved.scope.channelId).toBe(otherId);

    // Resuming WITHOUT --channel MUST reject as scope mismatch (never silently widen to all channels)!
    let errNoChannel = "";
    const codeNoChannel = await main(
      ["--json", "wait", "--state-file", stateFile, "--timeout", "40ms"],
      {
        env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key },
        fetch: fetchTo(t),
        watchEvents: hub.watch,
        stdout: () => {},
        stderr: (s) => {
          errNoChannel += s;
        },
      },
    );
    expect(codeNoChannel).not.toBe(0);
    expect(errNoChannel).toContain(`channel=${otherId}`);
    expect(errNoChannel).toContain("Use a separate --state-file");

    // Post an unrelated mention in `generalId` and a real mention in `otherId` while offline.
    await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: `<@${agentMemberId}> unrelated general ping`,
    });
    const reply2 = await admin.mutation(api.messages.post, {
      teamId,
      channelId: otherId,
      body: `<@${agentMemberId}> ops reply two`,
    });

    // Resuming WITH `--channel <otherId>` accepts the state file and delivers ONLY `reply2`!
    let out2 = "";
    const code2 = await main(
      ["--json", "wait", "--channel", otherId, "--state-file", stateFile, "--timeout", "2s"],
      {
        env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key },
        fetch: fetchTo(t),
        watchEvents: hub.watch,
        stdout: (s) => {
          out2 += s;
        },
        stderr: () => {},
      },
    );
    expect(code2).toBe(0);
    expect(JSON.parse(out2).events.map((e: { data: { messageId: string } }) => e.data.messageId)).toEqual([reply2]);

    // Also verify `listen --after-message --once --state-file` saves `channelId: otherId`.
    const listenState = await makeTempStateFile("listen-anchor-scope.json");
    const okExec = `${JSON.stringify(process.execPath)} -e "process.exit(0)"`;
    const codeListen = await main(
      [
        "--json",
        "listen",
        "--after-message",
        anchorId,
        "--state-file",
        listenState,
        "--once",
        "--exec",
        okExec,
      ],
      {
        env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key },
        fetch: fetchTo(t),
        watchEvents: hub.watch,
        stdout: () => {},
        stderr: () => {},
      },
    );
    expect(codeListen).toBe(0);
    const savedListen = JSON.parse(await readFile(listenState, "utf8")) as LocalEventsPersistedState;
    expect(savedListen.scope.channelId).toBe(otherId);

    // Also verify `tail --after-message --state-file` saves `channelId: otherId`.
    const tailState = await makeTempStateFile("tail-anchor-scope.json");
    const tailAc = new AbortController();
    let tailOut = "";
    const codeTail = await main(
      ["--json", "tail", "--after-message", anchorId, "--state-file", tailState],
      {
        env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key },
        fetch: fetchTo(t),
        watchEvents: hub.watch,
        signal: tailAc.signal,
        stdout: (s) => {
          tailOut += s;
          if (tailOut.includes(reply1)) {
            setTimeout(() => tailAc.abort(), 20);
          }
        },
        stderr: () => {},
      },
    );
    expect(codeTail).toBe(0);
    const savedTail = JSON.parse(await readFile(tailState, "utf8")) as LocalEventsPersistedState;
    expect(savedTail.scope.channelId).toBe(otherId);
  });

  test("recordLocalSeenEventId prunes live in-memory seenSet to bounded capacity", () => {
    const seen = new Set<string>();
    for (let i = 1; i <= 50; i++) {
      recordLocalSeenEventId(seen, `evt_${i}`, 20);
    }
    expect(seen.size).toBe(20);
    expect(Array.from(seen)[0]).toBe("evt_31");
    expect(Array.from(seen)[19]).toBe("evt_50");
    // Re-inserting an existing entry moves it to newest without growing size
    recordLocalSeenEventId(seen, "evt_31", 20);
    expect(seen.size).toBe(20);
    expect(Array.from(seen)[19]).toBe("evt_31");
  });

  test("uplink wait --state-file enforces --timeout deadline during pre-stream setup requests", async () => {
    const stateFile = await makeTempStateFile("wait-setup-timeout.json");
    let aborted = false;
    const stalledFetch: typeof fetch = (_input, init) =>
      new Promise((_resolve, reject) => {
        const sig = init?.signal;
        const onAbort = () => {
          aborted = true;
          reject(Object.assign(new Error("aborted"), { name: "AbortError" }));
        };
        if (sig?.aborted) onAbort();
        else sig?.addEventListener("abort", onAbort, { once: true });
      });

    let stderr = "";
    const started = Date.now();
    const code = await main(
      ["wait", "--state-file", stateFile, "--timeout", "60ms"],
      {
        env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: "uk_test" },
        fetch: stalledFetch,
        stdout: () => {},
        stderr: (s) => {
          stderr += s;
        },
      },
    );
    const elapsedMs = Date.now() - started;
    expect(code).not.toBe(0);
    expect(aborted).toBe(true);
    expect(stderr).toContain("Timed out after 60ms");
    expect(elapsedMs).toBeLessThan(1_500);
  });
});
