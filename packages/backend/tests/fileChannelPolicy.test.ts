import { expect, test } from "vitest";
import { api } from "../convex/_generated/api";
import type { Id } from "../convex/_generated/dataModel";
import { teamActorForPerson, type Actor } from "../convex/lib/actor";
import { commentInTeam, fileInTeam } from "../convex/lib/fileAccess";
import { newRoom, newTeam } from "./setup";

test("files and comments inherit the project's channel scope", async () => {
  const room = newRoom();
  const { teamId, admin } = await newTeam(room);
  const makeProject = (name: string) => admin.as.mutation(api.projects.create, { teamId, name, repos: [] });
  const projectId = await makeProject("Design");
  const otherProjectId = await makeProject("Planning");
  const fileId = await admin.as.mutation(api.files.save, { teamId, projectId, name: "notes.md", content: "Notes" });
  const commentId = await admin.as.mutation(api.comments.add, { teamId, fileId, body: "Noted", pin: { kind: "file" } });

  // Only evaluate the permission policy against synthetic records; no agent credentials or network needed.
  await room.run(async (ctx) => {
    const member = await teamActorForPerson(ctx, (await ctx.db.get(admin.personId))!, teamId);
    const agent: Actor = { ...member, kind: "agent" };
    const channel = (await ctx.db.get(projectId))!.channelId;
    const other = (await ctx.db.get(otherProjectId))!.channelId;
    const scoped = (...ids: Id<"channels">[]): Actor => ({ ...agent, channelIds: new Set(ids) });
    for (const actor of [member, agent, scoped(channel), scoped(channel, other)]) {
      expect((await fileInTeam(ctx, actor, fileId))._id).toBe(fileId);
      expect((await commentInTeam(ctx, actor, commentId))._id).toBe(commentId);
    }
    for (const actor of [scoped(), scoped(other)]) {
      await expect(fileInTeam(ctx, actor, fileId)).rejects.toMatchObject({
        data: { code: "not_found", message: "No such file." },
      });
      await expect(commentInTeam(ctx, actor, commentId)).rejects.toMatchObject({
        data: { code: "not_found", message: "No such comment." },
      });
    }
  });
});
