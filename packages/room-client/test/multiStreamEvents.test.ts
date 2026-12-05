import { InMemoryTransport } from "@modelcontextprotocol/server";
import { api } from "@uplink-room/backend/api";
import { describe, expect, test } from "vitest";
import { main } from "../src/cli.ts";
import { RoomClient } from "../src/client.ts";
import { serveRoomMcp } from "../src/mcp.ts";
import { openMcpEventStreams } from "../src/mcpEventClient.ts";
import type { EventOccurrence, RoomWatchFn } from "../src/mcpEvents.ts";
import {
  parseEventStreamName,
  parseMultiStreamAfter,
  tailAnyRoomEvents,
  waitForAnyRoomEvent,
} from "../src/multiStreamEvents.ts";
import { fetchTo, linkMachine, newBackend, newTeamWithAgent, SITE_URL } from "./support.ts";

function createWatchHub(t: ReturnType<typeof newBackend>, key: string) {
  const client = new RoomClient({ url: SITE_URL, key, fetch: fetchTo(t) });
  const subs = new Set<{ fn: string; args: Record<string, unknown>; onUpdate: (v: unknown) => void }>();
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
      const v = await client.call(entry.fn, entry.args);
      if (subs.has(entry)) entry.onUpdate(v);
    }
  };
  return { client, watch, notify };
}

