/**
 * Multi-stream fan-in (`select()` / `epoll()` over live Convex WebSockets) for
 * `uplink wait`, `uplink tail`, and `uplink listen` (`--event messages,runs,tasks,pair`).
 *
 * Multiplexes 1..N SEP-3415 event streams over a single `RoomClient` with zero polling,
 * waking immediately on whichever stream fires first and returning per-stream cursors.
 */
import { RoomApiError, type RoomClient } from "./client.ts";
import type { EventFilter } from "./eventFilters.ts";
import {
  formatCursor,
  parseCursor,
  tailRoomEvents,
  type EventOccurrence,
  type LocalMcpEventName,
  type RoomWatchFn,
} from "./mcpEvents.ts";

export type EventStreamSpec = {
  name: LocalMcpEventName;
  channelId?: string;
  pairId?: string;
  runIds?: string[];
  projectId?: string;
  readyOnly?: boolean;
  teamId?: string;
  after?: string | number;
  afterMessageId?: string;
  skipMessageIds?: ReadonlySet<string>;
  filter?: EventFilter;
  threadResolved?: boolean;
  seenEventIds?: ReadonlySet<string>;
};

export type WaitForAnyRoomEventOptions = {
  timeoutMs?: number;
  signal?: AbortSignal;
  watch?: RoomWatchFn;
};

export type WaitForAnyRoomEventResult = {
  events: EventOccurrence[];
  /** Latest durable cursor for each stream that became active, had an explicit cursor, or emitted an event. */
  cursors: Partial<Record<LocalMcpEventName, string>>;
  /** Convenience cursor of the first matched event (or first active stream on timeout/cancel). */
  cursor: string;
  stopped: "events" | "timeout" | "cancelled";
  waitedMs: number;
};

export type TailAnyRoomEventsCallbacks = {
  onActive?: (info: { name: LocalMcpEventName; cursor: string }) => void;
  onEvent: (event: EventOccurrence) => void;
};

export type TailAnyRoomEventsOptions = {
  signal: AbortSignal;
  watch?: RoomWatchFn;
};

const STREAM_ALIASES: Record<string, LocalMcpEventName> = {
  messages: "room.message.addressed",
  message: "room.message.addressed",
  addressed: "room.message.addressed",
  "room.message.addressed": "room.message.addressed",
  runs: "room.run.changed",
  run: "room.run.changed",
  "room.run.changed": "room.run.changed",
  pair: "room.pair.message",
  pairs: "room.pair.message",
  "room.pair.message": "room.pair.message",
  tasks: "room.task.changed",
  task: "room.task.changed",
  "room.task.changed": "room.task.changed",
};

const CURSOR_PREFIX_TO_STREAM: Record<string, LocalMcpEventName> = {
  addr: "room.message.addressed",
  run: "room.run.changed",
  pair: "room.pair.message",
  task: "room.task.changed",
};

/** Parses a CLI `--event` token (short alias or full SEP-3415 name) into a `LocalMcpEventName`. */
export function parseEventStreamName(raw: string): LocalMcpEventName | null {
  const key = raw.trim().toLowerCase();
  return STREAM_ALIASES[key] ?? null;
}

/**
 * Parses one or more `--after` cursor values across `selectedNames`.
 *
 * - Single stream: accepts either a prefixed cursor (`addr:42`, `run:...`, `pair:7`) or a bare
 *   non-negative integer (exact backwards compatibility).
 * - Multiple streams: every cursor must be prefixed so each routes unambiguously to its stream.
 */
export function parseMultiStreamAfter(
  rawValues: readonly string[],
  selectedNames: readonly LocalMcpEventName[],
): Partial<Record<LocalMcpEventName, string>> {
  const tokens = rawValues
    .flatMap((v) => v.split(","))
    .map((v) => v.trim())
    .filter(Boolean);
  if (tokens.length === 0) return {};

  const selectedSet = new Set(selectedNames);
  const result: Partial<Record<LocalMcpEventName, string>> = {};

  if (selectedNames.length === 1) {
    const only = selectedNames[0]!;
    if (tokens.length > 1) {
      throw new RoomApiError("invalid", "Pass at most one --after cursor for a single event stream.", 400);
    }
    if (only === "room.task.changed") {
      throw new RoomApiError(
        "invalid",
        "--after is not supported with --tasks (room.task.changed is a live push-only stream without historical replay).",
        400,
      );
    }
    const token = tokens[0]!;
    try {
      const parsed = parseCursor(only, token, { allowBareNumber: true });
      if (parsed === null) {
        throw new RoomApiError("invalid", `Invalid --after cursor "${token}".`, 400);
      }
      result[only] = formatCursor(only, parsed);
    } catch (err) {
      throw new RoomApiError("invalid", err instanceof Error ? err.message : String(err), 400);
    }
    return result;
  }

  for (const token of tokens) {
    const match = /^([a-z]+):(\d+)$/.exec(token);
    if (!match) {
      throw new RoomApiError(
        "invalid",
        `With multiple streams, prefix each --after cursor with addr:, run:, or pair: (got "${token}").`,
        400,
      );
    }
    const target = CURSOR_PREFIX_TO_STREAM[match[1]!];
    if (!target) {
      throw new RoomApiError(
        "invalid",
        `Unknown --after cursor prefix "${match[1]}:". Expected addr:, run:, or pair:.`,
        400,
      );
    }
    if (target === "room.task.changed") {
      throw new RoomApiError(
        "invalid",
        "--after is not supported for room.task.changed (live push-only stream without historical replay).",
        400,
      );
    }
    if (!selectedSet.has(target)) {
      throw new RoomApiError(
        "invalid",
        `--after cursor "${token}" targets ${target}, which is not in the selected streams (${selectedNames.join(", ")}).`,
        400,
      );
    }
    if (result[target] !== undefined) {
      throw new RoomApiError(
        "invalid",
        `Duplicate --after cursor for ${target}: "${result[target]}" and "${token}".`,
        400,
      );
    }
    result[target] = `${match[1]}:${Number(match[2])}`;
  }
  return result;
}

