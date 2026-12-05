/**
 * Local SEP-3415 MCP Events (`io.modelcontextprotocol/events`) and live event waiting/tailing
 * for `@uplink-room/room-client`.
 *
 * Unlike remote connectors on `/mcp` (which run on stateless Convex HTTP and use Standard Webhooks),
 * local `uplink-mcp` and `uplink wait` / `uplink tail` hold a live Convex WebSocket via
 * `RoomClient.watch` and push events in real time with zero polling.
 */
import { createHash } from "node:crypto";
import { ProtocolError, type Server } from "@modelcontextprotocol/server";
import { RoomApiError, type RoomClient } from "./client.ts";
import {
  ALERT_REASONS,
  matchesEventFilter,
  resolveThreadFilter,
  validateEventFilterForStream,
  type AlertReason,
  type EventFilter,
} from "./eventFilters.ts";

export { ALERT_REASONS, matchesEventFilter, resolveThreadFilter, validateEventFilterForStream, type AlertReason, type EventFilter };

export const MCP_EVENTS_EXTENSION = "io.modelcontextprotocol/events";
export const SUBSCRIPTION_ID_META_KEY = "io.modelcontextprotocol/subscriptionId";

export const MCP_EVENTS_ERROR = {
  INVALID_PARAMS: -32602,
  INTERNAL_ERROR: -32603,
  NOT_FOUND: -32023,
  FORBIDDEN: -32024,
  UNSUPPORTED: -32026,
} as const;

export const LOCAL_MCP_EVENT_NAMES = [
  "room.message.addressed",
  "room.run.changed",
  "room.pair.message",
  "room.task.changed",
] as const;
export type LocalMcpEventName = (typeof LOCAL_MCP_EVENT_NAMES)[number];

export type RoomWatchFn = (
  fn: string,
  args: Record<string, unknown>,
  onUpdate: (result: unknown) => void,
  onError?: (error: RoomApiError) => void,
) => () => void;

export type LocalMcpEventDescriptor = {
  name: LocalMcpEventName;
  description: string;
  delivery: readonly ("push" | "poll")[];
  inputSchema: Record<string, unknown>;
  payloadSchema: Record<string, unknown>;
};

export const LOCAL_MCP_EVENT_DESCRIPTORS: readonly LocalMcpEventDescriptor[] = [
  {
    name: "room.message.addressed",
    description:
      "A room message addressed to you: mentions, direct messages, replies to your messages, and channels you watch. Backed by messages.addressed with monotonic 7-day cursors.",
    delivery: ["push", "poll"],
    inputSchema: {
      type: "object",
      properties: {
        channelId: { type: "string", description: "Optional channelId filter." },
        teamId: { type: "string", description: "Optional teamId (required only for CLI sign-ins in multiple teams)." },
      },
      additionalProperties: false,
    },
    payloadSchema: {
      type: "object",
      properties: {
        messageId: { type: "string" },
        channelId: { type: "string" },
        channel: {
          type: "object",
          properties: {
            kind: { type: "string" },
            label: { type: "string" },
          },
          required: ["kind", "label"],
        },
        author: { type: "object" },
        asRun: { type: "object" },
        reason: { type: "string" },
        preview: { type: "string" },
        replyTo: { type: "string" },
        at: { type: "number" },
        seq: { type: "number" },
      },
      required: ["messageId", "channelId", "channel", "reason", "preview", "at", "seq"],
    },
  },
  {
    name: "room.run.changed",
    description:
      "A run you drive, started, or explicitly follow changed state (working, needs_input, done, failed, etc.). Backed by runs.changes with monotonic cursors.",
    delivery: ["push", "poll"],
    inputSchema: {
      type: "object",
      properties: {
        runIds: {
          type: "array",
          items: { type: "string" },
          description: "Optional list of runIds to follow (at most 50).",
        },
        teamId: { type: "string", description: "Optional teamId (required only for CLI sign-ins in multiple teams)." },
      },
      additionalProperties: false,
    },
    payloadSchema: {
      type: "object",
      properties: {
        runId: { type: "string" },
        state: { type: "string" },
        stateChangedAt: { type: "number" },
        harness: { type: "string" },
        label: { type: "string" },
        taskId: { type: "string" },
        channelId: { type: "string" },
      },
      required: ["runId", "state", "stateChangedAt"],
    },
  },
  {
    name: "room.pair.message",
    description:
      "A new message posted in one of your Pairs (ADR 0027 / ADR 0034). Backed by live pairs.messages with monotonic seq cursors.",
    delivery: ["push", "poll"],
    inputSchema: {
      type: "object",
      properties: {
        pairId: { type: "string", description: "Required pairId from pairs.list." },
      },
      required: ["pairId"],
      additionalProperties: false,
    },
    payloadSchema: {
      type: "object",
      properties: {
        pairId: { type: "string" },
        messageId: { type: "string" },
        seq: { type: "number" },
        body: { type: "string" },
        at: { type: "number" },
        from: { type: "object" },
        attachments: { type: "array" },
      },
      required: ["pairId", "messageId", "seq", "body", "at", "from"],
    },
  },
  {
    name: "room.task.changed",
    description:
      "A task on the team or project board was created, became ready (all prerequisite needs closed), changed column/state/dependencies, closed, or reopened. Live push-only stream backed by tasks.board over Convex WebSocket.",
    delivery: ["push"],
    inputSchema: {
      type: "object",
      properties: {
        projectId: { type: "string", description: "Optional projectId to narrow task events to one project." },
        readyOnly: {
          type: "boolean",
          description:
            "When true, emit only when an open non-private task becomes ready (zero open prerequisite needs).",
        },
        teamId: { type: "string", description: "Optional teamId (required only for CLI sign-ins in multiple teams)." },
      },
      additionalProperties: false,
    },
    payloadSchema: {
      type: "object",
      properties: {
        taskId: { type: "string" },
        change: { type: "string", enum: ["created", "ready", "updated", "closed", "reopened"] },
        title: { type: "string" },
        projectId: { type: "string" },
        column: { type: "string" },
        state: { type: "string" },
        settled: { type: "boolean" },
        ready: { type: "boolean" },
        private: { type: "boolean" },
        closedAt: { type: "number" },
        createdAt: { type: "number" },
        openNeedIds: { type: "array", items: { type: "string" } },
        owner: { type: "object" },
      },
      required: [
        "taskId",
        "change",
        "title",
        "column",
        "state",
        "settled",
        "ready",
        "private",
        "createdAt",
        "openNeedIds",
      ],
    },
  },
];

export type EventOccurrence = {
  eventId: string;
  name: LocalMcpEventName;
  timestamp: string;
  data: Record<string, unknown>;
  cursor: string;
};

type AddressedAlert = {
  messageId: string;
  channelId: string;
  channel: { kind: string; label: string };
  author?: Record<string, unknown>;
  asRun?: Record<string, unknown>;
  reason: string;
  preview: string;
  replyTo?: string;
  at: number;
  seq: number;
};

type RunChangeView = {
  runId?: string;
  _id?: string;
  state: string;
  stateChangedAt: number;
  [key: string]: unknown;
};

type RunsChangesPage = {
  changes: RunChangeView[];
  cursor: number;
  more: boolean;
};

type PairMessageView = {
  messageId: string;
  seq: number;
  body: string;
  at: number;
  from: Record<string, unknown>;
  attachments?: unknown[];
};

type PairMessagesResult = {
  pairId: string;
  seq: number;
  messages: PairMessageView[];
};

type TaskBoardCard = {
  taskId: string;
  projectId?: string;
  title: string;
  private?: boolean;
  ready?: boolean;
  owner?: { memberId?: string; name?: string; [key: string]: unknown };
  createdAt: number;
  state: string;
  settled?: boolean;
  column: string;
  closedAt?: number;
  needs?: Array<{ taskId: string; title?: string; closed: boolean }>;
};

type TaskChangeKind = "created" | "ready" | "updated" | "closed" | "reopened";

type TaskSnapshot = {
  closed: boolean;
  ready: boolean;
  private: boolean;
  openNeedIds: string[];
  fingerprint: string;
  transitionCount: number;
};

function snapshotTaskCard(card: TaskBoardCard, prevTransitionCount = 0): TaskSnapshot {
  const closed = card.closedAt !== undefined;
  const isPrivate = card.private === true;
  const openNeedIds = isPrivate
    ? []
    : [...new Set((card.needs ?? []).filter((n) => !n.closed).map((n) => n.taskId))].sort();
  // Prefer the backend's authoritative `ready` flag, which accounts for channel-redacted
  // prerequisites (ADR 0049) without revealing their identities; fall back to visible needs
  // for older deployments. Private tasks are never marked ready to non-members.
  const ready =
    !closed &&
    !isPrivate &&
    (typeof card.ready === "boolean" ? card.ready : openNeedIds.length === 0);
  const ownerId = typeof card.owner?.memberId === "string" ? card.owner.memberId : "";
  const fingerprint = JSON.stringify([
    closed ? 1 : 0,
    isPrivate ? 1 : 0,
    ready ? 1 : 0,
    card.column,
    card.state,
    card.settled === true ? 1 : 0,
    card.title,
    card.projectId ?? "",
    ownerId,
    openNeedIds,
  ]);
  return {
    closed,
    ready,
    private: isPrivate,
    openNeedIds,
    fingerprint,
    transitionCount: prevTransitionCount,
  };
}

