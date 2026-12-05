/**
 * Convex internal queries and mutations backing SEP-3415 MCP Events on `/mcp` (ADR 0052).
 *
 * `lib/remoteMcp.ts` calls these from the HTTP action after Clerk access-token verification;
 * `mcpEventsNode.ts` calls them from its Node.js delivery actions.
 */
import { v } from "convex/values";
import type { Doc, Id } from "./_generated/dataModel";
import { internal } from "./_generated/api";
import { internalMutation, internalQuery, type QueryCtx } from "./_generated/server";
import { accountDeleted } from "./lib/actor";
import { memberCanSee, privateTitle, taskOutsideChannels } from "./lib/channels";
import { DELETED_ACCOUNT, pairPersonName } from "./lib/pairs";
import { seesRun } from "./lib/runLabels";
import {
  DEFAULT_POLL_MAX_EVENTS,
  DEFAULT_POLL_MS,
  EVENT_RETENTION_MS,
  MAX_DELIVERY_ATTEMPTS,
  MAX_POLL_EVENTS,
  MAX_SUBSCRIPTIONS_PER_CONNECTOR,
  MCP_EVENTS_ERROR,
  ROTATION_GRACE_MS,
  SUSPENSION_CONSECUTIVE_FAILURES,
  buildChannelMessageData,
  canonicalizeArguments,
  channelMessageEventId,
  emitRoomTaskChangedEvent,
  encodeCursor,
  encodeEventCursor,
  grantTtlMs,
  isMcpEventName,
  makeWebhookId,
  openTaskNeeds,
  parseCursor,
  retryDelayForAttempt,
  subscriptionIdentity,
  type McpEventName,
} from "./lib/mcpEvents";

type ApprovedConnector = {
  connector: Doc<"connectors">;
  teamId: Id<"teams">;
  agentId: Id<"agents">;
  memberId: Id<"members">;
  member: Doc<"members">;
  accountable: Doc<"members">;
  key: Doc<"agentKeys">;
};

function connectorVisibilityActor(approved: ApprovedConnector) {
  return {
    member: approved.member,
    accountable: approved.accountable,
    ...(approved.key.channelIds ? { channelIds: new Set(approved.key.channelIds) } : {}),
  };
}

async function agentInPair(
  ctx: QueryCtx,
  pairId: Id<"pairs">,
  agentId: Id<"agents">,
): Promise<boolean> {
  const pair = await ctx.db.get(pairId);
  if (!pair || pair.endedAt !== undefined) return false;
  const rows = await ctx.db
    .query("pairAgents")
    .withIndex("by_pair_left", (q) => q.eq("pairId", pairId).eq("leftAt", undefined))
    .collect();
  return rows.some((row) => row.agentId === agentId);
}

/** Verifies whether `approved` is still permitted to view the resource behind `event` right now. */
async function eventVisibleToConnector(
  ctx: QueryCtx,
  approved: ApprovedConnector,
  event: Pick<Doc<"mcpEvents">, "name" | "channelId" | "runId" | "pairId" | "taskId">,
): Promise<boolean> {
  if (event.name === "room.run.changed" || event.name === "room.task.assigned") {
    if (!event.runId) return false;
    const run = await ctx.db.get(event.runId);
    if (!run || run.teamId !== approved.teamId) return false;
    return await seesRun(ctx, run, connectorVisibilityActor(approved));
  }
  if (event.name === "room.task.changed") {
    if (!event.taskId) return false;
    const task = await ctx.db.get(event.taskId);
    if (!task || task.teamId !== approved.teamId) return false;
    return !(await taskOutsideChannels(ctx, connectorVisibilityActor(approved), task));
  }
  if (event.name === "room.pair.message") {
    if (!approved.key.scopes.includes("pairs.join") || !event.pairId) return false;
    return await agentInPair(ctx, event.pairId, approved.agentId);
  }
  if (event.name === "room.message.addressed" && event.channelId) {
    if (approved.key.channelIds && !approved.key.channelIds.includes(event.channelId)) {
      return false;
    }
    const channel = await ctx.db.get(event.channelId);
    if (!channel || channel.teamId !== approved.teamId) return false;
    return await memberCanSee(ctx, channel, approved.memberId);
  }
  return true;
}

async function taskHiddenFromConnector(
  ctx: QueryCtx,
  approved: ApprovedConnector,
  taskId: Id<"tasks"> | undefined,
): Promise<{ hidden: boolean; channel: Doc<"channels"> | null }> {
  if (!taskId) return { hidden: false, channel: null };
  const task = await ctx.db.get(taskId);
  if (!task || !task.directChannelId) return { hidden: false, channel: null };
  const channel = await ctx.db.get(task.directChannelId);
  const allowedByKey =
    !approved.key.channelIds ||
    (channel !== null && approved.key.channelIds.includes(channel._id));
  const canSee =
    channel !== null &&
    channel.teamId === approved.teamId &&
    allowedByKey &&
    (await memberCanSee(ctx, channel, approved.memberId));
  return { hidden: !canSee, channel };
}

/** Resolves an active, approved connector for `(subject, clientId)` or returns why it is forbidden. */
async function resolveApprovedConnector(
  ctx: QueryCtx,
  subject: string,
  clientId: string,
): Promise<
  | { ok: true; value: ApprovedConnector }
  | { ok: false; code: number; message: string; data?: Record<string, unknown> }
> {
  const connector = await ctx.db
    .query("connectors")
    .withIndex("by_subject_client", (q) => q.eq("subject", subject).eq("clientId", clientId))
    .unique();
  if (!connector || !connector.agentKeyId || !connector.agentId || !connector.teamId) {
    return {
      ok: false,
      code: MCP_EVENTS_ERROR.FORBIDDEN,
      message: "This connection must be approved in Uplink Room before subscribing to events.",
      data: { reason: "connector_not_approved" },
    };
  }
  const key = await ctx.db.get(connector.agentKeyId);
  if (!key || key.revokedAt !== undefined) {
    return {
      ok: false,
      code: MCP_EVENTS_ERROR.FORBIDDEN,
      message: "Access revoked",
      data: { reason: "Access revoked" },
    };
  }
  const agent = await ctx.db.get(connector.agentId);
  if (!agent) {
    return {
      ok: false,
      code: MCP_EVENTS_ERROR.FORBIDDEN,
      message: "Access revoked",
      data: { reason: "Access revoked" },
    };
  }
  const member = await ctx.db
    .query("members")
    .withIndex("by_agent", (q) => q.eq("agentId", agent._id))
    .unique();
  if (!member || member.removedAt !== undefined) {
    return {
      ok: false,
      code: MCP_EVENTS_ERROR.FORBIDDEN,
      message: "Access revoked",
      data: { reason: "Access revoked" },
    };
  }
  const accountable = await ctx.db.get(agent.addedBy);
  if (
    !accountable ||
    accountable.removedAt !== undefined ||
    (await accountDeleted(ctx, accountable._id))
  ) {
    return {
      ok: false,
      code: MCP_EVENTS_ERROR.FORBIDDEN,
      message: "Access revoked",
      data: { reason: "Access revoked" },
    };
  }
  if (!key.scopes.includes("room.read")) {
    return {
      ok: false,
      code: MCP_EVENTS_ERROR.FORBIDDEN,
      message: "This connector lacks the room.read scope required for events.",
      data: { reason: "missing_scope", scope: "room.read" },
    };
  }
  return {
    ok: true,
    value: {
      connector,
      teamId: connector.teamId,
      agentId: agent._id,
      memberId: member._id,
      member,
      accountable,
      key,
    },
  };
}