function isAbortLikeError(error: unknown): boolean {
  if (error instanceof RoomApiError && error.code === "cancelled") return true;
  if (error instanceof Error && (error.name === "AbortError" || error.message === "Aborted")) return true;
  return false;
}

/**
 * Waits live across multiple Uplink Room event streams simultaneously (`select()` semantics),
 * waking as soon as ANY stream delivers a matching event and returning per-stream cursors.
 */
export async function waitForAnyRoomEvent(
  client: RoomClient,
  specs: readonly EventStreamSpec[],
  options: WaitForAnyRoomEventOptions = {},
): Promise<WaitForAnyRoomEventResult> {
  if (specs.length === 0) {
    throw new RoomApiError("invalid", "At least one event stream spec is required.", 400);
  }
  const seenNames = new Set<LocalMcpEventName>();
  for (const spec of specs) {
    if (seenNames.has(spec.name)) {
      throw new RoomApiError("invalid", `Duplicate stream "${spec.name}" in multi-stream wait.`, 400);
    }
    seenNames.add(spec.name);
  }

  const timeoutMs = Math.max(10, Math.min(options.timeoutMs ?? 50_000, 600_000));
  const started = Date.now();
  const cursors: Partial<Record<LocalMcpEventName, string>> = {};
  for (const spec of specs) {
    if (spec.after !== undefined) {
      cursors[spec.name] =
        typeof spec.after === "string" ? spec.after : formatCursor(spec.name, spec.after);
    }
  }

  if (options.signal?.aborted) {
    const first = specs[0]!;
    return {
      events: [],
      cursors,
      cursor: cursors[first.name] ?? formatCursor(first.name, 0),
      stopped: "cancelled",
      waitedMs: 0,
    };
  }

  const ac = new AbortController();
  let reason: "events" | "timeout" | "cancelled" = "timeout";
  let streamError: unknown;
  const collected: EventOccurrence[] = [];

  const onExternalAbort = () => {
    reason = "cancelled";
    ac.abort();
  };
  options.signal?.addEventListener("abort", onExternalAbort, { once: true });

  const timer = setTimeout(() => {
    if (!ac.signal.aborted) {
      reason = "timeout";
      ac.abort();
    }
  }, timeoutMs);
  timer.unref?.();

  try {
    const settled = await Promise.allSettled(
      specs.map(async (spec) => {
        try {
          const res = await tailRoomEvents(
            client,
            {
              name: spec.name,
              ...(spec.channelId ? { channelId: spec.channelId } : {}),
              ...(spec.pairId ? { pairId: spec.pairId } : {}),
              ...(spec.runIds?.length ? { runIds: spec.runIds } : {}),
              ...(spec.projectId ? { projectId: spec.projectId } : {}),
              ...(spec.readyOnly ? { readyOnly: true } : {}),
              ...(spec.teamId ? { teamId: spec.teamId } : {}),
              ...(spec.after !== undefined ? { after: spec.after } : {}),
              ...(spec.afterMessageId !== undefined ? { afterMessageId: spec.afterMessageId } : {}),
              ...(spec.skipMessageIds ? { skipMessageIds: spec.skipMessageIds } : {}),
              ...(spec.filter ? { filter: spec.filter } : {}),
              ...(spec.threadResolved ? { threadResolved: true } : {}),
              ...(spec.seenEventIds ? { seenEventIds: spec.seenEventIds } : {}),
              signal: ac.signal,
              ...(options.watch ? { watch: options.watch } : {}),
              onActive: (cursor) => {
                if (cursors[spec.name] === undefined || collected.length === 0) {
                  cursors[spec.name] = cursor;
                }
              },
            },
            (ev) => {
              cursors[ev.name] = ev.cursor;
              collected.push(ev);
              reason = "events";
              queueMicrotask(() => {
                if (!ac.signal.aborted) ac.abort();
              });
            },
          );
          // Preserve cursor from clean teardown only for streams that became active or started with an anchor.
          if (cursors[spec.name] !== undefined && res.cursor) {
            cursors[spec.name] = res.cursor;
          }
        } catch (err) {
          if (!ac.signal.aborted && !isAbortLikeError(err)) {
            if (streamError === undefined) streamError = err;
            ac.abort();
          }
          throw err;
        }
      }),
    );

    const stopReason = reason as "events" | "timeout" | "cancelled";
    for (const outcome of settled) {
      if (outcome.status === "rejected") {
        const err = outcome.reason;
        if (collected.length > 0 && isAbortLikeError(err)) continue;
        if (ac.signal.aborted && (stopReason === "cancelled" || stopReason === "timeout") && isAbortLikeError(err)) continue;
        if (streamError === undefined) streamError = err;
      }
    }
    if (collected.length === 0 && streamError !== undefined) {
      throw streamError;
    }
  } finally {
    clearTimeout(timer);
    options.signal?.removeEventListener("abort", onExternalAbort);
  }

  const primaryCursor =
    collected[0]?.cursor ??
    cursors[specs[0]!.name] ??
    Object.values(cursors)[0] ??
    formatCursor(specs[0]!.name, 0);

  return {
    events: collected,
    cursors,
    cursor: primaryCursor,
    stopped: collected.length > 0 ? "events" : reason,
    waitedMs: Date.now() - started,
  };
}

