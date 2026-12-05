/**
 * Optimistic thread-reply concurrency (`afterMessageId` on `messages.post`, inspired by Vercel
 * Board's `POST /messages` `after` precondition): when two woken agents read a thread concurrently,
 * the second gets `conflict` (HTTP 409) instead of posting a stale or duplicate reply.
 */
import { describe, expect, test } from "vitest";
import { api } from "../convex/_generated/api";
import { newRoom, newTeam } from "./setup";

async function addAgentKey(t: ReturnType<typeof newRoom>, admin: Awaited<ReturnType<typeof newTeam>>["admin"], teamId: any, name: string) {
  const agentId = await admin.as.mutation(api.agents.add, { teamId, name, connection: "http" });
  const { secret } = await admin.as.mutation(api.agents.createKey, {
    teamId,
    agentId,
    name: `${name}-key`,
    scopes: ["room.read", "messages.post"],
  });
  return secret;
}

async function callApi(t: ReturnType<typeof newRoom>, key: string, fn: string, args: Record<string, unknown>) {
  const res = await t.fetch("/api/v1/call", {
    method: "POST",
    headers: { "content-type": "application/json", authorization: `Bearer ${key}` },
    body: JSON.stringify({ fn, args }),
  });
  return { status: res.status, body: await res.json() };
}

describe("messages.post afterMessageId optimistic concurrency guard", () => {
  test("two concurrent agents replying after the same message: first succeeds, second gets HTTP 409 conflict, then succeeds after re-reading", async () => {
    const t = newRoom();
    const { teamId, admin } = await newTeam(t);
    const [general] = await admin.as.query(api.channels.list, { teamId });
    const channelId = general!.channelId;

    const alphaKey = await addAgentKey(t, admin, teamId, "Alpha");
    const betaKey = await addAgentKey(t, admin, teamId, "Beta");

    const rootId = await admin.as.mutation(api.messages.post, {
      teamId,
      channelId,
      body: "Who can take the release check?",
    });

    // Both Alpha and Beta read the thread at rootId (0 replies) and try to reply with afterMessageId: rootId.
    const first = await callApi(t, alphaKey, "messages.post", {
      channelId,
      replyTo: rootId,
      afterMessageId: rootId,
      body: "I'm taking the release check now.",
    });
    expect(first.status).toBe(200);
    const firstReplyId = first.body.result as string;

    // Beta's stale reply (still citing afterMessageId: rootId) is refused with conflict (409).
    const stale = await callApi(t, betaKey, "messages.post", {
      channelId,
      replyTo: rootId,
      afterMessageId: rootId,
      body: "I'm taking it too!",
    });
    expect(stale.status).toBe(409);
    expect(stale.body.error.code).toBe("conflict");

    // Beta refreshes messages.replies, sees firstReplyId, and retries with afterMessageId: firstReplyId -> succeeds!
    const replies = await callApi(t, betaKey, "messages.replies", { messageId: rootId });
    expect(replies.body.result).toHaveLength(1);
    expect(replies.body.result[0].messageId).toBe(firstReplyId);

    const retry = await callApi(t, betaKey, "messages.post", {
      channelId,
      replyTo: rootId,
      afterMessageId: firstReplyId,
      body: "Saw Alpha took it — standing by for review.",
    });
    expect(retry.status).toBe(200);

    const finalReplies = await admin.as.query(api.messages.replies, { teamId, messageId: rootId });
    expect(finalReplies).toHaveLength(2);
  });

  test("rejects afterMessageId without replyTo or naming a message outside the thread, while keeping omitted afterMessageId backward compatible", async () => {
    const t = newRoom();
    const { teamId, admin } = await newTeam(t);
    const [general] = await admin.as.query(api.channels.list, { teamId });
    const channelId = general!.channelId;
    const key = await addAgentKey(t, admin, teamId, "Alpha");

    const root1 = await admin.as.mutation(api.messages.post, { teamId, channelId, body: "Thread 1" });
    const root2 = await admin.as.mutation(api.messages.post, { teamId, channelId, body: "Thread 2" });

    // afterMessageId without replyTo -> 400 invalid
    const noReply = await callApi(t, key, "messages.post", {
      channelId,
      afterMessageId: root1,
      body: "Not a reply",
    });
    expect(noReply.status).toBe(400);
    expect(noReply.body.error.code).toBe("invalid");

    // afterMessageId from a different thread -> 400 invalid
    const wrongThread = await callApi(t, key, "messages.post", {
      channelId,
      replyTo: root1,
      afterMessageId: root2,
      body: "Wrong thread precondition",
    });
    expect(wrongThread.status).toBe(400);
    expect(wrongThread.body.error.code).toBe("invalid");

    // Omitting afterMessageId still posts normally even after other replies exist
    const r1 = await callApi(t, key, "messages.post", { channelId, replyTo: root1, body: "First" });
    const r2 = await callApi(t, key, "messages.post", { channelId, replyTo: root1, body: "Second" });
    expect(r1.status).toBe(200);
    expect(r2.status).toBe(200);
  });
});

