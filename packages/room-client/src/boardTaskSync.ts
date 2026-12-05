/**
 * Bidirectional live task sync between a Vercel Board channel (`@vercel/board` tasks-as-threads)
 * and Uplink Room's `tasks` board (`RoomClient.watch("tasks.board", ...)`), including DAG `needs`
 * dependencies and lifecycle status updates with barrier-coordinated echo suppression.
 */
import { createHash } from "node:crypto";
import { RoomApiError, type RoomClient } from "./client.ts";
import type { RoomWatchFn } from "./mcpEvents.ts";

export type BoardTaskSyncEvent = {
  direction: "board_to_room" | "room_to_board";
  action: "created" | "needs_changed" | "state_changed";
  boardTaskId: string;
  uplinkTaskId: string;
  title: string;
  state?: string;
  needs?: string[];
  at: string;
};

export type BoardTaskEventRow = {
  cursor?: string;
  type: string;
  payload?: {
    id?: string;
    needs?: string[];
    result?: string;
    reason?: string;
    kind?: string;
    by?: { name?: string; handle?: string };
  };
  message?: {
    id: string;
    channel?: string;
    text?: string;
    author?: { name?: string; handle?: string };
    task?: {
      state?: string;
      needs?: string[];
      result?: string | null;
      reason?: string | null;
      blocked?: { kind?: string; reason?: string } | null;
    } | null;
  };
  actor?: { name?: string; handle?: string };
};

type UplinkTaskCard = {
  taskId: string;
  title: string;
  description?: string;
  column: string;
  closedAt?: number;
  needs?: Array<{ taskId: string; title: string; closed: boolean }>;
};

export type CreateBoardTaskBridgeOptions = {
  boardBase: string;
  boardChannel: string;
  boardHeaders: (hasBody: boolean) => Record<string, string>;
  boardFetch: typeof fetch;
  watchFn: RoomWatchFn;
  teamArg: { teamId?: string };
  projectId?: string;
  signal: AbortSignal;
  /** Shared message-level seen Board IDs so `POST /tasks` root messages never echo as channel posts. */
  seenBoardIds: Set<string>;
  /** Shared bidirectional write barriers preventing Board <-> Room echo races. */
  inFlightBoardToRoom: Set<Promise<void>>;
  inFlightRoomToBoard: Set<Promise<void>>;
  /** Base backoff delay (ms) for retrying failed/deferred Room -> Board writes (default 100). */
  retryBaseMs?: number;
  onTaskSync?: (event: BoardTaskSyncEvent) => void;
  onError?: (error: Error) => void;
};

export type BoardTaskBridge = {
  start: () => Promise<void>;
  handleBoardEvent: (row: BoardTaskEventRow) => Promise<boolean>;
  /**
   * Reconciles any Room -> Board `POST /tasks` writes whose response was lost (e.g. connection drop
   * or 5xx/timeout after Board may have committed) via `GET /posts/:id` so neither `message.posted`
   * nor `task.created` echoes back as a duplicate Room item. No-op when nothing is pending.
   */
  reconcilePendingCreates: () => Promise<void>;
  drain: () => Promise<void>;
  stop: () => void;
};

const TASK_STATE_EVENTS = new Set([
  "task.ready",
  "task.claimed",
  "task.released",
  "task.expired",
  "task.completed",
  "task.failed",
  "task.blocked",
  "task.unblocked",
  "task.canceled",
  "task.reopened",
]);

/**
 * Collision-free idempotency key (<= 200 chars, scoped by Board URL, channel, Uplink project,
 * and Board task ID) for `tasks.create`.
 */
export function boardTaskIdempotencyKey(
  boardBase: string,
  boardChannel: string,
  projectId: string | undefined,
  boardTaskId: string,
): string {
  const digest = createHash("sha256")
    .update(JSON.stringify([boardBase, boardChannel, projectId ?? "", boardTaskId]))
    .digest("base64url")
    .slice(0, 32);
  return `boardtask:${digest}`;
}

/**
 * Collision-free client creation ID (<= 200 chars, scoped by Board URL, channel, Uplink project,
 * and Uplink task ID) for idempotent `POST /tasks` (`id`) and `GET /posts/:id` reconciliation.
 */
export function uplinkTaskBoardClientId(
  boardBase: string,
  boardChannel: string,
  projectId: string | undefined,
  uplinkTaskId: string,
): string {
  const digest = createHash("sha256")
    .update(JSON.stringify([boardBase, boardChannel, projectId ?? "", uplinkTaskId]))
    .digest("base64url")
    .slice(0, 32);
  return `uplinktask:${digest}`;
}

function createDeferred(): { promise: Promise<void>; resolve: () => void } {
  let resolve!: () => void;
  const promise = new Promise<void>((r) => {
    resolve = r;
  });
  return { promise, resolve };
}

function truncateCodePoints(text: string, maxChars: number): string {
  const clean = text.toWellFormed();
  const chars = Array.from(clean);
  return chars.length <= maxChars ? clean : `${chars.slice(0, maxChars - 1).join("")}…`;
}