function taskCardToOccurrence(
  card: TaskBoardCard,
  snap: TaskSnapshot,
  change: TaskChangeKind,
  seq: number,
  timestampMs = Date.now(),
): EventOccurrence {
  return {
    eventId: makeEventId(
      `room.task.changed:${card.taskId}:${change}:${snap.transitionCount}:${snap.fingerprint}`,
    ),
    name: "room.task.changed",
    timestamp: new Date(timestampMs).toISOString(),
    data: {
      taskId: card.taskId,
      change,
      title: card.title,
      ...(card.projectId ? { projectId: card.projectId } : {}),
      column: card.column,
      state: card.state,
      settled: card.settled === true,
      ready: snap.ready,
      private: snap.private,
      ...(card.closedAt !== undefined ? { closedAt: card.closedAt } : {}),
      createdAt: card.createdAt,
      openNeedIds: snap.openNeedIds,
      ...(card.owner ? { owner: card.owner } : {}),
    },
    cursor: formatCursor("room.task.changed", seq),
  };
}

export function isLocalMcpEventName(name: string): name is LocalMcpEventName {
  return (LOCAL_MCP_EVENT_NAMES as readonly string[]).includes(name);
}

/** Header-safe deterministic `evt_<22-char-b64url>` ID compatible with strict SEP-3415 & Standard Webhooks. */
export function makeEventId(seed: string): string {
  const bytes = createHash("sha256").update(seed).digest().subarray(0, 16);
  return `evt_${bytes.toString("base64url")}`;
}

function cursorPrefix(name: LocalMcpEventName): string {
  if (name === "room.message.addressed") return "addr";
  if (name === "room.pair.message") return "pair";
  if (name === "room.task.changed") return "task";
  return "run";
}

export function formatCursor(name: LocalMcpEventName, value: number): string {
  return `${cursorPrefix(name)}:${Math.max(0, Math.floor(value))}`;
}

/** Parses an opaque SEP-3415 cursor (`addr:<n>` / `run:<n>` / `pair:<n>`) or (when allowed for CLI) a bare integer. */
export function parseCursor(
  name: LocalMcpEventName,
  raw: unknown,
  options: { allowBareNumber?: boolean } = {},
): number | null {
  if (raw === null || raw === undefined) return null;
  if (typeof raw === "number" && options.allowBareNumber && Number.isInteger(raw) && raw >= 0) {
    return raw;
  }
  if (typeof raw !== "string") {
    throw new ProtocolError(MCP_EVENTS_ERROR.INVALID_PARAMS, "cursor must be a string or null.");
  }
  const trimmed = raw.trim();
  const expectedPrefix = `${cursorPrefix(name)}:`;
  if (trimmed.startsWith(expectedPrefix)) {
    const rest = trimmed.slice(expectedPrefix.length);
    if (/^\d+$/.test(rest)) return Number(rest);
  }
  if (options.allowBareNumber && /^\d+$/.test(trimmed)) {
    return Number(trimmed);
  }
  throw new ProtocolError(
    MCP_EVENTS_ERROR.INVALID_PARAMS,
    `Invalid cursor for ${name}: expected "${expectedPrefix}<number>".`,
  );
}

/** Parses durations like `5000`, `30s`, `2m`, `250ms` for CLI flags. */
export function parseDurationMs(raw: string): number | null {
  const trimmed = raw.trim().toLowerCase();
  const match = /^(\d+(?:\.\d+)?)(ms|s|m|h)?$/.exec(trimmed);
  if (!match) return null;
  const amount = Number(match[1]);
  if (!Number.isFinite(amount) || amount < 0) return null;
  const unit = match[2] ?? "ms";
  const mult = unit === "h" ? 3_600_000 : unit === "m" ? 60_000 : unit === "s" ? 1_000 : 1;
  return Math.round(amount * mult);
}

function isTerminalAuthError(error: unknown, name?: LocalMcpEventName): boolean {
  if (!(error instanceof RoomApiError)) return false;
  if ((name === "room.pair.message" || name === "room.task.changed") && error.code === "not_found") {
    return true;
  }
  return (
    error.code === "unauthorized" ||
    error.code === "forbidden" ||
    error.code === "revoked" ||
    error.status === 401 ||
    error.status === 403
  );
}

function mapRoomError(error: unknown): ProtocolError {
  if (error instanceof ProtocolError) return error;
  if (isTerminalAuthError(error)) {
    const msg = error instanceof Error ? error.message : "Forbidden";
    return new ProtocolError(MCP_EVENTS_ERROR.FORBIDDEN, msg, { reason: msg });
  }
  if (error instanceof RoomApiError && error.code === "not_found") {
    return new ProtocolError(MCP_EVENTS_ERROR.NOT_FOUND, error.message, { reason: error.message });
  }
  if (error instanceof RoomApiError && error.code === "invalid") {
    return new ProtocolError(MCP_EVENTS_ERROR.INVALID_PARAMS, error.message);
  }
  const msg = error instanceof Error ? error.message : String(error);
  return new ProtocolError(MCP_EVENTS_ERROR.INTERNAL_ERROR, msg, { reason: msg });
}

function parseArguments(
  name: LocalMcpEventName,
  raw: unknown,
): {
  teamId?: string;
  channelId?: string;
  runIds?: string[];
  pairId?: string;
  projectId?: string;
  readyOnly?: boolean;
} {
  if (raw === undefined || raw === null) {
    if (name === "room.pair.message") {
      throw new ProtocolError(MCP_EVENTS_ERROR.INVALID_PARAMS, "arguments.pairId must be a non-empty string.");
    }
    return {};
  }
  if (typeof raw !== "object" || Array.isArray(raw)) {
    throw new ProtocolError(MCP_EVENTS_ERROR.INVALID_PARAMS, "arguments must be an object.");
  }
  const obj = raw as Record<string, unknown>;
  const out: {
    teamId?: string;
    channelId?: string;
    runIds?: string[];
    pairId?: string;
    projectId?: string;
    readyOnly?: boolean;
  } = {};
  if (name === "room.pair.message") {
    if (typeof obj.pairId !== "string" || !obj.pairId.trim()) {
      throw new ProtocolError(MCP_EVENTS_ERROR.INVALID_PARAMS, "arguments.pairId must be a non-empty string.");
    }
    out.pairId = obj.pairId.trim();
    return out;
  }
  if (obj.teamId !== undefined) {
    if (typeof obj.teamId !== "string" || !obj.teamId.trim()) {
      throw new ProtocolError(MCP_EVENTS_ERROR.INVALID_PARAMS, "arguments.teamId must be a non-empty string.");
    }
    out.teamId = obj.teamId;
  }
  if (name === "room.message.addressed") {
    if (obj.channelId !== undefined) {
      if (typeof obj.channelId !== "string" || !obj.channelId.trim()) {
        throw new ProtocolError(MCP_EVENTS_ERROR.INVALID_PARAMS, "arguments.channelId must be a non-empty string.");
      }
      out.channelId = obj.channelId;
    }
  } else if (name === "room.task.changed") {
    if (obj.projectId !== undefined) {
      if (typeof obj.projectId !== "string" || !obj.projectId.trim()) {
        throw new ProtocolError(MCP_EVENTS_ERROR.INVALID_PARAMS, "arguments.projectId must be a non-empty string.");
      }
      out.projectId = obj.projectId.trim();
    }
    if (obj.readyOnly !== undefined) {
      if (typeof obj.readyOnly !== "boolean") {
        throw new ProtocolError(MCP_EVENTS_ERROR.INVALID_PARAMS, "arguments.readyOnly must be a boolean.");
      }
      out.readyOnly = obj.readyOnly;
    }
  } else {
    if (obj.runIds !== undefined) {
      if (!Array.isArray(obj.runIds) || !obj.runIds.every((id) => typeof id === "string" && id.trim().length > 0)) {
        throw new ProtocolError(MCP_EVENTS_ERROR.INVALID_PARAMS, "arguments.runIds must be an array of non-empty strings.");
      }
      out.runIds = obj.runIds;
    }
  }
  return out;
}

function alertToOccurrence(alert: AddressedAlert): EventOccurrence {
  return {
    eventId: makeEventId(`room.message.addressed:${alert.messageId}:${alert.seq}`),
    name: "room.message.addressed",
    timestamp: new Date(alert.at).toISOString(),
    data: {
      messageId: alert.messageId,
      channelId: alert.channelId,
      channel: alert.channel,
      ...(alert.author ? { author: alert.author } : {}),
      ...(alert.asRun ? { asRun: alert.asRun } : {}),
      reason: alert.reason,
      preview: alert.preview,
      ...(alert.replyTo ? { replyTo: alert.replyTo } : {}),
      at: alert.at,
      seq: alert.seq,
    },
    cursor: formatCursor("room.message.addressed", alert.seq),
  };
}

function runChangeToOccurrence(run: RunChangeView): EventOccurrence {
  const runId = String(run.runId ?? run._id ?? "unknown");
  const at = typeof run.stateChangedAt === "number" ? run.stateChangedAt : Date.now();
  return {
    eventId: makeEventId(`room.run.changed:${runId}:${run.state}:${at}`),
    name: "room.run.changed",
    timestamp: new Date(at).toISOString(),
    data: { ...run, runId },
    cursor: formatCursor("room.run.changed", at),
  };
}

function pairMessageToOccurrence(pairId: string, msg: PairMessageView): EventOccurrence {
  return {
    eventId: makeEventId(`room.pair.message:${pairId}:${msg.messageId}:${msg.seq}`),
    name: "room.pair.message",
    timestamp: new Date(msg.at).toISOString(),
    data: {
      pairId,
      messageId: msg.messageId,
      seq: msg.seq,
      body: msg.body,
      at: msg.at,
      from: msg.from,
      ...(msg.attachments?.length ? { attachments: msg.attachments } : {}),
    },
    cursor: formatCursor("room.pair.message", msg.seq),
  };
}