describe("multi-stream fan-in (--event messages,runs,tasks,pair)", () => {
  test("parses stream aliases and routes prefixed --after cursors safely", () => {
    expect(parseEventStreamName("messages")).toBe("room.message.addressed");
    expect(parseEventStreamName("ROOM.MESSAGE.ADDRESSED")).toBe("room.message.addressed");
    expect(parseEventStreamName("runs")).toBe("room.run.changed");
    expect(parseEventStreamName("tasks")).toBe("room.task.changed");
    expect(parseEventStreamName("pair")).toBe("room.pair.message");
    expect(parseEventStreamName("unknown")).toBeNull();

    // Single stream accepts bare integers & prefixed cursors
    expect(parseMultiStreamAfter(["42"], ["room.message.addressed"])).toEqual({
      "room.message.addressed": "addr:42",
    });
    expect(parseMultiStreamAfter(["run:1234"], ["room.run.changed"])).toEqual({
      "room.run.changed": "run:1234",
    });

    // Multi-stream routes prefixed cursors (repeatable or CSV)
    expect(
      parseMultiStreamAfter(["addr:7", "run:9000,pair:3"], [
        "room.message.addressed",
        "room.run.changed",
        "room.pair.message",
      ]),
    ).toEqual({
      "room.message.addressed": "addr:7",
      "room.run.changed": "run:9000",
      "room.pair.message": "pair:3",
    });

    // Multi-stream rejects bare integers, task cursors, duplicates, and unselected prefixes
    expect(() => parseMultiStreamAfter(["42"], ["room.message.addressed", "room.run.changed"])).toThrow(
      /prefix each --after cursor/,
    );
    expect(() =>
      parseMultiStreamAfter(["task:1"], ["room.message.addressed", "room.task.changed"]),
    ).toThrow(/not supported for room\.task\.changed/);
    expect(() =>
      parseMultiStreamAfter(["pair:5"], ["room.message.addressed", "room.run.changed"]),
    ).toThrow(/not in the selected streams/);
    expect(() =>
      parseMultiStreamAfter(["addr:1", "addr:2"], ["room.message.addressed", "room.run.changed"]),
    ).toThrow(/Duplicate --after cursor/);
  });

  test("uplink wait --event messages,runs wakes on whichever stream fires first and returns per-stream cursors", async () => {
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
      title: "Build Job",
    })) as { runId: string };

    // Turn 1: start multiplexed wait for messages OR runs; trigger a RUN change while no messages arrive!
    let out1 = "";
    const wait1Promise = main(
      ["--json", "wait", "--event", "messages,runs", "--channel", generalId, "--timeout", "5s"],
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

    await new Promise((r) => setTimeout(r, 60));
    const tsDone = Date.now() + 20_000;
    await t.run(async (ctx) => {
      await ctx.db.patch(runId as never, { state: "done", stateChangedAt: tsDone });
    });
    await hub.notify();

    expect(await wait1Promise).toBe(0);
    const res1 = JSON.parse(out1) as {
      stopped: string;
      events: EventOccurrence[];
      cursors: Record<string, string>;
    };
    expect(res1.stopped).toBe("events");
    expect(res1.events.map((e) => e.name)).toEqual(["room.run.changed"]);
    expect(res1.events[0]!.data.runId).toBe(runId);
    expect(res1.cursors["room.run.changed"]).toBe(`run:${tsDone}`);
    expect(res1.cursors["room.message.addressed"]).toBe("addr:0");

    // Post an addressed message while offline between turns!
    const msgId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: `<@${agentMemberId}> build finished, proceed to deploy`,
    });

    // Turn 2: pass BOTH cursors from Turn 1 -> skips the already-seen run and wakes immediately on the message!
    let out2 = "";
    const code2 = await main(
      [
        "--json",
        "wait",
        "--event",
        "messages,runs",
        "--channel",
        generalId,
        "--after",
        res1.cursors["room.message.addressed"]!,
        "--after",
        res1.cursors["room.run.changed"]!,
        "--timeout",
        "3s",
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
    const res2 = JSON.parse(out2) as {
      stopped: string;
      events: EventOccurrence[];
      cursors: Record<string, string>;
    };
    expect(res2.stopped).toBe("events");
    expect(res2.events.map((e) => e.name)).toEqual(["room.message.addressed"]);
    expect(res2.events[0]!.data.messageId).toBe(msgId);
    expect(res2.cursors["room.message.addressed"]).not.toBe("addr:0");
  });

  test("uplink wait --event messages,tasks --after-message <id> --ready wakes when a prerequisite closes", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
      "work.manage",
      "runs.start",
      "terminals.drive",
    ]);
    const { machineId } = await linkMachine(t, admin, teamId);
    const hub = createWatchHub(t, key);

    const anchorId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: "Waiting for either reply or ready task",
    });
    const prereqId = await admin.mutation(api.tasks.create, { teamId, title: "Prereq task" });
    const depId = await admin.mutation(api.tasks.create, {
      teamId,
      title: "Dependent task",
      needs: [prereqId],
    });
    const { runId } = await admin.mutation(api.runs.start, {
      teamId,
      taskId: prereqId,
      machineId: machineId as never,
      harness: "shell",
    });

    let out = "";
    const waitPromise = main(
      [
        "--json",
        "wait",
        "--event",
        "messages,tasks",
        "--after-message",
        anchorId,
        "--ready",
        "--timeout",
        "5s",
      ],
      {
        env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key },
        fetch: fetchTo(t),
        watchEvents: hub.watch,
        stdout: (s) => {
          out += s;
        },
        stderr: () => {},
      },
    );

    await new Promise((r) => setTimeout(r, 80));
    await admin.mutation(api.tasks.keepRun, { teamId, taskId: prereqId, runId });
    await hub.notify();

    expect(await waitPromise).toBe(0);
    const res = JSON.parse(out) as { stopped: string; events: EventOccurrence[] };
    expect(res.stopped).toBe("events");
    expect(res.events).toEqual([
      expect.objectContaining({
        name: "room.task.changed",
        data: expect.objectContaining({ taskId: depId, change: "ready", ready: true }),
      }),
    ]);
  });

  test("uplink listen --event messages,runs --max-events 2 dispatches both streams sequentially to --exec", async () => {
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
      title: "Worker Run",
    })) as { runId: string };

    const execCmd = `${JSON.stringify(process.execPath)} -e "process.stdout.write(process.env.UPLINK_EVENT_NAME + ':' + (process.env.UPLINK_MESSAGE_ID || process.env.UPLINK_RUN_ID))"`;
    let out = "";
    const listenPromise = main(
      [
        "--json",
        "listen",
        "--event",
        "messages",
        "--event",
        "runs",
        "--channel",
        generalId,
        "--max-events",
        "2",
        "--exec",
        execCmd,
      ],
      {
        env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key },
        fetch: fetchTo(t),
        watchEvents: hub.watch,
        stdout: (s) => {
          out += s;
        },
        stderr: () => {},
      },
    );

    await new Promise((r) => setTimeout(r, 80));
    const msgId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: `<@${agentMemberId}> ping during listen`,
    });
    await hub.notify();
    await new Promise((r) => setTimeout(r, 60));
    await t.run(async (ctx) => {
      await ctx.db.patch(runId as never, { state: "done", stateChangedAt: Date.now() + 30_000 });
    });
    await hub.notify();

    expect(await listenPromise).toBe(0);
    const lines = out
      .trim()
      .split("\n")
      .map((l) => JSON.parse(l) as { type: string; name?: string; stdout?: string });
    const activeNames = new Set(lines.filter((l) => l.type === "active").map((l) => l.name));
    expect(activeNames).toEqual(new Set(["room.message.addressed", "room.run.changed"]));
    const handled = lines.filter((l) => l.type === "handled").map((l) => l.stdout);
    expect(new Set(handled)).toEqual(
      new Set([`room.message.addressed:${msgId}`, `room.run.changed:${runId}`]),
    );
  });

  test("openMcpEventStreams multiplexes messages and runs over one SEP-3415 MCP transport", async () => {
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
      title: "MCP Multiplex Run",
    })) as { runId: string };

    const [clientTransport, serverTransport] = InMemoryTransport.createLinkedPair();
    const serverHandle = serveRoomMcp(hub.client, {
      transport: serverTransport,
      watch: hub.watch,
      minHeartbeatMs: 200,
    });

    const activeStreams = new Set<string>();
    const received: EventOccurrence[] = [];
    const ac = new AbortController();

    const streamPromise = openMcpEventStreams({
      transport: clientTransport,
      streams: [
        { name: "room.message.addressed", arguments: { channelId: generalId } },
        { name: "room.run.changed", arguments: {} },
      ],
      signal: ac.signal,
      onActive: ({ name }) => {
        activeStreams.add(name);
      },
      onEvent: (ev) => {
        received.push(ev);
        if (received.length >= 2) ac.abort();
      },
    });

    // Wait for both multiplexed subscriptions to report active
    const deadline = Date.now() + 4000;
    while (activeStreams.size < 2 && Date.now() < deadline) {
      await new Promise((r) => setTimeout(r, 15));
    }
    expect(activeStreams).toEqual(new Set(["room.message.addressed", "room.run.changed"]));

    const msgId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: `<@${agentMemberId}> hello multiplexed mcp`,
    });
    await hub.notify();
    await t.run(async (ctx) => {
      await ctx.db.patch(runId as never, { state: "done", stateChangedAt: Date.now() + 40_000 });
    });
    await hub.notify();

    const result = await streamPromise;
    await serverHandle.close();
    expect(new Set(received.map((e) => e.name))).toEqual(
      new Set(["room.message.addressed", "room.run.changed"]),
    );
    expect(received.find((e) => e.name === "room.message.addressed")?.data.messageId).toBe(msgId);
    expect(received.find((e) => e.name === "room.run.changed")?.data.runId).toBe(runId);
    expect(result.cursors["room.message.addressed"]).toBeTruthy();
    expect(result.cursors["room.run.changed"]).toBeTruthy();
  });

  test("aborts sibling streams immediately when one stream fails and rejects invalid CLI flag combinations", async () => {
    const t = newBackend();
    const { key } = await newTeamWithAgent(t, ["room.read", "messages.post"]);
    const hub = createWatchHub(t, key);

    // Invalid pairId fails immediately without waiting for the 5s timeout on messages!
    const started = Date.now();
    await expect(
      waitForAnyRoomEvent(
        hub.client,
        [
          { name: "room.message.addressed" },
          { name: "room.pair.message", pairId: "nonexistent_pair" },
        ],
        { timeoutMs: 5_000, watch: hub.watch },
      ),
    ).rejects.toThrow();
    expect(Date.now() - started).toBeLessThan(2_000);

    // CLI usage validation rejects invalid multi-stream combinations before any network call
    let fetched = false;
    const noNet: typeof fetch = async () => {
      fetched = true;
      return new Response("unexpected", { status: 500 });
    };
    const badCombos: Array<{ args: string[]; expected: string }> = [
      { args: ["wait", "--event", "bogus"], expected: 'Unknown --event "bogus"' },
      { args: ["wait", "--event", "messages,runs", "--runs"], expected: "without --runs or --tasks" },
      { args: ["wait", "--event", "runs,tasks", "--channel", "c1"], expected: "--channel requires messages" },
      { args: ["wait", "--event", "messages,runs", "--ready"], expected: "--ready require tasks" },
      { args: ["wait", "--event", "messages,pair"], expected: "--event pair requires --pair" },
      { args: ["wait", "--event", "messages,runs", "--after", "42"], expected: "prefix each --after cursor" },
      { args: ["wait", "--event", "messages,tasks", "--state-file", "/tmp/x.json"], expected: "room.task.changed" },
      { args: ["wait", "--event", "messages,runs", "--state-file", "   "], expected: "non-empty file path" },
      { args: ["wait", "--event", "runs,tasks", "--thread", "m1"], expected: "requires messages in --event" },
    ];
    for (const { args, expected } of badCombos) {
      let stderr = "";
      const code = await main(args, {
        env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: "uk_test" },
        fetch: noNet,
        stdout: () => {},
        stderr: (s) => {
          stderr += s;
        },
      });
      expect(code, `expected failure for ${args.join(" ")}`).not.toBe(0);
      expect(stderr, `expected "${expected}" for ${args.join(" ")}`).toContain(expected);
    }
    expect(fetched).toBe(false);
  });

  test("aborts stalled sibling baseline and replay HTTP requests on winning event, timeout, and cancellation", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
      "runs.start",
      "terminals.drive",
    ]);
    const baseFetch = fetchTo(t);
    const { memberId: agentMemberId } = (await new RoomClient({
      url: SITE_URL,
      key,
      fetch: baseFetch,
    }).call("members.me")) as { memberId: string };

    let stalledRunsAborted = 0;
    const stallRunsFetch: typeof fetch = async (input, init) => {
      const bodyStr = typeof init?.body === "string" ? init.body : "";
      if (bodyStr.includes('"fn":"runs.changes"')) {
        return await new Promise<Response>((_resolve, reject) => {
          const onAbort = () => {
            stalledRunsAborted += 1;
            reject(init?.signal?.reason ?? new DOMException("Aborted", "AbortError"));
          };
          if (init?.signal?.aborted) {
            onAbort();
            return;
          }
          init?.signal?.addEventListener("abort", onAbort, { once: true });
        });
      }
      return await baseFetch(input, init);
    };

    const client = new RoomClient({ url: SITE_URL, key, fetch: stallRunsFetch });
    const subs = new Set<{ fn: string; args: Record<string, unknown>; onUpdate: (v: unknown) => void }>();
    const watch: RoomWatchFn = (fn, args, onUpdate) => {
      const entry = { fn, args, onUpdate };
      subs.add(entry);
      void new RoomClient({ url: SITE_URL, key, fetch: baseFetch }).call(fn, args).then((v) => {
        if (subs.has(entry)) onUpdate(v);
      });
      return () => {
        subs.delete(entry);
      };
    };
    const notify = async () => {
      const reader = new RoomClient({ url: SITE_URL, key, fetch: baseFetch });
      for (const entry of Array.from(subs)) {
        const v = await reader.call(entry.fn, entry.args);
        if (subs.has(entry)) entry.onUpdate(v);
      }
    };

    // Case 1: Winning message arrives while sibling `runs.changes` baseline hangs -> returns immediately!
    const started1 = Date.now();
    const wait1Promise = waitForAnyRoomEvent(
      client,
      [
        { name: "room.message.addressed", channelId: generalId },
        { name: "room.run.changed" },
      ],
      { timeoutMs: 5_000, watch },
    );
    await new Promise((r) => setTimeout(r, 60));
    const msgId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: `<@${agentMemberId}> wake despite stalled runs baseline`,
    });
    await notify();

    const res1 = await wait1Promise;
    expect(Date.now() - started1).toBeLessThan(2_000);
    expect(res1.stopped).toBe("events");
    expect(res1.events.map((e) => e.data.messageId)).toEqual([msgId]);
    expect(res1.cursors["room.message.addressed"]).toBeTruthy();
    expect(res1.cursors["room.run.changed"]).toBeUndefined();
    expect(stalledRunsAborted).toBe(1);
    expect(subs.size).toBe(0);

    // Case 2: Timeout deadline fires while `runs.changes` baseline hangs -> returns timeout promptly!
    const started2 = Date.now();
    const res2 = await waitForAnyRoomEvent(
      client,
      [
        { name: "room.message.addressed", channelId: generalId },
        { name: "room.run.changed" },
      ],
      { timeoutMs: 120, watch },
    );
    expect(Date.now() - started2).toBeLessThan(2_000);
    expect(res2.stopped).toBe("timeout");
    expect(res2.events).toEqual([]);
    expect(stalledRunsAborted).toBe(2);
    expect(subs.size).toBe(0);

    // Case 3: External cancel during stalled replay (`--after run:12345`) aborts promptly and preserves cursor!
    const cancelAc = new AbortController();
    setTimeout(() => cancelAc.abort(), 80);
    const started3 = Date.now();
    const res3 = await waitForAnyRoomEvent(
      client,
      [
        { name: "room.message.addressed", channelId: generalId },
        { name: "room.run.changed", after: "run:12345" },
      ],
      { timeoutMs: 5_000, signal: cancelAc.signal, watch },
    );
    expect(Date.now() - started3).toBeLessThan(2_000);
    expect(res3.stopped).toBe("cancelled");
    expect(res3.cursors["room.run.changed"]).toBe("run:12345");
    expect(stalledRunsAborted).toBe(3);
    expect(subs.size).toBe(0);

    // Case 4: `tailAnyRoomEvents` external cancel aborts stalled sibling baseline cleanly!
    const tailAc = new AbortController();
    setTimeout(() => tailAc.abort(), 80);
    const started4 = Date.now();
    const tailRes = await tailAnyRoomEvents(
      client,
      [
        { name: "room.message.addressed", channelId: generalId },
        { name: "room.run.changed", after: "run:99999" },
      ],
      { onEvent: () => {} },
      { signal: tailAc.signal, watch },
    );
    expect(Date.now() - started4).toBeLessThan(2_000);
    expect(tailRes.cursors["room.run.changed"]).toBe("run:99999");
    expect(stalledRunsAborted).toBe(4);
    expect(subs.size).toBe(0);
  });
});