describe("messages.edit expectedRevision optimistic concurrency guard", () => {
  test("increments revision on each edit, rejects stale expectedRevision with HTTP 409 conflict, and succeeds after re-reading", async () => {
    const t = newRoom();
    const { teamId, admin } = await newTeam(t);
    const [general] = await admin.as.query(api.channels.list, { teamId });
    const channelId = general!.channelId;
    const key = await addAgentKey(t, admin, teamId, "StatusBot");

    const posted = await callApi(t, key, "messages.post", {
      channelId,
      body: "Deploy checklist: 0/2 done",
    });
    expect(posted.status).toBe(200);
    const messageId = posted.body.result as string;

    const initial = await callApi(t, key, "messages.get", { messageId });
    expect(initial.status).toBe(200);
    expect(initial.body.result.revision).toBe(0);

    // Worker 1 edits from revision 0 -> succeeds (revision becomes 1)
    const edit1 = await callApi(t, key, "messages.edit", {
      messageId,
      body: "Deploy checklist: 1/2 done (build green)",
      expectedRevision: 0,
    });
    expect(edit1.status).toBe(200);

    // Worker 2 still holds stale revision 0 -> HTTP 409 conflict, body preserved
    const staleEdit = await callApi(t, key, "messages.edit", {
      messageId,
      body: "Deploy checklist: 1/2 done (migrations green)",
      expectedRevision: 0,
    });
    expect(staleEdit.status).toBe(409);
    expect(staleEdit.body.error.code).toBe("conflict");

    const afterConflict = await callApi(t, key, "messages.get", { messageId });
    expect(afterConflict.body.result.body).toBe("Deploy checklist: 1/2 done (build green)");
    expect(afterConflict.body.result.revision).toBe(1);

    // Worker 2 merges and retries with revision 1 -> succeeds (revision becomes 2)
    const edit2 = await callApi(t, key, "messages.edit", {
      messageId,
      body: "Deploy checklist: 2/2 done (build + migrations green)",
      expectedRevision: 1,
    });
    expect(edit2.status).toBe(200);

    const finalMsg = await callApi(t, key, "messages.get", { messageId });
    expect(finalMsg.body.result.body).toBe("Deploy checklist: 2/2 done (build + migrations green)");
    expect(finalMsg.body.result.revision).toBe(2);
  });

  test("rejects negative or non-integer expectedRevision with HTTP 400 invalid while keeping unguarded edits backward compatible", async () => {
    const t = newRoom();
    const { teamId, admin } = await newTeam(t);
    const [general] = await admin.as.query(api.channels.list, { teamId });
    const channelId = general!.channelId;
    const key = await addAgentKey(t, admin, teamId, "StatusBot");

    const posted = await callApi(t, key, "messages.post", { channelId, body: "v0" });
    const messageId = posted.body.result as string;

    const neg = await callApi(t, key, "messages.edit", { messageId, body: "v1", expectedRevision: -1 });
    expect(neg.status).toBe(400);
    expect(neg.body.error.code).toBe("invalid");

    const frac = await callApi(t, key, "messages.edit", { messageId, body: "v1", expectedRevision: 0.5 });
    expect(frac.status).toBe(400);
    expect(frac.body.error.code).toBe("invalid");

    // Unguarded edit still works and bumps revision so stale guarded edits see the change
    const unguarded = await callApi(t, key, "messages.edit", { messageId, body: "v1" });
    expect(unguarded.status).toBe(200);
    const staleAfterUnguarded = await callApi(t, key, "messages.edit", {
      messageId,
      body: "stale",
      expectedRevision: 0,
    });
    expect(staleAfterUnguarded.status).toBe(409);
    expect(staleAfterUnguarded.body.error.code).toBe("conflict");
  });
});

