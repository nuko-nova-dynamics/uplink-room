import { expect, test } from "vitest";
import { api, internal } from "../convex/_generated/api";
import { sha256 } from "../convex/lib/crypto";
import { newRoom, newTeam, signIn } from "./setup";

test("Pair grant policy tracks the exact issuing key without changing person or run grants", async () => {
  const t = newRoom();
  const { admin, teamId } = await newTeam(t);
  const author = await signIn(t, "Author");
  const { pairId } = await author.as.mutation(api.pairs.create, {});
  const agentId = await admin.as.mutation(api.agents.add, { teamId, name: "Reader", connection: "http" });
  const issuer = await admin.as.mutation(api.agents.createKey, {
    teamId, agentId, name: "Pair reader", scopes: ["pairs.join", "room.read"],
  });
  const sibling = await admin.as.mutation(api.agents.createKey, {
    teamId, agentId, name: "Other Pair reader", scopes: ["pairs.join"],
  });
  const agentKeyHash = await sha256(issuer.secret);
  const { code } = await author.as.mutation(api.pairs.code, { pairId });
  expect(await t.mutation(internal.pairs.joinAgent, { agentKeyHash, code })).toMatchObject({ pairId });

  const { messageId, pairAgentId } = await t.run(async (ctx) => {
    const actualPairId = ctx.db.normalizeId("pairs", pairId)!;
    const now = Date.now();
    const messageId = await ctx.db.insert("pairMessages", {
      pairId: actualPairId, seq: 1, body: "Note", at: now, personId: author.personId, attachmentCount: 1,
    });
    const storageId = await ctx.storage.store(new Blob(["note"]));
    const attachmentId = await ctx.db.insert("pairAttachments", {
      pairId: actualPairId, messageId, position: 0, storageId, name: "note.txt",
      kind: "file", contentType: "text/plain", size: 4,
    });
    const signInId = await ctx.db.insert("cliSignIns", {
      personId: author.personId, hash: "fixture-sign-in", prefix: "test", name: "Fixture",
      createdAt: now, expiresAt: now + 60_000,
    });
    const sessionId = await ctx.db.insert("joinedSessions", {
      signInId, personId: author.personId, hash: "fixture-run", prefix: "test", harness: "codex",
      sessionRef: "fixture-session", createdAt: now, lastSeenAt: now,
    });
    const pairRunId = await ctx.db.insert("pairRuns", {
      pairId: actualPairId, personId: author.personId, sessionId, harness: "codex", joinedAt: now,
    });
    const agent = await ctx.db.query("pairAgents")
      .withIndex("by_agent_left", (q) => q.eq("agentId", agentId).eq("leftAt", undefined))
      .unique();
    expect(agent).not.toBeNull();
    const base = { attachmentId, download: true, expiresAt: now + 60_000 };
    // Stored metadata only: no link is used to access bytes.
    await ctx.db.insert("pairAttachmentGrants", { ...base, by: { kind: "agent", pairAgentId: agent!._id }, tokenHash: "legacy" });
    await ctx.db.insert("pairAttachmentGrants", { ...base, by: { kind: "run", pairRunId }, tokenHash: "joined" });
    return { messageId, pairAgentId: agent!._id };
  });
  const args = { messageId, attachmentIndex: 0 };
  expect(await t.mutation(internal.pairs.attachmentLinkAgent, { agentKeyHash, ...args })).toMatchObject({ pairId });
  expect(await t.mutation(internal.pairs.attachmentLinkAgent, { agentKeyHash: await sha256(sibling.secret), ...args })).toMatchObject({ pairId });
  expect(await author.as.mutation(api.pairs.attachmentLink, args)).toMatchObject({ pairId });

  const issued = await t.run((ctx) => ctx.db.query("pairAttachmentGrants").collect());
  const hashOf = (by: typeof issued[number]["by"]) => {
    const row = issued.find((grant) => grant.by.kind === by.kind &&
      (grant.by.kind !== "agent" || by.kind !== "agent" || grant.by.agentKeyId === by.agentKeyId));
    expect(row?.by).toEqual(by);
    return row!.tokenHash;
  };
  const issuerHash = hashOf({ kind: "agent", pairAgentId, agentKeyId: issuer.keyId });
  const siblingHash = hashOf({ kind: "agent", pairAgentId, agentKeyId: sibling.keyId });
  const personHash = hashOf({ kind: "person", personId: author.personId });
  const policy = (tokenHash: string) => t.query(internal.pairs.attachmentGrant, { tokenHash });
  for (const hash of [issuerHash, siblingHash, personHash, "joined"]) {
    expect(await policy(hash)).toMatchObject({ allowed: true });
  }
  expect(await policy("legacy")).toMatchObject({ allowed: false });

  await admin.as.mutation(api.agents.setKeyScopes, { teamId, keyId: issuer.keyId, scopes: ["pairs.join"] });
  expect(await policy(issuerHash)).toMatchObject({ allowed: true });
  await admin.as.mutation(api.agents.setKeyScopes, { teamId, keyId: issuer.keyId, scopes: ["room.read"] });
  expect(await policy(issuerHash)).toMatchObject({ allowed: false });
  expect(await policy(siblingHash)).toMatchObject({ allowed: true });

  await admin.as.mutation(api.agents.revokeKey, { teamId, keyId: sibling.keyId });
  expect(await policy(siblingHash)).toMatchObject({ allowed: false });
  expect(await policy(personHash)).toMatchObject({ allowed: true });
  expect(await policy("joined")).toMatchObject({ allowed: true });
});