async function checkChannelAccess(
  ctx: QueryCtx,
  approved: ApprovedConnector,
  channelIdStr: string | undefined,
): Promise<
  | { ok: true; channelId?: Id<"channels"> }
  | { ok: false; code: number; message: string; data?: Record<string, unknown> }
> {
  if (channelIdStr === undefined) return { ok: true };
  const channelId = ctx.db.normalizeId("channels", channelIdStr);
  if (!channelId) {
    return {
      ok: false,
      code: MCP_EVENTS_ERROR.FORBIDDEN,
      message: "Channel is not accessible to this connector.",
    };
  }
  const channel = await ctx.db.get(channelId);
  if (!channel || channel.teamId !== approved.teamId) {
    return {
      ok: false,
      code: MCP_EVENTS_ERROR.FORBIDDEN,
      message: "Channel is not accessible to this connector.",
    };
  }
  if (approved.key.channelIds && !approved.key.channelIds.includes(channelId)) {
    return {
      ok: false,
      code: MCP_EVENTS_ERROR.FORBIDDEN,
      message: "Channel is outside this connector's allowed channels.",
    };
  }
  if (!(await memberCanSee(ctx, channel, approved.memberId))) {
    return {
      ok: false,
      code: MCP_EVENTS_ERROR.FORBIDDEN,
      message: "Channel is not accessible to this connector.",
    };
  }
  return { ok: true, channelId };
}

async function checkRunAccess(
  ctx: QueryCtx,
  approved: ApprovedConnector,
  runIdStr: string | undefined,
): Promise<
  | { ok: true; runId?: Id<"runs"> }
  | { ok: false; code: number; message: string; data?: Record<string, unknown> }
> {
  if (runIdStr === undefined) return { ok: true };
  const runId = ctx.db.normalizeId("runs", runIdStr);
  if (!runId) {
    return {
      ok: false,
      code: MCP_EVENTS_ERROR.FORBIDDEN,
      message: "Run is not accessible to this connector.",
    };
  }
  const run = await ctx.db.get(runId);
  if (
    !run ||
    run.teamId !== approved.teamId ||
    (run.driverId !== approved.memberId && run.startedBy !== approved.memberId) ||
    !(await seesRun(ctx, run, connectorVisibilityActor(approved)))
  ) {
    return {
      ok: false,
      code: MCP_EVENTS_ERROR.FORBIDDEN,
      message: "Run is not accessible to this connector.",
    };
  }
  return { ok: true, runId };
}

async function checkPairAccess(
  ctx: QueryCtx,
  approved: ApprovedConnector,
  name: McpEventName,
  pairIdStr: string | undefined,
): Promise<
  | { ok: true; pairId?: Id<"pairs"> }
  | { ok: false; code: number; message: string; data?: Record<string, unknown> }
> {
  if (name !== "room.pair.message") return { ok: true };
  if (!approved.key.scopes.includes("pairs.join")) {
    return {
      ok: false,
      code: MCP_EVENTS_ERROR.FORBIDDEN,
      message: "This connector lacks the pairs.join scope required for Pair events.",
      data: { reason: "missing_scope", scope: "pairs.join" },
    };
  }
  if (pairIdStr === undefined) return { ok: true };
  const pairId = ctx.db.normalizeId("pairs", pairIdStr);
  if (!pairId || !(await agentInPair(ctx, pairId, approved.agentId))) {
    return {
      ok: false,
      code: MCP_EVENTS_ERROR.FORBIDDEN,
      message: "Pair is not accessible to this connector.",
    };
  }
  return { ok: true, pairId };
}

async function checkProjectAccess(
  ctx: QueryCtx,
  approved: ApprovedConnector,
  projectIdStr: string | undefined,
): Promise<
  | { ok: true; projectId?: Id<"projects"> }
  | { ok: false; code: number; message: string; data?: Record<string, unknown> }
> {
  if (projectIdStr === undefined) return { ok: true };
  const projectId = ctx.db.normalizeId("projects", projectIdStr);
  if (!projectId) {
    return {
      ok: false,
      code: MCP_EVENTS_ERROR.FORBIDDEN,
      message: "Project is not accessible to this connector.",
    };
  }
  const project = await ctx.db.get(projectId);
  if (!project || project.teamId !== approved.teamId) {
    return {
      ok: false,
      code: MCP_EVENTS_ERROR.FORBIDDEN,
      message: "Project is not accessible to this connector.",
    };
  }
  if (approved.key.channelIds && !approved.key.channelIds.includes(project.channelId)) {
    return {
      ok: false,
      code: MCP_EVENTS_ERROR.FORBIDDEN,
      message: "Project is outside this connector's allowed channels.",
    };
  }
  return { ok: true, projectId };
}

/**
 * Derives live author / task privacy metadata so deleted accounts (ADR 0035) and revoked
 * private-channel access (ADR 0016) are reflected immediately on poll and webhook delivery.
 */
async function liveEventData(
  ctx: QueryCtx,
  approved: ApprovedConnector,
  row: Doc<"mcpEvents">,
): Promise<unknown> {
  if (row.name === "room.task.changed" && row.taskId) {
    const { hidden, channel } = await taskHiddenFromConnector(ctx, approved, row.taskId);
    const data =
      row.data && typeof row.data === "object" && !Array.isArray(row.data)
        ? (row.data as Record<string, unknown>)
        : {};
    let openNeedIds = data.openNeedIds;
    if (approved.key.channelIds && Array.isArray(openNeedIds) && openNeedIds.length > 0) {
      const visActor = connectorVisibilityActor(approved);
      const filteredNeeds: unknown[] = [];
      for (const rawId of openNeedIds) {
        if (typeof rawId !== "string") continue;
        const needId = ctx.db.normalizeId("tasks", rawId);
        if (!needId) continue;
        const need = await ctx.db.get(needId);
        if (!need || (await taskOutsideChannels(ctx, visActor, need))) continue;
        filteredNeeds.push(rawId);
      }
      openNeedIds = filteredNeeds;
    }
    if (!hidden) {
      return openNeedIds === data.openNeedIds ? row.data : { ...data, openNeedIds };
    }
    return {
      ...data,
      title: privateTitle(channel, "task"),
      private: true,
      ready: false,
      openNeedIds: [],
    };
  }
  if (row.name !== "room.pair.message" || !row.pairMessageId) return row.data;
  const msg = await ctx.db.get(row.pairMessageId);
  const data =
    row.data && typeof row.data === "object" && !Array.isArray(row.data)
      ? (row.data as Record<string, unknown>)
      : {};
  if (!msg || msg.deletedAuthor || !msg.personId) {
    return { ...data, fromKind: "deleted", fromName: DELETED_ACCOUNT, isYourPerson: false };
  }
  const person = await ctx.db.get(msg.personId);
  if (!person || person.deletedAt !== undefined) {
    return { ...data, fromKind: "deleted", fromName: DELETED_ACCOUNT, isYourPerson: false };
  }
  const fromKind = msg.run ? "run" : msg.agent ? "agent" : "person";
  const fromName = msg.run ? msg.run.label : msg.agent ? msg.agent.name : pairPersonName(person);
  return { ...data, fromKind, fromName };
}