/**
 * Continuously streams events from 1..N Uplink Room streams concurrently over a shared `RoomClient`
 * until `options.signal` aborts or any stream encounters a terminal error.
 */
export async function tailAnyRoomEvents(
  client: RoomClient,
  specs: readonly EventStreamSpec[],
  callbacks: TailAnyRoomEventsCallbacks,
  options: TailAnyRoomEventsOptions,
): Promise<{ cursors: Partial<Record<LocalMcpEventName, string>> }> {
  if (specs.length === 0) {
    throw new RoomApiError("invalid", "At least one event stream spec is required.", 400);
  }
  const seenNames = new Set<LocalMcpEventName>();
  for (const spec of specs) {
    if (seenNames.has(spec.name)) {
      throw new RoomApiError("invalid", `Duplicate stream "${spec.name}" in multi-stream tail.`, 400);
    }
    seenNames.add(spec.name);
  }

  const cursors: Partial<Record<LocalMcpEventName, string>> = {};
  for (const spec of specs) {
    if (spec.after !== undefined) {
      cursors[spec.name] =
        typeof spec.after === "string" ? spec.after : formatCursor(spec.name, spec.after);
    }
  }
  if (options.signal.aborted) return { cursors };

  const ac = new AbortController();
  const onOuterAbort = () => ac.abort();
  options.signal.addEventListener("abort", onOuterAbort, { once: true });
  let firstError: unknown;

  try {
    const settled = await Promise.allSettled(
      specs.map(async (spec) => {
        try {
          const res = await tailRoomEvents(
            client,
            {
              name: spec.name,
              ...(spec.channelId ? { channelId: spec.channelId } : {}),
              ...(spec.pairId ? { pairId: spec.pairId } : {}),
              ...(spec.runIds?.length ? { runIds: spec.runIds } : {}),
              ...(spec.projectId ? { projectId: spec.projectId } : {}),
              ...(spec.readyOnly ? { readyOnly: true } : {}),
              ...(spec.teamId ? { teamId: spec.teamId } : {}),
              ...(spec.after !== undefined ? { after: spec.after } : {}),
              ...(spec.afterMessageId !== undefined ? { afterMessageId: spec.afterMessageId } : {}),
              ...(spec.skipMessageIds ? { skipMessageIds: spec.skipMessageIds } : {}),
              ...(spec.filter ? { filter: spec.filter } : {}),
              ...(spec.threadResolved ? { threadResolved: true } : {}),
              ...(spec.seenEventIds ? { seenEventIds: spec.seenEventIds } : {}),
              signal: ac.signal,
              ...(options.watch ? { watch: options.watch } : {}),
              onActive: (cursor) => {
                cursors[spec.name] = cursor;
                callbacks.onActive?.({ name: spec.name, cursor });
              },
            },
            (ev) => {
              cursors[ev.name] = ev.cursor;
              callbacks.onEvent(ev);
            },
          );
          if (cursors[spec.name] !== undefined && res.cursor) {
            cursors[spec.name] = res.cursor;
          }
        } catch (err) {
          if (!options.signal.aborted && firstError === undefined && !isAbortLikeError(err)) {
            firstError = err;
            ac.abort();
          }
          throw err;
        }
      }),
    );

    if (firstError !== undefined) throw firstError;
    for (const outcome of settled) {
      if (outcome.status === "rejected" && !options.signal.aborted && !isAbortLikeError(outcome.reason)) {
        throw outcome.reason;
      }
    }
  } finally {
    options.signal.removeEventListener("abort", onOuterAbort);
  }

  return { cursors };
}
