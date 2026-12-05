import { api } from "@uplink-room/backend/api";
import { describe, expect, test } from "vitest";
import { main } from "../src/cli.ts";
import { RoomApiError, RoomClient } from "../src/client.ts";
import { resolveAfterMessageAnchor, tailRoomEvents, waitForRoomEvents } from "../src/mcpEvents.ts";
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

describe("Board-inspired --after-message anchoring on wait/tail/listen", () => {
  test("catches replies posted right after the agent's own message before uplink wait starts, scoped to its channel", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
    ]);
    const otherId = await admin.mutation(api.channels.create, { teamId, name: "other" });
    const hub = createLiveWatchHub(t, key);
    const me = (await hub.client.call("members.me")) as { memberId: string };

    // Earlier addressed message in #general before our anchor (MUST NOT be re-delivered!)
    await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: `Old ping <@${me.memberId}>`,
    });

    // Agent posts anchor message in #general (no self-alert for the agent)
    const anchorId = (await hub.client.call("messages.post", {
      channelId: generalId,
      body: "Please review PR #15",
    })) as string;

    // Fast reply in #general + unrelated ping in #other BOTH arrive BEFORE `uplink wait` starts!
    await admin.mutation(api.messages.post, {
      teamId,
      channelId: otherId,
      body: `Unrelated ping in other channel <@${me.memberId}>`,
    });
    const replyId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      replyTo: anchorId as never,
      body: `Looks great <@${me.memberId}>`,
    });

    let stdout = "";
    let stderr = "";
    const code = await main(
      ["--json", "wait", "--after-message", anchorId, "--timeout", "2s"],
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
      events: Array<{ data: { messageId: string; channelId: string; preview: string } }>;
    };
    expect(parsed.stopped).toBe("events");
    expect(parsed.events.map((e) => e.data.messageId)).toEqual([replyId]);
    expect(parsed.events[0]!.data.channelId).toBe(generalId);
    expect(parsed.events[0]!.data.preview).toContain("Looks great");
  });

  test("never re-delivers the anchor when the anchor itself was addressed to the caller, and wakes live on the next reply", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
    ]);
    const hub = createLiveWatchHub(t, key);
    const me = (await hub.client.call("members.me")) as { memberId: string };

    // Admin mentions the agent -> anchor itself IS in messages.addressed!
    const anchorId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: `Initial task for <@${me.memberId}>`,
    });

    // Start waiting live before any follow-up exists
    const waitPromise = waitForRoomEvents(hub.client, {
      afterMessageId: anchorId,
      timeoutMs: 3_000,
      watch: hub.watch,
    });

    // Give the live watch a beat to register, then post the follow-up reply
    await new Promise((r) => setTimeout(r, 40));
    const followUpId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      replyTo: anchorId,
      body: `Follow-up context for <@${me.memberId}>`,
    });
    await hub.notify();

    const res = await waitPromise;
    expect(res.stopped).toBe("events");
    expect(res.events.map((e) => e.data.messageId)).toEqual([followUpId]);
  });

  test("disambiguates same-millisecond pre-anchor and post-anchor alerts using channel message seq", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
    ]);
    const hub = createLiveWatchHub(t, key);
    const me = (await hub.client.call("members.me")) as { memberId: string };

    const mBefore = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: `Same-ms BEFORE anchor <@${me.memberId}>`,
    });
    const anchorId = (await hub.client.call("messages.post", {
      channelId: generalId,
      body: "Agent anchor message",
    })) as string;
    const mAfter = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      replyTo: anchorId as never,
      body: `Same-ms AFTER anchor <@${me.memberId}>`,
    });

    // Force identical timestamps across anchor and both alerts so only channel seq can separate them.
    const anchorDoc = await t.run(async (ctx) => ctx.db.get(anchorId as never));
    const sameMs = (anchorDoc as { _creationTime: number })._creationTime;
    await t.run(async (ctx) => {
      const alerts = await ctx.db.query("messageAlerts").collect();
      for (const alert of alerts) {
        if (alert.messageId === mBefore || alert.messageId === mAfter) {
          await ctx.db.patch(alert._id, { at: sameMs });
        }
      }
    });

    const resolved = await resolveAfterMessageAnchor(hub.client, { messageId: anchorId });
    expect(resolved.channelId).toBe(generalId);

    const res = await waitForRoomEvents(hub.client, {
      channelId: resolved.channelId,
      after: resolved.cursor,
      timeoutMs: 2_000,
      watch: hub.watch,
    });
    expect(res.events.map((e) => e.data.messageId)).toEqual([mAfter]);
  });

  test("brackets and finds the exact post-anchor alert when >50 newer alerts (with deletions) exist", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
    ]);
    const otherId = await admin.mutation(api.channels.create, { teamId, name: "noise" });
    const hub = createLiveWatchHub(t, key);
    const me = (await hub.client.call("members.me")) as { memberId: string };

    // 5 pre-anchor alerts
    for (let i = 0; i < 5; i++) {
      await admin.mutation(api.messages.post, {
        teamId,
        channelId: generalId,
        body: `Old #${i} <@${me.memberId}>`,
      });
    }

    // Anchor posted by agent
    const anchorId = (await hub.client.call("messages.post", {
      channelId: generalId,
      body: "Anchor before burst",
    })) as string;

    // First post-anchor reply in #general
    const firstReplyId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      replyTo: anchorId as never,
      body: `First reply after anchor <@${me.memberId}>`,
    });

    // 58 newer alerts in #noise (pushing firstReplyId outside the newest-50 window!), with 2 deleted
    const noiseIds: string[] = [];
    for (let i = 0; i < 58; i++) {
      noiseIds.push(
        await admin.mutation(api.messages.post, {
          teamId,
          channelId: otherId,
          body: `Noise #${i} <@${me.memberId}>`,
        }),
      );
    }
    await admin.mutation(api.messages.delete, { teamId, messageId: noiseIds[55] as never });
    await admin.mutation(api.messages.delete, { teamId, messageId: noiseIds[56] as never });

    const res = await waitForRoomEvents(hub.client, {
      afterMessageId: anchorId,
      timeoutMs: 2_000,
      watch: hub.watch,
    });
    expect(res.stopped).toBe("events");
    expect(res.events.map((e) => e.data.messageId)).toEqual([firstReplyId]);
  });

  test("delivers a newer reply with a lower alert seq than a delayed anchor fan-out and never re-delivers the anchor", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
    ]);
    const hub = createLiveWatchHub(t, key);
    const me = (await hub.client.call("members.me")) as { memberId: string };

    // Anchor posted BEFORE reply in channel order (anchor.seq < reply.seq)
    const anchorId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: `Anchor announcement <@${me.memberId}>`,
    });
    const replyId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      replyTo: anchorId,
      body: `Fast reply <@${me.memberId}>`,
    });
    const followUpId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      replyTo: anchorId,
      body: `Second reply <@${me.memberId}>`,
    });

    // Simulate delayed @everyone fan-out: swap alert seqs so replyId arrived at a LOWER alert seq
    // than anchorId (reply=1, anchor=2, followUp=3).
    await t.run(async (ctx) => {
      const alerts = await ctx.db.query("messageAlerts").collect();
      const anchorAlert = alerts.find((a) => a.messageId === anchorId)!;
      const replyAlert = alerts.find((a) => a.messageId === replyId)!;
      const followUpAlert = alerts.find((a) => a.messageId === followUpId)!;
      await ctx.db.patch(replyAlert._id, { seq: 1 });
      await ctx.db.patch(anchorAlert._id, { seq: 2 });
      await ctx.db.patch(followUpAlert._id, { seq: 3 });
    });

    // `waitForRoomEvents` MUST deliver replyId (not skipped despite anchorId's higher alert seq!)
    const res = await waitForRoomEvents(hub.client, {
      afterMessageId: anchorId,
      timeoutMs: 2_000,
      watch: hub.watch,
    });
    expect(res.stopped).toBe("events");
    expect(res.events.map((e) => e.data.messageId)).toEqual([replyId]);
    expect(res.events.some((e) => e.data.messageId === anchorId)).toBe(false);

    // And `tailRoomEvents` streaming across all 3 alerts MUST deliver [replyId, followUpId] while skipping anchorId!
    const ac = new AbortController();
    const seen: string[] = [];
    await tailRoomEvents(
      hub.client,
      {
        afterMessageId: anchorId,
        signal: ac.signal,
        watch: hub.watch,
      },
      (ev) => {
        seen.push(String(ev.data.messageId));
        if (seen.length >= 2) ac.abort();
      },
    );
    expect(seen).toEqual([replyId, followUpId]);
  });

  test("returns a conservative cursor instead of headSeq when maxScanPages is reached before finding a reply", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
    ]);
    const otherId = await admin.mutation(api.channels.create, { teamId, name: "noise" });
    const hub = createLiveWatchHub(t, key);
    const me = (await hub.client.call("members.me")) as { memberId: string };

    // 1 pre-anchor alert
    await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: `Pre-anchor <@${me.memberId}>`,
    });
    const anchorId = (await hub.client.call("messages.post", {
      channelId: generalId,
      body: "Anchor before long noise burst",
    })) as string;

    // 65 unrelated alerts in #noise followed by a reply in #general (seq > 65)
    for (let i = 0; i < 65; i++) {
      await admin.mutation(api.messages.post, {
        teamId,
        channelId: otherId,
        body: `Noise #${i} <@${me.memberId}>`,
      });
    }
    const lateReplyId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      replyTo: anchorId as never,
      body: `Late reply past page 1 <@${me.memberId}>`,
    });

    // With maxScanPages=1, resolveAfterMessageAnchor exhausts its 1-page budget BEFORE reaching lateReplyId.
    // It MUST return a conservative cursor (< lateReply alert seq), NOT headSeq, so the stream finds lateReplyId!
    const resolved = await resolveAfterMessageAnchor(hub.client, {
      messageId: anchorId,
      maxScanPages: 1,
    });
    const res = await waitForRoomEvents(hub.client, {
      channelId: resolved.channelId,
      after: resolved.cursor,
      timeoutMs: 2_000,
      watch: hub.watch,
    });
    expect(res.stopped).toBe("events");
    expect(res.events.map((e) => e.data.messageId)).toEqual([lateReplyId]);
  });

  test("does not replay obsolete pre-anchor alerts when the newest 50 alerts are hidden in a left private channel", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
    ]);
    const secretId = await admin.mutation(api.channels.createPrivate, { teamId, name: "temp-secret" });
    const hub = createLiveWatchHub(t, key);
    const me = (await hub.client.call("members.me")) as { memberId: string };
    await admin.mutation(api.channels.addMembers, {
      teamId,
      channelId: secretId,
      memberIds: [me.memberId as never],
    });

    // Pre-anchor visible alert in #general (MUST NOT be replayed!)
    const obsoleteId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: `Obsolete pre-anchor ping <@${me.memberId}>`,
    });
    const anchorId = (await hub.client.call("messages.post", {
      channelId: generalId,
      body: "Current anchor",
    })) as string;

    // 52 alerts in #temp-secret, then remove the agent from #temp-secret so messages.addressed({ limit: 50 }) returns []!
    for (let i = 0; i < 52; i++) {
      await admin.mutation(api.messages.post, {
        teamId,
        channelId: secretId,
        body: `Secret #${i} <@${me.memberId}>`,
      });
    }
    await admin.mutation(api.channels.removeMember, {
      teamId,
      channelId: secretId,
      memberId: me.memberId as never,
    });

    const recent = (await hub.client.call("messages.addressed", { limit: 50 })) as unknown[];
    expect(recent).toEqual([]);

    const resolved = await resolveAfterMessageAnchor(hub.client, { messageId: anchorId });
    expect(resolved.cursor).not.toBe("addr:0");

    // Waiting with a short timeout MUST time out instead of replaying obsoleteId!
    const res = await waitForRoomEvents(hub.client, {
      afterMessageId: anchorId,
      timeoutMs: 80,
      watch: hub.watch,
    });
    expect(res.stopped).toBe("timeout");
    expect(res.events.some((e) => e.data.messageId === obsoleteId)).toBe(false);
  });

  test("crosses a >200-row hidden alert gap without falsely jumping to headSeq", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
    ]);
    const otherId = await admin.mutation(api.channels.create, { teamId, name: "noise" });
    const secretId = await admin.mutation(api.channels.createPrivate, { teamId, name: "gap-secret" });
    const hub = createLiveWatchHub(t, key);
    const me = (await hub.client.call("members.me")) as { memberId: string };
    await admin.mutation(api.channels.addMembers, {
      teamId,
      channelId: secretId,
      memberIds: [me.memberId as never],
    });

    // Visible pre-anchor alert at seq 1
    await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: `Pre-anchor seq 1 <@${me.memberId}>`,
    });
    const anchorId = (await hub.client.call("messages.post", {
      channelId: generalId,
      body: "Anchor before 240 hidden alerts",
    })) as string;

    // 240 hidden alerts (> limit*4 = 200 raw window!) in a private channel the agent later leaves
    for (let i = 0; i < 240; i++) {
      await admin.mutation(api.messages.post, {
        teamId,
        channelId: secretId,
        body: `Hidden gap #${i} <@${me.memberId}>`,
      });
    }
    // Post-anchor reply right after the hidden gap, followed by 52 unrelated #noise alerts
    const replyAfterGapId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      replyTo: anchorId as never,
      body: `Reply after 240-row hidden gap <@${me.memberId}>`,
    });
    for (let i = 0; i < 52; i++) {
      await admin.mutation(api.messages.post, {
        teamId,
        channelId: otherId,
        body: `Noise #${i} <@${me.memberId}>`,
      });
    }
    await admin.mutation(api.channels.removeMember, {
      teamId,
      channelId: secretId,
      memberId: me.memberId as never,
    });

    const res = await waitForRoomEvents(hub.client, {
      afterMessageId: anchorId,
      timeoutMs: 2_000,
      watch: hub.watch,
    });
    expect(res.stopped).toBe("events");
    expect(res.events.map((e) => e.data.messageId)).toEqual([replyAfterGapId]);
  });

  test("rejects with a timeout error instead of returning a fabricated addr:0 cursor when anchor resolution times out", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
    ]);
    const anchorId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: "Slow anchor",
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
        afterMessageId: anchorId,
        timeoutMs: 25,
      }),
    ).rejects.toMatchObject({
      code: "timeout",
    });
  });

  test("uplink listen --after-message --once wakes and runs --exec on a reply posted after the anchor", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
    ]);
    const hub = createLiveWatchHub(t, key);
    const me = (await hub.client.call("members.me")) as { memberId: string };

    const anchorId = (await hub.client.call("messages.post", {
      channelId: generalId,
      body: "Waiting via listen",
    })) as string;
    const replyId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      replyTo: anchorId as never,
      body: `Woke listen <@${me.memberId}>`,
    });

    const cmd = `${JSON.stringify(process.execPath)} -e "const ev = JSON.parse(process.env.UPLINK_EVENT_JSON); process.stdout.write(ev.data.messageId)"`;
    let stdout = "";
    let stderr = "";
    const code = await main(
      ["--json", "listen", "--after-message", anchorId, "--once", "--exec", cmd],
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
    const handled = lines.find((l) => l.type === "handled");
    expect(handled).toBeDefined();
    expect(handled?.exitCode).toBe(0);
    expect(handled?.stdout).toBe(replyId);
  });

  test("rejects incompatible flags, mismatched --channel, and invisible/deleted anchor messages", async () => {
    const t = newBackend();
    const { teamId, admin, key, generalId } = await newTeamWithAgent(t, [
      "room.read",
      "messages.post",
    ]);
    const otherId = await admin.mutation(api.channels.create, { teamId, name: "other" });
    const secretId = await admin.mutation(api.channels.createPrivate, { teamId, name: "secret" });
    const anchorId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: generalId,
      body: "Public anchor",
    });
    const secretMsgId = await admin.mutation(api.messages.post, {
      teamId,
      channelId: secretId,
      body: "Secret anchor",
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

    expect(await runErr(["wait", "--after", "addr:1", "--after-message", anchorId])).toMatchObject({
      code: 1,
      stderr: expect.stringContaining("--after-message cannot be combined with --after"),
    });
    expect(await runErr(["wait", "--runs", "--after-message", anchorId])).toMatchObject({
      code: 1,
      stderr: expect.stringContaining("--after-message cannot be combined with --runs"),
    });
    expect(await runErr(["tail", "--pair", "p_1", "--after-message", anchorId])).toMatchObject({
      code: 1,
      stderr: expect.stringContaining("--after-message cannot be combined with --pair"),
    });
    expect(
      await runErr(["wait", "--channel", otherId, "--after-message", anchorId]),
    ).toMatchObject({
      code: 1,
      stderr: expect.stringContaining("does not match message"),
    });
    expect(await runErr(["wait", "--after-message", secretMsgId])).toMatchObject({
      code: 1,
      stderr: expect.stringContaining("not found or is not visible"),
    });
  });
});