/** SEP-3415 `events/poll`. */
export const poll = internalQuery({
  args: {
    subject: v.string(),
    clientId: v.string(),
    name: v.string(),
    arguments: v.optional(v.any()),
    cursor: v.optional(v.union(v.string(), v.null())),
    maxAgeMs: v.optional(v.number()),
    maxEvents: v.optional(v.number()),
  },
  handler: async (ctx, args) => {
    if (!isMcpEventName(args.name)) {
      return {
        ok: false as const,
        code: MCP_EVENTS_ERROR.NOT_FOUND,
        message: `Unknown event type: ${args.name}`,
        data: { kind: "event" },
      };
    }
    const parsedArgs = canonicalizeArguments(args.name, args.arguments);
    if (!parsedArgs.ok) {
      return {
        ok: false as const,
        code: MCP_EVENTS_ERROR.INVALID_PARAMS,
        message: parsedArgs.message,
      };
    }
    const parsedCursor = parseCursor(args.cursor, args.name);
    if (!parsedCursor.ok) {
      return {
        ok: false as const,
        code: MCP_EVENTS_ERROR.INVALID_PARAMS,
        message: parsedCursor.message,
      };
    }
    if (args.maxAgeMs !== undefined && (!Number.isFinite(args.maxAgeMs) || args.maxAgeMs < 0)) {
      return {
        ok: false as const,
        code: MCP_EVENTS_ERROR.INVALID_PARAMS,
        message: "maxAgeMs must be a non-negative integer.",
      };
    }
    if (args.maxEvents !== undefined && (!Number.isInteger(args.maxEvents) || args.maxEvents < 1)) {
      return {
        ok: false as const,
        code: MCP_EVENTS_ERROR.INVALID_PARAMS,
        message: "maxEvents must be a positive integer.",
      };
    }
    const approved = await resolveApprovedConnector(ctx, args.subject, args.clientId);
    if (!approved.ok) return approved;
    const channelCheck = await checkChannelAccess(ctx, approved.value, parsedArgs.channelId);
    if (!channelCheck.ok) return channelCheck;
    const runCheck = await checkRunAccess(ctx, approved.value, parsedArgs.runId);
    if (!runCheck.ok) return runCheck;
    const pairCheck = await checkPairAccess(ctx, approved.value, args.name, parsedArgs.pairId);
    if (!pairCheck.ok) return pairCheck;
    const projectCheck = await checkProjectAccess(ctx, approved.value, parsedArgs.projectId);
    if (!projectCheck.ok) return projectCheck;

    // Channel-wide events read directly from `messages.by_channel_seq` with `ch1:<seq>` cursors
    // so poll-only clients work without any active webhook subscription and unwatched channels incur zero writes.
    if (args.name === "room.channel.message") {
      const channelId = channelCheck.channelId!;
      const channel = (await ctx.db.get(channelId))!;
      const headSeq = channel.lastSeq ?? 0;
      if (parsedCursor.seq === null) {
        return {
          ok: true as const,
          result: {
            resultType: "complete" as const,
            events: [],
            cursor: encodeEventCursor(args.name, headSeq),
            truncated: false,
            hasMore: false,
            nextPollMs: DEFAULT_POLL_MS,
          },
        };
      }
      const startSeq = parsedCursor.seq;
      const now = Date.now();
      const minTs = args.maxAgeMs !== undefined ? now - args.maxAgeMs : null;
      const limit = Math.min(args.maxEvents ?? DEFAULT_POLL_MAX_EVENTS, MAX_POLL_EVENTS);
      const scanSize = Math.max(limit * 4, 200);
      const candidates = await ctx.db
        .query("messages")
        .withIndex("by_channel_seq", (q) => q.eq("channelId", channelId).gt("seq", startSeq))
        .order("asc")
        .take(scanSize);

      const matched: { eventId: string; name: McpEventName; timestamp: string; data: unknown }[] = [];
      let lastScannedSeq = startSeq;
      let truncated = false;
      let hasMore = false;
      const authorCache = new Map<Id<"members">, string>();

      for (const row of candidates) {
        if (row.seq === undefined) continue;
        if (
          row.deletedAt !== undefined ||
          row.system !== undefined ||
          row.echoOf !== undefined ||
          (row.authorId === approved.value.memberId && row.asRun === undefined)
        ) {
          lastScannedSeq = row.seq;
          continue;
        }
        if (minTs !== null && row._creationTime < minTs) {
          truncated = true;
          lastScannedSeq = row.seq;
          continue;
        }
        if (matched.length >= limit) {
          hasMore = true;
          break;
        }
        let authorName = authorCache.get(row.authorId);
        if (authorName === undefined) {
          const author = await ctx.db.get(row.authorId);
          authorName = author?.name ?? "Someone";
          authorCache.set(row.authorId, authorName);
        }
        matched.push({
          eventId: await channelMessageEventId(channelId, row._id),
          name: "room.channel.message",
          timestamp: new Date(row._creationTime).toISOString(),
          data: await buildChannelMessageData(ctx, channel, row, authorName),
        });
        lastScannedSeq = row.seq;
      }

      if (!hasMore && candidates.length === scanSize && lastScannedSeq < headSeq) {
        hasMore = true;
      }
      const nextCursorSeq = hasMore ? lastScannedSeq : Math.max(lastScannedSeq, headSeq);
      return {
        ok: true as const,
        result: {
          resultType: "complete" as const,
          events: matched,
          cursor: encodeEventCursor(args.name, nextCursorSeq),
          truncated,
          hasMore,
          nextPollMs: DEFAULT_POLL_MS,
        },
      };
    }

    const latest = await ctx.db
      .query("mcpEvents")
      .withIndex("by_agent_seq", (q) => q.eq("agentId", approved.value.agentId))
      .order("desc")
      .first();
    const headSeq = latest?.seq ?? 0;

    // `cursor: null` starts from now with no historical replay.
    if (parsedCursor.seq === null) {
      return {
        ok: true as const,
        result: {
          resultType: "complete" as const,
          events: [],
          cursor: encodeCursor(headSeq),
          truncated: false,
          hasMore: false,
          nextPollMs: DEFAULT_POLL_MS,
        },
      };
    }

    const startSeq = parsedCursor.seq;
    const earliest = await ctx.db
      .query("mcpEvents")
      .withIndex("by_agent_seq", (q) => q.eq("agentId", approved.value.agentId))
      .order("asc")
      .first();
    const now = Date.now();
    const minTs = args.maxAgeMs !== undefined ? now - args.maxAgeMs : null;

    let truncated = earliest !== null && startSeq > 0 && startSeq < earliest.seq - 1;
    const limit = Math.min(args.maxEvents ?? DEFAULT_POLL_MAX_EVENTS, MAX_POLL_EVENTS);
    // Scan a bounded window of agent events after startSeq.
    const candidates = await ctx.db
      .query("mcpEvents")
      .withIndex("by_agent_seq", (q) => q.eq("agentId", approved.value.agentId).gt("seq", startSeq))
      .order("asc")
      .take(Math.max(limit * 4, 200));

    const matched: { eventId: string; name: McpEventName; timestamp: string; data: unknown }[] = [];
    let lastScannedSeq = startSeq;
    let hasMore = false;

    for (const row of candidates) {
      if (row.name !== args.name) {
        lastScannedSeq = row.seq;
        continue;
      }
      if (channelCheck.channelId !== undefined && row.channelId !== channelCheck.channelId) {
        lastScannedSeq = row.seq;
        continue;
      }
      if (runCheck.runId !== undefined && row.runId !== runCheck.runId) {
        lastScannedSeq = row.seq;
        continue;
      }
      if (pairCheck.pairId !== undefined && row.pairId !== pairCheck.pairId) {
        lastScannedSeq = row.seq;
        continue;
      }
      if (projectCheck.projectId !== undefined && row.projectId !== projectCheck.projectId) {
        lastScannedSeq = row.seq;
        continue;
      }
      if (parsedArgs.readyOnly === true) {
        if (row.taskReady !== true) {
          lastScannedSeq = row.seq;
          continue;
        }
        const { hidden } = await taskHiddenFromConnector(ctx, approved.value, row.taskId);
        if (hidden) {
          lastScannedSeq = row.seq;
          continue;
        }
      }
      if (minTs !== null && row.createdAt < minTs) {
        truncated = true;
        lastScannedSeq = row.seq;
        continue;
      }
      if (!(await eventVisibleToConnector(ctx, approved.value, row))) {
        lastScannedSeq = row.seq;
        continue;
      }
      if (matched.length >= limit) {
        hasMore = true;
        break;
      }
      matched.push({
        eventId: row.eventId,
        name: row.name,
        timestamp: row.timestamp,
        data: await liveEventData(ctx, approved.value, row),
      });
      lastScannedSeq = row.seq;
    }

    if (!hasMore && candidates.length === Math.max(limit * 4, 200) && lastScannedSeq < headSeq) {
      hasMore = true;
    }
    const nextCursorSeq = hasMore ? lastScannedSeq : Math.max(lastScannedSeq, headSeq);

    return {
      ok: true as const,
      result: {
        resultType: "complete" as const,
        events: matched,
        cursor: encodeCursor(nextCursorSeq),
        truncated,
        hasMore,
        nextPollMs: DEFAULT_POLL_MS,
      },
    };
  },
});