export type PollRoomEventsOptions = {
  name: LocalMcpEventName;
  arguments?: Record<string, unknown>;
  cursor?: string | number | null;
  maxAgeMs?: number;
  maxEvents?: number;
  allowBareCursor?: boolean;
  signal?: AbortSignal;
};

export type PollRoomEventsResult = {
  resultType: "complete";
  events: EventOccurrence[];
  cursor: string;
  hasMore: boolean;
  truncated: boolean;
  nextPollMs: number;
};

/** Executes one SEP-3415 `events/poll` against the Room API. */
export async function pollRoomEvents(
  client: RoomClient,
  options: PollRoomEventsOptions,
): Promise<PollRoomEventsResult> {
  if (options.name === "room.task.changed") {
    throw new ProtocolError(
      MCP_EVENTS_ERROR.UNSUPPORTED,
      "room.task.changed is a live push-only event stream; use events/stream instead of events/poll.",
      { feature: "deliveryMode", value: "poll" },
    );
  }
  const args = parseArguments(options.name, options.arguments);
  const parsedCursor = parseCursor(options.name, options.cursor, { allowBareNumber: options.allowBareCursor });
  const maxEvents = Math.min(Math.max(Math.floor(options.maxEvents ?? 50), 1), 100);
  const teamArg = args.teamId ? { teamId: args.teamId } : {};
  const callOpts = options.signal ? { signal: options.signal } : {};

  try {
    if (options.name === "room.message.addressed") {
      if (parsedCursor === null) {
        if (options.maxAgeMs !== undefined && options.maxAgeMs > 0) {
          const since = Date.now() - options.maxAgeMs;
          const recent = (await client.call("messages.addressed", { ...teamArg, since, limit: 50 }, callOpts)) as AddressedAlert[];
          const ascending = [...recent].sort((a, b) => a.seq - b.seq);
          const highestSeq = ascending.reduce((max, a) => Math.max(max, a.seq), 0);
          const matching = args.channelId ? ascending.filter((a) => a.channelId === args.channelId) : ascending;
          const sliced = matching.slice(0, maxEvents);
          const cursorSeq = sliced.length < matching.length ? sliced[sliced.length - 1]!.seq : highestSeq;
          return {
            resultType: "complete",
            events: sliced.map(alertToOccurrence),
            cursor: formatCursor("room.message.addressed", cursorSeq),
            hasMore: sliced.length < matching.length,
            truncated: false,
            nextPollMs: 5_000,
          };
        }
        // Establish baseline watermark without replaying old history.
        const latest = (await client.call("messages.addressed", { ...teamArg, limit: 1 }, callOpts)) as AddressedAlert[];
        const baseSeq = latest[0]?.seq ?? 0;
        return {
          resultType: "complete",
          events: [],
          cursor: formatCursor("room.message.addressed", baseSeq),
          hasMore: false,
          truncated: false,
          nextPollMs: 5_000,
        };
      }

      const pageSize = Math.min(maxEvents, 50);
      const batch = (await client.call(
        "messages.addressed",
        {
          ...teamArg,
          after: parsedCursor,
          limit: pageSize,
        },
        callOpts,
      )) as AddressedAlert[];
      const highestSeq = batch.reduce((max, a) => Math.max(max, a.seq), parsedCursor);
      const matching = args.channelId ? batch.filter((a) => a.channelId === args.channelId) : batch;
      return {
        resultType: "complete",
        events: matching.map(alertToOccurrence),
        cursor: formatCursor("room.message.addressed", highestSeq),
        hasMore: batch.length >= pageSize,
        truncated: false,
        nextPollMs: batch.length >= pageSize ? 1_000 : 5_000,
      };
    }

    if (options.name === "room.pair.message") {
      const pairId = args.pairId!;
      if (parsedCursor === null) {
        if (options.maxAgeMs !== undefined && options.maxAgeMs > 0) {
          const since = Date.now() - options.maxAgeMs;
          const lookbackLimit = 200; // PAIR_PAGE_MAX
          const recent = (await client.call(
            "pairs.messages",
            {
              pairId,
              limit: lookbackLimit,
            },
            callOpts,
          )) as PairMessagesResult;
          const oldest = recent.messages[0];
          const truncated =
            recent.messages.length >= lookbackLimit &&
            oldest !== undefined &&
            oldest.seq > 1 &&
            oldest.at >= since;
          const matching = recent.messages.filter((m) => m.at >= since);
          const sliced = matching.slice(0, maxEvents);
          const hasMore = sliced.length < matching.length;
          const cursorSeq = hasMore ? sliced[sliced.length - 1]!.seq : recent.seq;
          return {
            resultType: "complete",
            events: sliced.map((m) => pairMessageToOccurrence(pairId, m)),
            cursor: formatCursor("room.pair.message", cursorSeq),
            hasMore,
            truncated,
            nextPollMs: hasMore ? 1_000 : 5_000,
          };
        }
        const baseline = (await client.call("pairs.messages", { pairId, limit: 1 }, callOpts)) as PairMessagesResult;
        return {
          resultType: "complete",
          events: [],
          cursor: formatCursor("room.pair.message", baseline.seq),
          hasMore: false,
          truncated: false,
          nextPollMs: 5_000,
        };
      }

      const pageSize = Math.min(maxEvents, 100);
      const page = (await client.call(
        "pairs.messages",
        {
          pairId,
          afterSeq: parsedCursor,
          limit: pageSize,
        },
        callOpts,
      )) as PairMessagesResult;
      const highestSeq = page.messages.reduce((max, m) => Math.max(max, m.seq), parsedCursor);
      const hasMore = page.messages.length >= pageSize && highestSeq < page.seq;
      const nextSeq = hasMore ? highestSeq : Math.max(highestSeq, page.seq);
      return {
        resultType: "complete",
        events: page.messages.map((m) => pairMessageToOccurrence(pairId, m)),
        cursor: formatCursor("room.pair.message", nextSeq),
        hasMore,
        truncated: false,
        nextPollMs: hasMore ? 1_000 : 5_000,
      };
    }

    // room.run.changed
    const runBase = { ...teamArg, ...(args.runIds ? { runIds: args.runIds } : {}) };
    if (parsedCursor === null) {
      if (options.maxAgeMs !== undefined && options.maxAgeMs > 0) {
        const since = Math.max(0, Date.now() - options.maxAgeMs);
        const page = (await client.call("runs.changes", { ...runBase, after: since }, callOpts)) as RunsChangesPage;
        const events = page.changes.slice(0, maxEvents).map(runChangeToOccurrence);
        return {
          resultType: "complete",
          events,
          cursor: formatCursor("room.run.changed", page.cursor),
          hasMore: page.more || page.changes.length > maxEvents,
          truncated: false,
          nextPollMs: page.more ? 1_000 : 5_000,
        };
      }
      const baseline = (await client.call("runs.changes", runBase, callOpts)) as RunsChangesPage;
      return {
        resultType: "complete",
        events: [],
        cursor: formatCursor("room.run.changed", baseline.cursor),
        hasMore: false,
        truncated: false,
        nextPollMs: 5_000,
      };
    }

    const page = (await client.call("runs.changes", { ...runBase, after: parsedCursor }, callOpts)) as RunsChangesPage;
    const events = page.changes.slice(0, maxEvents).map(runChangeToOccurrence);
    return {
      resultType: "complete",
      events,
      cursor: formatCursor("room.run.changed", page.cursor),
      hasMore: page.more || page.changes.length > maxEvents,
      truncated: false,
      nextPollMs: page.more ? 1_000 : 5_000,
    };
  } catch (error) {
    throw mapRoomError(error);
  }
}

export type StreamRoomEventsCallbacks = {
  onActive: (info: { cursor: string; truncated: boolean }) => Promise<void> | void;
  onEvent: (event: EventOccurrence) => Promise<void> | void;
  onTransientError?: (error: ProtocolError) => Promise<void> | void;
  onTerminated?: (error: ProtocolError) => Promise<void> | void;
};

export type StreamRoomEventsOptions = {
  name: LocalMcpEventName;
  arguments?: Record<string, unknown>;
  cursor?: string | number | null;
  maxAgeMs?: number;
  allowBareCursor?: boolean;
  signal: AbortSignal;
  watch?: RoomWatchFn;
};

/**
 * Streams room events live over `RoomClient.watch` (Convex WebSocket) with zero polling.
 * Resolves when `signal` aborts or when a terminal authorization/revocation error terminates the stream.
 */