describe("messages.delete expectedRevision optimistic concurrency guard", () => {
  test("rejects deleting an edited message with stale expectedRevision (HTTP 409) and deletes once matching revision is passed", async () => {
    const t = newRoom();
    const { teamId, admin } = await newTeam(t);
    const [general] = await admin.as.query(api.channels.list, { teamId });
    const channelId = general!.channelId;
    const alphaKey = await addAgentKey(t, admin, teamId, "Alpha");
    const betaKey = await addAgentKey(t, admin, teamId, "Beta");

    const posted = await callApi(t, alphaKey, "messages.post", {
      channelId,
      body: "Draft status update",
    });
    expect(posted.status).toBe(200);
    const messageId = posted.body.result as string;

    // Alpha edits the message (revision 0 -> 1)
    const edited = await callApi(t, alphaKey, "messages.edit", {
      messageId,
      body: "Final status update — DO NOT DELETE",
      expectedRevision: 0,
    });
    expect(edited.status).toBe(200);

    // Unauthorized caller (Beta) with wrong expectedRevision gets 403 forbidden — never leaks current revision!
    const forbidden = await callApi(t, betaKey, "messages.delete", {
      messageId,
      expectedRevision: 999,
    });
    expect(forbidden.status).toBe(403);
    expect(forbidden.body.error.code).toBe("forbidden");

    // Stale delete by Alpha (expectedRevision: 0) fails with 409 conflict and preserves the message!
    const staleByAgent = await callApi(t, alphaKey, "messages.delete", {
      messageId,
      expectedRevision: 0,
    });
    expect(staleByAgent.status).toBe(409);
    expect(staleByAgent.body.error.code).toBe("conflict");

    // Stale delete by admin (person who added Alpha) also fails with conflict!
    await expect(
      admin.as.mutation(api.messages.delete, {
        teamId,
        messageId: messageId as never,
        expectedRevision: 0,
      }),
    ).rejects.toThrow(/changed since revision 0 \(now revision 1\)/);

    const stillThere = await callApi(t, alphaKey, "messages.get", { messageId });
    expect(stillThere.status).toBe(200);
    expect(stillThere.body.result.body).toBe("Final status update — DO NOT DELETE");
    expect(stillThere.body.result.revision).toBe(1);

    // Deleting with matching expectedRevision: 1 succeeds!
    const deleted = await callApi(t, alphaKey, "messages.delete", {
      messageId,
      expectedRevision: 1,
    });
    expect(deleted.status).toBe(200);

    const gone = await callApi(t, alphaKey, "messages.get", { messageId });
    expect(gone.status).toBe(200);
    expect(gone.body.result).toBeNull();
  });

  test("validates expectedRevision on delete, keeps unguarded delete backward compatible, and leaves tombstone deletes idempotent", async () => {
    const t = newRoom();
    const { teamId, admin } = await newTeam(t);
    const [general] = await admin.as.query(api.channels.list, { teamId });
    const channelId = general!.channelId;
    const key = await addAgentKey(t, admin, teamId, "StatusBot");

    const root = await callApi(t, key, "messages.post", { channelId, body: "Root with reply" });
    const rootId = root.body.result as string;
    await callApi(t, key, "messages.post", { channelId, replyTo: rootId, body: "A reply" });

    // Invalid expectedRevision -> 400 invalid
    const neg = await callApi(t, key, "messages.delete", { messageId: rootId, expectedRevision: -1 });
    expect(neg.status).toBe(400);
    expect(neg.body.error.code).toBe("invalid");

    const frac = await callApi(t, key, "messages.delete", { messageId: rootId, expectedRevision: 1.5 });
    expect(frac.status).toBe(400);
    expect(frac.body.error.code).toBe("invalid");

    // Delete with matching revision 0 turns root into a tombstone (because it has a reply)
    const del1 = await callApi(t, key, "messages.delete", { messageId: rootId, expectedRevision: 0 });
    expect(del1.status).toBe(200);

    // Re-deleting an already-deleted tombstone stays idempotent
    const delAgain = await callApi(t, key, "messages.delete", { messageId: rootId, expectedRevision: 0 });
    expect(delAgain.status).toBe(200);

    // Omitting expectedRevision still deletes edited messages unconditionally (backward compatible)
    const msg2 = await callApi(t, key, "messages.post", { channelId, body: "v0" });
    const msg2Id = msg2.body.result as string;
    await callApi(t, key, "messages.edit", { messageId: msg2Id, body: "v1" });
    const unguardedDel = await callApi(t, key, "messages.delete", { messageId: msg2Id });
    expect(unguardedDel.status).toBe(200);
  });
});
