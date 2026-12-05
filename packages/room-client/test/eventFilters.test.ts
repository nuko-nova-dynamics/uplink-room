import { api } from "@uplink-room/backend/api";
import { describe, expect, test } from "vitest";
import { main } from "../src/cli.ts";
import { RoomApiError, RoomClient } from "../src/client.ts";
import {
  matchesEventFilter,
  resolveThreadFilter,
  tailRoomEvents,
  waitForRoomEvents,
  type EventOccurrence,
} from "../src/mcpEvents.ts";
import { fetchTo, newBackend, newTeamWithAgent, SITE_URL } from "./support.ts";

function createLiveWatchHub(t: ReturnType<typeof newBackend>, key: string) {
  const client = new RoomClient({ url: SITE_URL, key, fetch: fetchTo(t) });
  type Sub = {
    fn: string;
    args: Record<string, unknown>;
    onUpdate: (result: unknown) => void;
    onError?: (error: RoomApiError) => void;
    active: boolean;
  };
  const subs = new Set<Sub>();
  const watch = (
    fn: string,
    args: Record<string, unknown>,
    onUpdate: (result: unknown) => void,
    onError?: (error: RoomApiError) => void,
  ): (() => void) => {
    const sub: Sub = { fn, args, onUpdate, onError, active: true };
    subs.add(sub);
    void client
      .call(fn, args)
      .then((res) => {
        if (sub.active) sub.onUpdate(res);
      })
      .catch((err: unknown) => {
        if (!sub.active) return;
        const apiErr = err instanceof RoomApiError ? err : new RoomApiError("watch_failed", String(err), 0);
        sub.onError?.(apiErr);
      });
    return () => {
      sub.active = false;
      subs.delete(sub);
    };
  };
  const notify = async () => {
    for (const sub of Array.from(subs)) {
      if (!sub.active) continue;
      const res = await client.call(sub.fn, sub.args);
      if (sub.active) sub.onUpdate(res);
    }
  };
  return { client, watch, notify };
}

