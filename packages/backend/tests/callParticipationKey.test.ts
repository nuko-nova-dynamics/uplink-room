import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { api } from "../convex/_generated/api";
import type { Id } from "../convex/_generated/dataModel";
import { addAgent, callAsAgent, newRoom, newTeam } from "./setup";

beforeEach(() => {
  // Joining signs an in-memory test token; this suite never connects to a Room service.
  vi.stubEnv("LIVEKIT_URL", "ws://127.0.0.1:7880");
  vi.stubEnv("LIVEKIT_API_KEY", "local-test-key");
  vi.stubEnv("LIVEKIT_API_SECRET", "local-fixture-secret-not-a-provider-key");
});

afterEach(() => vi.unstubAllEnvs());

test("the participation records the issuing key of each agent join but not a person join", async () => {
  const t = newRoom();
  const { teamId, admin } = await newTeam(t);
  const channels = await admin.as.query(api.channels.list, { teamId });
  const channelId = channels.find((channel) => channel.name === "general")!.channelId;
  const person = await admin.as.mutation(api.calls.join, { teamId, channelId });
  const { agentId, key } = await addAgent(t, teamId, admin, "Notetaker", ["calls.join"]);
  const [first] = await admin.as.query(api.agents.keys, { teamId, agentId });
  const second = await admin.as.mutation(api.agents.createKey, {
    teamId,
    agentId,
    name: "work",
    scopes: ["calls.join"],
  });

  const participation = (id: Id<"callParticipations">) => t.run((ctx) => ctx.db.get(id));
  const firstJoin = await callAsAgent(t, key, "calls.join", { channelId });
  const secondJoin = await callAsAgent(t, second.secret, "calls.join", { channelId });
  expect(firstJoin.ok).toBe(true);
  expect(secondJoin.ok).toBe(true);
  expect(await participation(firstJoin.result.participationId)).toMatchObject({ kind: "agent", agentKeyId: first!.keyId });
  expect(await participation(secondJoin.result.participationId)).toMatchObject({ kind: "agent", agentKeyId: second.keyId });
  const personJoin = await participation(person.participationId);
  expect(personJoin?.kind).toBe("person");
  expect(personJoin).not.toHaveProperty("agentKeyId");
});
