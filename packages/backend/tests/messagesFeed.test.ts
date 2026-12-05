/**
 * Tests for `messages.feed`: sequenced channel-wide feed (top-level messages + thread replies)
 * backed by `messages.by_channel_seq`, supporting forward cursor pagination and live watching.
 */
import { describe, expect, test } from "vitest";
import { api } from "../convex/_generated/api";
import { addAgent, callAsAgent, newRoom, newTeam } from "./setup";

describe("messages.feed", () => {
  test("returns top-level messages and thread replies in seq order, resolves mentions, and skips echoes/deletions/pins", async () => {
    const t = newRoom();
    const { admin, teamId } = await newTeam(t);
    const [general] = await admin.as.query(api.channels.list, { teamId });
    const channelId = general!.channelId;
    const members = await admin.as.query(api.teams.members, { teamId });
    const adminMemberId = members[0]!.memberId;

    const empty = await admin.as.query(api.messages.feed, { teamId, channelId });
    expect(empty).toMatchObject({
      channelId,
      channel: { kind: "channel", label: "#general" },
      lastSeq: 0,
      nextSeq: 0,
      hasMore: false,
      messages: [],
    });

    const m1 = await admin.as.mutation(api.messages.post, {
      teamId,
      channelId,
      body: `Root message cc <@${adminMemberId}>`,
    });
    const m2 = await admin.as.mutation(api.messages.post, {
      teamId,
      channelId,
      replyTo: m1,
      alsoInChannel: true,
      body: "Reply echoed in channel",
    });
    const m3 = await admin.as.mutation(api.messages.post, {
      teamId,
      channelId,
      body: "Deleted message",
    });
    await admin.as.mutation(api.messages.delete, { teamId, messageId: m3 });
    await admin.as.mutation(api.messages.pin, { teamId, messageId: m1 });
    const m4 = await admin.as.mutation(api.messages.post, {
      teamId,
      channelId,
      body: "Latest message",
    });

    const latest = await admin.as.query(api.messages.feed, { teamId, channelId });
    expect(latest.lastSeq).toBe(4);
    expect(latest.nextSeq).toBe(4);
    expect(latest.hasMore).toBe(false);
    expect(latest.messages.map((m) => [m.messageId, m.seq, m.replyTo])).toEqual([
      [m1, 1, undefined],
      [m2, 2, m1],
      [m4, 4, undefined],
    ]);
    expect(latest.messages[0]!.preview).toBe(`Root message cc @${admin.name}`);
  });

  test("pages forward losslessly with afterSeq + nextSeq and advances cleanly past trailing deleted rows", async () => {
    const t = newRoom();
    const { admin, teamId } = await newTeam(t);
    const [general] = await admin.as.query(api.channels.list, { teamId });
    const channelId = general!.channelId;

    const ids: string[] = [];
    for (let i = 1; i <= 5; i++) {
      ids.push(
        await admin.as.mutation(api.messages.post, {
          teamId,
          channelId,
          body: `Message #${i}`,
        }),
      );
    }
    // Delete seq 3 and trailing seq 5
    await admin.as.mutation(api.messages.delete, { teamId, messageId: ids[2] as never });
    await admin.as.mutation(api.messages.delete, { teamId, messageId: ids[4] as never });

    const page1 = await admin.as.query(api.messages.feed, {
      teamId,
      channelId,
      afterSeq: 0,
      limit: 2,
    });
    expect(page1.messages.map((m) => m.seq)).toEqual([1, 2]);
    expect(page1.hasMore).toBe(true);
    expect(page1.nextSeq).toBe(2);

    const page2 = await admin.as.query(api.messages.feed, {
      teamId,
      channelId,
      afterSeq: page1.nextSeq,
      limit: 2,
    });
    expect(page2.messages.map((m) => m.seq)).toEqual([4]);
    expect(page2.hasMore).toBe(false);
    expect(page2.lastSeq).toBe(5);
    // Trailing deleted row at seq 5 is skipped cleanly so nextSeq catches up to headSeq=5
    expect(page2.nextSeq).toBe(5);

    // Without afterSeq, limit returns newest eligible rows oldest-first with hasMore=true
    const tail = await admin.as.query(api.messages.feed, { teamId, channelId, limit: 2 });
    expect(tail.messages.map((m) => m.seq)).toEqual([2, 4]);
    expect(tail.hasMore).toBe(true);
    expect(tail.nextSeq).toBe(5);
  });

  test("tail scan without afterSeq continues past more than 200 trailing deleted tombstones", async () => {
    const t = newRoom();
    const { admin, teamId } = await newTeam(t);
    const [general] = await admin.as.query(api.channels.list, { teamId });
    const channelId = general!.channelId;
    const members = await admin.as.query(api.teams.members, { teamId });
    const authorId = members[0]!.memberId;

    const m1 = await admin.as.mutation(api.messages.post, { teamId, channelId, body: "Older #1" });
    const m2 = await admin.as.mutation(api.messages.post, { teamId, channelId, body: "Older #2" });

    // Insert 220 trailing deleted tombstones (as retained when a deleted root has replies).
    const tombstoneCount = 220;
    await t.run(async (ctx) => {
      const now = Date.now();
      for (let i = 1; i <= tombstoneCount; i++) {
        await ctx.db.insert("messages", {
          teamId,
          channelId,
          authorId,
          body: "",
          format: "markdown",
          mentionedTasks: [],
          mentionedRuns: [],
          seq: 2 + i,
          deletedAt: now + i,
        });
      }
      await ctx.db.patch(channelId, { lastSeq: 2 + tombstoneCount });
    });

    const tail = await admin.as.query(api.messages.feed, { teamId, channelId, limit: 1 });
    expect(tail.messages.map((m) => [m.messageId, m.seq])).toEqual([[m2, 2]]);
    expect(tail.hasMore).toBe(true);
    expect(tail.lastSeq).toBe(2 + tombstoneCount);
    expect(tail.nextSeq).toBe(2 + tombstoneCount);

    const allTail = await admin.as.query(api.messages.feed, { teamId, channelId, limit: 5 });
    expect(allTail.messages.map((m) => [m.messageId, m.seq])).toEqual([
      [m1, 1],
      [m2, 2],
    ]);
    expect(allTail.hasMore).toBe(false);
    expect(allTail.olderSeq).toBeUndefined();

    // Add 900 more trailing tombstones (1120 total > FEED_TAIL_SCAN_CAP=1000) and verify
    // the tail scan caps reads per call and resumes losslessly via olderSeq -> beforeSeq.
    await t.run(async (ctx) => {
      const now = Date.now();
      for (let i = tombstoneCount + 1; i <= 1120; i++) {
        await ctx.db.insert("messages", {
          teamId,
          channelId,
          authorId,
          body: "",
          format: "markdown",
          mentionedTasks: [],
          mentionedRuns: [],
          seq: 2 + i,
          deletedAt: now + i,
        });
      }
      await ctx.db.patch(channelId, { lastSeq: 1122 });
    });

    const capped = await admin.as.query(api.messages.feed, { teamId, channelId, limit: 5 });
    expect(capped.messages).toEqual([]);
    expect(capped.hasMore).toBe(true);
    expect(capped.olderSeq).toBe(123);

    const resumed = await admin.as.query(api.messages.feed, {
      teamId,
      channelId,
      beforeSeq: capped.olderSeq,
      limit: 5,
    });
    expect(resumed.messages.map((m) => [m.messageId, m.seq])).toEqual([
      [m1, 1],
      [m2, 2],
    ]);
    expect(resumed.hasMore).toBe(false);
    expect(resumed.olderSeq).toBeUndefined();

    // Passing both afterSeq and beforeSeq is rejected
    await expect(
      admin.as.query(api.messages.feed, { teamId, channelId, afterSeq: 0, beforeSeq: 10 }),
    ).rejects.toThrow("Pass either afterSeq or beforeSeq");
  });

  test("forward scan iterates lazily so large-body channels page cleanly without overfetching", async () => {
    const t = newRoom();
    const { admin, teamId } = await newTeam(t);
    const [general] = await admin.as.query(api.channels.list, { teamId });
    const channelId = general!.channelId;
    const members = await admin.as.query(api.teams.members, { teamId });
    const authorId = members[0]!.memberId;

    // Insert 40 large multibyte UTF-8 messages (~270 KiB UTF-8 each from 90 KiB UTF-16 code units,
    // ~10.8 MiB UTF-8 total while only ~3.6M UTF-16 chars) so UTF-8 byte accounting splits the page
    // well below Convex's 16 MiB read limit in both forward and tail scans.
    const bigBody = "界".repeat(90 * 1024);
    await t.run(async (ctx) => {
      for (let i = 1; i <= 40; i++) {
        await ctx.db.insert("messages", {
          teamId,
          channelId,
          authorId,
          body: `${i}:${bigBody}`,
          format: "markdown",
          mentionedTasks: [],
          mentionedRuns: [],
          seq: i,
        });
      }
      await ctx.db.patch(channelId, { lastSeq: 40 });
    });

    // Small forward page reads lazily (stops right after limit + 1 lookahead)
    const p1 = await admin.as.query(api.messages.feed, { teamId, channelId, afterSeq: 0, limit: 1 });
    expect(p1.messages.map((m) => m.seq)).toEqual([1]);
    expect(p1.hasMore).toBe(true);
    expect(p1.nextSeq).toBe(1);

    // Large forward page splits cleanly at the 8 MiB UTF-8 byte budget (~30 rows) and resumes losslessly
    const big1 = await admin.as.query(api.messages.feed, { teamId, channelId, afterSeq: 0, limit: 200 });
    expect(big1.hasMore).toBe(true);
    expect(big1.messages.length).toBeGreaterThan(0);
    expect(big1.messages.length).toBeLessThan(40);
    expect(big1.nextSeq).toBe(big1.messages[big1.messages.length - 1]!.seq);

    const big2 = await admin.as.query(api.messages.feed, {
      teamId,
      channelId,
      afterSeq: big1.nextSeq,
      limit: 200,
    });
    expect(big2.hasMore).toBe(false);
    expect(big1.messages.length + big2.messages.length).toBe(40);
    expect(big2.nextSeq).toBe(40);

    // Tail scan also enforces the 8 MiB UTF-8 byte budget
    const tailBig = await admin.as.query(api.messages.feed, { teamId, channelId, limit: 200 });
    expect(tailBig.hasMore).toBe(true);
    expect(tailBig.messages.length).toBeGreaterThan(0);
    expect(tailBig.messages.length).toBeLessThan(40);
    expect(tailBig.messages[tailBig.messages.length - 1]!.seq).toBe(40);
  });

  test("enforces private channel membership, key channel restrictions, live.query watch, and arg validation", async () => {
    const t = newRoom();
    const { admin, teamId } = await newTeam(t);
    const [general] = await admin.as.query(api.channels.list, { teamId });
    const generalId = general!.channelId;
    const deploysId = await admin.as.mutation(api.channels.create, { teamId, name: "deploys" });
    const secretId = await admin.as.mutation(api.channels.createPrivate, { teamId, name: "secret" });

    await admin.as.mutation(api.messages.post, { teamId, channelId: generalId, body: "Public post" });
    await admin.as.mutation(api.messages.post, { teamId, channelId: deploysId, body: "Deploy post" });
    await admin.as.mutation(api.messages.post, { teamId, channelId: secretId, body: "Secret post" });

    const { agentId, key } = await addAgent(t, teamId, admin, "Watcher", ["room.read"]);
    const keys = await admin.as.query(api.agents.keys, { teamId, agentId });
    await admin.as.mutation(api.agents.setKeyChannels, {
      teamId,
      keyId: keys[0]!.keyId,
      channelIds: [generalId],
    });

    // Allowed channel works via HTTP Room API and live.query (RoomClient.watch)
    const ok = await callAsAgent(t, key, "messages.feed", { channelId: generalId, afterSeq: 0 });
    expect(ok.ok).toBe(true);
    expect(ok.result.messages).toHaveLength(1);
    expect(ok.result.messages[0].body).toBe("Public post");

    const liveRes = (await t.query(api.live.query, {
      key,
      fn: "messages.feed",
      args: { channelId: generalId, afterSeq: 0 },
    })) as { messages: Array<{ body: string }> };
    expect(liveRes.messages.map((m) => m.body)).toEqual(["Public post"]);

    // Channel outside key.channelIds -> not_found (ADR 0049 hides channel existence)
    const deniedDeploys = await callAsAgent(t, key, "messages.feed", { channelId: deploysId });
    expect(deniedDeploys.ok).toBe(false);
    expect(deniedDeploys.error?.code).toBe("not_found");

    // Private channel -> not_found
    const deniedSecret = await callAsAgent(t, key, "messages.feed", { channelId: secretId });
    expect(deniedSecret.ok).toBe(false);
    expect(deniedSecret.error?.code).toBe("not_found");

    // Invalid afterSeq / limit -> invalid
    const badAfter = await callAsAgent(t, key, "messages.feed", { channelId: generalId, afterSeq: -1 });
    expect(badAfter.ok).toBe(false);
    expect(badAfter.error?.code).toBe("invalid");
    const badLimit = await callAsAgent(t, key, "messages.feed", { channelId: generalId, limit: 0 });
    expect(badLimit.ok).toBe(false);
    expect(badLimit.error?.code).toBe("invalid");
  });
});