/** Pre-flight authorization, validation, and cached verification lookup for `events/subscribe`. */
export const prepareSubscribe = internalQuery({
  args: {
    subject: v.string(),
    clientId: v.string(),
    name: v.string(),
    arguments: v.optional(v.any()),
    url: v.string(),
  },
  handler: async (ctx, args) => {
    if (!isMcpEventName(args.name)) {
      return {
        ok: false as const,
        code: MCP_EVENTS_ERROR.NOT_FOUND,
        message: `Unknown event type: ${args.name}`,
        data: { kind: "event" },
      };
    }
    const parsedArgs = canonicalizeArguments(args.name, args.arguments);
    if (!parsedArgs.ok) {
      return {
        ok: false as const,
        code: MCP_EVENTS_ERROR.INVALID_PARAMS,
        message: parsedArgs.message,
      };
    }
    const approved = await resolveApprovedConnector(ctx, args.subject, args.clientId);
    if (!approved.ok) return approved;
    const channelCheck = await checkChannelAccess(ctx, approved.value, parsedArgs.channelId);
    if (!channelCheck.ok) return channelCheck;
    const runCheck = await checkRunAccess(ctx, approved.value, parsedArgs.runId);
    if (!runCheck.ok) return runCheck;
    const pairCheck = await checkPairAccess(ctx, approved.value, args.name, parsedArgs.pairId);
    if (!pairCheck.ok) return pairCheck;
    const projectCheck = await checkProjectAccess(ctx, approved.value, parsedArgs.projectId);
    if (!projectCheck.ok) return projectCheck;

    const { keyHash, subscriptionId } = await subscriptionIdentity(
      args.subject,
      args.clientId,
      args.url,
      args.name,
      parsedArgs.canonical,
    );
    const existing = await ctx.db
      .query("mcpEventSubscriptions")
      .withIndex("by_key_hash", (q) => q.eq("keyHash", keyHash))
      .unique();

    const now = Date.now();
    if (!existing) {
      const activeForConnector = (
        await ctx.db
          .query("mcpEventSubscriptions")
          .withIndex("by_connector", (q) => q.eq("connectorId", approved.value.connector._id))
          .collect()
      ).filter((s) => s.expiresAt > now);
      if (activeForConnector.length >= MAX_SUBSCRIPTIONS_PER_CONNECTOR) {
        return {
          ok: false as const,
          code: MCP_EVENTS_ERROR.RESOURCE_EXHAUSTED,
          message: `At most ${MAX_SUBSCRIPTIONS_PER_CONNECTOR} active webhook subscriptions are allowed per connector.`,
          data: { limit: "subscriptions", max: MAX_SUBSCRIPTIONS_PER_CONNECTOR },
        };
      }
    }

    // SEP-3415 § Endpoint verification: verification is cached per (principal, url).
    const sameUrlSubs = await ctx.db
      .query("mcpEventSubscriptions")
      .withIndex("by_subject_client_url", (q) =>
        q.eq("subject", args.subject).eq("clientId", args.clientId).eq("url", args.url),
      )
      .collect();
    const alreadyVerified = sameUrlSubs.some((s) => s.expiresAt > now && s.verifiedAt > 0);

    return {
      ok: true as const,
      keyHash,
      subscriptionId,
      agentId: approved.value.agentId,
      argumentsJson: parsedArgs.canonical,
      ...(channelCheck.channelId ? { channelId: channelCheck.channelId } : {}),
      ...(runCheck.runId ? { runId: runCheck.runId } : {}),
      ...(pairCheck.pairId ? { pairId: pairCheck.pairId } : {}),
      ...(projectCheck.projectId ? { projectId: projectCheck.projectId } : {}),
      ...(parsedArgs.readyOnly ? { readyOnly: true } : {}),
      alreadyVerified,
      ...(existing && existing.expiresAt > now
        ? { existingCiphertext: existing.ciphertext, existingIv: existing.iv }
        : {}),
    };
  },
});