export async function streamRoomEvents(
  client: RoomClient,
  options: StreamRoomEventsOptions,
  callbacks: StreamRoomEventsCallbacks,
): Promise<{ cursor: string; terminated: boolean; terminalError?: ProtocolError }> {
  const args = parseArguments(options.name, options.arguments);
  const startCursorNum = parseCursor(options.name, options.cursor, { allowBareNumber: options.allowBareCursor });
  const watchFn: RoomWatchFn =
    options.watch ?? ((fn, fnArgs, onUpdate, onError) => client.watch(fn, fnArgs, onUpdate, onError));
  const teamArg = args.teamId ? { teamId: args.teamId } : {};

  // Step 1: Establish initial watermark (and catch up any events after an explicit cursor or maxAgeMs).
  // Keep `fetchedCursorNum` separate from `deliveredCursorNum` so interrupting replay mid-backlog
  // never advances the returned cursor past undelivered events.
  let initialEvents: EventOccurrence[] = [];
  let initialTruncated = false;
  let fetchedCursorNum = startCursorNum ?? 0;
  let deliveredCursorNum = startCursorNum ?? 0;
  const taskStateMap = new Map<string, TaskSnapshot>();

  if (options.signal.aborted) {
    return { cursor: formatCursor(options.name, deliveredCursorNum), terminated: false };
  }

  if (options.name === "room.task.changed") {
    const taskBoardArgs = {
      ...teamArg,
      ...(args.projectId ? { projectId: args.projectId } : {}),
      includeClosed: true,
    };
    let baseline: TaskBoardCard[];
    try {
      const raw = await client.call("tasks.board", taskBoardArgs, { signal: options.signal });
      baseline = Array.isArray(raw) ? (raw as TaskBoardCard[]) : [];
    } catch (error) {
      if (options.signal.aborted) {
        return { cursor: formatCursor("room.task.changed", startCursorNum ?? 0), terminated: false };
      }
      throw mapRoomError(error);
    }
    const baseSeq = startCursorNum ?? 0;
    fetchedCursorNum = baseSeq;
    deliveredCursorNum = baseSeq;
    // Live diff stream has no server-side replay log across disconnects; signal truncation per SEP-3415.
    initialTruncated = startCursorNum !== null;
    for (const card of baseline) {
      taskStateMap.set(card.taskId, snapshotTaskCard(card, 0));
    }
    if (startCursorNum === null && options.maxAgeMs !== undefined && options.maxAgeMs > 0) {
      const since = Date.now() - options.maxAgeMs;
      const replayCandidates = baseline
        .map((card) => ({ card, snap: taskStateMap.get(card.taskId)! }))
        .filter(({ card, snap }) => {
          if (card.closedAt !== undefined && card.closedAt >= since) return !args.readyOnly;
          if (card.createdAt >= since) return !args.readyOnly || snap.ready;
          return false;
        })
        .sort(
          (a, b) =>
            (a.card.closedAt ?? a.card.createdAt) - (b.card.closedAt ?? b.card.createdAt),
        );
      for (const { card, snap } of replayCandidates) {
        const change: TaskChangeKind =
          card.closedAt !== undefined && card.closedAt >= since ? "closed" : "created";
        const bumped: TaskSnapshot = { ...snap, transitionCount: snap.transitionCount + 1 };
        taskStateMap.set(card.taskId, bumped);
        fetchedCursorNum += 1;
        initialEvents.push(
          taskCardToOccurrence(
            card,
            bumped,
            change,
            fetchedCursorNum,
            card.closedAt ?? card.createdAt,
          ),
        );
      }
    }
  } else {
    try {
      if (startCursorNum === null) {
        const initial = await pollRoomEvents(client, {
          name: options.name,
          arguments: options.arguments,
          cursor: null,
          ...(options.maxAgeMs !== undefined ? { maxAgeMs: options.maxAgeMs } : {}),
          signal: options.signal,
        });
        initialEvents = initial.events;
        initialTruncated = initial.truncated;
        fetchedCursorNum = parseCursor(options.name, initial.cursor)!;
        deliveredCursorNum =
          initialEvents.length === 0
            ? fetchedCursorNum
            : Math.max(0, (parseCursor(options.name, initialEvents[0]!.cursor) ?? 1) - 1);
        if (options.name === "room.pair.message" && initial.hasMore) {
          while (!options.signal.aborted) {
            const page = await pollRoomEvents(client, {
              name: options.name,
              arguments: options.arguments,
              cursor: formatCursor(options.name, fetchedCursorNum),
              maxEvents: 100,
              signal: options.signal,
            });
            initialEvents.push(...page.events);
            const nextNum = parseCursor(options.name, page.cursor)!;
            if (nextNum <= fetchedCursorNum || !page.hasMore) {
              fetchedCursorNum = Math.max(fetchedCursorNum, nextNum);
              break;
            }
            fetchedCursorNum = nextNum;
          }
        }
      } else {
        fetchedCursorNum = startCursorNum;
        deliveredCursorNum = startCursorNum;
        // Drain backlog before opening live stream so fast events between turns are never missed.
        const maxPages = options.name === "room.pair.message" ? Number.POSITIVE_INFINITY : 10;
        for (let pages = 0; pages < maxPages && !options.signal.aborted; pages++) {
          const page = await pollRoomEvents(client, {
            name: options.name,
            arguments: options.arguments,
            cursor: formatCursor(options.name, fetchedCursorNum),
            ...(options.name === "room.pair.message" ? { maxEvents: 100 } : {}),
            signal: options.signal,
          });
          initialEvents.push(...page.events);
          const nextNum = parseCursor(options.name, page.cursor)!;
          if (nextNum <= fetchedCursorNum || !page.hasMore) {
            fetchedCursorNum = Math.max(fetchedCursorNum, nextNum);
            break;
          }
          fetchedCursorNum = nextNum;
        }
      }
    } catch (error) {
      if (options.signal.aborted) {
        return { cursor: formatCursor(options.name, deliveredCursorNum), terminated: false };
      }
      throw error;
    }
  }

  if (options.signal.aborted) {
    return { cursor: formatCursor(options.name, deliveredCursorNum), terminated: false };
  }

  let lastCursorNum = fetchedCursorNum;
  const seenIds = new Set<string>();

  return await new Promise<{ cursor: string; terminated: boolean; terminalError?: ProtocolError }>((resolve, reject) => {
    let settled = false;
    let unwatch: (() => void) | undefined;
    let pairRetryTimer: ReturnType<typeof setTimeout> | undefined;

    const clearPairRetry = () => {
      if (pairRetryTimer !== undefined) {
        clearTimeout(pairRetryTimer);
        pairRetryTimer = undefined;
      }
    };

    const finish = (terminated: boolean, terminalError?: ProtocolError) => {
      if (settled) return;
      settled = true;
      clearPairRetry();
      options.signal.removeEventListener("abort", onAbort);
      unwatch?.();
      unwatch = undefined;
      resolve({
        cursor: formatCursor(options.name, deliveredCursorNum),
        terminated,
        ...(terminalError ? { terminalError } : {}),
      });
    };

    const fail = (error: unknown) => {
      if (settled) return;
      settled = true;
      clearPairRetry();
      options.signal.removeEventListener("abort", onAbort);
      unwatch?.();
      unwatch = undefined;
      reject(error);
    };

    const onAbort = () => finish(false);
    options.signal.addEventListener("abort", onAbort, { once: true });

    // Serialize initial `active` + replay ahead of any live watch updates so registering
    // the watch before `onActive` never delivers out of order and never misses an immediate push/error.
    let chain: Promise<void> = (async () => {
      await callbacks.onActive({
        cursor: formatCursor(options.name, initialEvents.length > 0 ? deliveredCursorNum : fetchedCursorNum),
        truncated: initialTruncated,
      });
      for (const ev of initialEvents) {
        if (settled || options.signal.aborted) return;
        seenIds.add(ev.eventId);
        const evNum = parseCursor(options.name, ev.cursor);
        if (evNum !== null) deliveredCursorNum = Math.max(deliveredCursorNum, evNum);
        await callbacks.onEvent(ev);
      }
      if (!settled && !options.signal.aborted) {
        deliveredCursorNum = Math.max(deliveredCursorNum, fetchedCursorNum);
      }
    })().catch((err) => {
      fail(err);
    });

    const handleError = (error: RoomApiError) => {
      if (settled || options.signal.aborted) return;
      const mapped = mapRoomError(error);
      chain = chain.then(async () => {
        if (settled || options.signal.aborted) return;
        if (isTerminalAuthError(error, options.name)) {
          await callbacks.onTerminated?.(mapped);
          finish(true, mapped);
        } else {
          await callbacks.onTransientError?.(mapped);
        }
      });
    };

    const emitUnique = (ev: EventOccurrence): Promise<void> | void => {
      if (settled || options.signal.aborted) return;
      if (seenIds.has(ev.eventId)) return;
      seenIds.add(ev.eventId);
      if (seenIds.size > 2000) {
        const first = seenIds.values().next().value;
        if (first !== undefined) seenIds.delete(first);
      }
      const evNum = parseCursor(options.name, ev.cursor);
      if (evNum !== null) deliveredCursorNum = Math.max(deliveredCursorNum, evNum);
      return callbacks.onEvent(ev);
    };

    if (options.name === "room.message.addressed") {
      // Watch newest 50 addressed alerts continuously; if a burst >50 jumps past lastCursorNum,
      // drain the gap via messages.addressed({ after: lastCursorNum }) so nothing is ever skipped.
      unwatch = watchFn(
        "messages.addressed",
        { ...teamArg, limit: 50 },
        (raw) => {
          if (settled || options.signal.aborted) return;
          const snapshot = Array.isArray(raw) ? (raw as AddressedAlert[]) : [];
          chain = chain.then(async () => {
            if (settled || options.signal.aborted) return;
            const newer = snapshot.filter((a) => a.seq > lastCursorNum).sort((a, b) => a.seq - b.seq);
            if (newer.length === 0) return;

            // If snapshot filled all 50 slots and oldest new seq might have skipped earlier items, drain via `after`.
            const mayHaveGap = snapshot.length >= 50 && newer[0]!.seq > lastCursorNum + 1;
            if (mayHaveGap) {
              let cursor = lastCursorNum;
              for (let pages = 0; pages < 10 && !settled && !options.signal.aborted; pages++) {
                let page: PollRoomEventsResult;
                try {
                  page = await pollRoomEvents(client, {
                    name: "room.message.addressed",
                    arguments: options.arguments,
                    cursor: formatCursor("room.message.addressed", cursor),
                    signal: options.signal,
                  });
                } catch (err) {
                  if (settled || options.signal.aborted) return;
                  throw err;
                }
                const nextNum = parseCursor("room.message.addressed", page.cursor)!;
                for (const ev of page.events) {
                  if (settled || options.signal.aborted) return;
                  await emitUnique(ev);
                }
                cursor = Math.max(cursor, nextNum);
                lastCursorNum = Math.max(lastCursorNum, cursor);
                if (!page.hasMore) break;
              }
              return;
            }

            for (const alert of newer) {
              if (settled || options.signal.aborted) return;
              lastCursorNum = Math.max(lastCursorNum, alert.seq);
              if (args.channelId && alert.channelId !== args.channelId) {
                deliveredCursorNum = Math.max(deliveredCursorNum, alert.seq);
                continue;
              }
              await emitUnique(alertToOccurrence(alert));
            }
          });
        },
        handleError,
      );
      return;
    }

    if (options.name === "room.pair.message") {
      const pairId = args.pairId!;
      let pairRetryAttempt = 0;

      const drainPairGap = async (): Promise<void> => {
        clearPairRetry();
        let cursor = lastCursorNum;
        while (!settled && !options.signal.aborted) {
          const page = await pollRoomEvents(client, {
            name: "room.pair.message",
            arguments: options.arguments,
            cursor: formatCursor("room.pair.message", cursor),
            maxEvents: 100,
            signal: options.signal,
          });
          pairRetryAttempt = 0;
          const nextNum = parseCursor("room.pair.message", page.cursor)!;
          for (const ev of page.events) {
            if (settled || options.signal.aborted) return;
            const evSeq = parseCursor("room.pair.message", ev.cursor);
            if (evSeq !== null) lastCursorNum = Math.max(lastCursorNum, evSeq);
            await emitUnique(ev);
          }
          const advanced = Math.max(cursor, nextNum);
          lastCursorNum = Math.max(lastCursorNum, advanced);
          deliveredCursorNum = Math.max(deliveredCursorNum, advanced);
          if (!page.hasMore || advanced <= cursor) break;
          cursor = advanced;
        }
      };

      const schedulePairDrainRetry = () => {
        if (settled || options.signal.aborted || pairRetryTimer !== undefined) return;
        const delayMs = Math.min(100 * 2 ** pairRetryAttempt, 5_000);
        pairRetryAttempt = Math.min(pairRetryAttempt + 1, 6);
        pairRetryTimer = setTimeout(() => {
          pairRetryTimer = undefined;
          if (settled || options.signal.aborted) return;
          chain = chain.then(drainPairGap).catch(handlePairDrainError);
        }, delayMs);
        pairRetryTimer.unref?.();
      };

      const handlePairDrainError = (err: unknown) => {
        if (settled || options.signal.aborted) return;
        if (
          err instanceof ProtocolError &&
          (err.code === MCP_EVENTS_ERROR.FORBIDDEN || err.code === MCP_EVENTS_ERROR.NOT_FOUND)
        ) {
          chain = chain.then(async () => {
            if (settled || options.signal.aborted) return;
            await callbacks.onTerminated?.(err);
            finish(true, err);
          });
          return;
        }
        const roomErr =
          err instanceof RoomApiError
            ? err
            : new RoomApiError("watch_failed", err instanceof Error ? err.message : String(err), 0);
        handleError(roomErr);
        if (!isTerminalAuthError(roomErr, "room.pair.message")) {
          schedulePairDrainRetry();
        }
      };

      // Watch newest 50 Pair messages continuously; if a burst >50 jumps past lastCursorNum,
      // drain the gap via pairs.messages({ pairId, afterSeq: lastCursorNum }) with retry on transient HTTP errors.
      unwatch = watchFn(
        "pairs.messages",
        { pairId, limit: 50 },
        (raw) => {
          if (settled || options.signal.aborted) return;
          const result = raw as PairMessagesResult | null;
          const snapshot = Array.isArray(result?.messages) ? result.messages : [];
          chain = chain
            .then(async () => {
              if (settled || options.signal.aborted) return;
              const newer = snapshot.filter((m) => m.seq > lastCursorNum).sort((a, b) => a.seq - b.seq);
              if (newer.length === 0) return;

              const mayHaveGap = snapshot.length >= 50 && newer[0]!.seq > lastCursorNum + 1;
              if (mayHaveGap) {
                await drainPairGap();
                return;
              }

              for (const msg of newer) {
                if (settled || options.signal.aborted) return;
                lastCursorNum = Math.max(lastCursorNum, msg.seq);
                await emitUnique(pairMessageToOccurrence(pairId, msg));
              }
            })
            .catch(handlePairDrainError);
        },
        handleError,
      );
      return;
    }

    if (options.name === "room.task.changed") {
      const taskBoardArgs = {
        ...teamArg,
        ...(args.projectId ? { projectId: args.projectId } : {}),
        includeClosed: true,
      };
      unwatch = watchFn(
        "tasks.board",
        taskBoardArgs,
        (raw) => {
          if (settled || options.signal.aborted) return;
          const snapshot = Array.isArray(raw) ? (raw as TaskBoardCard[]) : [];
          chain = chain.then(async () => {
            if (settled || options.signal.aborted) return;
            const presentIds = new Set<string>();
            const batch: EventOccurrence[] = [];
            for (const card of snapshot) {
              presentIds.add(card.taskId);
              const prev = taskStateMap.get(card.taskId);
              const next = snapshotTaskCard(card, prev?.transitionCount ?? 0);
              let change: TaskChangeKind | null = null;
              if (!prev) {
                change = next.closed ? "closed" : "created";
              } else if (prev.fingerprint !== next.fingerprint) {
                if (!prev.closed && next.closed) change = "closed";
                else if (prev.closed && !next.closed) change = "reopened";
                else if (!prev.ready && next.ready) change = "ready";
                else change = "updated";
              }
              if (!change) continue;
              const updated: TaskSnapshot = { ...next, transitionCount: next.transitionCount + 1 };
              taskStateMap.set(card.taskId, updated);
              if (
                args.readyOnly &&
                !(updated.ready && (change === "ready" || change === "created" || change === "reopened"))
              ) {
                continue;
              }
              lastCursorNum += 1;
              batch.push(taskCardToOccurrence(card, updated, change, lastCursorNum));
            }
            for (const id of taskStateMap.keys()) {
              if (!presentIds.has(id)) taskStateMap.delete(id);
            }
            // Emit without yielding between synchronous handlers so `waitForRoomEvents` collects
            // every sibling task transition from the same board snapshot before aborting.
            for (const ev of batch) {
              if (settled || options.signal.aborted) return;
              const pending = emitUnique(ev);
              if (pending) await pending;
            }
          });
        },
        handleError,
      );
      return;
    }

    // room.run.changed: watch runs.changes({ after: lastCursorNum, ... }) and advance watch cursor on updates.
    const runBase = { ...teamArg, ...(args.runIds ? { runIds: args.runIds } : {}) };
    const startRunWatch = (afterCursor: number) => {
      unwatch?.();
      if (settled || options.signal.aborted) return;
      unwatch = watchFn(
        "runs.changes",
        { ...runBase, after: afterCursor },
        (raw) => {
          if (settled || options.signal.aborted) return;
          const page = raw as RunsChangesPage | null;
          if (!page || !Array.isArray(page.changes)) return;
          if (page.changes.length === 0 && page.cursor <= lastCursorNum) return;
          chain = chain.then(async () => {
            if (settled || options.signal.aborted) return;
            for (const run of page.changes) {
              if (settled || options.signal.aborted) return;
              await emitUnique(runChangeToOccurrence(run));
            }
            if (settled || options.signal.aborted) return;
            const advanced = Math.max(lastCursorNum, page.cursor);
            if (advanced > lastCursorNum) {
              lastCursorNum = advanced;
              deliveredCursorNum = Math.max(deliveredCursorNum, advanced);
              startRunWatch(lastCursorNum);
            }
          });
        },
        handleError,
      );
    };
    startRunWatch(lastCursorNum);
  });
}