function extractTaskTitle(rawText: string, boardTaskId: string): string {
  const firstLine =
    rawText
      .split(/\r?\n/)
      .map((l) => l.trim())
      .find((l) => l.length > 0) ?? "";
  return firstLine ? truncateCodePoints(firstLine, 160) : `Vercel Board task #${boardTaskId}`;
}

function formatBoardStateLine(row: BoardTaskEventRow, state: string): string {
  const parts: string[] = [state];
  const actor =
    row.actor?.name ?? row.actor?.handle ?? row.payload?.by?.name ?? row.payload?.by?.handle;
  if (actor && (row.type === "task.claimed" || row.type === "task.completed" || row.type === "task.failed")) {
    parts.push(`by ${actor}`);
  }
  const kind = row.payload?.kind ?? row.message?.task?.blocked?.kind;
  if (kind && row.type === "task.blocked") parts.push(`(${kind})`);
  const detail =
    row.payload?.result ??
    row.payload?.reason ??
    row.message?.task?.result ??
    row.message?.task?.reason ??
    row.message?.task?.blocked?.reason;
  if (detail && detail.trim()) {
    parts.push(`— ${truncateCodePoints(detail.replace(/\s+/g, " ").trim(), 200)}`);
  }
  return parts.join(" ");
}

function canonicalNeedsKey(ids: readonly string[]): string {
  return [...new Set(ids)].sort().join(",");
}

function isPermanentRoomError(err: unknown): boolean {
  return (
    err instanceof RoomApiError &&
    (err.code === "invalid" ||
      err.code === "forbidden" ||
      err.code === "not_found" ||
      err.code === "conflict")
  );
}

/** 4xx Board responses that will not succeed on retry (excludes 408 Request Timeout and 429 Too Many Requests). */
function isPermanentBoardHttpStatus(status: number): boolean {
  return status >= 400 && status < 500 && status !== 408 && status !== 429;
}

/** Order tasks so prerequisites within the same snapshot are forwarded before dependents. */
function orderTasksForSync(list: readonly UplinkTaskCard[]): UplinkTaskCard[] {
  const byId = new Map(list.map((t) => [t.taskId, t]));
  const visited = new Set<string>();
  const visiting = new Set<string>();
  const ordered: UplinkTaskCard[] = [];

  const visit = (task: UplinkTaskCard) => {
    if (visited.has(task.taskId) || visiting.has(task.taskId)) return;
    visiting.add(task.taskId);
    for (const need of task.needs ?? []) {
      const dep = byId.get(need.taskId);
      if (dep) visit(dep);
    }
    visiting.delete(task.taskId);
    visited.add(task.taskId);
    ordered.push(task);
  };
  for (const task of list) visit(task);
  return ordered;
}