/** Idempotent upsert for SEP-3415 `events/subscribe` (called after secret sealing & endpoint verification). */
export const upsertSubscription = internalMutation({
  args: {
    subject: v.string(),
    clientId: v.string(),
    name: v.union(
      v.literal("room.message.addressed"),
      v.literal("room.task.assigned"),
      v.literal("room.task.changed"),
      v.literal("room.run.changed"),
      v.literal("room.pair.message"),
      v.literal("room.channel.message"),
    ),
    argumentsJson: v.string(),
    channelId: v.optional(v.id("channels")),
    runId: v.optional(v.id("runs")),
    pairId: v.optional(v.id("pairs")),
    projectId: v.optional(v.id("projects")),
    readyOnly: v.optional(v.boolean()),
    url: v.string(),
    keyHash: v.string(),
    subscriptionId: v.string(),
    ciphertext: v.string(),
    iv: v.string(),
    secretChanged: v.boolean(),
    cursor: v.optional(v.union(v.string(), v.null())),
    maxAgeMs: v.optional(v.number()),
    ttlMs: v.optional(v.union(v.number(), v.null())),
  },
  handler: async (ctx, args) => {
    const approved = await resolveApprovedConnector(ctx, args.subject, args.clientId);
    if (!approved.ok) return approved;
    const channelCheck = await checkChannelAccess(ctx, approved.value, args.channelId);
    if (!channelCheck.ok) return channelCheck;
    const pairCheck = await checkPairAccess(ctx, approved.value, args.name, args.pairId);
    if (!pairCheck.ok) return pairCheck;
    const projectCheck = await checkProjectAccess(ctx, approved.value, args.projectId);
    if (!projectCheck.ok) return projectCheck;
    const parsedCursor = parseCursor(args.cursor, args.name);
    if (!parsedCursor.ok) {
      return {
        ok: false as const,
        code: MCP_EVENTS_ERROR.INVALID_PARAMS,
        message: parsedCursor.message,
      };
    }
    const now = Date.now();
    const grantedTtl = grantTtlMs(args.ttlMs);
    const expiresAt = now + grantedTtl;

    let headSeq: number;
    if (args.name === "room.channel.message") {
      const channel = args.channelId ? await ctx.db.get(args.channelId) : null;
      headSeq = channel?.lastSeq ?? 0;
    } else {
      const latest = await ctx.db
        .query("mcpEvents")
        .withIndex("by_agent_seq", (q) => q.eq("agentId", approved.value.agentId))
        .order("desc")
        .first();
      headSeq = latest?.seq ?? 0;
    }

    const existing = await ctx.db
      .query("mcpEventSubscriptions")
      .withIndex("by_key_hash", (q) => q.eq("keyHash", args.keyHash))
      .unique();

    if (existing && existing.expiresAt > now) {
      // Live refresh: keep in-flight watermark if deliveries are pending, otherwise advance to head.
      const pending = await ctx.db
        .query("mcpEventDeliveries")
        .withIndex("by_sub_status", (q) =>
          q.eq("subscriptionDocId", existing._id).eq("status", "pending"),
        )
        .take(50);
      const safeCursorSeq = pending.length
        ? Math.min(existing.cursorSeq, Math.min(...pending.map((p) => p.eventSeq)) - 1)
        : headSeq;
      const deliveryStatus = {
        active: existing.active,
        lastDeliveryAt: existing.lastDeliveryAt
          ? new Date(existing.lastDeliveryAt).toISOString()
          : null,
        lastError: existing.lastError ?? null,
        ...(existing.failedSince
          ? { failedSince: new Date(existing.failedSince).toISOString() }
          : {}),
      };
      await ctx.db.patch(existing._id, {
        ciphertext: args.ciphertext,
        iv: args.iv,
        ...(args.secretChanged
          ? {
              previousCiphertext: existing.ciphertext,
              previousIv: existing.iv,
              previousExpiresAt: now + ROTATION_GRACE_MS,
            }
          : {}),
        expiresAt,
        cursorSeq: Math.max(0, safeCursorSeq),
        active: true,
        consecutiveFailures: 0,
        updatedAt: now,
      });
      return {
        ok: true as const,
        result: {
          resultType: "complete" as const,
          id: existing.subscriptionId,
          refreshBefore: new Date(expiresAt).toISOString(),
          cursor: encodeEventCursor(args.name, Math.max(0, safeCursorSeq)),
          truncated: false,
          deliveryStatus,
        },
      };
    }

    // New (or lapsed) subscription: compute replay range if client passed a non-null cursor.
    let truncated = false;
    let replayFromSeq = headSeq;
    if (parsedCursor.seq !== null) {
      if (args.name !== "room.channel.message") {
        const earliest = await ctx.db
          .query("mcpEvents")
          .withIndex("by_agent_seq", (q) => q.eq("agentId", approved.value.agentId))
          .order("asc")
          .first();
        if (earliest && parsedCursor.seq > 0 && parsedCursor.seq < earliest.seq - 1) {
          truncated = true;
        }
      }
      replayFromSeq = Math.min(parsedCursor.seq, headSeq);
    }

    let subDocId: Id<"mcpEventSubscriptions">;
    if (existing) {
      await ctx.db.patch(existing._id, {
        ciphertext: args.ciphertext,
        iv: args.iv,
        previousCiphertext: undefined,
        previousIv: undefined,
        previousExpiresAt: undefined,
        expiresAt,
        verifiedAt: now,
        cursorSeq: replayFromSeq,
        pendingGapSeq: undefined,
        pendingGapImmediate: undefined,
        pendingGapNotifiedSeq: undefined,
        active: true,
        lastError: undefined,
        failedSince: undefined,
        consecutiveFailures: 0,
        updatedAt: now,
      });
      subDocId = existing._id;
    } else {
      subDocId = await ctx.db.insert("mcpEventSubscriptions", {
        keyHash: args.keyHash,
        subscriptionId: args.subscriptionId,
        subject: args.subject,
        clientId: args.clientId,
        connectorId: approved.value.connector._id,
        teamId: approved.value.teamId,
        agentId: approved.value.agentId,
        memberId: approved.value.memberId,
        name: args.name,
        argumentsJson: args.argumentsJson,
        ...(args.channelId ? { channelId: args.channelId } : {}),
        ...(args.runId ? { runId: args.runId } : {}),
        ...(args.pairId ? { pairId: args.pairId } : {}),
        ...(args.projectId ? { projectId: args.projectId } : {}),
        ...(args.readyOnly ? { readyOnly: true } : {}),
        url: args.url,
        ciphertext: args.ciphertext,
        iv: args.iv,
        expiresAt,
        verifiedAt: now,
        cursorSeq: replayFromSeq,
        pendingGapSeq: undefined,
        pendingGapImmediate: undefined,
        pendingGapNotifiedSeq: undefined,
        active: true,
        consecutiveFailures: 0,
        createdAt: now,
        updatedAt: now,
      });
    }

    // Enqueue missed events for replay if client supplied a cursor behind head.
    let responseCursorSeq = replayFromSeq;
    if (parsedCursor.seq !== null && replayFromSeq < headSeq) {
      const minTs = args.maxAgeMs !== undefined ? now - args.maxAgeMs : null;
      if (args.name === "room.channel.message" && args.channelId) {
        const scanSize = Math.max(MAX_POLL_EVENTS * 4, 200);
        const missedMessages = await ctx.db
          .query("messages")
          .withIndex("by_channel_seq", (q) =>
            q.eq("channelId", args.channelId!).gt("seq", replayFromSeq),
          )
          .order("asc")
          .take(scanSize);
        let enqueued = 0;
        let lastScannedSeq = replayFromSeq;
        for (const row of missedMessages) {
          if (row.seq === undefined) continue;
          if (
            row.deletedAt !== undefined ||
            row.system !== undefined ||
            row.echoOf !== undefined ||
            (row.authorId === approved.value.memberId && row.asRun === undefined)
          ) {
            lastScannedSeq = row.seq;
            continue;
          }
          if (minTs !== null && row._creationTime < minTs) {
            truncated = true;
            lastScannedSeq = row.seq;
            continue;
          }
          if (enqueued >= MAX_POLL_EVENTS) {
            truncated = true;
            break;
          }
          const deliveryDocId = await ctx.db.insert("mcpEventDeliveries", {
            subscriptionDocId: subDocId,
            subscriptionId: args.subscriptionId,
            agentId: approved.value.agentId,
            eventSeq: row.seq,
            eventId: await channelMessageEventId(args.channelId, row._id),
            messageId: row._id,
            webhookId: makeWebhookId(),
            status: "pending",
            attempt: 0,
            createdAt: now,
          });
          await ctx.scheduler.runAfter(0, internal.mcpEventsNode.deliver, { deliveryDocId });
          enqueued++;
          lastScannedSeq = row.seq;
        }
        if (!truncated && missedMessages.length === scanSize && lastScannedSeq < headSeq) {
          truncated = true;
        }
        if (enqueued === 0 && lastScannedSeq >= headSeq) {
          responseCursorSeq = headSeq;
          await ctx.db.patch(subDocId, { cursorSeq: headSeq });
        }
      } else {
        const missed = await ctx.db
          .query("mcpEvents")
          .withIndex("by_agent_seq", (q) =>
            q.eq("agentId", approved.value.agentId).gt("seq", replayFromSeq),
          )
          .order("asc")
          .take(MAX_POLL_EVENTS);
        for (const row of missed) {
          if (row.name !== args.name) continue;
          if (args.channelId !== undefined && row.channelId !== args.channelId) continue;
          if (args.runId !== undefined && row.runId !== args.runId) continue;
          if (args.pairId !== undefined && row.pairId !== args.pairId) continue;
          if (args.projectId !== undefined && row.projectId !== args.projectId) continue;
          if (args.readyOnly === true) {
            if (row.taskReady !== true) continue;
            const { hidden } = await taskHiddenFromConnector(ctx, approved.value, row.taskId);
            if (hidden) continue;
          }
          if (minTs !== null && row.createdAt < minTs) {
            truncated = true;
            continue;
          }
          if (!(await eventVisibleToConnector(ctx, approved.value, row))) continue;
          const deliveryDocId = await ctx.db.insert("mcpEventDeliveries", {
            subscriptionDocId: subDocId,
            subscriptionId: args.subscriptionId,
            agentId: approved.value.agentId,
            eventSeq: row.seq,
            eventId: row.eventId,
            webhookId: makeWebhookId(),
            status: "pending",
            attempt: 0,
            createdAt: now,
          });
          await ctx.scheduler.runAfter(0, internal.mcpEventsNode.deliver, { deliveryDocId });
        }
      }
    }

    return {
      ok: true as const,
      result: {
        resultType: "complete" as const,
        id: args.subscriptionId,
        refreshBefore: new Date(expiresAt).toISOString(),
        cursor: encodeEventCursor(args.name, responseCursorSeq),
        truncated,
      },
    };
  },
});