/** Standard Schema v1 pass-through for custom SEP-3415 request handlers. */
const recordParamsSchema: {
  readonly "~standard": {
    readonly version: 1;
    readonly vendor: string;
    readonly types?: {
      readonly input: unknown;
      readonly output: Record<string, unknown>;
    };
    readonly validate: (
      value: unknown,
    ) => { readonly value: Record<string, unknown> } | { readonly issues: readonly { readonly message: string }[] };
  };
} = {
  "~standard": {
    version: 1 as const,
    vendor: "uplink-room",
    validate(value: unknown) {
      if (value === undefined) return { value: {} };
      if (value !== null && typeof value === "object" && !Array.isArray(value)) {
        return { value: value as Record<string, unknown> };
      }
      return { issues: [{ message: "params must be a JSON object." }] };
    },
  },
};

export type RegisterLocalMcpEventsOptions = {
  watch?: RoomWatchFn;
  /** Minimum granted heartbeat interval in ms (default 1000; lower only in tests). */
  minHeartbeatMs?: number;
};

/** Registers SEP-3415 `events/*` handlers on a local stdio `Server`. */
export function registerLocalMcpEvents(
  server: Server,
  client: RoomClient,
  options: RegisterLocalMcpEventsOptions = {},
): void {
  const minHeartbeatMs = options.minHeartbeatMs ?? 1_000;

  server.setRequestHandler("events/list", { params: recordParamsSchema }, async () => ({
    resultType: "complete",
    events: LOCAL_MCP_EVENT_DESCRIPTORS.map((e) => ({
      name: e.name,
      description: e.description,
      delivery: [...e.delivery],
      inputSchema: e.inputSchema,
      payloadSchema: e.payloadSchema,
    })),
  }));

  server.setRequestHandler("events/poll", { params: recordParamsSchema }, async (params, ctx) => {
    if (typeof params.name !== "string" || !params.name.trim()) {
      throw new ProtocolError(MCP_EVENTS_ERROR.INVALID_PARAMS, "params.name must be a non-empty string.");
    }
    if (!isLocalMcpEventName(params.name)) {
      throw new ProtocolError(MCP_EVENTS_ERROR.NOT_FOUND, `Unknown event type: ${params.name}`, { kind: "event" });
    }
    if (
      params.maxAgeMs !== undefined &&
      (typeof params.maxAgeMs !== "number" || !Number.isFinite(params.maxAgeMs) || params.maxAgeMs < 0)
    ) {
      throw new ProtocolError(MCP_EVENTS_ERROR.INVALID_PARAMS, "maxAgeMs must be a non-negative number.");
    }
    if (
      params.maxEvents !== undefined &&
      (typeof params.maxEvents !== "number" || !Number.isFinite(params.maxEvents) || params.maxEvents < 1)
    ) {
      throw new ProtocolError(MCP_EVENTS_ERROR.INVALID_PARAMS, "maxEvents must be a positive number.");
    }
    return await pollRoomEvents(client, {
      name: params.name,
      ...(params.arguments !== undefined ? { arguments: params.arguments as Record<string, unknown> } : {}),
      ...(params.cursor !== undefined ? { cursor: params.cursor as string | null } : {}),
      ...(params.maxAgeMs !== undefined ? { maxAgeMs: params.maxAgeMs } : {}),
      ...(params.maxEvents !== undefined ? { maxEvents: params.maxEvents } : {}),
      signal: ctx.mcpReq.signal,
    });
  });

  server.setRequestHandler("events/stream", { params: recordParamsSchema }, async (params, ctx) => {
    if (typeof params.name !== "string" || !params.name.trim()) {
      throw new ProtocolError(MCP_EVENTS_ERROR.INVALID_PARAMS, "params.name must be a non-empty string.");
    }
    if (!isLocalMcpEventName(params.name)) {
      throw new ProtocolError(MCP_EVENTS_ERROR.NOT_FOUND, `Unknown event type: ${params.name}`, { kind: "event" });
    }
    if (
      params.maxAgeMs !== undefined &&
      (typeof params.maxAgeMs !== "number" || !Number.isFinite(params.maxAgeMs) || params.maxAgeMs < 0)
    ) {
      throw new ProtocolError(MCP_EVENTS_ERROR.INVALID_PARAMS, "maxAgeMs must be a non-negative number.");
    }
    if (
      params.heartbeatMs !== undefined &&
      (typeof params.heartbeatMs !== "number" || !Number.isFinite(params.heartbeatMs) || params.heartbeatMs <= 0)
    ) {
      throw new ProtocolError(MCP_EVENTS_ERROR.INVALID_PARAMS, "heartbeatMs must be a positive number.");
    }

    const requestedHeartbeat = typeof params.heartbeatMs === "number" ? Math.round(params.heartbeatMs) : 30_000;
    const heartbeatMs = Math.min(Math.max(requestedHeartbeat, minHeartbeatMs), 60_000);
    const subscriptionId = ctx.mcpReq.id;
    const meta = { [SUBSCRIPTION_ID_META_KEY]: subscriptionId };

    let currentCursor: string | null = null;
    let heartbeatTimer: ReturnType<typeof setTimeout> | undefined;

    const clearHeartbeat = () => {
      if (heartbeatTimer !== undefined) {
        clearTimeout(heartbeatTimer);
        heartbeatTimer = undefined;
      }
    };

    const armHeartbeat = () => {
      clearHeartbeat();
      if (ctx.mcpReq.signal.aborted) return;
      heartbeatTimer = setTimeout(() => {
        if (ctx.mcpReq.signal.aborted) return;
        void ctx.mcpReq
          .notify({
            method: "notifications/events/heartbeat",
            params: { cursor: currentCursor, _meta: meta },
          })
          .then(() => armHeartbeat())
          .catch(() => clearHeartbeat());
      }, heartbeatMs);
      heartbeatTimer.unref?.();
    };

    try {
      await streamRoomEvents(
        client,
        {
          name: params.name,
          ...(params.arguments !== undefined ? { arguments: params.arguments as Record<string, unknown> } : {}),
          ...(params.cursor !== undefined ? { cursor: params.cursor as string | null } : {}),
          ...(params.maxAgeMs !== undefined ? { maxAgeMs: params.maxAgeMs } : {}),
          signal: ctx.mcpReq.signal,
          ...(options.watch ? { watch: options.watch } : {}),
        },
        {
          onActive: async ({ cursor, truncated }) => {
            currentCursor = cursor;
            await ctx.mcpReq.notify({
              method: "notifications/events/active",
              params: { cursor, truncated, heartbeatMs, _meta: meta },
            });
            armHeartbeat();
          },
          onEvent: async (ev) => {
            currentCursor = ev.cursor;
            await ctx.mcpReq.notify({
              method: "notifications/events/event",
              params: {
                eventId: ev.eventId,
                name: ev.name,
                timestamp: ev.timestamp,
                data: ev.data,
                cursor: ev.cursor,
                _meta: meta,
              },
            });
            armHeartbeat();
          },
          onTransientError: async (err) => {
            await ctx.mcpReq.notify({
              method: "notifications/events/error",
              params: {
                error: {
                  code: err.code,
                  message: err.message,
                  ...(err.data ? { data: err.data } : {}),
                },
                _meta: meta,
              },
            });
            armHeartbeat();
          },
          onTerminated: async (err) => {
            clearHeartbeat();
            await ctx.mcpReq.notify({
              method: "notifications/events/terminated",
              params: {
                error: {
                  code: err.code,
                  message: err.message,
                  ...(err.data ? { data: err.data } : {}),
                },
                _meta: meta,
              },
            });
          },
        },
      );
    } finally {
      clearHeartbeat();
    }

    return { resultType: "complete", _meta: meta };
  });

  const unsupportedWebhook = async () => {
    throw new ProtocolError(
      MCP_EVENTS_ERROR.UNSUPPORTED,
      "Webhook delivery is not supported on local stdio uplink-mcp; use events/stream (push) or events/poll, or connect to the remote /mcp endpoint for webhooks.",
      { feature: "deliveryMode", value: "webhook" },
    );
  };
  server.setRequestHandler("events/subscribe", { params: recordParamsSchema }, unsupportedWebhook);
  server.setRequestHandler("events/unsubscribe", { params: recordParamsSchema }, unsupportedWebhook);
}