function escapeRegExp(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

/**
 * Replaces only the bridge-owned `Board status: ...` line in a Room task's current description,
 * preserving any user-edited notes above or below it.
 */
export function upsertBoardStatusFooter(
  currentDescription: string | undefined,
  boardChannel: string,
  boardTaskId: string,
  stateLine: string,
): string {
  const marker = `[Vercel Board #${boardChannel} task ${boardTaskId}]`;
  const statusLine = `Board status: ${stateLine}`;
  const current = currentDescription ?? "";

  const markerWithStatus = new RegExp(
    `(${escapeRegExp(marker)})\\r?\\nBoard status:[^\\r\\n]*`,
  );
  if (markerWithStatus.test(current)) {
    return current.replace(markerWithStatus, (_m, p1: string) => `${p1}\n${statusLine}`);
  }
  const markerOnly = new RegExp(`(${escapeRegExp(marker)})`);
  if (markerOnly.test(current)) {
    return current.replace(markerOnly, (_m, p1: string) => `${p1}\n${statusLine}`);
  }
  if (/^Board status:[^\r\n]*$/m.test(current)) {
    return current.replace(/^Board status:[^\r\n]*$/m, () => statusLine);
  }
  const trimmed = current.trimEnd();
  return trimmed ? `${trimmed}\n\n${marker}\n${statusLine}` : `${marker}\n${statusLine}`;
}

function formatUplinkTaskText(task: UplinkTaskCard): string {
  const desc = task.description?.trim();
  return desc ? `${task.title}\n\n${desc}` : task.title;
}

export function createBoardTaskBridge(
  client: RoomClient,
  opts: CreateBoardTaskBridgeOptions,
): BoardTaskBridge {
  const projectArg = opts.projectId ? { projectId: opts.projectId } : {};
  const retryBaseMs = Math.max(10, Math.floor(opts.retryBaseMs ?? 100));
  const historicalUplinkTaskIds = new Set<string>();
  const permanentlyFailedUplinkTaskIds = new Set<string>();
  const seenBoardTaskIds = new Set<string>();
  const seenUplinkTaskIds = new Set<string>();
  const inFlightUplinkTaskIds = new Set<string>();
  const boardToUplinkTask = new Map<string, string>();
  const uplinkToBoardTask = new Map<string, string>();
  const boardTaskTitle = new Map<string, string>();
  const lastSyncedUplink = new Map<
    string,
    { column: string; closed: boolean; needsKey: string }
  >();
  // Tracks Room -> Board `POST /tasks` writes whose outcome is ambiguous (connection drop,
  // timeout, or retryable error) so we reconcile via `GET /posts/:id` before retrying or
  // importing matching Board events.
  type PendingBoardCreate = {
    uplinkTaskId: string;
    clientId: string;
    title: string;
    column: string;
    boardNeeds: string[];
  };
  const pendingBoardCreates = new Map<string, PendingBoardCreate>();
  let activeReconcile: Promise<void> | null = null;
  // Tracks inbound Board -> Room dependency writes so pre-write Room watch snapshots
  // cannot clobber newly applied Board dependencies.
  let inboundNeedsVersion = 0;
  const pendingInboundNeeds = new Map<string, string>();

  let unwatchBoard: (() => void) | undefined;
  let retryTimer: ReturnType<typeof setTimeout> | undefined;
  let retryAttempt = 0;
  let stopped = false;
  let taskChain = Promise.resolve();

  const clearRetry = () => {
    if (retryTimer !== undefined) {
      clearTimeout(retryTimer);
      retryTimer = undefined;
    }
  };
  const onAbort = () => {
    stopped = true;
    clearRetry();
  };
  opts.signal.addEventListener("abort", onAbort, { once: true });

  const waitForBarrier = async (set: Set<Promise<void>>) => {
    while (set.size > 0 && !opts.signal.aborted) {
      await Promise.all(set);
    }
  };

  const mapUplinkNeedsToBoard = (
    needs: ReadonlyArray<{ taskId: string; closed: boolean }> | undefined,
  ): string[] => {
    const out: string[] = [];
    for (const n of needs ?? []) {
      if (n.closed) continue;
      const mapped = uplinkToBoardTask.get(n.taskId);
      if (mapped && !out.includes(mapped)) out.push(mapped);
    }
    return out;
  };

  const registerCreatedBoardTask = (
    pending: PendingBoardCreate,
    boardTaskId: string,
    landedNeeds?: readonly string[],
  ) => {
    pendingBoardCreates.delete(pending.uplinkTaskId);
    if (uplinkToBoardTask.has(pending.uplinkTaskId)) return;
    const effectiveBoardNeeds = landedNeeds ? [...landedNeeds] : pending.boardNeeds;
    seenUplinkTaskIds.add(pending.uplinkTaskId);
    seenBoardTaskIds.add(boardTaskId);
    // Suppress the companion `message.posted` root event for this Board task.
    opts.seenBoardIds.add(boardTaskId);
    boardToUplinkTask.set(boardTaskId, pending.uplinkTaskId);
    uplinkToBoardTask.set(pending.uplinkTaskId, boardTaskId);
    boardTaskTitle.set(boardTaskId, pending.title);
    lastSyncedUplink.set(pending.uplinkTaskId, {
      column: pending.column,
      closed: false,
      needsKey: canonicalNeedsKey(effectiveBoardNeeds),
    });

    opts.onTaskSync?.({
      direction: "room_to_board",
      action: "created",
      boardTaskId,
      uplinkTaskId: pending.uplinkTaskId,
      title: pending.title,
      state: effectiveBoardNeeds.length ? "waiting" : "ready",
      ...(effectiveBoardNeeds.length ? { needs: effectiveBoardNeeds } : {}),
      at: new Date().toISOString(),
    });
  };

  const reconcilePendingCreate = async (uplinkTaskId: string): Promise<void> => {
    const pending = pendingBoardCreates.get(uplinkTaskId);
    if (!pending) return;
    const res = await opts.boardFetch(
      `${opts.boardBase}/posts/${encodeURIComponent(pending.clientId)}`,
      {
        headers: opts.boardHeaders(false),
        signal: opts.signal,
      },
    );
    if (res.ok) {
      const data = (await res.json()) as {
        message?: { id?: string; task?: { needs?: string[] } | null };
        id?: string;
      };
      const boardTaskId = String(data.message?.id ?? data.id ?? "");
      if (boardTaskId) {
        registerCreatedBoardTask(pending, boardTaskId, data.message?.task?.needs);
      } else {
        pendingBoardCreates.delete(uplinkTaskId);
      }
      return;
    }
    if (res.status === 404) {
      // Board confirms this client ID did not land; safe to retry idempotently.
      pendingBoardCreates.delete(uplinkTaskId);
      return;
    }
    if (res.status === 405 || res.status === 501) {
      // Server does not expose GET /posts/:id; rely on idempotent POST /tasks with `id`.
      pendingBoardCreates.delete(uplinkTaskId);
      return;
    }
    throw new Error(
      `Vercel Board GET /posts/${pending.clientId} failed (HTTP ${res.status}): ${await res.text()}`,
    );
  };

  const reconcilePendingCreates = async (): Promise<void> => {
    await waitForBarrier(opts.inFlightRoomToBoard);
    if (pendingBoardCreates.size === 0 || opts.signal.aborted) return;
    if (activeReconcile) {
      await activeReconcile;
      return;
    }
    const work = (async () => {
      for (const uplinkTaskId of Array.from(pendingBoardCreates.keys())) {
        if (opts.signal.aborted) return;
        await reconcilePendingCreate(uplinkTaskId);
      }
    })();
    activeReconcile = work;
    try {
      await work;
    } finally {
      activeReconcile = null;
    }
  };

  /**
   * Classifies any open prerequisites that do not yet have a Board task ID:
   * - `"none"`: every open prerequisite is already mapped to a Board task ID.
   * - `"retryable"`: at least one open prerequisite is an in-board task eligible to be bridged (including
   *   a pre-bridge historical task promoted on demand), so retrying after it lands preserves the full DAG.
   * - `"blocked"`: an open prerequisite cannot be bridged (e.g. out-of-project or permanently rejected);
   *   keep the dependent deferred until the prerequisite closes or the dependency changes (no timer loop).
   */
  const classifyUnmappedPrerequisites = (
    needs: ReadonlyArray<{ taskId: string; closed: boolean }> | undefined,
    currentBoardTaskIds: ReadonlySet<string>,
  ): "none" | "retryable" | "blocked" => {
    let sawRetryable = false;
    for (const need of needs ?? []) {
      if (need.closed || uplinkToBoardTask.has(need.taskId)) continue;
      if (permanentlyFailedUplinkTaskIds.has(need.taskId) || !currentBoardTaskIds.has(need.taskId)) {
        return "blocked";
      }
      sawRetryable = true;
    }
    return sawRetryable ? "retryable" : "none";
  };

  /**
   * If any active task depends on an unfinished pre-bridge historical task on this board,
   * transitively promote those historical prerequisites so they get bridged first (preserving the DAG).
   */
  const promoteNeededHistoricalTasks = (list: readonly UplinkTaskCard[]) => {
    const byId = new Map(list.map((t) => [t.taskId, t]));
    const queue: UplinkTaskCard[] = list.filter(
      (t) =>
        t.closedAt === undefined &&
        (!historicalUplinkTaskIds.has(t.taskId) || uplinkToBoardTask.has(t.taskId)),
    );
    const visited = new Set<string>();
    while (queue.length > 0) {
      const cur = queue.shift()!;
      if (visited.has(cur.taskId)) continue;
      visited.add(cur.taskId);
      for (const need of cur.needs ?? []) {
        if (need.closed || uplinkToBoardTask.has(need.taskId)) continue;
        const dep = byId.get(need.taskId);
        if (!dep || dep.closedAt !== undefined) continue;
        if (historicalUplinkTaskIds.has(dep.taskId)) {
          historicalUplinkTaskIds.delete(dep.taskId);
          seenUplinkTaskIds.delete(dep.taskId);
        }
        queue.push(dep);
      }
    }
  };

  const withBarrier = async <T>(set: Set<Promise<void>>, fn: () => Promise<T>): Promise<T> => {
    const { promise: done, resolve: finish } = createDeferred();
    set.add(done);
    try {
      return await fn();
    } finally {
      set.delete(done);
      finish();
    }
  };

  const scheduleRoomRetry = () => {
    if (stopped || opts.signal.aborted || retryTimer !== undefined) return;
    const delayMs = Math.min(retryBaseMs * 2 ** retryAttempt, 5_000);
    retryAttempt = Math.min(retryAttempt + 1, 6);
    retryTimer = setTimeout(() => {
      retryTimer = undefined;
      if (stopped || opts.signal.aborted) return;
      taskChain = taskChain.then(async () => {
        if (stopped || opts.signal.aborted) return;
        const fetchedAtVersion = inboundNeedsVersion;
        let fresh: UplinkTaskCard[];
        try {
          const res = await client.call(
            "tasks.board",
            { ...opts.teamArg, ...projectArg, includeClosed: true },
            { signal: opts.signal },
          );
          fresh = Array.isArray(res) ? (res as UplinkTaskCard[]) : [];
        } catch (err) {
          if (!opts.signal.aborted) {
            opts.onError?.(err instanceof Error ? err : new Error(String(err)));
            scheduleRoomRetry();
          }
          return;
        }
        await processTasksSnapshot(fresh, fetchedAtVersion);
      });
    }, delayMs);
    retryTimer.unref?.();
  };

  const forwardRoomTask = async (
    task: UplinkTaskCard,
    snapshotVersion: number,
    currentBoardTaskIds: ReadonlySet<string>,
  ): Promise<"ok" | "deferred" | "blocked"> => {
    await waitForBarrier(opts.inFlightBoardToRoom);
    if (opts.signal.aborted) return "ok";

    // Reconcile any prior ambiguous creation for this task before checking existingBoardId or re-POSTing.
    if (pendingBoardCreates.has(task.taskId)) {
      await reconcilePendingCreates();
      if (opts.signal.aborted) return "ok";
    }

    // 1. Existing bridged task: propagate DAG needs changes and status transitions to Board.
    const existingBoardId = uplinkToBoardTask.get(task.taskId);
    if (existingBoardId) {
      const prev = lastSyncedUplink.get(task.taskId);
      let effectiveNeeds = task.needs;
      let boardNeeds = mapUplinkNeedsToBoard(effectiveNeeds);
      let nextNeedsKey = canonicalNeedsKey(boardNeeds);

      // Clear pending marker if this snapshot already reflects the inbound Board write.
      const pendingKey = pendingInboundNeeds.get(task.taskId);
      if (pendingKey !== undefined && pendingKey === nextNeedsKey) {
        pendingInboundNeeds.delete(task.taskId);
      }

      const needsDiffers = prev !== undefined && prev.needsKey !== nextNeedsKey;
      const mayBeStaleSnapshot =
        snapshotVersion < inboundNeedsVersion || pendingInboundNeeds.has(task.taskId);
      if (needsDiffers && mayBeStaleSnapshot) {
        // Re-read live task state so a pre-write watch snapshot can never clobber a Board edit.
        const live = (await client.call(
          "tasks.get",
          { ...opts.teamArg, taskId: task.taskId },
          { signal: opts.signal },
        )) as UplinkTaskCard;
        effectiveNeeds = live.needs;
        boardNeeds = mapUplinkNeedsToBoard(effectiveNeeds);
        nextNeedsKey = canonicalNeedsKey(boardNeeds);
        if (pendingInboundNeeds.get(task.taskId) === nextNeedsKey) {
          pendingInboundNeeds.delete(task.taskId);
        }
      }

      let outcome: "ok" | "deferred" | "blocked" = "ok";
      if (task.closedAt === undefined && prev && prev.needsKey !== nextNeedsKey) {
        const prereqState = classifyUnmappedPrerequisites(effectiveNeeds, currentBoardTaskIds);
        if (prereqState === "retryable") {
          outcome = "deferred";
        } else if (prereqState === "blocked") {
          outcome = "blocked";
        } else {
          pendingInboundNeeds.delete(task.taskId);
          await withBarrier(opts.inFlightRoomToBoard, async () => {
            const res = await opts.boardFetch(
              `${opts.boardBase}/tasks/${encodeURIComponent(existingBoardId)}/needs`,
              {
                method: "POST",
                headers: opts.boardHeaders(true),
                body: JSON.stringify({ needs: boardNeeds }),
                signal: opts.signal,
              },
            );
            if (res.ok) {
              prev.needsKey = nextNeedsKey;
              opts.onTaskSync?.({
                direction: "room_to_board",
                action: "needs_changed",
                boardTaskId: existingBoardId,
                uplinkTaskId: task.taskId,
                title: task.title,
                needs: boardNeeds,
                at: new Date().toISOString(),
              });
            } else {
              const err = new Error(
                `Vercel Board POST /tasks/${existingBoardId}/needs failed (HTTP ${res.status}): ${await res.text()}`,
              );
              // Do not loop forever on permanent 4xx rejections (e.g. task already claimed/finished);
              // retry transient 408/429/5xx with backoff.
              if (isPermanentBoardHttpStatus(res.status)) {
                prev.needsKey = nextNeedsKey;
                opts.onError?.(err);
                return;
              }
              throw err;
            }
          });
        }
      }

      const closed = task.closedAt !== undefined;
      if (prev && (prev.column !== task.column || prev.closed !== closed)) {
        const stateLabel = closed ? "closed" : task.column;
        await withBarrier(opts.inFlightRoomToBoard, async () => {
          const res = await opts.boardFetch(`${opts.boardBase}/messages`, {
            method: "POST",
            headers: opts.boardHeaders(true),
            body: JSON.stringify({
              re: existingBoardId,
              text: `Uplink Room task status: **${stateLabel}**`,
            }),
            signal: opts.signal,
          });
          if (!res.ok) {
            const err = new Error(
              `Vercel Board POST /messages (task status) failed (HTTP ${res.status}): ${await res.text()}`,
            );
            if (isPermanentBoardHttpStatus(res.status)) {
              prev.column = task.column;
              prev.closed = closed;
              opts.onError?.(err);
              return;
            }
            throw err;
          }
          const created = (await res.json()) as { message?: { id?: string }; id?: string };
          const replyId = String(created.message?.id ?? created.id ?? "");
          if (replyId) opts.seenBoardIds.add(replyId);
          prev.column = task.column;
          prev.closed = closed;
          opts.onTaskSync?.({
            direction: "room_to_board",
            action: "state_changed",
            boardTaskId: existingBoardId,
            uplinkTaskId: task.taskId,
            title: task.title,
            state: stateLabel,
            at: new Date().toISOString(),
          });
        });
      }
      return outcome;
    }

    // 2. Newly created Uplink Room task -> create matching Vercel Board task.
    if (seenUplinkTaskIds.has(task.taskId) || inFlightUplinkTaskIds.has(task.taskId)) return "ok";
    if (task.closedAt !== undefined) {
      seenUplinkTaskIds.add(task.taskId);
      return "ok";
    }
    // Never publish a dependent before all of its unfinished prerequisites have Board IDs.
    const prereqState = classifyUnmappedPrerequisites(task.needs, currentBoardTaskIds);
    if (prereqState === "retryable") return "deferred";
    if (prereqState === "blocked") return "blocked";

    inFlightUplinkTaskIds.add(task.taskId);
    try {
      await withBarrier(opts.inFlightRoomToBoard, async () => {
        const boardNeeds = mapUplinkNeedsToBoard(task.needs);
        const clientId = uplinkTaskBoardClientId(
          opts.boardBase,
          opts.boardChannel,
          opts.projectId,
          task.taskId,
        );
        const pending: PendingBoardCreate = {
          uplinkTaskId: task.taskId,
          clientId,
          title: task.title,
          column: task.column,
          boardNeeds,
        };
        pendingBoardCreates.set(task.taskId, pending);
        const res = await opts.boardFetch(`${opts.boardBase}/tasks`, {
          method: "POST",
          headers: opts.boardHeaders(true),
          body: JSON.stringify({
            channel: opts.boardChannel,
            text: formatUplinkTaskText(task),
            id: clientId,
            ...(boardNeeds.length ? { needs: boardNeeds } : {}),
          }),
          signal: opts.signal,
        });
        if (!res.ok) {
          const err = new Error(
            `Vercel Board POST /tasks failed (HTTP ${res.status}): ${await res.text()}`,
          );
          // Permanent 4xx rejection (e.g. 400/403): do not retry indefinitely in a timer loop;
          // retry transient 408/429/5xx with backoff (keeping pendingBoardCreates for ambiguous outcomes).
          if (isPermanentBoardHttpStatus(res.status)) {
            pendingBoardCreates.delete(task.taskId);
            seenUplinkTaskIds.add(task.taskId);
            permanentlyFailedUplinkTaskIds.add(task.taskId);
            opts.onError?.(err);
            return;
          }
          if (res.status === 429) {
            pendingBoardCreates.delete(task.taskId);
          }
          throw err;
        }
        const created = (await res.json()) as {
          task?: { id?: string; task?: { needs?: string[] } };
          id?: string;
        };
        const boardTaskId = String(created.task?.id ?? created.id ?? "");
        if (!boardTaskId) {
          pendingBoardCreates.delete(task.taskId);
          return;
        }
        registerCreatedBoardTask(pending, boardTaskId, created.task?.task?.needs);
      });
    } finally {
      inFlightUplinkTaskIds.delete(task.taskId);
    }
    return "ok";
  };

  const processTasksSnapshot = async (list: UplinkTaskCard[], snapshotVersion: number) => {
    promoteNeededHistoricalTasks(list);
    const ordered = orderTasksForSync(list);
    const currentBoardTaskIds = new Set(list.map((t) => t.taskId));
    let needsRetry = false;
    for (const task of ordered) {
      if (stopped || opts.signal.aborted) break;
      try {
        const outcome = await forwardRoomTask(task, snapshotVersion, currentBoardTaskIds);
        if (outcome === "deferred") needsRetry = true;
      } catch (err) {
        if (!opts.signal.aborted) {
          opts.onError?.(err instanceof Error ? err : new Error(String(err)));
          needsRetry = true;
        }
      }
    }
    if (needsRetry) {
      scheduleRoomRetry();
    } else {
      retryAttempt = 0;
      clearRetry();
    }
  };

  const enqueueTasksSnapshot = (list: UplinkTaskCard[]) => {
    const snapshotVersion = inboundNeedsVersion;
    taskChain = taskChain.then(() => processTasksSnapshot(list, snapshotVersion));
  };

  /**
   * Resolves Board prerequisite IDs to Uplink Room task IDs, fetching and importing any unfinished
   * pre-bridge Board prerequisites on demand via `GET /messages/:id?limit=1` so dependents are never
   * imported into Uplink Room with a weaker DAG.
   *
   * - Completed Board prerequisites are already satisfied and omitted cleanly.
   * - Permanent read/import failures (404/403/cycle/permanent Room error) return `{ ok: false }`
   *   so the caller skips importing/weakening the dependent.
   * - Transient HTTP/network/Room failures throw so `boardCursor` does not advance and retries cleanly.
   */
  const resolveBoardNeedsToUplink = async (
    boardNeeds: readonly string[],
    visiting: Set<string>,
  ): Promise<
    { ok: true; uplinkNeeds: string[]; bridgedBoardNeeds: string[] } | { ok: false }
  > => {
    const uplinkNeeds: string[] = [];
    const bridgedBoardNeeds: string[] = [];
    const seen = new Set<string>();
    for (const needId of boardNeeds) {
      if (!needId || seen.has(needId)) continue;
      seen.add(needId);

      const existing = boardToUplinkTask.get(needId);
      if (existing) {
        if (!uplinkNeeds.includes(existing)) uplinkNeeds.push(existing);
        bridgedBoardNeeds.push(needId);
        continue;
      }

      if (visiting.has(needId)) {
        opts.onError?.(
          new Error(`Vercel Board task dependency cycle detected involving #${needId}`),
        );
        return { ok: false };
      }

      const res = await opts.boardFetch(
        `${opts.boardBase}/messages/${encodeURIComponent(needId)}?limit=1`,
        {
          headers: opts.boardHeaders(false),
          signal: opts.signal,
        },
      );
      if (!res.ok) {
        const err = new Error(
          `Vercel Board GET /messages/${needId} failed (HTTP ${res.status}): ${await res.text()}`,
        );
        if (isPermanentBoardHttpStatus(res.status)) {
          opts.onError?.(err);
          return { ok: false };
        }
        throw err;
      }
      const view = (await res.json()) as { message?: BoardTaskEventRow["message"] };
      const prereqMsg = view.message;
      if (!prereqMsg?.task) {
        opts.onError?.(
          new Error(`Vercel Board prerequisite #${needId} is missing task metadata`),
        );
        return { ok: false };
      }
      // A prerequisite that already completed on Board is satisfied; no need to import it.
      if (prereqMsg.task.state === "completed") continue;

      const importedId = await importBoardTask(
        needId,
        prereqMsg,
        prereqMsg.task.needs,
        visiting,
      );
      if (!importedId) return { ok: false };
      if (!uplinkNeeds.includes(importedId)) uplinkNeeds.push(importedId);
      bridgedBoardNeeds.push(needId);
    }
    return { ok: true, uplinkNeeds, bridgedBoardNeeds };
  };

  const importBoardTask = async (
    boardTaskId: string,
    msg: NonNullable<BoardTaskEventRow["message"]>,
    explicitNeeds: readonly string[] | undefined,
    visiting: Set<string>,
  ): Promise<string | null> => {
    const existing = boardToUplinkTask.get(boardTaskId);
    if (existing) return existing;
    if (seenBoardTaskIds.has(boardTaskId)) return null;
    if (visiting.has(boardTaskId)) {
      opts.onError?.(
        new Error(`Vercel Board task dependency cycle detected involving #${boardTaskId}`),
      );
      return null;
    }

    visiting.add(boardTaskId);
    try {
      const boardNeeds = explicitNeeds ?? msg.task?.needs ?? [];
      const resolved = await resolveBoardNeedsToUplink(boardNeeds, visiting);
      if (!resolved.ok) return null;

      const rawText = msg.text ?? "";
      const title = extractTaskTitle(rawText, boardTaskId);
      const state = msg.task?.state ?? (boardNeeds.length > 0 ? "waiting" : "ready");
      const sourceChannel = msg.channel ?? opts.boardChannel;
      const description = upsertBoardStatusFooter(rawText, sourceChannel, boardTaskId, state);
      const idempotencyKey = boardTaskIdempotencyKey(
        opts.boardBase,
        sourceChannel,
        opts.projectId,
        boardTaskId,
      );

      let createdUplinkTaskId = "";
      await withBarrier(opts.inFlightBoardToRoom, async () => {
        inboundNeedsVersion++;
        const uplinkTaskId = (await client.call(
          "tasks.create",
          {
            ...opts.teamArg,
            title,
            description,
            ...projectArg,
            ...(resolved.uplinkNeeds.length ? { needs: resolved.uplinkNeeds } : {}),
            idempotencyKey,
          },
          { signal: opts.signal },
        )) as string;
        createdUplinkTaskId = uplinkTaskId;

        seenBoardTaskIds.add(boardTaskId);
        seenUplinkTaskIds.add(uplinkTaskId);
        opts.seenBoardIds.add(boardTaskId);
        boardToUplinkTask.set(boardTaskId, uplinkTaskId);
        uplinkToBoardTask.set(uplinkTaskId, boardTaskId);
        boardTaskTitle.set(boardTaskId, title);
        const needsKey = canonicalNeedsKey(resolved.bridgedBoardNeeds);
        lastSyncedUplink.set(uplinkTaskId, {
          column: "not_started",
          closed: false,
          needsKey,
        });
        pendingInboundNeeds.set(uplinkTaskId, needsKey);
        inboundNeedsVersion++;

        opts.onTaskSync?.({
          direction: "board_to_room",
          action: "created",
          boardTaskId,
          uplinkTaskId,
          title,
          state,
          ...(resolved.uplinkNeeds.length ? { needs: resolved.uplinkNeeds } : {}),
          at: new Date().toISOString(),
        });
      });
      return createdUplinkTaskId || null;
    } catch (err) {
      if (isPermanentRoomError(err)) {
        opts.onError?.(err as Error);
        return null;
      }
      throw err;
    } finally {
      visiting.delete(boardTaskId);
    }
  };

  return {
    async start() {
      const existing = (await client.call(
        "tasks.board",
        { ...opts.teamArg, ...projectArg, includeClosed: true },
        { signal: opts.signal },
      )) as UplinkTaskCard[];
      if (opts.signal.aborted) return;
      for (const t of Array.isArray(existing) ? existing : []) {
        seenUplinkTaskIds.add(t.taskId);
        historicalUplinkTaskIds.add(t.taskId);
      }

      unwatchBoard = opts.watchFn(
        "tasks.board",
        { ...opts.teamArg, ...projectArg, includeClosed: true },
        (raw) => {
          const list = Array.isArray(raw) ? (raw as UplinkTaskCard[]) : [];
          enqueueTasksSnapshot(list);
        },
        (err) => {
          if (!opts.signal.aborted) opts.onError?.(err);
        },
      );
    },

    reconcilePendingCreates,

    async handleBoardEvent(row: BoardTaskEventRow): Promise<boolean> {
      if (!row.type.startsWith("task.")) return false;
      await reconcilePendingCreates();
      if (opts.signal.aborted) return true;

      const boardTaskId = String(row.message?.id ?? row.payload?.id ?? "");
      if (!boardTaskId) return true;

      if (row.type === "task.created") {
        if (seenBoardTaskIds.has(boardTaskId)) return true;

        const msg = row.message ?? {
          id: boardTaskId,
          channel: opts.boardChannel,
          task: { needs: row.payload?.needs },
        };
        const boardNeeds = row.payload?.needs ?? row.message?.task?.needs ?? [];
        await importBoardTask(boardTaskId, msg, boardNeeds, new Set());
        return true;
      }

      const uplinkTaskId = boardToUplinkTask.get(boardTaskId);
      if (!uplinkTaskId) return true;

      if (row.type === "task.needs_changed") {
        const boardNeeds = row.payload?.needs ?? row.message?.task?.needs ?? [];
        const prev = lastSyncedUplink.get(uplinkTaskId);
        const allMapped = boardNeeds.every((id) => boardToUplinkTask.has(id));
        if (allMapped && prev && prev.needsKey === canonicalNeedsKey(boardNeeds)) {
          return true;
        }

        const resolved = await resolveBoardNeedsToUplink(boardNeeds, new Set([boardTaskId]));
        if (!resolved.ok) return true;

        const nextNeedsKey = canonicalNeedsKey(resolved.bridgedBoardNeeds);
        if (prev && prev.needsKey === nextNeedsKey) return true;

        const uplinkNeeds = resolved.uplinkNeeds;
        try {
          await withBarrier(opts.inFlightBoardToRoom, async () => {
            inboundNeedsVersion++;
            await client.call(
              "tasks.update",
              {
                ...opts.teamArg,
                taskId: uplinkTaskId,
                needs: uplinkNeeds.length ? uplinkNeeds : null,
              },
              { signal: opts.signal },
            );
            if (prev) prev.needsKey = nextNeedsKey;
            pendingInboundNeeds.set(uplinkTaskId, nextNeedsKey);
            inboundNeedsVersion++;
            opts.onTaskSync?.({
              direction: "board_to_room",
              action: "needs_changed",
              boardTaskId,
              uplinkTaskId,
              title: boardTaskTitle.get(boardTaskId) ?? `Vercel Board task #${boardTaskId}`,
              needs: uplinkNeeds,
              at: new Date().toISOString(),
            });
          });
        } catch (err) {
          if (isPermanentRoomError(err)) {
            opts.onError?.(err as Error);
            return true;
          }
          throw err;
        }
        return true;
      }

      if (TASK_STATE_EVENTS.has(row.type)) {
        const state = row.message?.task?.state ?? row.type.slice("task.".length);
        const stateLine = formatBoardStateLine(row, state);
        try {
          await withBarrier(opts.inFlightBoardToRoom, async () => {
            const current = (await client.call(
              "tasks.get",
              { ...opts.teamArg, taskId: uplinkTaskId },
              { signal: opts.signal },
            )) as UplinkTaskCard;
            const description = upsertBoardStatusFooter(
              current.description,
              opts.boardChannel,
              boardTaskId,
              stateLine,
            );
            await client.call(
              "tasks.update",
              {
                ...opts.teamArg,
                taskId: uplinkTaskId,
                description,
              },
              { signal: opts.signal },
            );
            opts.onTaskSync?.({
              direction: "board_to_room",
              action: "state_changed",
              boardTaskId,
              uplinkTaskId,
              title: current.title || (boardTaskTitle.get(boardTaskId) ?? `Vercel Board task #${boardTaskId}`),
              state,
              at: new Date().toISOString(),
            });
          });
        } catch (err) {
          if (isPermanentRoomError(err)) {
            opts.onError?.(err as Error);
            return true;
          }
          throw err;
        }
        return true;
      }

      return true;
    },

    async drain() {
      await taskChain;
    },

    stop() {
      stopped = true;
      clearRetry();
      opts.signal.removeEventListener("abort", onAbort);
      unwatchBoard?.();
      unwatchBoard = undefined;
    },
  };
}
