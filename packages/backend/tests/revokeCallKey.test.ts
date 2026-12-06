import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { api } from "../convex/_generated/api";
import type { Id } from "../convex/_generated/dataModel";
import { REVOKE_BATCH, REVOKE_WINDOW_MS } from "../convex/calls";
import { setLiveKitRoomsForTests } from "../convex/lib/livekit";
import { addAgent, callAsAgent, newRoom, newTeam, type Room } from "./setup";

let retired: string[];

beforeEach(() => {
  vi.useFakeTimers({ now: new Date("2026-11-05T12:00:00Z") });
  vi.stubEnv("LIVEKIT_URL", "ws://127.0.0.1:7880");
  vi.stubEnv("LIVEKIT_API_KEY", "local-test-key");
  vi.stubEnv("LIVEKIT_API_SECRET", "local-fixture-secret-not-a-provider-key");
  retired = [];
  setLiveKitRoomsForTests({
    removeParticipant: async (_room, identity) => {
      retired.push(identity);
      return "removed";
    },
  });
});

afterEach(() => {
  setLiveKitRoomsForTests(undefined);
  vi.unstubAllEnvs();
  vi.useRealTimers();
});

async function room() {
  const t = newRoom();
  const { teamId, admin } = await newTeam(t);
  const channels = await admin.as.query(api.channels.list, { teamId });
  const channelId = channels.find((channel) => channel.name === "general")!.channelId;
  const { agentId, key } = await addAgent(t, teamId, admin, "Note bot", ["calls.join", "room.read"]);
  const [first] = await admin.as.query(api.agents.keys, { teamId, agentId });
  const second = await admin.as.mutation(api.agents.createKey, {
    teamId,
    agentId,
    name: "another key",
    scopes: ["calls.join"],
  });

  const join = async (secret: string) => {
    const reply = await callAsAgent(t, secret, "calls.join", { channelId });
    expect(reply.ok).toBe(true);
    return reply.result.participationId as Id<"callParticipations">;
  };
  const participation = async (id: Id<"callParticipations">) => (await t.run((ctx) => ctx.db.get(id)))!;
  return { t, teamId, admin, channelId, key, first: first!, second, join, participation };
}

async function runQueued(t: Room) {
  // Drain immediate paging and media work without jumping ahead to presence expiry.
  for (let i = 0; i < 15; i++) {
    await vi.advanceTimersByTimeAsync(1);
    await t.finishInProgressScheduledFunctions();
  }
}

test("revoking one key retires only its attributed joins in a call with another agent key", async () => {
  const { t, teamId, admin, first, second, key, join, participation } = await room();
  const target = await join(key);
  const sibling = await join(second.secret);
  const { callId, memberId } = await participation(target);
  const legacy = await t.run(async (ctx) =>
    ctx.db.insert("callParticipations", {
      callId, memberId, kind: "agent", takesNotes: false,
      joinedAt: Date.now(), lastSeenAt: Date.now(), muted: false, camera: false, screen: false,
    }),
  );

  // Editing unrelated scopes never queues call cleanup.
  await admin.as.mutation(api.agents.setKeyScopes, { teamId, keyId: first.keyId, scopes: ["calls.join"] });
  await runQueued(t);
  expect(retired).toEqual([]);
  expect((await participation(target)).leftAt).toBeUndefined();

  await admin.as.mutation(api.agents.revokeKey, { teamId, keyId: first.keyId });
  await runQueued(t);
  expect(retired).toEqual([`${memberId}.${target}`]);
  expect((await participation(target)).leftAt).toBeDefined();
  expect((await participation(sibling)).leftAt).toBeUndefined();
  expect((await participation(legacy)).leftAt).toBeUndefined();
  expect((await t.run((ctx) => ctx.db.get(callId)))?.endedAt).toBeUndefined();
});

test("a scope-loss sweep pages old joins but preserves the key's reauthorized same-tick join", async () => {
  const { t, teamId, admin, channelId, first, key, join, participation } = await room();
  const human = await admin.as.mutation(api.calls.join, { teamId, channelId });
  const original = await join(key);
  const { callId, memberId } = await participation(original);
  const now = Date.now();
  const { priorLive, recent, stale } = await t.run(async (ctx) => {
    const previousCall = await ctx.db.insert("calls", {
      teamId, channelId, startedBy: memberId, startedAt: now - 3 * REVOKE_WINDOW_MS, endedAt: now - REVOKE_WINDOW_MS / 2,
    });
    const common = {
      memberId, kind: "agent" as const, agentKeyId: first.keyId, takesNotes: false,
      joinedAt: now - 3 * REVOKE_WINDOW_MS, lastSeenAt: now - 2 * REVOKE_WINDOW_MS,
      muted: false, camera: false, screen: false,
    };
    const priorLive: Id<"callParticipations">[] = [];
    // Older, ended presence in a still-open call remains subject to the provider revocation.
    for (let i = 0; i < REVOKE_BATCH + 2; i++) {
      priorLive.push(await ctx.db.insert("callParticipations", { ...common, callId, leftAt: now - 2 * REVOKE_WINDOW_MS }));
    }
    const recent = await ctx.db.insert("callParticipations", { ...common, callId: previousCall, leftAt: now - 1 });
    const stale = await ctx.db.insert("callParticipations", { ...common, callId: previousCall, leftAt: now - 2 * REVOKE_WINDOW_MS });
    return { priorLive, recent, stale };
  });
  await admin.as.mutation(api.agents.setKeyScopes, { teamId, keyId: first.keyId, scopes: ["room.read"] });
  await admin.as.mutation(api.agents.setKeyScopes, { teamId, keyId: first.keyId, scopes: ["calls.join"] });
  const fresh = await join(key);
  expect((await participation(fresh)).joinedAt).toBe((await participation(original)).joinedAt);
  expect((await participation(fresh)).callAccessGeneration).toBe(1);

  await runQueued(t);
  expect(retired.sort()).toEqual([original, ...priorLive, recent].map((id) => `${memberId}.${id}`).sort());
  expect(retired).not.toContain(`${memberId}.${stale}`);
  expect((await participation(original)).leftAt).toBeDefined();
  expect((await participation(fresh)).leftAt).toBeUndefined();
  expect((await participation(human.participationId)).leftAt).toBeUndefined();
});

test("a sweep closes an empty call and still retires an older connection in that call", async () => {
  const { t, teamId, admin, first, key, join, participation } = await room();
  const active = await join(key);
  const { callId, memberId, joinedAt } = await participation(active);
  const older = await t.run((ctx) =>
    ctx.db.insert("callParticipations", {
      callId, memberId, kind: "agent", agentKeyId: first.keyId, takesNotes: false,
      joinedAt: joinedAt - 3 * REVOKE_WINDOW_MS, lastSeenAt: joinedAt - 2 * REVOKE_WINDOW_MS,
      leftAt: joinedAt - 2 * REVOKE_WINDOW_MS, muted: false, camera: false, screen: false,
    }),
  );

  await admin.as.mutation(api.agents.revokeKey, { teamId, keyId: first.keyId });
  await runQueued(t);
  expect((await t.run((ctx) => ctx.db.get(callId)))?.endedAt).toBeDefined();
  expect(retired.sort()).toEqual([active, older].map((id) => `${memberId}.${id}`).sort());
});
