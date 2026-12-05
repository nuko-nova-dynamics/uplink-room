import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { api } from "@uplink-room/backend/api";
import { afterEach, describe, expect, test } from "vitest";
import { main } from "../src/cli.ts";
import { RoomClient } from "../src/client.ts";
import {
  buildLocalEventsScope,
  loadLocalEventsState,
  LocalEventsStateStore,
  shouldAdvanceLocalCursor,
  type LocalEventsPersistedState,
} from "../src/localEventsState.ts";
import type { RoomWatchFn } from "../src/mcpEvents.ts";
import { fetchTo, newBackend, newTeamWithAgent, SITE_URL } from "./support.ts";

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
      channelId: "ch_1",
      filter: { from: "@Alice", reasons: ["reply", "mention"], text: "Deploy" },
    });
    const s2 = buildLocalEventsScope({
      url: "https://example.convex.site",
      name: "room.message.addressed",
      channelId: "ch_1",
      filter: { from: "<@alice>", reasons: ["mention", "reply"], text: "deploy" },
    });
    expect(s1).toEqual(s2);

    const r1 = buildLocalEventsScope({
      url: SITE_URL,
      name: "room.run.changed",
      runIds: ["r2", "r1", "r2"],
    });
    const r2 = buildLocalEventsScope({
      url: SITE_URL,
      name: "room.run.changed",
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
});
