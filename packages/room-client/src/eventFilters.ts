/**
 * Composable event filters for `uplink wait`, `uplink tail`, and `uplink listen`
 * (`--thread`/`--re`, `--from`/`--by`, `--text`, `--reason`), inspired by Vercel Board's
 * `vb wait` / `vb tail` filter flags.
 */
import { RoomApiError, type RoomClient } from "./client.ts";
import type { EventOccurrence, LocalMcpEventName } from "./mcpEvents.ts";

export const ALERT_REASONS = ["mention", "reply", "everyone", "direct", "all"] as const;
export type AlertReason = (typeof ALERT_REASONS)[number];

export type EventFilter = {
  /** Match addressed messages belonging to this thread root (or resolved from a reply in that thread). */
  threadId?: string;
  /** Match events from this exact author name, memberId, runId/label, or Pair sender (case-insensitive; leading `@` or `<@...>` unwrapped). */
  from?: string;
  /** Case-insensitive substring match against event text (`preview`, `body`, `title`, `change`, `column`, `state`, `label`, `harness`). */
  text?: string;
  /** Match addressed messages with one of these alert reasons (`mention`, `reply`, `everyone`, `direct`, `all`). */
  reasons?: readonly AlertReason[];
};

export function isAlertReason(value: string): value is AlertReason {
  return (ALERT_REASONS as readonly string[]).includes(value);
}

export function normalizeActorQuery(raw: string): string {
  const trimmed = raw.trim();
  const mention = /^<@([^>]+)>$/.exec(trimmed);
  const inner = mention ? mention[1]! : trimmed;
  return inner.replace(/^@+/, "").trim().toLowerCase();
}

export function hasEventFilter(filter: EventFilter | undefined): boolean {
  if (!filter) return false;
  return Boolean(
    filter.threadId !== undefined ||
      filter.from !== undefined ||
      filter.text !== undefined ||
      (filter.reasons && filter.reasons.length > 0),
  );
}

/** Validates filter compatibility with the target SEP-3415 event stream. */
export function validateEventFilterForStream(
  name: LocalMcpEventName,
  filter: EventFilter | undefined,
): void {
  if (!filter) return;
  if (filter.threadId !== undefined) {
    if (!filter.threadId.trim()) {
      throw new RoomApiError("invalid", "threadId (--thread / --re) must be a non-empty messageId.", 400);
    }
    if (name !== "room.message.addressed") {
      throw new RoomApiError("invalid", "threadId (--thread / --re) is only supported for room.message.addressed.", 400);
    }
  }
  if (filter.reasons !== undefined && filter.reasons.length > 0) {
    if (name !== "room.message.addressed") {
      throw new RoomApiError("invalid", "reasons (--reason) is only supported for room.message.addressed.", 400);
    }
    for (const r of filter.reasons) {
      if (!isAlertReason(r)) {
        throw new RoomApiError(
          "invalid",
          `Unknown alert reason "${String(r)}". Expected one of: ${ALERT_REASONS.join(", ")}.`,
          400,
        );
      }
    }
  }
  if (filter.from !== undefined && !normalizeActorQuery(filter.from)) {
    throw new RoomApiError("invalid", "from (--from / --by) must be non-empty.", 400);
  }
  if (filter.text !== undefined && !filter.text.length) {
    throw new RoomApiError("invalid", "text (--text) must be non-empty.", 400);
  }
}

/**
 * Resolves a `--thread` / `--re` messageId to its canonical thread root
 * (`replyTo ?? threadOf.messageId ?? messageId`) and channelId via `messages.get`,
 * verifying visibility and optional channel agreement (`--channel` or `--after-message`).
 */