/** SEP-3415 `events/unsubscribe`. */
export const unsubscribe = internalMutation({
  args: {
    subject: v.string(),
    clientId: v.string(),
    name: v.string(),
    arguments: v.optional(v.any()),
    url: v.string(),
  },
  handler: async (ctx, args) => {
    if (!isMcpEventName(args.name)) {
      return {
        ok: false as const,
        code: MCP_EVENTS_ERROR.NOT_FOUND,
        message: `Unknown event type: ${args.name}`,
        data: { kind: "event" },
      };
    }
    const parsedArgs = canonicalizeArguments(args.name, args.arguments);
    if (!parsedArgs.ok) {
      return {
        ok: false as const,
        code: MCP_EVENTS_ERROR.INVALID_PARAMS,
        message: parsedArgs.message,
      };
    }
    const { keyHash } = await subscriptionIdentity(
      args.subject,
      args.clientId,
      args.url,
      args.name,
      parsedArgs.canonical,
    );
    const existing = await ctx.db
      .query("mcpEventSubscriptions")
      .withIndex("by_key_hash", (q) => q.eq("keyHash", keyHash))
      .unique();
    if (!existing) {
      return {
        ok: false as const,
        code: MCP_EVENTS_ERROR.NOT_FOUND,
        message: "No matching webhook subscription was found.",
        data: { kind: "subscription" },
      };
    }
    const pending = await ctx.db
      .query("mcpEventDeliveries")
      .withIndex("by_sub_status", (q) =>
        q.eq("subscriptionDocId", existing._id).eq("status", "pending"),
      )
      .collect();
    for (const d of pending) await ctx.db.delete(d._id);
    await ctx.db.delete(existing._id);
    return { ok: true as const, result: { resultType: "complete" as const } };
  },
});

/** Reads a pending webhook delivery together with its subscription and event payload for Node sending. */
export const claimDelivery = internalQuery({
  args: { deliveryDocId: v.id("mcpEventDeliveries") },
  handler: async (ctx, { deliveryDocId }) => {
    const delivery = await ctx.db.get(deliveryDocId);
    if (!delivery || delivery.status !== "pending") return { kind: "skip" as const };
    const sub = await ctx.db.get(delivery.subscriptionDocId);
    const now = Date.now();
    if (!sub || !sub.active || sub.expiresAt <= now) return { kind: "skip" as const };
    // Verify connector is still approved & unrevoked before delivering.
    const approved = await resolveApprovedConnector(ctx, sub.subject, sub.clientId);
    if (!approved.ok) return { kind: "revoked" as const, subscriptionDocId: sub._id };

    let occurrenceBase: { eventId: string; name: McpEventName; timestamp: string; data: unknown };
    if (sub.name === "room.channel.message") {
      if (!sub.channelId || !delivery.messageId) return { kind: "filtered" as const };
      const channelCheck = await checkChannelAccess(ctx, approved.value, sub.channelId);
      if (!channelCheck.ok) return { kind: "filtered" as const };
      const channel = await ctx.db.get(sub.channelId);
      const message = await ctx.db.get(delivery.messageId);
      if (
        !channel ||
        !message ||
        message.deletedAt !== undefined ||
        message.seq === undefined ||
        message.channelId !== sub.channelId
      ) {
        return { kind: "filtered" as const };
      }
      const author = await ctx.db.get(message.authorId);
      occurrenceBase = {
        eventId: delivery.eventId,
        name: "room.channel.message",
        timestamp: new Date(message._creationTime).toISOString(),
        data: await buildChannelMessageData(ctx, channel, message, author?.name ?? "Someone"),
      };
    } else {
      const event = await ctx.db
        .query("mcpEvents")
        .withIndex("by_agent_seq", (q) => q.eq("agentId", sub.agentId).eq("seq", delivery.eventSeq))
        .unique();
      if (!event) return { kind: "skip" as const };
      if (!(await eventVisibleToConnector(ctx, approved.value, event))) {
        return { kind: "filtered" as const };
      }
      if (sub.name === "room.task.changed") {
        if (sub.projectId !== undefined) {
          const projectCheck = await checkProjectAccess(ctx, approved.value, sub.projectId);
          if (!projectCheck.ok) return { kind: "filtered" as const };
        }
        if (sub.readyOnly === true) {
          if (event.taskReady !== true) return { kind: "filtered" as const };
          const { hidden } = await taskHiddenFromConnector(ctx, approved.value, event.taskId);
          if (hidden) return { kind: "filtered" as const };
        }
      }
      occurrenceBase = {
        eventId: event.eventId,
        name: event.name,
        timestamp: event.timestamp,
        data: await liveEventData(ctx, approved.value, event),
      };
    }

    // Compute safe-to-persist watermark: cannot advance past any earlier still-pending delivery.
    const earlierPending = (
      await ctx.db
        .query("mcpEventDeliveries")
        .withIndex("by_sub_status", (q) =>
          q.eq("subscriptionDocId", sub._id).eq("status", "pending"),
        )
        .take(50)
    ).filter((d) => d.eventSeq < delivery.eventSeq);
    const watermarkSeq = earlierPending.length
      ? Math.min(...earlierPending.map((d) => d.eventSeq)) - 1
      : delivery.eventSeq;

    const usePrev =
      sub.previousCiphertext !== undefined &&
      sub.previousIv !== undefined &&
      sub.previousExpiresAt !== undefined &&
      sub.previousExpiresAt > now;

    return {
      kind: "send" as const,
      subscriptionId: sub.subscriptionId,
      agentId: sub.agentId,
      url: sub.url,
      ciphertext: sub.ciphertext,
      iv: sub.iv,
      ...(usePrev
        ? { previousCiphertext: sub.previousCiphertext, previousIv: sub.previousIv }
        : {}),
      webhookId: delivery.webhookId,
      attempt: delivery.attempt,
      occurrence: {
        ...occurrenceBase,
        cursor: encodeEventCursor(sub.name, Math.max(0, watermarkSeq)),
      },
    };
  },
});