describe("composable event filters (matchesEventFilter unit coverage)", () => {
  const addressedEv: EventOccurrence = {
    eventId: "evt_1",
    name: "room.message.addressed",
    timestamp: "2026-12-05T12:00:00.000Z",
    cursor: "addr:10",
    data: {
      messageId: "msg_reply_2",
      channelId: "ch_1",
      channel: { kind: "public", label: "#general" },
      author: { memberId: "m_alice_99", name: "Alice" },
      asRun: { runId: "run_42", label: "Claude Code (Alice)" },
      reason: "reply",
      preview: "Shipped PR #34 with filters!",
      replyTo: "msg_root_1",
      at: 1700000000000,
      seq: 10,
    },
  };

  test("matches threadId, exact actor (with @ and <@...> unwrapping), substring text, and reasons", () => {
    expect(matchesEventFilter(addressedEv, { threadId: "msg_root_1" })).toBe(true);
    expect(matchesEventFilter(addressedEv, { threadId: "msg_reply_2" })).toBe(true);
    expect(matchesEventFilter(addressedEv, { threadId: "msg_other" })).toBe(false);

    expect(matchesEventFilter(addressedEv, { from: "alice" })).toBe(true);
    expect(matchesEventFilter(addressedEv, { from: "@Alice" })).toBe(true);
    expect(matchesEventFilter(addressedEv, { from: "m_alice_99" })).toBe(true);
    expect(matchesEventFilter(addressedEv, { from: "<@m_alice_99>" })).toBe(true);
    expect(matchesEventFilter(addressedEv, { from: "run_42" })).toBe(true);
    expect(matchesEventFilter(addressedEv, { from: "Claude Code (Alice)" })).toBe(true);

    // Reject substring false positives on names and opaque IDs
    expect(matchesEventFilter(addressedEv, { from: "ali" })).toBe(false);
    expect(matchesEventFilter(addressedEv, { from: "alice_9" })).toBe(false);
    expect(matchesEventFilter(addressedEv, { from: "42" })).toBe(false);

    expect(matchesEventFilter(addressedEv, { text: "pr #34" })).toBe(true);
    expect(matchesEventFilter(addressedEv, { text: "unrelated" })).toBe(false);

    expect(matchesEventFilter(addressedEv, { reasons: ["mention", "reply"] })).toBe(true);
    expect(matchesEventFilter(addressedEv, { reasons: ["mention", "direct"] })).toBe(false);

    // Composable AND semantics
    expect(
      matchesEventFilter(addressedEv, {
        threadId: "msg_root_1",
        from: "@alice",
        text: "filters",
        reasons: ["reply"],
      }),
    ).toBe(true);
    expect(
      matchesEventFilter(addressedEv, {
        threadId: "msg_root_1",
        from: "@alice",
        text: "filters",
        reasons: ["mention"],
      }),
    ).toBe(false);
  });

  test("matches Pair, Task, and Run event actors and text fields cleanly", () => {
    const pairEv: EventOccurrence = {
      eventId: "evt_pair",
      name: "room.pair.message",
      timestamp: "2026-12-05T12:00:00.000Z",
      cursor: "pair:3",
      data: {
        pairId: "p_1",
        messageId: "pm_3",
        seq: 3,
        body: "Deploy complete on staging",
        at: 1700000000000,
        from: { kind: "agent", id: "pa_codex", name: "Codex", person: { id: "pp_1", name: "Julio" } },
      },
    };
    expect(matchesEventFilter(pairEv, { from: "codex", text: "staging" })).toBe(true);
    expect(matchesEventFilter(pairEv, { from: "pa_codex" })).toBe(true);
    // Does not conflate agent message with its accountable person or match partial IDs
    expect(matchesEventFilter(pairEv, { from: "Julio" })).toBe(false);
    expect(matchesEventFilter(pairEv, { from: "cod" })).toBe(false);

    const taskEv: EventOccurrence = {
      eventId: "evt_task",
      name: "room.task.changed",
      timestamp: "2026-12-05T12:00:00.000Z",
      cursor: "task:4",
      data: {
        taskId: "t_1",
        change: "ready",
        title: "Verify live webhook cascade",
        column: "not_started",
        state: "not_started",
        settled: false,
        ready: true,
        private: false,
        createdAt: 1700000000000,
        openNeedIds: [],
        owner: { memberId: "m_julio", name: "Julio" },
      },
    };
    expect(matchesEventFilter(taskEv, { from: "@julio", text: "webhook" })).toBe(true);
    expect(matchesEventFilter(taskEv, { from: "m_julio", text: "ready" })).toBe(true);
    expect(matchesEventFilter(taskEv, { from: "jul" })).toBe(false);

    const runEv: EventOccurrence = {
      eventId: "evt_run",
      name: "room.run.changed",
      timestamp: "2026-12-05T12:00:00.000Z",
      cursor: "run:1700000000000",
      data: {
        runId: "r_shell_7",
        state: "needs_input",
        stateChangedAt: 1700000000000,
        harness: "claude",
        label: "Reviewer",
      },
    };
    expect(matchesEventFilter(runEv, { from: "Reviewer", text: "needs_input" })).toBe(true);
    expect(matchesEventFilter(runEv, { from: "claude" })).toBe(true);
    expect(matchesEventFilter(runEv, { from: "r_shell_7" })).toBe(true);
    expect(matchesEventFilter(runEv, { from: "Review" })).toBe(false);
  });
});