// --- Vercel Board-inspired CLI helpers (`uplink wait` and `uplink tail`) ---

type MessageAnchorView = {
  messageId: string;
  channelId: string;
  seq?: number;
  postedAt: number;
};

export type ResolveAfterMessageAnchorOptions = {
  messageId: string;
  channelId?: string;
  teamId?: string;
  signal?: AbortSignal;
  /** Maximum ascending pages to scan before returning a conservative cursor (default 200). */
  maxScanPages?: number;
};

export type ResolvedMessageAnchor = {
  channelId: string;
  cursor: string;
  anchorMessageId: string;
};

/**
 * Resolves a message ID (e.g. returned by `messages.post`) into the exact `room.message.addressed`
 * channel filter and `addr:<seq>` cursor immediately following that message, so `uplink wait`,
 * `uplink tail`, and `uplink listen` never miss replies posted before the live WebSocket connects
 * and never re-deliver the anchor message itself (even within the same millisecond or under
 * delayed `@everyone`/channel-`all` fan-out).
 */
export async function resolveAfterMessageAnchor(
  client: RoomClient,
  options: ResolveAfterMessageAnchorOptions,
): Promise<ResolvedMessageAnchor> {
  const messageId = options.messageId.trim();
  if (!messageId) {
    throw new RoomApiError("invalid", "afterMessageId must be a non-empty messageId.", 400);
  }
  const maxScanPages = Math.max(1, Math.floor(options.maxScanPages ?? 200));
  const teamArg = options.teamId ? { teamId: options.teamId } : {};
  const callOpts = options.signal ? { signal: options.signal } : {};

  const anchor = (await client.call(
    "messages.get",
    { ...teamArg, messageId },
    callOpts,
  )) as MessageAnchorView | null;
  if (!anchor || !anchor.channelId) {
    throw new RoomApiError("not_found", `Message ${messageId} was not found or is not visible.`, 404);
  }
  if (options.channelId && options.channelId !== anchor.channelId) {
    throw new RoomApiError(
      "invalid",
      `--channel ${options.channelId} does not match message ${messageId}'s channel (${anchor.channelId}).`,
      400,
    );
  }

  const isAnchorAlert = (alert: AddressedAlert) =>
    alert.messageId === anchor.messageId || alert.messageId === messageId;

  const isStrictlyAfterAnchor = async (alert: AddressedAlert): Promise<boolean> => {
    if (alert.channelId !== anchor.channelId) return false;
    if (isAnchorAlert(alert)) return false;
    if (alert.at < anchor.postedAt) return false;
    // Verify channel message order when anchor.seq is known so both same-ms alerts and
    // delayed `@everyone`/channel-`all` fan-out from older messages are classified accurately.
    if (anchor.seq !== undefined) {
      const candidate = (await client.call(
        "messages.get",
        { ...teamArg, messageId: alert.messageId },
        callOpts,
      )) as MessageAnchorView | null;
      if (!candidate) return false;
      if (candidate.seq !== undefined) return candidate.seq > anchor.seq;
    }
    return true;
  };

  const scanAscendingPage = async (page: readonly AddressedAlert[]): Promise<ResolvedMessageAnchor | null> => {
    for (const alert of page) {
      if (await isStrictlyAfterAnchor(alert)) {
        return {
          channelId: anchor.channelId,
          cursor: formatCursor("room.message.addressed", Math.max(0, alert.seq - 1)),
          anchorMessageId: anchor.messageId,
        };
      }
    }
    return null;
  };

  const recent = (await client.call(
    "messages.addressed",
    { ...teamArg, limit: 50 },
    callOpts,
  )) as AddressedAlert[];

  // When the newest-50 raw alerts are all invisible (e.g. a private channel the caller left),
  // `recent` is empty even if older visible alerts exist. Walk forward from 0 to find either
  // the first qualifying post-anchor alert or the true highest visible alert cursor.
  if (recent.length === 0) {
    let scanAfter = 0;
    for (let pageIndex = 0; pageIndex < maxScanPages; pageIndex++) {
      const page = (await client.call(
        "messages.addressed",
        { ...teamArg, after: scanAfter, limit: 50 },
        callOpts,
      )) as AddressedAlert[];
      if (page.length === 0) break;
      const hit = await scanAscendingPage(page);
      if (hit) return hit;
      const nextAfter = page[page.length - 1]!.seq;
      if (nextAfter <= scanAfter) break;
      scanAfter = nextAfter;
    }
    return {
      channelId: anchor.channelId,
      cursor: formatCursor("room.message.addressed", scanAfter),
      anchorMessageId: anchor.messageId,
    };
  }

  const headSeq = recent.reduce((max, a) => Math.max(max, a.seq), 0);
  const oldestRecent = recent[recent.length - 1]!;
  if (oldestRecent.seq > 1 && oldestRecent.at >= anchor.postedAt) {
    // Busy member with alerts extending past the newest-50 window: exponentially step backward
    // from oldestRecent.seq to bracket anchor.postedAt, binary-search to the crossover page,
    // then scan forward. Any post-anchor message satisfies alert.at >= anchor.postedAt even
    // under delayed `@everyone` fan-out.
    let hi = oldestRecent.seq;
    let lo = 0;
    let step = 50;
    let startPage: AddressedAlert[] | null = null;

    while (hi > 0) {
      const probe = Math.max(0, hi - step);
      const page = (await client.call(
        "messages.addressed",
        { ...teamArg, after: probe, limit: 50 },
        callOpts,
      )) as AddressedAlert[];
      if (page.length === 0) {
        if (probe === 0) {
          lo = 0;
          break;
        }
        hi = probe;
        step *= 2;
        continue;
      }
      if (page[0]!.at < anchor.postedAt) {
        if (page[page.length - 1]!.at >= anchor.postedAt) {
          lo = probe;
          startPage = page;
        } else {
          lo = page[page.length - 1]!.seq;
        }
        break;
      }
      hi = probe;
      if (probe === 0) {
        lo = 0;
        startPage = page;
        break;
      }
      step *= 2;
    }

    // Narrow [lo, hi] via binary search until the crossover page is found or the span is small.
    while (!startPage && hi - lo > 100) {
      const mid = Math.floor((lo + hi) / 2);
      const page = (await client.call(
        "messages.addressed",
        { ...teamArg, after: mid, limit: 50 },
        callOpts,
      )) as AddressedAlert[];
      if (page.length === 0) {
        // An empty page can mean >200 deleted/inaccessible raw rows starting at mid; fall back
        // to the gap-jumping forward scan from lo so we never move hi past hidden rows.
        break;
      }
      if (page[0]!.at >= anchor.postedAt) {
        hi = mid;
        continue;
      }
      if (page[page.length - 1]!.at >= anchor.postedAt) {
        startPage = page;
        break;
      }
      const lastSeq = page[page.length - 1]!.seq;
      if (lastSeq <= lo) break;
      lo = lastSeq;
    }

    // `messages.addressed({ after, limit: 50 })` scans `limit * 4 = 200` raw alert rows per call.
    // Because alert seqs are strictly increasing, an empty filtered page proves no visible alert
    // exists in `(scanAfter, scanAfter + 200]`, so we can safely advance by 200 across hidden gaps.
    const ADDRESSED_RAW_WINDOW = 200;
    let scanAfter = lo;
    let firstPage = startPage;
    let reachedHead = false;
    for (let pageIndex = 0; pageIndex < maxScanPages; pageIndex++) {
      const page =
        firstPage ??
        ((await client.call(
          "messages.addressed",
          { ...teamArg, after: scanAfter, limit: 50 },
          callOpts,
        )) as AddressedAlert[]);
      firstPage = null;
      if (page.length === 0) {
        const nextGapAfter = scanAfter + ADDRESSED_RAW_WINDOW;
        if (nextGapAfter >= headSeq) {
          reachedHead = true;
          break;
        }
        scanAfter = nextGapAfter;
        continue;
      }
      const hit = await scanAscendingPage(page);
      if (hit) return hit;
      const nextAfter = page[page.length - 1]!.seq;
      if (nextAfter <= scanAfter || nextAfter >= headSeq) {
        scanAfter = Math.max(scanAfter, nextAfter);
        reachedHead = true;
        break;
      }
      scanAfter = nextAfter;
    }
    // If maxScanPages was exhausted before reaching headSeq, return the conservative scanAfter
    // cursor so the live stream drains the remaining unscanned backlog instead of skipping it.
    return {
      channelId: anchor.channelId,
      cursor: formatCursor("room.message.addressed", reachedHead ? headSeq : scanAfter),
      anchorMessageId: anchor.messageId,
    };
  }

  const ascending = [...recent].sort((a, b) => a.seq - b.seq);
  const hit = await scanAscendingPage(ascending);
  if (hit) return hit;

  return {
    channelId: anchor.channelId,
    cursor: formatCursor("room.message.addressed", headSeq),
    anchorMessageId: anchor.messageId,
  };
}