/** Reads an active subscription with an unnotified gap so Node can deliver a signed SEP-3415 `gap` envelope. */
export const claimGap = internalQuery({
  args: { subscriptionDocId: v.id("mcpEventSubscriptions") },
  handler: async (ctx, { subscriptionDocId }) => {
    const sub = await ctx.db.get(subscriptionDocId);
    const now = Date.now();
    if (!sub || sub.pendingGapSeq === undefined) {
      return { kind: "skip" as const };
    }
    const defer = { kind: "defer" as const, ackedGapSeq: sub.pendingGapSeq };
    if (!sub.active || sub.expiresAt <= now) return defer;
    const approved = await resolveApprovedConnector(ctx, sub.subject, sub.clientId);
    if (!approved.ok) return defer;
    if (sub.channelId !== undefined) {
      const channelCheck = await checkChannelAccess(ctx, approved.value, sub.channelId);
      if (!channelCheck.ok) return defer;
    }
    const pairCheck = await checkPairAccess(ctx, approved.value, sub.name, sub.pairId);
    if (!pairCheck.ok) return defer;
    if (sub.runId !== undefined) {
      const runCheck = await checkRunAccess(ctx, approved.value, sub.runId);
      if (!runCheck.ok) return defer;
    }
    if (sub.projectId !== undefined) {
      const projectCheck = await checkProjectAccess(ctx, approved.value, sub.projectId);
      if (!projectCheck.ok) return defer;
    }

    // Never report a gap cursor ahead of any still-pending delivery or behind pendingGapSeq.
    const stillPending = await ctx.db
      .query("mcpEventDeliveries")
      .withIndex("by_sub_status", (q) =>
        q.eq("subscriptionDocId", sub._id).eq("status", "pending"),
      )
      .take(50);
    const safeCursorSeq = stillPending.length
      ? Math.min(sub.cursorSeq, Math.min(...stillPending.map((d) => d.eventSeq)) - 1)
      : sub.cursorSeq;
    if (safeCursorSeq < sub.pendingGapSeq) return defer;

    const usePrev =
      sub.previousCiphertext !== undefined &&
      sub.previousIv !== undefined &&
      sub.previousExpiresAt !== undefined &&
      sub.previousExpiresAt > now;

    return {
      kind: "send" as const,
      subscriptionId: sub.subscriptionId,
      agentId: sub.agentId,
      url: sub.url,
      ciphertext: sub.ciphertext,
      iv: sub.iv,
      ...(usePrev
        ? { previousCiphertext: sub.previousCiphertext, previousIv: sub.previousIv }
        : {}),
      cursor: encodeEventCursor(sub.name, Math.max(0, safeCursorSeq)),
      ackedGapSeq: sub.pendingGapSeq,
    };
  },
});

/** Records whether a scheduled SEP-3415 `gap` envelope succeeded so newer gaps are preserved and failed ones retry on recovery. */
export const recordGapResult = internalMutation({
  args: {
    subscriptionDocId: v.id("mcpEventSubscriptions"),
    ackedGapSeq: v.number(),
    delivered: v.boolean(),
  },
  handler: async (ctx, args) => {
    const sub = await ctx.db.get(args.subscriptionDocId);
    if (!sub) return null;
    const clearPending =
      args.delivered &&
      sub.pendingGapSeq !== undefined &&
      sub.pendingGapSeq <= args.ackedGapSeq;
    const clearNotified =
      sub.pendingGapNotifiedSeq !== undefined &&
      sub.pendingGapNotifiedSeq <= args.ackedGapSeq;
    if (!clearPending && !clearNotified) return null;
    await ctx.db.patch(sub._id, {
      ...(clearPending ? { pendingGapSeq: undefined, pendingGapImmediate: undefined } : {}),
      ...(clearNotified ? { pendingGapNotifiedSeq: undefined } : {}),
      updatedAt: Date.now(),
    });
    return null;
  },
});