describe("Board-inspired --thread/--re, --from/--by, --text, --reason on wait/tail/listen", () => {
  test("uplink wait --after-message <root> --thread <root> ignores unrelated pings and other threads", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
    ]);
    const hub = createLiveWatchHub(t, key);
    const me = (await hub.client.call("members.me")) as { memberId: string };

    // Two different threads in #general
    const rootA = (await hub.client.call("messages.post", {
      channelId: generalId,
      body: "Thread A: please review API",
    })) as string;
    const rootB = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: `Thread B unrelated <@${me.memberId}>`,
    });

    // Unrelated top-level ping AND a reply in Thread B arrive BEFORE the Thread A reply
    await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: `Noise in #general <@${me.memberId}>`,
    });
    await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      replyTo: rootB,
      body: `Noise in Thread B <@${me.memberId}>`,
    });
    const threadAReply = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      replyTo: rootA as never,
      body: `LGTM on Thread A <@${me.memberId}>`,
    });

    let stdout = "";
    let stderr = "";
    const code = await main(
      ["--json", "wait", "--after-message", rootA, "--thread", rootA, "--timeout", "2s"],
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
    expect(stderr).toBe("");
    expect(code).toBe(0);
    const parsed = JSON.parse(stdout) as {
      stopped: string;
      events: Array<{ data: { messageId: string; replyTo?: string } }>;
    };
    expect(parsed.stopped).toBe("events");
    expect(parsed.events.map((e) => e.data.messageId)).toEqual([threadAReply]);
    expect(parsed.events[0]!.data.replyTo).toBe(rootA);
  });

  test("--re <replyId> normalizes a reply messageId to its canonical thread root and wakes live on sibling replies", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
    ]);
    const hub = createLiveWatchHub(t, key);
    const me = (await hub.client.call("members.me")) as { memberId: string };

    const rootId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: "Root question",
    });
    const firstReplyId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      replyTo: rootId,
      body: "First reply",
    });

    // Confirm resolveThreadFilter normalizes firstReplyId -> rootId
    const resolved = await resolveThreadFilter(hub.client, { threadId: firstReplyId });
    expect(resolved).toEqual({ rootMessageId: rootId, channelId: generalId });

    let stdout = "";
    let stderr = "";
    const cliPromise = main(
      ["--json", "wait", "--re", firstReplyId, "--timeout", "3s"],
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

    await new Promise((r) => setTimeout(r, 40));
    // Unrelated top-level ping must NOT wake `--re firstReplyId`
    await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: `Top-level distraction <@${me.memberId}>`,
    });
    await hub.notify();
    await new Promise((r) => setTimeout(r, 25));

    // Sibling reply in the same thread MUST wake it
    const siblingReplyId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      replyTo: rootId,
      body: `Sibling answer <@${me.memberId}>`,
    });
    await hub.notify();

    const code = await cliPromise;
    expect(stderr).toBe("");
    expect(code).toBe(0);
    const parsed = JSON.parse(stdout) as {
      stopped: string;
      events: Array<{ data: { messageId: string; replyTo?: string } }>;
    };
    expect(parsed.stopped).toBe("events");
    expect(parsed.events.map((e) => e.data.messageId)).toEqual([siblingReplyId]);
    expect(parsed.events[0]!.data.replyTo).toBe(rootId);
  });

  test("advances cursor across skipped non-matching events on timeout and composes --by, --text, and --reason", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
    ]);
    const hub = createLiveWatchHub(t, key);
    const me = (await hub.client.call("members.me")) as { memberId: string };
    const adminInfo = await admin.query(api.members.me, { teamId });

    // Establish initial baseline before any messages
    const m1 = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: `First ping without keyword <@${me.memberId}>`,
    });
    const m2 = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: `Second ping without keyword <@${me.memberId}>`,
    });
    expect(m1).toBeTruthy();
    expect(m2).toBeTruthy();

    // Waiting with --after addr:0 and --text "approve" MUST skip m1 & m2, time out, and advance cursor to addr:2!
    const timedOut = await waitForRoomEvents(hub.client, {
      after: "addr:0",
      filter: { from: `@${adminInfo.name}`, text: "approve", reasons: ["mention"] },
      timeoutMs: 60,
      watch: hub.watch,
    });
    expect(timedOut.stopped).toBe("timeout");
    expect(timedOut.events).toEqual([]);
    expect(timedOut.cursor).not.toBe("addr:0");

    // Now post a matching message and pass the returned cursor — wakes immediately with ONLY m3!
    const m3 = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: `Please APPROVE release <@${me.memberId}>`,
    });
    let stdout = "";
    const code = await main(
      [
        "--json",
        "wait",
        "--after",
        timedOut.cursor,
        "--by",
        `@${adminInfo.name}`,
        "--text",
        "approve",
        "--reason",
        "mention,direct",
        "--timeout",
        "2s",
      ],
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
    expect(code).toBe(0);
    const parsed = JSON.parse(stdout) as {
      stopped: string;
      events: Array<{ data: { messageId: string; reason: string } }>;
    };
    expect(parsed.stopped).toBe("events");
    expect(parsed.events.map((e) => e.data.messageId)).toEqual([m3]);
    expect(parsed.events[0]!.data.reason).toBe("mention");
  });

  test("tailRoomEvents with --tasks filters live task transitions by --text and --from owner", async () => {
    const t = newBackend();
    const { teamId, admin, key } = await newTeamWithAgent(t, ["room.read"]);
    const hub = createLiveWatchHub(t, key);
    const adminInfo = await admin.query(api.members.me, { teamId });

    const ac = new AbortController();
    const matched: EventOccurrence[] = [];
    const tailPromise = tailRoomEvents(
      hub.client,
      {
        name: "room.task.changed",
        filter: { from: adminInfo.name, text: "deploy" },
        signal: ac.signal,
        watch: hub.watch,
      },
      (ev) => {
        matched.push(ev);
        if (matched.length >= 1) ac.abort();
      },
    );

    await new Promise((r) => setTimeout(r, 40));
    // Non-matching task title
    await admin.mutation(api.tasks.create, {
      teamId,
      title: "Write docs",
    });
    await hub.notify();
    // Matching task title owned by admin
    const deployTaskId = await admin.mutation(api.tasks.create, {
      teamId,
      title: "Deploy release candidate",
    });
    await hub.notify();

    await tailPromise;
    expect(matched).toHaveLength(1);
    expect(matched[0]!.data.taskId).toBe(deployTaskId);
    expect(matched[0]!.data.title).toBe("Deploy release candidate");
  });

  test("uplink listen --thread --text --once ignores non-matching alerts and runs --exec only on the matching reply", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
    ]);
    const hub = createLiveWatchHub(t, key);
    const me = (await hub.client.call("members.me")) as { memberId: string };

    const rootId = (await hub.client.call("messages.post", {
      channelId: generalId,
      body: "Waiting for deploy go-ahead",
    })) as string;

    // 1) Unrelated message with keyword (wrong thread)
    await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: `ship it elsewhere <@${me.memberId}>`,
    });
    // 2) Reply in thread without keyword
    await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      replyTo: rootId as never,
      body: `Hold on <@${me.memberId}>`,
    });
    // 3) Reply in thread WITH keyword
    const goId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      replyTo: rootId as never,
      body: `Okay, SHIP IT now <@${me.memberId}>`,
    });

    const cmd = `${JSON.stringify(process.execPath)} -e "const ev = JSON.parse(process.env.UPLINK_EVENT_JSON); process.stdout.write(ev.data.messageId)"`;
    let stdout = "";
    let stderr = "";
    const code = await main(
      [
        "--json",
        "listen",
        "--after-message",
        rootId,
        "--thread",
        rootId,
        "--text",
        "ship it",
        "--once",
        "--exec",
        cmd,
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
    expect(stderr).toBe("");
    expect(code).toBe(0);
    const lines = stdout
      .trim()
      .split("\n")
      .map((l) => JSON.parse(l) as Record<string, unknown>);
    const handled = lines.filter((l) => l.type === "handled");
    expect(handled).toHaveLength(1);
    expect(handled[0]!.exitCode).toBe(0);
    expect(handled[0]!.stdout).toBe(goId);
  });

  test("rejects with a timeout error instead of a fabricated cursor when --thread resolution times out", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, ["room.read"]);
    const rootId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: "Slow thread root",
    });

    const slowFetch: typeof fetch = async (input, init) => {
      await new Promise<void>((resolve, reject) => {
        const timer = setTimeout(resolve, 250);
        init?.signal?.addEventListener(
          "abort",
          () => {
            clearTimeout(timer);
            reject(init.signal?.reason ?? new DOMException("Aborted", "AbortError"));
          },
          { once: true },
        );
      });
      return fetchTo(t)(input, init);
    };
    const slowClient = new RoomClient({ url: SITE_URL, key, fetch: slowFetch });

    await expect(
      waitForRoomEvents(slowClient, {
        filter: { threadId: rootId },
        timeoutMs: 25,
      }),
    ).rejects.toMatchObject({
      code: "timeout",
      status: 408,
    });
  });

  test("rejects invalid flag combinations, unknown reasons, channel mismatches, and invisible thread targets", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, ["room.read"]);
    const otherId = await admin.mutation(api.channels.create, { teamId, name: "other" });
    const secretId = await admin.mutation(api.channels.createPrivate, { teamId, name: "secret" });
    const generalMsgId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: "General root",
    });
    const otherMsgId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: otherId,
      body: "Other root",
    });
    const secretMsgId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: secretId,
      body: "Secret root",
    });

    const runErr = async (argv: string[]) => {
      let stderr = "";
      const code = await main(argv, {
        env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: key },
        fetch: fetchTo(t),
        stdout: () => {},
        stderr: (s) => {
          stderr += s;
        },
      });
      return { code, stderr };
    };

    expect(await runErr(["wait", "--thread", generalMsgId, "--re", generalMsgId])).toMatchObject({
      code: 1,
      stderr: expect.stringContaining("Pass either --thread or --re"),
    });
    expect(await runErr(["wait", "--from", "alice", "--by", "alice"])).toMatchObject({
      code: 1,
      stderr: expect.stringContaining("Pass either --from or --by"),
    });
    expect(await runErr(["wait", "--tasks", "--thread", generalMsgId])).toMatchObject({
      code: 1,
      stderr: expect.stringContaining("only supported for room.message.addressed"),
    });
    expect(await runErr(["tail", "--runs", "--reason", "mention"])).toMatchObject({
      code: 1,
      stderr: expect.stringContaining("only supported for room.message.addressed"),
    });
    expect(await runErr(["wait", "--pair", "p_1", "--reason", "direct"])).toMatchObject({
      code: 1,
      stderr: expect.stringContaining("only supported for room.message.addressed"),
    });
    expect(await runErr(["wait", "--reason", "bogus"])).toMatchObject({
      code: 1,
      stderr: expect.stringContaining('Unknown --reason "bogus"'),
    });
    expect(await runErr(["wait", "--reason", "mention,"])).toMatchObject({
      code: 1,
      stderr: expect.stringContaining('Unknown --reason ""'),
    });
    expect(await runErr(["wait", "--from", "@@"])).toMatchObject({
      code: 1,
      stderr: expect.stringContaining("from (--from / --by) must be non-empty"),
    });
    expect(await runErr(["wait", "--text", ""])).toMatchObject({
      code: 1,
      stderr: expect.stringContaining("text (--text) must be non-empty"),
    });
    expect(await runErr(["wait", "--channel", otherId, "--thread", generalMsgId])).toMatchObject({
      code: 1,
      stderr: expect.stringContaining("does not match --channel"),
    });
    expect(
      await runErr(["wait", "--after-message", otherMsgId, "--thread", generalMsgId]),
    ).toMatchObject({
      code: 1,
      stderr: expect.stringContaining("does not match --after-message"),
    });
    expect(await runErr(["wait", "--thread", secretMsgId])).toMatchObject({
      code: 1,
      stderr: expect.stringContaining("not found or is not visible"),
    });
  });
});
