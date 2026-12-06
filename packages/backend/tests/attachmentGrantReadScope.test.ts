import { expect, test } from "vitest";
import { api, internal } from "../convex/_generated/api";
import { addAgent, newRoom, newTeam } from "./setup";

test("attachment grant policy uses the issuing key's current room.read scope", async () => {
  const t = newRoom();
  const { teamId, admin } = await newTeam(t);
  const { agentId } = await addAgent(t, teamId, admin, "Reader", ["room.read", "messages.post"]);
  const [initial] = await admin.as.query(api.agents.keys, { teamId, agentId });
  const backup = await admin.as.mutation(api.agents.createKey, {
    teamId, agentId, name: "other reader", scopes: ["room.read"],
  });
  const members = await admin.as.query(api.teams.members, { teamId });
  const reader = members.find((member) => member.agentId === agentId)!.memberId;
  const owner = members.find((member) => member.kind === "person")!.memberId;
  const [channel] = await admin.as.query(api.channels.list, { teamId });
  const channelId = channel!.channelId;
  const messageId = await admin.as.mutation(api.messages.post, { teamId, channelId, body: "Note" });

  // Seed grant metadata, not tokens or URLs; evaluate only the internal policy decision.
  await t.run(async (ctx) => {
    const storageId = await ctx.storage.store(new Blob([]));
    const attachmentId = await ctx.db.insert("attachments", {
      teamId, channelId, messageId, position: 0, storageId, name: "note.txt", kind: "file",
      contentType: "text/plain", size: 0, token: "unused-fixture",
    });
    const base = { attachmentId, download: true, expiresAt: Date.now() + 60_000 };
    await ctx.db.insert("attachmentGrants", { ...base, memberId: reader, agentKeyId: initial!.keyId, tokenHash: "first" });
    await ctx.db.insert("attachmentGrants", { ...base, memberId: reader, agentKeyId: backup.keyId, tokenHash: "backup" });
    await ctx.db.insert("attachmentGrants", { ...base, memberId: owner, tokenHash: "person" });
  });
  const policy = (tokenHash: string) => t.query(internal.messages.attachmentGrant, { tokenHash });

  await admin.as.mutation(api.agents.setKeyScopes, { teamId, keyId: initial!.keyId, scopes: ["room.read"] });
  expect(await policy("first")).toMatchObject({ allowed: true });
  await admin.as.mutation(api.agents.setKeyScopes, { teamId, keyId: initial!.keyId, scopes: ["messages.post"] });
  expect(await policy("first")).toMatchObject({ allowed: false });
  expect(await policy("backup")).toMatchObject({ allowed: true });
  expect(await policy("person")).toMatchObject({ allowed: true });
});