/** Records the outcome of one webhook delivery attempt, advancing the watermark or scheduling a retry. */
export const recordDeliveryResult = internalMutation({
  args: {
    deliveryDocId: v.id("mcpEventDeliveries"),
    outcome: v.union(
      v.literal("acked"),
      v.literal("filtered"),
      v.literal("retryable"),
      v.literal("non_retryable"),
    ),
    errorCategory: v.optional(v.string()),
    /** Suppresses SEP-3415 `gap` recording for internal/auth aborts (revocation, SSRF, bad secret). */
    skipGap: v.optional(v.boolean()),
    /** Immediately schedules a SEP-3415 `gap` envelope when the receiver is reachable (e.g. HTTP 413). */
    immediateGap: v.optional(v.boolean()),
  },
  handler: async (ctx, args) => {
    const delivery = await ctx.db.get(args.deliveryDocId);
    if (!delivery || delivery.status !== "pending") return null;
    const sub = await ctx.db.get(delivery.subscriptionDocId);
    const now = Date.now();
    if (!sub) {
      await ctx.db.patch(delivery._id, { status: "abandoned", settledAt: now });
      return null;
    }

    if (args.outcome === "filtered") {
      await ctx.db.patch(delivery._id, {
        status: "abandoned",
        settledAt: now,
      });
      const stillPending = await ctx.db
        .query("mcpEventDeliveries")
        .withIndex("by_sub_status", (q) =>
          q.eq("subscriptionDocId", sub._id).eq("status", "pending"),
        )
        .take(50);
      const settledCeiling = Math.max(sub.cursorSeq, delivery.eventSeq, sub.pendingGapSeq ?? 0);
      const nextWatermark = stillPending.length
        ? Math.max(
            sub.cursorSeq,
            Math.min(settledCeiling, Math.min(...stillPending.map((d) => d.eventSeq)) - 1),
          )
        : settledCeiling;
      const shouldSendImmediateGap =
        sub.active &&
        sub.expiresAt > now &&
        sub.pendingGapImmediate === true &&
        sub.pendingGapSeq !== undefined &&
        nextWatermark >= sub.pendingGapSeq &&
        sub.pendingGapNotifiedSeq !== sub.pendingGapSeq;
      await ctx.db.patch(sub._id, {
        cursorSeq: Math.max(0, nextWatermark),
        ...(shouldSendImmediateGap ? { pendingGapNotifiedSeq: sub.pendingGapSeq } : {}),
        updatedAt: now,
      });
      if (shouldSendImmediateGap) {
        await ctx.scheduler.runAfter(0, internal.mcpEventsNode.sendGap, {
          subscriptionDocId: sub._id,
        });
      }
      return null;
    }

    if (args.outcome === "acked") {
      await ctx.db.patch(delivery._id, {
        status: "acked",
        attempt: delivery.attempt + 1,
        settledAt: now,
      });
      const stillPending = await ctx.db
        .query("mcpEventDeliveries")
        .withIndex("by_sub_status", (q) =>
          q.eq("subscriptionDocId", sub._id).eq("status", "pending"),
        )
        .take(50);
      const settledCeiling = Math.max(sub.cursorSeq, delivery.eventSeq, sub.pendingGapSeq ?? 0);
      const nextWatermark = stillPending.length
        ? Math.max(
            sub.cursorSeq,
            Math.min(settledCeiling, Math.min(...stillPending.map((d) => d.eventSeq)) - 1),
          )
        : settledCeiling;
      const shouldSendGap =
        sub.active &&
        sub.expiresAt > now &&
        sub.pendingGapSeq !== undefined &&
        nextWatermark >= sub.pendingGapSeq &&
        sub.pendingGapNotifiedSeq !== sub.pendingGapSeq;
      await ctx.db.patch(sub._id, {
        cursorSeq: Math.max(0, nextWatermark),
        lastDeliveryAt: now,
        lastError: undefined,
        failedSince: undefined,
        consecutiveFailures: 0,
        ...(shouldSendGap ? { pendingGapNotifiedSeq: sub.pendingGapSeq } : {}),
        updatedAt: now,
      });
      if (shouldSendGap) {
        await ctx.scheduler.runAfter(0, internal.mcpEventsNode.sendGap, {
          subscriptionDocId: sub._id,
        });
      }
      return null;
    }

    const nextAttempt = delivery.attempt + 1;
    const canRetry =
      args.outcome === "retryable" &&
      nextAttempt < MAX_DELIVERY_ATTEMPTS &&
      sub.active &&
      sub.expiresAt > now;
    const failures = sub.consecutiveFailures + 1;
    const suspend = failures >= SUSPENSION_CONSECUTIVE_FAILURES;

    await ctx.db.patch(sub._id, {
      lastError: args.errorCategory ?? "http_5xx",
      failedSince: sub.failedSince ?? now,
      consecutiveFailures: failures,
      ...(suspend ? { active: false } : {}),
      updatedAt: now,
    });

    if (canRetry && !suspend) {
      await ctx.db.patch(delivery._id, { attempt: nextAttempt, lastError: args.errorCategory });
      await ctx.scheduler.runAfter(
        retryDelayForAttempt(delivery.attempt),
        internal.mcpEventsNode.deliver,
        {
          deliveryDocId: delivery._id,
        },
      );
      return null;
    }

    // Abandoned (non-retryable like 410/413, or retries exhausted): advance watermark past it.
    await ctx.db.patch(delivery._id, {
      status: "abandoned",
      attempt: nextAttempt,
      lastError: args.errorCategory,
      settledAt: now,
    });
    const stillPending = await ctx.db
      .query("mcpEventDeliveries")
      .withIndex("by_sub_status", (q) => q.eq("subscriptionDocId", sub._id).eq("status", "pending"))
      .take(50);
    const recordGap = !args.skipGap;
    const nextGapSeq = recordGap
      ? Math.max(sub.pendingGapSeq ?? 0, delivery.eventSeq)
      : sub.pendingGapSeq;
    const nextGapImmediate =
      (recordGap && Boolean(args.immediateGap)) || sub.pendingGapImmediate === true;
    const settledCeiling = Math.max(sub.cursorSeq, delivery.eventSeq, nextGapSeq ?? 0);
    const nextWatermark = stillPending.length
      ? Math.max(
          sub.cursorSeq,
          Math.min(settledCeiling, Math.min(...stillPending.map((d) => d.eventSeq)) - 1),
        )
      : settledCeiling;
    const sendImmediateGap =
      nextGapImmediate &&
      sub.active &&
      sub.expiresAt > now &&
      !suspend &&
      nextGapSeq !== undefined &&
      nextWatermark >= nextGapSeq &&
      sub.pendingGapNotifiedSeq !== nextGapSeq;
    await ctx.db.patch(sub._id, {
      cursorSeq: Math.max(0, nextWatermark),
      ...(recordGap && nextGapSeq !== undefined ? { pendingGapSeq: nextGapSeq } : {}),
      ...(nextGapImmediate && nextGapSeq !== undefined ? { pendingGapImmediate: true } : {}),
      ...(sendImmediateGap ? { pendingGapNotifiedSeq: nextGapSeq } : {}),
      updatedAt: now,
    });
    if (sendImmediateGap) {
      await ctx.scheduler.runAfter(0, internal.mcpEventsNode.sendGap, {
        subscriptionDocId: sub._id,
      });
    }
    return null;
  },
});

/**
 * Paginated background cascade scheduled by `tasks.keepRun` to emit `room.task.changed`
 * (`change: "ready"`) for open dependent tasks unblocked by `closedTaskId` in bounded batches.
 */
export const cascadeReadyDependents = internalMutation({
  args: {
    teamId: v.id("teams"),
    closedTaskId: v.id("tasks"),
    cursor: v.optional(v.union(v.string(), v.null())),
  },
  handler: async (ctx, args) => {
    const page = await ctx.db
      .query("tasks")
      .withIndex("by_team_closed", (q) => q.eq("teamId", args.teamId).eq("closedAt", undefined))
      .paginate({ numItems: 100, cursor: args.cursor ?? null });

    for (const dependent of page.page) {
      if (
        dependent._id === args.closedTaskId ||
        dependent.closedAt !== undefined ||
        dependent.readyNotifiedAt !== undefined ||
        !dependent.needs?.includes(args.closedTaskId)
      ) {
        continue;
      }
      const remainingOpen = await openTaskNeeds(ctx, dependent);
      if (remainingOpen.length === 0) {
        const now = Date.now();
        await ctx.db.patch(dependent._id, { readyNotifiedAt: now });
        await emitRoomTaskChangedEvent(ctx, { ...dependent, readyNotifiedAt: now }, "ready");
      }
    }

    if (!page.isDone) {
      await ctx.scheduler.runAfter(0, internal.mcpEvents.cascadeReadyDependents, {
        teamId: args.teamId,
        closedTaskId: args.closedTaskId,
        cursor: page.continueCursor,
      });
    }
    return null;
  },
});

/** Prunes expired webhook subscriptions, old delivery records, and events older than 7 days. */
export const prune = internalMutation({
  args: {},
  handler: async (ctx) => {
    const now = Date.now();
    const expiredSubs = await ctx.db
      .query("mcpEventSubscriptions")
      .withIndex("by_expires_at", (q) => q.lt("expiresAt", now))
      .take(200);
    for (const sub of expiredSubs) {
      const deliveries = await ctx.db
        .query("mcpEventDeliveries")
        .withIndex("by_sub_status", (q) =>
          q.eq("subscriptionDocId", sub._id).eq("status", "pending"),
        )
        .take(200);
      for (const d of deliveries) await ctx.db.delete(d._id);
      await ctx.db.delete(sub._id);
    }
    const oldEvents = await ctx.db
      .query("mcpEvents")
      .withIndex("by_created_at", (q) => q.lt("createdAt", now - EVENT_RETENTION_MS))
      .take(500);
    for (const ev of oldEvents) await ctx.db.delete(ev._id);
    const oldDeliveries = await ctx.db
      .query("mcpEventDeliveries")
      .withIndex("by_created_at", (q) => q.lt("createdAt", now - EVENT_RETENTION_MS))
      .take(500);
    for (const d of oldDeliveries) await ctx.db.delete(d._id);
    return {
      expiredSubscriptions: expiredSubs.length,
      deletedEvents: oldEvents.length,
      deletedDeliveries: oldDeliveries.length,
    };
  },
});