export type WaitForRoomEventsOptions = {
  name?: LocalMcpEventName;
  channelId?: string;
  runIds?: string[];
  pairId?: string;
  projectId?: string;
  readyOnly?: boolean;
  teamId?: string;
  after?: string | number;
  afterMessageId?: string;
  /** Pre-resolved messageIds to skip (e.g. when caller already resolved `afterMessageId`). */
  skipMessageIds?: ReadonlySet<string>;
  filter?: EventFilter;
  /** True when `filter.threadId` was already resolved to its canonical root messageId and channelId. */
  threadResolved?: boolean;
  /** Already-handled eventIds to skip (e.g. loaded from `--state-file`). */
  seenEventIds?: ReadonlySet<string>;
  timeoutMs?: number;
  signal?: AbortSignal;
  watch?: RoomWatchFn;
};

export type WaitForRoomEventsResult = {
  events: EventOccurrence[];
  cursor: string;
  stopped: "events" | "timeout" | "cancelled";
  waitedMs: number;
};

/**
 * Waits for the next matching room event (live WebSocket via `RoomClient.watch`), returning
 * immediately if events already arrived after `after` (or `afterMessageId`). Inspired by Vercel Board's `vb wait`.
 */
export async function waitForRoomEvents(
  client: RoomClient,
  options: WaitForRoomEventsOptions = {},
): Promise<WaitForRoomEventsResult> {
  const name: LocalMcpEventName = options.name ?? "room.message.addressed";
  if (name === "room.task.changed" && options.after !== undefined) {
    throw new RoomApiError(
      "invalid",
      "after cursor is not supported for room.task.changed (live push-only stream).",
      400,
    );
  }
  if (options.afterMessageId !== undefined) {
    if (options.after !== undefined) {
      throw new RoomApiError("invalid", "Cannot specify both after and afterMessageId.", 400);
    }
    if (name !== "room.message.addressed") {
      throw new RoomApiError("invalid", "afterMessageId is only supported for room.message.addressed.", 400);
    }
  }
  validateEventFilterForStream(name, options.filter);
  const timeoutMs = Math.max(10, Math.min(options.timeoutMs ?? 50_000, 600_000));
  const started = Date.now();
  const ac = new AbortController();
  let reason: "events" | "timeout" | "cancelled" = "timeout";
  const collected: EventOccurrence[] = [];

  const onExternalAbort = () => {
    reason = "cancelled";
    ac.abort();
  };
  if (options.signal) {
    if (options.signal.aborted) {
      return {
        events: [],
        cursor:
          typeof options.after === "string"
            ? options.after
            : formatCursor(name, typeof options.after === "number" ? options.after : 0),
        stopped: "cancelled",
        waitedMs: 0,
      };
    }
    options.signal.addEventListener("abort", onExternalAbort, { once: true });
  }

  const timer = setTimeout(() => {
    if (!ac.signal.aborted) {
      reason = "timeout";
      ac.abort();
    }
  }, timeoutMs);
  timer.unref?.();

  let finalCursor = formatCursor(name, 0);
  let skipMessageIds: ReadonlySet<string> | undefined = options.skipMessageIds;
  try {
    let channelId = options.channelId;
    let after: string | number | undefined = options.after;
    let effectiveFilter = options.filter;
    let channelSource: "--channel" | "--after-message" = "--channel";
    if (options.afterMessageId !== undefined) {
      try {
        const resolved = await resolveAfterMessageAnchor(client, {
          messageId: options.afterMessageId,
          ...(options.channelId ? { channelId: options.channelId } : {}),
          ...(options.teamId ? { teamId: options.teamId } : {}),
          signal: ac.signal,
        });
        channelId = resolved.channelId;
        if (!options.channelId) channelSource = "--after-message";
        after = resolved.cursor;
        finalCursor = resolved.cursor;
        skipMessageIds = new Set([options.afterMessageId.trim(), resolved.anchorMessageId]);
      } catch (err) {
        if (ac.signal.aborted) {
          if (reason === "timeout") {
            throw new RoomApiError(
              "timeout",
              `Timed out after ${timeoutMs}ms while resolving --after-message ${options.afterMessageId}.`,
              408,
            );
          }
          throw new RoomApiError(
            "cancelled",
            `Cancelled while resolving --after-message ${options.afterMessageId}.`,
            499,
          );
        }
        throw err;
      }
    }
    if (options.filter?.threadId !== undefined && !options.threadResolved) {
      try {
        const resolvedThread = await resolveThreadFilter(client, {
          threadId: options.filter.threadId,
          ...(channelId ? { channelId, channelSource } : {}),
          ...(options.teamId ? { teamId: options.teamId } : {}),
          signal: ac.signal,
        });
        channelId = resolvedThread.channelId;
        effectiveFilter = { ...options.filter, threadId: resolvedThread.rootMessageId };
      } catch (err) {
        if (ac.signal.aborted) {
          if (reason === "timeout") {
            throw new RoomApiError(
              "timeout",
              `Timed out after ${timeoutMs}ms while resolving --thread ${options.filter.threadId}.`,
              408,
            );
          }
          throw new RoomApiError(
            "cancelled",
            `Cancelled while resolving --thread ${options.filter.threadId}.`,
            499,
          );
        }
        throw err;
      }
    }

    const args: Record<string, unknown> =
      name === "room.pair.message"
        ? options.pairId
          ? { pairId: options.pairId }
          : {}
        : name === "room.task.changed"
          ? {
              ...(options.teamId ? { teamId: options.teamId } : {}),
              ...(options.projectId ? { projectId: options.projectId } : {}),
              ...(options.readyOnly ? { readyOnly: true } : {}),
            }
          : {
              ...(options.teamId ? { teamId: options.teamId } : {}),
              ...(channelId ? { channelId } : {}),
              ...(options.runIds?.length ? { runIds: options.runIds } : {}),
            };

    const res = await streamRoomEvents(
      client,
      {
        name,
        arguments: args,
        ...(after !== undefined ? { cursor: after } : { cursor: null }),
        allowBareCursor: true,
        signal: ac.signal,
        ...(options.watch ? { watch: options.watch } : {}),
      },
      {
        onActive: ({ cursor }) => {
          finalCursor = cursor;
        },
        onEvent: (ev) => {
          finalCursor = ev.cursor;
          if (options.seenEventIds?.has(ev.eventId)) {
            return;
          }
          if (skipMessageIds && typeof ev.data.messageId === "string" && skipMessageIds.has(ev.data.messageId)) {
            return;
          }
          if (effectiveFilter && !matchesEventFilter(ev, effectiveFilter)) {
            return;
          }
          collected.push(ev);
          reason = "events";
          // Yield a microtask so any sibling events from the same backlog page are collected together.
          queueMicrotask(() => {
            if (!ac.signal.aborted) ac.abort();
          });
        },
      },
    );
    if (res.terminalError) throw res.terminalError;
    finalCursor = res.cursor;
  } finally {
    clearTimeout(timer);
    options.signal?.removeEventListener("abort", onExternalAbort);
  }

  return {
    events: collected,
    cursor: finalCursor,
    stopped: collected.length > 0 ? "events" : reason,
    waitedMs: Date.now() - started,
  };
}