export async function resolveThreadFilter(
  client: RoomClient,
  options: {
    threadId: string;
    channelId?: string;
    channelSource?: "--channel" | "--after-message";
    teamId?: string;
    signal?: AbortSignal;
  },
): Promise<{ rootMessageId: string; channelId: string }> {
  const trimmed = options.threadId.trim();
  if (!trimmed) {
    throw new RoomApiError("invalid", "threadId must be a non-empty messageId.", 400);
  }
  const teamArg = options.teamId ? { teamId: options.teamId } : {};
  const msg = (await client.call(
    "messages.get",
    { ...teamArg, messageId: trimmed },
    options.signal ? { signal: options.signal } : {},
  )) as {
    messageId?: string;
    channelId?: string;
    replyTo?: string;
    threadOf?: { messageId?: string };
  } | null;
  if (!msg || typeof msg.channelId !== "string" || !msg.channelId) {
    throw new RoomApiError("not_found", `Thread message ${trimmed} was not found or is not visible.`, 404);
  }
  if (options.channelId && msg.channelId !== options.channelId) {
    const src = options.channelSource ?? "--channel";
    throw new RoomApiError(
      "invalid",
      `--thread ${trimmed} belongs to channel ${msg.channelId}, which does not match ${src} (${options.channelId}).`,
      400,
    );
  }
  const rootMessageId =
    typeof msg.replyTo === "string" && msg.replyTo
      ? msg.replyTo
      : typeof msg.threadOf?.messageId === "string" && msg.threadOf.messageId
        ? msg.threadOf.messageId
        : typeof msg.messageId === "string" && msg.messageId
          ? msg.messageId
          : trimmed;
  return { rootMessageId, channelId: msg.channelId };
}

function stringFields(obj: unknown, keys: readonly string[]): string[] {
  if (!obj || typeof obj !== "object" || Array.isArray(obj)) return [];
  const rec = obj as Record<string, unknown>;
  const out: string[] = [];
  for (const k of keys) {
    if (typeof rec[k] === "string" && rec[k]) out.push(rec[k] as string);
  }
  return out;
}

function actorIdentifiersForEvent(ev: EventOccurrence): { ids: string[]; names: string[] } {
  const d = ev.data;
  if (ev.name === "room.message.addressed") {
    return {
      ids: [
        ...stringFields(d.author, ["memberId"]),
        ...stringFields(d.asRun, ["runId"]),
      ],
      names: [
        ...stringFields(d.author, ["name", "handle"]),
        ...stringFields(d.asRun, ["label"]),
      ],
    };
  }
  if (ev.name === "room.pair.message") {
    return {
      ids: stringFields(d.from, ["id", "agentId"]),
      names: stringFields(d.from, ["name"]),
    };
  }
  if (ev.name === "room.task.changed") {
    return {
      ids: stringFields(d.owner, ["memberId"]),
      names: stringFields(d.owner, ["name"]),
    };
  }
  return {
    ids: stringFields(d, ["runId"]),
    names: stringFields(d, ["label", "harness"]),
  };
}

function textFieldsForEvent(ev: EventOccurrence): string[] {
  const d = ev.data;
  if (ev.name === "room.message.addressed") {
    return stringFields(d, ["preview", "body"]);
  }
  if (ev.name === "room.pair.message") {
    return stringFields(d, ["body"]);
  }
  if (ev.name === "room.task.changed") {
    return stringFields(d, ["title", "change", "column", "state"]);
  }
  return stringFields(d, ["state", "label", "harness"]);
}

/** Returns true when `ev` satisfies every active predicate in `filter`. */
export function matchesEventFilter(ev: EventOccurrence, filter: EventFilter | undefined): boolean {
  if (!hasEventFilter(filter)) return true;
  const f = filter!;

  if (f.threadId !== undefined) {
    if (ev.name !== "room.message.addressed") return false;
    const target = f.threadId.trim();
    const replyTo = typeof ev.data.replyTo === "string" ? ev.data.replyTo : undefined;
    const messageId = typeof ev.data.messageId === "string" ? ev.data.messageId : undefined;
    if (replyTo !== target && messageId !== target) return false;
  }

  if (f.reasons && f.reasons.length > 0) {
    if (ev.name !== "room.message.addressed") return false;
    const reason = typeof ev.data.reason === "string" ? ev.data.reason : "";
    if (!f.reasons.includes(reason as AlertReason)) return false;
  }

  if (f.from !== undefined) {
    const needle = normalizeActorQuery(f.from);
    if (!needle) return false;
    const { ids, names } = actorIdentifiersForEvent(ev);
    const idMatch = ids.some((id) => id.trim().toLowerCase() === needle);
    const nameMatch = names.some((n) => n.replace(/^@+/, "").trim().toLowerCase() === needle);
    if (!idMatch && !nameMatch) return false;
  }

  if (f.text !== undefined) {
    const needle = f.text.toLowerCase();
    const texts = textFieldsForEvent(ev).map((t) => t.toLowerCase());
    if (!texts.some((t) => t.includes(needle))) return false;
  }

  return true;
}