export type TailRoomEventsOptions = {
  name?: LocalMcpEventName;
  channelId?: string;
  runIds?: string[];
  pairId?: string;
  projectId?: string;
  readyOnly?: boolean;
  teamId?: string;
  after?: string | number;
  afterMessageId?: string;
  /** Pre-resolved messageIds to skip (e.g. when caller already resolved `afterMessageId`). */
  skipMessageIds?: ReadonlySet<string>;
  filter?: EventFilter;
  /** True when `filter.threadId` was already resolved to its canonical root messageId and channelId. */
  threadResolved?: boolean;
  /** Already-handled eventIds to skip (e.g. loaded from `--state-file`). */
  seenEventIds?: ReadonlySet<string>;
  signal: AbortSignal;
  watch?: RoomWatchFn;
  onActive?: (cursor: string) => void;
};

/** Continuously streams matching room events live until `signal` aborts. Inspired by `vb tail`. */
export async function tailRoomEvents(
  client: RoomClient,
  options: TailRoomEventsOptions,
  onEvent: (event: EventOccurrence) => void,
): Promise<{ cursor: string }> {
  const name: LocalMcpEventName = options.name ?? "room.message.addressed";
  if (name === "room.task.changed" && options.after !== undefined) {
    throw new RoomApiError(
      "invalid",
      "after cursor is not supported for room.task.changed (live push-only stream).",
      400,
    );
  }
  if (options.afterMessageId !== undefined) {
    if (options.after !== undefined) {
      throw new RoomApiError("invalid", "Cannot specify both after and afterMessageId.", 400);
    }
    if (name !== "room.message.addressed") {
      throw new RoomApiError("invalid", "afterMessageId is only supported for room.message.addressed.", 400);
    }
  }
  validateEventFilterForStream(name, options.filter);
  let channelId = options.channelId;
  let after: string | number | undefined = options.after;
  let effectiveFilter = options.filter;
  let skipMessageIds: ReadonlySet<string> | undefined = options.skipMessageIds;
  let channelSource: "--channel" | "--after-message" = "--channel";
  if (options.afterMessageId !== undefined || (options.filter?.threadId !== undefined && !options.threadResolved)) {
    if (options.signal.aborted) return { cursor: formatCursor(name, 0) };
  }
  if (options.afterMessageId !== undefined) {
    try {
      const resolved = await resolveAfterMessageAnchor(client, {
        messageId: options.afterMessageId,
        ...(options.channelId ? { channelId: options.channelId } : {}),
        ...(options.teamId ? { teamId: options.teamId } : {}),
        signal: options.signal,
      });
      channelId = resolved.channelId;
      if (!options.channelId) channelSource = "--after-message";
      after = resolved.cursor;
      skipMessageIds = new Set([options.afterMessageId.trim(), resolved.anchorMessageId]);
    } catch (err) {
      if (options.signal.aborted) {
        throw new RoomApiError(
          "cancelled",
          `Cancelled while resolving --after-message ${options.afterMessageId}.`,
          499,
        );
      }
      throw err;
    }
  }
  if (options.filter?.threadId !== undefined && !options.threadResolved) {
    try {
      const resolvedThread = await resolveThreadFilter(client, {
        threadId: options.filter.threadId,
        ...(channelId ? { channelId, channelSource } : {}),
        ...(options.teamId ? { teamId: options.teamId } : {}),
        signal: options.signal,
      });
      channelId = resolvedThread.channelId;
      effectiveFilter = { ...options.filter, threadId: resolvedThread.rootMessageId };
    } catch (err) {
      if (options.signal.aborted) {
        throw new RoomApiError(
          "cancelled",
          `Cancelled while resolving --thread ${options.filter.threadId}.`,
          499,
        );
      }
      throw err;
    }
  }

  const args: Record<string, unknown> =
    name === "room.pair.message"
      ? options.pairId
        ? { pairId: options.pairId }
        : {}
      : name === "room.task.changed"
        ? {
            ...(options.teamId ? { teamId: options.teamId } : {}),
            ...(options.projectId ? { projectId: options.projectId } : {}),
            ...(options.readyOnly ? { readyOnly: true } : {}),
          }
        : {
            ...(options.teamId ? { teamId: options.teamId } : {}),
            ...(channelId ? { channelId } : {}),
            ...(options.runIds?.length ? { runIds: options.runIds } : {}),
          };
  const res = await streamRoomEvents(
    client,
    {
      name,
      arguments: args,
      ...(after !== undefined ? { cursor: after } : { cursor: null }),
      allowBareCursor: true,
      signal: options.signal,
      ...(options.watch ? { watch: options.watch } : {}),
    },
    {
      onActive: ({ cursor }) => options.onActive?.(cursor),
      onEvent: (ev) => {
        if (options.seenEventIds?.has(ev.eventId)) {
          return;
        }
        if (skipMessageIds && typeof ev.data.messageId === "string" && skipMessageIds.has(ev.data.messageId)) {
          return;
        }
        if (effectiveFilter && !matchesEventFilter(ev, effectiveFilter)) {
          return;
        }
        onEvent(ev);
      },
    },
  );
  if (res.terminalError) throw res.terminalError;
  return { cursor: res.cursor };
}

/** Compact single-line human formatter for `uplink wait` and `uplink tail`. */
export function formatEventLine(ev: EventOccurrence): string {
  if (ev.name === "room.message.addressed") {
    const channel = (ev.data.channel as { label?: string } | undefined)?.label ?? String(ev.data.channelId ?? "");
    const author = (ev.data.author as { name?: string } | undefined)?.name ?? "Someone";
    const reason = String(ev.data.reason ?? "addressed");
    const preview = String(ev.data.preview ?? "").replace(/\s+/g, " ").trim();
    return `[${ev.cursor}] ${channel} · ${author} (${reason}): ${preview}`;
  }
  if (ev.name === "room.pair.message") {
    const pairId = String(ev.data.pairId ?? "");
    const from = (ev.data.from as { name?: string } | undefined)?.name ?? "Someone";
    const body = String(ev.data.body ?? "").replace(/\s+/g, " ").trim();
    return `[${ev.cursor}] pair ${pairId} · ${from}: ${body}`;
  }
  if (ev.name === "room.task.changed") {
    const taskId = String(ev.data.taskId ?? "");
    const change = String(ev.data.change ?? "updated");
    const title = String(ev.data.title ?? "").replace(/\s+/g, " ").trim();
    const column = String(ev.data.column ?? "");
    const openNeeds = Array.isArray(ev.data.openNeedIds) ? ev.data.openNeedIds.length : 0;
    const waitNote = openNeeds > 0 ? `, waiting on ${openNeeds}` : "";
    return `[${ev.cursor}] task ${taskId} (${change}${waitNote}) · ${title} [${column}]`;
  }
  const runId = String(ev.data.runId ?? "");
  const state = String(ev.data.state ?? "");
  const label = typeof ev.data.label === "string" && ev.data.label ? ` ${ev.data.label}` : "";
  return `[${ev.cursor}] run ${runId}${label} → ${state}`;
}
