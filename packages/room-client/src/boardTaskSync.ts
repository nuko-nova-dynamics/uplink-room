/**
 * Bidirectional live task sync between a Vercel Board channel (`@vercel/board` tasks-as-threads)
 * and Uplink Room's `tasks` board (`RoomClient.watch("tasks.board", ...)`), including DAG `needs`
 * dependencies and lifecycle status updates with barrier-coordinated echo suppression.
 */
import { createHash, createHmac, randomBytes } from "node:crypto";
import type { PersistedTaskMapping, PersistedTaskSyncState } from "./boardSyncState.ts";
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
    epoch?: number;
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
  /** Previously persisted task-sync state loaded from `--state-file` on restart. */
  initialState?: PersistedTaskSyncState;
  /** Called whenever durable task-sync state changes so `--state-file` schedules a flush. */
  onStateChanged?: () => void;
  onTaskSync?: (event: BoardTaskSyncEvent) => void;
  onError?: (error: Error) => void;
};

export type BoardTaskBridge = {
  /**
   * Phase 1: restores persisted task mappings (or performs first-run baseline discovery when no
   * persisted task state exists), without yet running outbound Room->Board catch-up or attaching
   * the live `tasks.board` watch.
   */
  restore: () => Promise<void>;
  /**
   * Phase 2 (after offline Board `/events` have drained): catches up offline Room task creates,
   * closures, column changes, and dependency edits, then attaches the live `tasks.board` watch.
   */
  startLive: () => Promise<void>;
  /** Convenience wrapper running `restore()` then `startLive()`. */
  start: () => Promise<void>;
  /** Exports current durable task-sync state, or `undefined` before first-run baseline completes. */
  exportState: () => PersistedTaskSyncState | undefined;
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

function removeNeedFromKey(needsKey: string, boardTaskId: string): string {
  if (!needsKey) return "";
  return canonicalNeedsKey(needsKey.split(",").filter((id) => id && id !== boardTaskId));
}

function addNeedToKey(needsKey: string, boardTaskId: string): string {
  const ids = needsKey ? needsKey.split(",").filter(Boolean) : [];
  if (!ids.includes(boardTaskId)) ids.push(boardTaskId);
  return canonicalNeedsKey(ids);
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

/** Normalizes a Vercel Board base URL into a stable server identity for provenance markers. */
export function normalizeBoardOrigin(boardBase: string): string {
  try {
    const u = new URL(boardBase);
    const path = u.pathname.replace(/\/+$/, "");
    return `${u.origin.toLowerCase()}${path}`;
  } catch {
    return boardBase.trim().replace(/\/+$/, "").toLowerCase();
  }
}

const BOARD_TASK_MARKER_RE =
  /\[Vercel Board ([^\s\]]+) #([^\s\]]+) task ([^\s\]]+)\](?:\r?\nBoard status:([^\r\n]*))?/g;

/** Parses the bridge-owned `[Vercel Board <origin> #<channel> task <id>]` provenance marker from a Room task description. */
export function extractBoardTaskLink(
  description: string | undefined,
): { origin: string; channel: string; boardTaskId: string; completed: boolean } | null {
  if (!description) return null;
  let last: RegExpExecArray | null = null;
  for (const match of description.matchAll(BOARD_TASK_MARKER_RE)) {
    last = match;
  }
  if (!last) return null;
  return {
    origin: last[1]!,
    channel: last[2]!,
    boardTaskId: last[3]!,
    completed: /^\s*completed\b/.test(last[4] ?? ""),
  };
}

/**
 * Replaces only the bridge-owned `Board status: ...` line anchored to
 * `[Vercel Board <origin> #<channel> task <id>]`, preserving any user-edited notes (including text
 * lines starting with `Board status:`) and always ensuring the server-scoped provenance marker is present.
 */
export function upsertBoardStatusFooter(
  currentDescription: string | undefined,
  boardBase: string,
  boardChannel: string,
  boardTaskId: string,
  stateLine: string,
): string {
  const origin = normalizeBoardOrigin(boardBase);
  const marker = `[Vercel Board ${origin} #${boardChannel} task ${boardTaskId}]`;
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
  const boardOrigin = normalizeBoardOrigin(opts.boardBase);
  const projectArg = opts.projectId ? { projectId: opts.projectId } : {};
  const retryBaseMs = Math.max(10, Math.floor(opts.retryBaseMs ?? 100));
  const historicalUplinkTaskIds = new Set<string>();
  const reconcileBeforeCreateIds = new Set<string>();
  const permanentlyFailedUplinkTaskIds = new Set<string>();
  const completedBoardTaskIds = new Set<string>();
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
  // Adopted pre-flush tasks initialize `needsKey` from live Board state so offline Room edits
  // still publish; persist this marker across intermediate checkpoints until replay drains so
  // pending Board `task.needs_changed` events are applied to Room rather than suppressed.
  const adoptedUnreconciledNeeds = new Set<string>();
  let initialized = false;
  let liveStarted = false;
  const notifyStateChanged = () => {
    opts.onStateChanged?.();
  };

  if (opts.initialState) {
    for (const id of opts.initialState.historicalUplinkTaskIds) historicalUplinkTaskIds.add(id);
    for (const id of opts.initialState.permanentlyFailedUplinkTaskIds) {
      permanentlyFailedUplinkTaskIds.add(id);
    }
    for (const id of opts.initialState.completedBoardTaskIds) completedBoardTaskIds.add(id);
    for (const id of opts.initialState.seenBoardTaskIds) {
      seenBoardTaskIds.add(id);
      opts.seenBoardIds.add(id);
    }
    for (const id of opts.initialState.seenUplinkTaskIds) seenUplinkTaskIds.add(id);
    for (const m of opts.initialState.mappings) {
      boardToUplinkTask.set(m.boardTaskId, m.uplinkTaskId);
      uplinkToBoardTask.set(m.uplinkTaskId, m.boardTaskId);
      boardTaskTitle.set(m.boardTaskId, m.title);
      seenBoardTaskIds.add(m.boardTaskId);
      opts.seenBoardIds.add(m.boardTaskId);
      seenUplinkTaskIds.add(m.uplinkTaskId);
      lastSyncedUplink.set(m.uplinkTaskId, {
        column: m.column,
        closed: m.closed,
        needsKey: m.needsKey,
      });
      if (m.needsReconcile) {
        adoptedUnreconciledNeeds.add(m.uplinkTaskId);
      }
    }
    initialized = true;
  }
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
  // Tracks Board -> Room `tasks.create` writes whose HTTP response was lost so the Room watch
  // reconciles the committed task instead of echoing it back to Board as a duplicate task.
  type PendingInboundCreate = {
    boardTaskId: string;
    sourceChannel: string;
    title: string;
    state: string;
    bridgedBoardNeeds: string[];
    uplinkNeeds: string[];
    createArgs: Record<string, unknown>;
  };
  const pendingInboundCreates = new Map<string, PendingInboundCreate>();
  let activeReconcile: Promise<void> | null = null;
  // Tracks inbound Board -> Room dependency writes so pre-write Room watch snapshots
  // cannot clobber newly applied Board dependencies.
  let inboundNeedsVersion = 0;
  const pendingInboundNeeds = new Map<string, string>();
  // Persisted 32-byte CSPRNG key (stored in the mode-0600 `--state-file` when enabled) for
  // deriving deterministic 43-char base64url `@vercel/board` claim tokens so retries between
  // POST /claim and POST /complete remain idempotent even across bridge crashes/restarts.
  const instanceClaimKey =
    opts.initialState?.claimKey && /^[A-Za-z0-9_-]{43}$/.test(opts.initialState.claimKey)
      ? Buffer.from(opts.initialState.claimKey, "base64url")
      : randomBytes(32);
  const serializedClaimKey = instanceClaimKey.toString("base64url");
  // Tracks claim epochs created by this bridge when completing Board tasks on Room closure so
  // our own `task.claimed` / `task.completed` / `task.released` events do not echo back into Room.
  const selfClaimEpochs = new Map<string, Set<number>>();
  const recordSelfClaimEpoch = (boardTaskId: string, epoch: number) => {
    let set = selfClaimEpochs.get(boardTaskId);
    if (!set) {
      set = new Set<number>();
      selfClaimEpochs.set(boardTaskId, set);
      while (selfClaimEpochs.size > 512) {
        const oldest = selfClaimEpochs.keys().next().value;
        if (oldest === undefined) break;
        selfClaimEpochs.delete(oldest);
      }
    }
    set.add(epoch);
  };
  const consumeSelfClaimEpoch = (boardTaskId: string, epoch: number | undefined, remove: boolean): boolean => {
    if (epoch === undefined) return false;
    const set = selfClaimEpochs.get(boardTaskId);
    if (!set || !set.has(epoch)) return false;
    if (remove) {
      set.delete(epoch);
      if (set.size === 0) selfClaimEpochs.delete(boardTaskId);
    }
    return true;
  };
  const boardCloseClaimToken = (boardTaskId: string, uplinkTaskId: string): string =>
    createHmac("sha256", instanceClaimKey)
      .update(`${opts.boardBase}\0${opts.boardChannel}\0${opts.projectId ?? ""}\0${boardTaskId}\0${uplinkTaskId}`)
      .digest("base64url");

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
      if (!mapped || completedBoardTaskIds.has(mapped)) continue;
      if (!out.includes(mapped)) out.push(mapped);
    }
    return out;
  };

  /** Returns open Room prerequisite IDs whose bridged Board counterparts are already completed. */
  const findCompletedBoardNeedsInRoom = (
    needs: ReadonlyArray<{ taskId: string; closed: boolean }> | undefined,
  ): string[] => {
    const out: string[] = [];
    for (const n of needs ?? []) {
      if (n.closed) continue;
      const mapped = uplinkToBoardTask.get(n.taskId);
      if (mapped && completedBoardTaskIds.has(mapped) && !out.includes(n.taskId)) {
        out.push(n.taskId);
      }
    }
    return out;
  };

  /**
   * Atomically removes already-completed Board prerequisites from an open Room task so Room's
   * `needsClosed` queue never stays blocked on Board-completed work.
   */
  const releaseCompletedBoardNeedsOnRoomTask = async (
    task: Pick<UplinkTaskCard, "taskId" | "title" | "closedAt">,
    needs: ReadonlyArray<{ taskId: string; closed: boolean }> | undefined,
  ): Promise<void> => {
    if (task.closedAt !== undefined) return;
    const satisfiedIds = findCompletedBoardNeedsInRoom(needs);
    if (satisfiedIds.length === 0) return;
    try {
      await withBarrier(opts.inFlightBoardToRoom, async () => {
        inboundNeedsVersion++;
        await client.call(
          "tasks.update",
          {
            ...opts.teamArg,
            taskId: task.taskId,
            removeNeeds: satisfiedIds,
          },
          { signal: opts.signal },
        );
        inboundNeedsVersion++;
        const remainingIds = (needs ?? [])
          .map((n) => n.taskId)
          .filter((id) => !satisfiedIds.includes(id));
        opts.onTaskSync?.({
          direction: "board_to_room",
          action: "needs_changed",
          boardTaskId: uplinkToBoardTask.get(task.taskId) ?? "",
          uplinkTaskId: task.taskId,
          title: task.title,
          needs: remainingIds,
          at: new Date().toISOString(),
        });
      });
    } catch (err) {
      if (isPermanentRoomError(err)) {
        opts.onError?.(err as Error);
        return;
      }
      throw err;
    }
  };

  const registerInboundBoardTask = (
    pending: PendingInboundCreate,
    uplinkTaskId: string,
  ) => {
    pendingInboundCreates.delete(pending.boardTaskId);
    if (boardToUplinkTask.has(pending.boardTaskId)) return;
    seenBoardTaskIds.add(pending.boardTaskId);
    seenUplinkTaskIds.add(uplinkTaskId);
    opts.seenBoardIds.add(pending.boardTaskId);
    boardToUplinkTask.set(pending.boardTaskId, uplinkTaskId);
    uplinkToBoardTask.set(uplinkTaskId, pending.boardTaskId);
    boardTaskTitle.set(pending.boardTaskId, pending.title);
    if (pending.state === "completed") {
      completedBoardTaskIds.add(pending.boardTaskId);
    }
    const needsKey = canonicalNeedsKey(pending.bridgedBoardNeeds);
    lastSyncedUplink.set(uplinkTaskId, {
      column: "not_started",
      closed: false,
      needsKey,
    });
    pendingInboundNeeds.set(uplinkTaskId, needsKey);
    inboundNeedsVersion++;
    notifyStateChanged();

    opts.onTaskSync?.({
      direction: "board_to_room",
      action: "created",
      boardTaskId: pending.boardTaskId,
      uplinkTaskId,
      title: pending.title,
      state: pending.state,
      ...(pending.uplinkNeeds.length ? { needs: pending.uplinkNeeds } : {}),
      at: new Date().toISOString(),
    });
  };

  const registerCreatedBoardTask = (
    pending: PendingBoardCreate,
    boardTaskId: string,
    landedNeeds?: readonly string[],
    landedState?: string,
    emitEvent = true,
  ) => {
    pendingBoardCreates.delete(pending.uplinkTaskId);
    reconcileBeforeCreateIds.delete(pending.uplinkTaskId);
    if (uplinkToBoardTask.has(pending.uplinkTaskId)) return;
    const effectiveBoardNeeds = landedNeeds ? [...landedNeeds] : pending.boardNeeds;
    seenUplinkTaskIds.add(pending.uplinkTaskId);
    seenBoardTaskIds.add(boardTaskId);
    // Suppress the companion `message.posted` root event for this Board task.
    opts.seenBoardIds.add(boardTaskId);
    boardToUplinkTask.set(boardTaskId, pending.uplinkTaskId);
    uplinkToBoardTask.set(pending.uplinkTaskId, boardTaskId);
    boardTaskTitle.set(boardTaskId, pending.title);
    if (landedState === "completed") {
      completedBoardTaskIds.add(boardTaskId);
    }
    lastSyncedUplink.set(pending.uplinkTaskId, {
      column: pending.column,
      closed: false,
      needsKey: canonicalNeedsKey(effectiveBoardNeeds),
    });
    notifyStateChanged();

    if (emitEvent) {
      opts.onTaskSync?.({
        direction: "room_to_board",
        action: "created",
        boardTaskId,
        uplinkTaskId: pending.uplinkTaskId,
        title: pending.title,
        state: landedState ?? (effectiveBoardNeeds.length ? "waiting" : "ready"),
        ...(effectiveBoardNeeds.length ? { needs: effectiveBoardNeeds } : {}),
        at: new Date().toISOString(),
      });
    }
  };

  const probePostedBoardTask = async (
    clientId: string,
  ): Promise<
    | { found: true; boardTaskId: string; needs?: string[]; state?: string }
    | { found: false }
  > => {
    const res = await opts.boardFetch(
      `${opts.boardBase}/posts/${encodeURIComponent(clientId)}`,
      {
        headers: opts.boardHeaders(false),
        signal: opts.signal,
      },
    );
    if (res.ok) {
      const data = (await res.json()) as {
        message?: { id?: string; task?: { state?: string; needs?: string[] } | null };
        id?: string;
      };
      const boardTaskId = String(data.message?.id ?? data.id ?? "");
      if (boardTaskId) {
        return {
          found: true,
          boardTaskId,
          ...(data.message?.task?.needs ? { needs: data.message.task.needs } : {}),
          ...(data.message?.task?.state ? { state: data.message.task.state } : {}),
        };
      }
      return { found: false };
    }
    if (res.status === 404 || res.status === 405 || res.status === 501) {
      return { found: false };
    }
    throw new Error(
      `Vercel Board GET /posts/${clientId} failed (HTTP ${res.status}): ${await res.text()}`,
    );
  };

  const reconcilePendingCreate = async (uplinkTaskId: string): Promise<void> => {
    const pending = pendingBoardCreates.get(uplinkTaskId);
    if (!pending) return;
    const probed = await probePostedBoardTask(pending.clientId);
    if (probed.found) {
      registerCreatedBoardTask(pending, probed.boardTaskId, probed.needs, probed.state, true);
    } else {
      pendingBoardCreates.delete(uplinkTaskId);
    }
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
          // If this pre-bridge Room task already carries a Board provenance marker, restore its
          // existing Board mapping instead of creating a duplicate Board task on restart.
          const link = extractBoardTaskLink(dep.description);
          if (
            link &&
            link.origin === boardOrigin &&
            link.channel === opts.boardChannel &&
            !boardToUplinkTask.has(link.boardTaskId)
          ) {
            historicalUplinkTaskIds.delete(dep.taskId);
            seenUplinkTaskIds.add(dep.taskId);
            seenBoardTaskIds.add(link.boardTaskId);
            opts.seenBoardIds.add(link.boardTaskId);
            boardToUplinkTask.set(link.boardTaskId, dep.taskId);
            uplinkToBoardTask.set(dep.taskId, link.boardTaskId);
            boardTaskTitle.set(link.boardTaskId, dep.title);
            lastSyncedUplink.set(dep.taskId, {
              column: dep.column,
              closed: dep.closedAt !== undefined,
              needsKey: canonicalNeedsKey(mapUplinkNeedsToBoard(dep.needs)),
            });
            notifyStateChanged();
            continue;
          }
          historicalUplinkTaskIds.delete(dep.taskId);
          seenUplinkTaskIds.delete(dep.taskId);
          // Before POSTing a promoted historical Room task, probe GET /posts/:clientId in case
          // a previous bridge run already pushed it to Board.
          reconcileBeforeCreateIds.add(dep.taskId);
          notifyStateChanged();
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

  const hasPendingClosedPrerequisite = (
    needs: UplinkTaskCard["needs"],
    currentTasksById: ReadonlyMap<string, UplinkTaskCard>,
  ): boolean => {
    for (const need of needs ?? []) {
      const prereq = currentTasksById.get(need.taskId);
      if (!prereq || prereq.closedAt === undefined) continue;
      const prereqBoardId = uplinkToBoardTask.get(prereq.taskId);
      const prereqPrev = lastSyncedUplink.get(prereq.taskId);
      if (prereqBoardId && !completedBoardTaskIds.has(prereqBoardId) && prereqPrev && !prereqPrev.closed) {
        return true;
      }
    }
    return false;
  };

  /**
   * Attempts to transition a Vercel Board task to `completed` via `@vercel/board`'s
   * `POST /tasks/:id/claim` -> `POST /tasks/:id/complete` protocol so downstream Board DAG
   * dependents automatically become `ready`.
   *
   * Returns:
   * - `"completed"` when Board task is now `completed` (either completed by us or already completed)
   * - `"fallback"` when the Board server does not support task claim/complete, lacks permission,
   *   or the task is currently held/claimed/waiting/failed on Board (caller posts a thread status reply)
   * Throws on transient HTTP (408, 429, 5xx other than 501) or network errors for backoff retry.
   */
  const completeBoardTaskOnRoomClose = async (
    boardTaskId: string,
    uplinkTaskId: string,
    allowRetryOnReady = true,
  ): Promise<"completed" | "fallback"> => {
    const claimToken = boardCloseClaimToken(boardTaskId, uplinkTaskId);
    const claimRes = await opts.boardFetch(
      `${opts.boardBase}/tasks/${encodeURIComponent(boardTaskId)}/claim`,
      {
        method: "POST",
        headers: opts.boardHeaders(true),
        body: JSON.stringify({ token: claimToken }),
        signal: opts.signal,
      },
    );
    if (!claimRes.ok) {
      if (claimRes.status === 409) {
        const live = await probeLiveBoardTask(boardTaskId);
        if (live?.state === "completed") return "completed";
        return "fallback";
      }
      if (isPermanentBoardHttpStatus(claimRes.status) || claimRes.status === 501) {
        return "fallback";
      }
      throw new Error(
        `Vercel Board POST /tasks/${boardTaskId}/claim failed (HTTP ${claimRes.status}): ${await claimRes.text()}`,
      );
    }

    const claimed = (await claimRes.json()) as {
      claim?: { epoch?: number; token?: string };
      epoch?: number;
      token?: string;
    };
    const epoch = claimed.claim?.epoch ?? claimed.epoch;
    const token = claimed.claim?.token ?? claimed.token ?? claimToken;
    if (typeof epoch !== "number" || !Number.isInteger(epoch) || epoch < 1 || !token) {
      return "fallback";
    }
    recordSelfClaimEpoch(boardTaskId, epoch);

    const completeRes = await opts.boardFetch(
      `${opts.boardBase}/tasks/${encodeURIComponent(boardTaskId)}/complete`,
      {
        method: "POST",
        headers: opts.boardHeaders(true),
        body: JSON.stringify({ epoch, token, result: "Closed in Uplink Room" }),
        signal: opts.signal,
      },
    );
    if (completeRes.ok) {
      return "completed";
    }
    if (completeRes.status === 409) {
      const live = await probeLiveBoardTask(boardTaskId);
      if (live?.state === "completed") return "completed";
      if (allowRetryOnReady && live?.state === "ready" && !opts.signal.aborted) {
        return await completeBoardTaskOnRoomClose(boardTaskId, uplinkTaskId, false);
      }
      return "fallback";
    }
    if (isPermanentBoardHttpStatus(completeRes.status) || completeRes.status === 501) {
      // Best-effort release so we never hold a zombie lease if /claim succeeded but /complete is unsupported.
      await opts
        .boardFetch(`${opts.boardBase}/tasks/${encodeURIComponent(boardTaskId)}/release`, {
          method: "POST",
          headers: opts.boardHeaders(true),
          body: JSON.stringify({ epoch, token }),
          signal: opts.signal,
        })
        .catch(() => {});
      return "fallback";
    }
    throw new Error(
      `Vercel Board POST /tasks/${boardTaskId}/complete failed (HTTP ${completeRes.status}): ${await completeRes.text()}`,
    );
  };

  const forwardRoomTask = async (
    task: UplinkTaskCard,
    snapshotVersion: number,
    currentBoardTaskIds: ReadonlySet<string>,
    currentTasksById: ReadonlyMap<string, UplinkTaskCard>,
  ): Promise<"ok" | "deferred" | "blocked"> => {
    await waitForBarrier(opts.inFlightBoardToRoom);
    if (opts.signal.aborted) return "ok";

    // Reconcile any prior ambiguous creation for this task before checking existingBoardId or re-POSTing.
    if (pendingBoardCreates.has(task.taskId)) {
      await reconcilePendingCreates();
      if (opts.signal.aborted) return "ok";
    }

    // Reconcile any committed Board -> Room `tasks.create` whose HTTP response was lost, or a
    // Board-imported task not yet bound in memory, so we never echo it back to Board as a duplicate.
    if (!uplinkToBoardTask.has(task.taskId)) {
      const boardLink = extractBoardTaskLink(task.description);
      if (boardLink && boardLink.origin === boardOrigin) {
        const pendingInbound = pendingInboundCreates.get(boardLink.boardTaskId);
        if (pendingInbound && pendingInbound.sourceChannel === boardLink.channel) {
          registerInboundBoardTask(pendingInbound, task.taskId);
          return "ok";
        }
        if (
          boardLink.channel === opts.boardChannel &&
          !boardToUplinkTask.has(boardLink.boardTaskId)
        ) {
          const live = await probeLiveBoardTask(boardLink.boardTaskId);
          seenBoardTaskIds.add(boardLink.boardTaskId);
          seenUplinkTaskIds.add(task.taskId);
          opts.seenBoardIds.add(boardLink.boardTaskId);
          boardToUplinkTask.set(boardLink.boardTaskId, task.taskId);
          uplinkToBoardTask.set(task.taskId, boardLink.boardTaskId);
          boardTaskTitle.set(boardLink.boardTaskId, task.title);
          if (live?.state === "completed") completedBoardTaskIds.add(boardLink.boardTaskId);
          const baselineNeedsKey =
            live?.needs !== undefined && !completedBoardTaskIds.has(boardLink.boardTaskId)
              ? canonicalNeedsKey(live.needs.filter((id) => !completedBoardTaskIds.has(id)))
              : canonicalNeedsKey(mapUplinkNeedsToBoard(task.needs));
          lastSyncedUplink.set(task.taskId, {
            column: task.column,
            closed: task.closedAt !== undefined,
            needsKey: baselineNeedsKey,
          });
          notifyStateChanged();
          return "ok";
        }
      }
    }

    // For a promoted historical Room task, check GET /posts/:clientId first so restarting the
    // bridge restores an existing Room -> Board mapping instead of creating a duplicate task.
    if (!uplinkToBoardTask.has(task.taskId) && reconcileBeforeCreateIds.has(task.taskId)) {
      const clientId = uplinkTaskBoardClientId(
        opts.boardBase,
        opts.boardChannel,
        opts.projectId,
        task.taskId,
      );
      const probed = await probePostedBoardTask(clientId);
      if (opts.signal.aborted) return "ok";
      reconcileBeforeCreateIds.delete(task.taskId);
      if (probed.found) {
        registerCreatedBoardTask(
          {
            uplinkTaskId: task.taskId,
            clientId,
            title: task.title,
            column: task.column,
            boardNeeds: mapUplinkNeedsToBoard(task.needs),
          },
          probed.boardTaskId,
          probed.needs,
          probed.state,
          false,
        );
      }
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
      const hasCompletedBoardNeeds = findCompletedBoardNeedsInRoom(effectiveNeeds).length > 0;
      const mayBeStaleSnapshot =
        snapshotVersion < inboundNeedsVersion || pendingInboundNeeds.has(task.taskId);
      if ((needsDiffers || hasCompletedBoardNeeds) && mayBeStaleSnapshot) {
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

      if (task.closedAt === undefined) {
        await releaseCompletedBoardNeedsOnRoomTask(task, effectiveNeeds);
      }

      let outcome: "ok" | "deferred" | "blocked" = "ok";
      if (task.closedAt === undefined && prev && prev.needsKey !== nextNeedsKey) {
        if (hasPendingClosedPrerequisite(effectiveNeeds, currentTasksById)) {
          outcome = "deferred";
        } else {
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
                notifyStateChanged();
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
                  notifyStateChanged();
                  opts.onError?.(err);
                  return;
                }
                throw err;
              }
            });
          }
        }
      }

      const closed = task.closedAt !== undefined;
      if (prev && (prev.column !== task.column || prev.closed !== closed)) {
        if (closed && !prev.closed && !completedBoardTaskIds.has(existingBoardId)) {
          if (hasPendingClosedPrerequisite(effectiveNeeds, currentTasksById)) {
            return "deferred";
          }
          let completedOnBoard = false;
          await withBarrier(opts.inFlightRoomToBoard, async () => {
            const completion = await completeBoardTaskOnRoomClose(existingBoardId, task.taskId);
            if (completion === "completed") {
              completedBoardTaskIds.add(existingBoardId);
              // Board's `task.completed` automatically readies dependents without stripping their
              // historical `needs` edge; remove `existingBoardId` from dependent sync baselines so
              // the same snapshot does not send a redundant `POST /tasks/:dep/needs` removing it.
              for (const entry of lastSyncedUplink.values()) {
                const stripped = removeNeedFromKey(entry.needsKey, existingBoardId);
                if (stripped !== entry.needsKey) {
                  entry.needsKey = stripped;
                }
              }
              prev.column = task.column;
              prev.closed = true;
              notifyStateChanged();
              opts.onTaskSync?.({
                direction: "room_to_board",
                action: "state_changed",
                boardTaskId: existingBoardId,
                uplinkTaskId: task.taskId,
                title: task.title,
                state: "completed",
                at: new Date().toISOString(),
              });
              completedOnBoard = true;
            }
          });
          if (completedOnBoard) return outcome;
        }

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
              notifyStateChanged();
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
          notifyStateChanged();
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
      notifyStateChanged();
      return "ok";
    }
    // While an inbound Board -> Room creation has an unresolved HTTP outcome, defer forwarding
    // unmapped Room tasks so an edited/markerless inbound task cannot echo back to Board.
    if (pendingInboundCreates.size > 0) return "deferred";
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
            notifyStateChanged();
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
      // Release any already-completed Board prerequisites referenced by this new Room task so
      // Room's `needsClosed` queue matches the dependency-free Board task.
      await releaseCompletedBoardNeedsOnRoomTask(task, task.needs);
    } finally {
      inFlightUplinkTaskIds.delete(task.taskId);
    }
    return "ok";
  };

  const processTasksSnapshot = async (list: UplinkTaskCard[], snapshotVersion: number) => {
    promoteNeededHistoricalTasks(list);
    const ordered = orderTasksForSync(list);
    const currentBoardTaskIds = new Set(list.map((t) => t.taskId));
    const currentTasksById = new Map(list.map((t) => [t.taskId, t]));
    let needsRetry = false;
    for (const task of ordered) {
      if (stopped || opts.signal.aborted) break;
      try {
        const outcome = await forwardRoomTask(task, snapshotVersion, currentBoardTaskIds, currentTasksById);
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

  type FetchBoardTaskResult =
    | { ok: true; msg: NonNullable<BoardTaskEventRow["message"]> }
    | { ok: false };

  const fetchBoardTaskLive = async (boardTaskId: string): Promise<FetchBoardTaskResult> => {
    const res = await opts.boardFetch(
      `${opts.boardBase}/messages/${encodeURIComponent(boardTaskId)}?limit=1`,
      {
        headers: opts.boardHeaders(false),
        signal: opts.signal,
      },
    );
    if (!res.ok) {
      const err = new Error(
        `Vercel Board GET /messages/${boardTaskId} failed (HTTP ${res.status}): ${await res.text()}`,
      );
      if (isPermanentBoardHttpStatus(res.status)) {
        opts.onError?.(err);
        return { ok: false };
      }
      throw err;
    }
    const view = (await res.json()) as { message?: BoardTaskEventRow["message"] };
    const msg = view.message;
    if (!msg?.task) {
      opts.onError?.(
        new Error(`Vercel Board prerequisite #${boardTaskId} is missing task metadata`),
      );
      return { ok: false };
    }
    return { ok: true, msg };
  };

  /**
   * Probes live Board state and dependencies for a restored provenance mapping without failing
   * on 404, so offline reopenings, completions, and dependency edits reconcile accurately at startup.
   */
  const probeLiveBoardTask = async (
    boardTaskId: string,
  ): Promise<{ state: string | null; needs?: string[] } | null> => {
    const res = await opts.boardFetch(
      `${opts.boardBase}/messages/${encodeURIComponent(boardTaskId)}?limit=1`,
      {
        headers: opts.boardHeaders(false),
        signal: opts.signal,
      },
    );
    if (res.status === 404) return null;
    if (!res.ok) {
      const err = new Error(
        `Vercel Board GET /messages/${boardTaskId} failed (HTTP ${res.status}): ${await res.text()}`,
      );
      if (isPermanentBoardHttpStatus(res.status)) {
        opts.onError?.(err);
        return null;
      }
      throw err;
    }
    const view = (await res.json()) as { message?: BoardTaskEventRow["message"] };
    if (!view.message?.task) return null;
    return {
      state: view.message.task.state ?? null,
      ...(Array.isArray(view.message.task.needs) ? { needs: view.message.task.needs } : {}),
    };
  };

  type ResolveBoardNeedsResult =
    | { ok: true; uplinkNeeds: string[]; bridgedBoardNeeds: string[] }
    | { ok: false; cycle: boolean };

  /**
   * Resolves Board prerequisite IDs to Uplink Room task IDs, fetching and importing any unfinished
   * pre-bridge Board prerequisites on demand via `GET /messages/:id?limit=1` so dependents are never
   * imported into Uplink Room with a weaker DAG.
   *
   * - Completed Board prerequisites (whether already mapped or unmapped) are satisfied and omitted.
   * - Apparent cycles against `visiting` return `{ ok: false, cycle: true }` so the caller can
   *   reconcile stale event dependencies against live Board state before discarding an import.
   * - Permanent read/import failures (404/403/permanent Room error) return `{ ok: false, cycle: false }`.
   * - Transient HTTP/network/Room failures throw so `boardCursor` does not advance and retries cleanly.
   */
  const resolveBoardNeedsToUplink = async (
    boardNeeds: readonly string[],
    visiting: Set<string>,
  ): Promise<ResolveBoardNeedsResult> => {
    const uplinkNeeds: string[] = [];
    const bridgedBoardNeeds: string[] = [];
    const seen = new Set<string>();
    for (const needId of boardNeeds) {
      if (!needId || seen.has(needId)) continue;
      seen.add(needId);

      // A prerequisite that already completed on Board is satisfied; omit it so Room dependents
      // are never blocked on completed Board work.
      if (completedBoardTaskIds.has(needId)) continue;

      const existing = boardToUplinkTask.get(needId);
      if (existing) {
        if (!uplinkNeeds.includes(existing)) uplinkNeeds.push(existing);
        bridgedBoardNeeds.push(needId);
        continue;
      }

      if (visiting.has(needId)) {
        return { ok: false, cycle: true };
      }

      const fetched = await fetchBoardTaskLive(needId);
      if (!fetched.ok) return { ok: false, cycle: false };
      const prereqMsg = fetched.msg;
      if (prereqMsg.task?.state === "completed") {
        completedBoardTaskIds.add(needId);
        notifyStateChanged();
        if (pendingInboundCreates.has(needId)) {
          await importBoardTask(needId, prereqMsg, prereqMsg.task?.needs, visiting, false);
        }
        continue;
      }

      const imported = await importBoardTask(
        needId,
        prereqMsg,
        prereqMsg.task?.needs,
        visiting,
        false,
      );
      if (!imported.ok) return { ok: false, cycle: imported.cycle };
      if (!uplinkNeeds.includes(imported.uplinkTaskId)) uplinkNeeds.push(imported.uplinkTaskId);
      bridgedBoardNeeds.push(needId);
    }
    return { ok: true, uplinkNeeds, bridgedBoardNeeds };
  };

  type ImportBoardTaskResult =
    | { ok: true; uplinkTaskId: string }
    | { ok: false; cycle: boolean };

  const importBoardTask = async (
    boardTaskId: string,
    msg: NonNullable<BoardTaskEventRow["message"]>,
    explicitNeeds: readonly string[] | undefined,
    visiting: Set<string>,
    allowLiveReconcile = true,
  ): Promise<ImportBoardTaskResult> => {
    const existing = boardToUplinkTask.get(boardTaskId);
    if (existing) return { ok: true, uplinkTaskId: existing };
    if (seenBoardTaskIds.has(boardTaskId)) return { ok: false, cycle: false };
    if (visiting.has(boardTaskId)) {
      return { ok: false, cycle: true };
    }

    visiting.add(boardTaskId);
    try {
      const existingPending = pendingInboundCreates.get(boardTaskId);
      let pendingInbound: PendingInboundCreate;
      let latestState: string | undefined;
      if (existingPending) {
        // Reuse the exact original `tasks.create` arguments and idempotency key so Room's `once`
        // guard reconciles an ambiguous prior creation instead of failing with `conflict` if the
        // Board task changed state (e.g. claimed/completed) before the retry ran.
        pendingInbound = existingPending;
        latestState = msg.task?.state;
      } else {
        let effectiveMsg = msg;
        let boardNeeds = explicitNeeds ?? effectiveMsg.task?.needs ?? [];
        let resolved = await resolveBoardNeedsToUplink(boardNeeds, visiting);
        if (!resolved.ok && resolved.cycle && allowLiveReconcile) {
          // An apparent cycle while traversing a stale event's dependencies against live prerequisite
          // metadata means this task's dependencies changed before the bridge processed the event;
          // reconcile against the live acyclic Board state once before giving up.
          const live = await fetchBoardTaskLive(boardTaskId);
          if (!live.ok) return { ok: false, cycle: false };
          effectiveMsg = live.msg;
          boardNeeds = effectiveMsg.task?.needs ?? [];
          resolved = await resolveBoardNeedsToUplink(boardNeeds, visiting);
        }
        if (!resolved.ok) {
          if (resolved.cycle && allowLiveReconcile) {
            opts.onError?.(
              new Error(`Vercel Board task dependency cycle detected involving #${boardTaskId}`),
            );
          }
          return { ok: false, cycle: resolved.cycle };
        }

        const rawText = effectiveMsg.text ?? "";
        const title = extractTaskTitle(rawText, boardTaskId);
        const state = effectiveMsg.task?.state ?? (boardNeeds.length > 0 ? "waiting" : "ready");
        const sourceChannel = effectiveMsg.channel ?? opts.boardChannel;
        const description = upsertBoardStatusFooter(
          rawText,
          opts.boardBase,
          sourceChannel,
          boardTaskId,
          state,
        );
        const idempotencyKey = boardTaskIdempotencyKey(
          opts.boardBase,
          sourceChannel,
          opts.projectId,
          boardTaskId,
        );
        const createArgs: Record<string, unknown> = {
          ...opts.teamArg,
          title,
          description,
          ...projectArg,
          ...(resolved.uplinkNeeds.length ? { needs: resolved.uplinkNeeds } : {}),
          idempotencyKey,
        };

        pendingInbound = {
          boardTaskId,
          sourceChannel,
          title,
          state,
          bridgedBoardNeeds: resolved.bridgedBoardNeeds,
          uplinkNeeds: resolved.uplinkNeeds,
          createArgs,
        };
        pendingInboundCreates.set(boardTaskId, pendingInbound);
        latestState = state;
      }

      let createdUplinkTaskId = "";
      await withBarrier(opts.inFlightBoardToRoom, async () => {
        inboundNeedsVersion++;
        const uplinkTaskId = (await client.call("tasks.create", pendingInbound.createArgs, {
          signal: opts.signal,
        })) as string;
        if (latestState && latestState !== pendingInbound.state) {
          try {
            const current = (await client.call(
              "tasks.get",
              { ...opts.teamArg, taskId: uplinkTaskId },
              { signal: opts.signal },
            )) as UplinkTaskCard;
            const updatedDesc = upsertBoardStatusFooter(
              current.description,
              opts.boardBase,
              pendingInbound.sourceChannel,
              boardTaskId,
              latestState,
            );
            await client.call(
              "tasks.update",
              { ...opts.teamArg, taskId: uplinkTaskId, description: updatedDesc },
              { signal: opts.signal },
            );
            pendingInbound.state = latestState;
          } catch (updateErr) {
            if (isPermanentRoomError(updateErr)) {
              opts.onError?.(updateErr as Error);
            } else {
              throw updateErr;
            }
          }
        }
        createdUplinkTaskId = uplinkTaskId;
        registerInboundBoardTask(pendingInbound, uplinkTaskId);
      });
      return createdUplinkTaskId
        ? { ok: true, uplinkTaskId: createdUplinkTaskId }
        : { ok: false, cycle: false };
    } catch (err) {
      if (isPermanentRoomError(err)) {
        pendingInboundCreates.delete(boardTaskId);
        opts.onError?.(err as Error);
        return { ok: false, cycle: false };
      }
      throw err;
    } finally {
      visiting.delete(boardTaskId);
    }
  };

  /**
   * When a Board prerequisite completes, remove it from any open Room task's `needs` so Room's
   * task queue (`needsClosed`) can immediately start dependents without waiting for manual Room closure.
   * Returns true if any updated dependent had unsynced Room dependency edits beyond the removed edge.
   */
  const releaseRoomDependentsForCompletedBoardTask = async (
    completedBoardTaskId: string,
    completedUplinkTaskId: string,
  ): Promise<boolean> => {
    let hasUnsyncedDepEdits = false;
    const openTasks = (await client.call(
      "tasks.board",
      { ...opts.teamArg, ...projectArg, includeClosed: false },
      { signal: opts.signal },
    )) as UplinkTaskCard[];
    for (const dep of Array.isArray(openTasks) ? openTasks : []) {
      if (opts.signal.aborted) return hasUnsyncedDepEdits;
      if (!dep.needs?.some((n) => n.taskId === completedUplinkTaskId)) continue;
      const remainingCards = dep.needs.filter((n) => n.taskId !== completedUplinkTaskId);
      const remainingIds = remainingCards.map((n) => n.taskId);
      const nextBoardNeeds = mapUplinkNeedsToBoard(remainingCards);
      const nextNeedsKey = canonicalNeedsKey(nextBoardNeeds);
      try {
        await withBarrier(opts.inFlightBoardToRoom, async () => {
          inboundNeedsVersion++;
          // Atomically remove only the completed prerequisite so concurrent Room clients adding
          // other prerequisites between `tasks.board` and `tasks.update` are never clobbered.
          await client.call(
            "tasks.update",
            {
              ...opts.teamArg,
              taskId: dep.taskId,
              removeNeeds: [completedUplinkTaskId],
            },
            { signal: opts.signal },
          );
          const depPrev = lastSyncedUplink.get(dep.taskId);
          const updatedBaseline = depPrev
            ? removeNeedFromKey(depPrev.needsKey, completedBoardTaskId)
            : undefined;
          if (depPrev && updatedBaseline !== undefined) {
            depPrev.needsKey = updatedBaseline;
            notifyStateChanged();
          }
          if (updatedBaseline !== undefined && updatedBaseline === nextNeedsKey) {
            pendingInboundNeeds.set(dep.taskId, updatedBaseline);
          } else {
            // Room already contains an unsynced dependency edit beyond removing `completedBoardTaskId`;
            // keep it unsynced in the baseline so the follow-up Room pass publishes it to Board.
            pendingInboundNeeds.delete(dep.taskId);
            if (updatedBaseline !== undefined) hasUnsyncedDepEdits = true;
          }
          inboundNeedsVersion++;
          opts.onTaskSync?.({
            direction: "board_to_room",
            action: "needs_changed",
            boardTaskId: uplinkToBoardTask.get(dep.taskId) ?? completedBoardTaskId,
            uplinkTaskId: dep.taskId,
            title: dep.title,
            needs: remainingIds,
            at: new Date().toISOString(),
          });
        });
      } catch (err) {
        if (isPermanentRoomError(err)) {
          opts.onError?.(err as Error);
          continue;
        }
        throw err;
      }
    }
    return hasUnsyncedDepEdits;
  };

  /**
   * When a previously completed Board task reopens, restore any open bridged Board dependents'
   * Room dependencies and refresh outgoing Room -> Board dependencies if any open Room task
   * still lists the reopened task.
   */
  const reconcileDependentsForReopenedBoardTask = async (
    reopenedBoardTaskId: string,
    reopenedUplinkTaskId: string,
  ): Promise<void> => {
    const qs = new URLSearchParams({
      channel: opts.boardChannel,
      needs: reopenedBoardTaskId,
      state: "open",
    });
    const res = await opts.boardFetch(`${opts.boardBase}/tasks?${qs.toString()}`, {
      headers: opts.boardHeaders(false),
      signal: opts.signal,
    });
    if (res.ok) {
      const page = (await res.json()) as {
        tasks?: Array<{ message?: { id?: string; task?: { needs?: string[] } | null } }>;
      };
      for (const entry of Array.isArray(page.tasks) ? page.tasks : []) {
        if (opts.signal.aborted) return;
        const depBoardId = String(entry.message?.id ?? "");
        if (!depBoardId) continue;
        const depUplinkId = boardToUplinkTask.get(depBoardId);
        if (!depUplinkId) continue;
        try {
          await withBarrier(opts.inFlightBoardToRoom, async () => {
            const depCard = (await client.call(
              "tasks.get",
              { ...opts.teamArg, taskId: depUplinkId },
              { signal: opts.signal },
            )) as UplinkTaskCard;
            if (depCard.closedAt !== undefined) return;
            if (depCard.needs?.some((n) => n.taskId === reopenedUplinkTaskId)) return;
            const nextCards = [
              ...(depCard.needs ?? []),
              { taskId: reopenedUplinkTaskId, title: "", closed: false },
            ];
            const nextIds = nextCards.map((n) => n.taskId);
            const nextNeedsKey = canonicalNeedsKey(mapUplinkNeedsToBoard(nextCards));
            inboundNeedsVersion++;
            // Atomically re-add only the reopened prerequisite so concurrent Room `needs` edits
            // are preserved.
            await client.call(
              "tasks.update",
              {
                ...opts.teamArg,
                taskId: depUplinkId,
                addNeeds: [reopenedUplinkTaskId],
              },
              { signal: opts.signal },
            );
            const depPrev = lastSyncedUplink.get(depUplinkId);
            const updatedBaseline = depPrev
              ? addNeedToKey(depPrev.needsKey, reopenedBoardTaskId)
              : undefined;
            if (depPrev && updatedBaseline !== undefined) {
              depPrev.needsKey = updatedBaseline;
              notifyStateChanged();
            }
            if (updatedBaseline !== undefined && updatedBaseline === nextNeedsKey) {
              pendingInboundNeeds.set(depUplinkId, updatedBaseline);
            } else {
              pendingInboundNeeds.delete(depUplinkId);
            }
            inboundNeedsVersion++;
            opts.onTaskSync?.({
              direction: "board_to_room",
              action: "needs_changed",
              boardTaskId: depBoardId,
              uplinkTaskId: depUplinkId,
              title: depCard.title,
              needs: nextIds,
              at: new Date().toISOString(),
            });
          });
        } catch (err) {
          if (isPermanentRoomError(err)) {
            opts.onError?.(err as Error);
            continue;
          }
          throw err;
        }
      }
    } else if (res.status !== 404 && res.status !== 405 && res.status !== 501) {
      const err = new Error(
        `Vercel Board GET /tasks?needs=${reopenedBoardTaskId} failed (HTTP ${res.status}): ${await res.text()}`,
      );
      if (isPermanentBoardHttpStatus(res.status)) {
        opts.onError?.(err);
      } else {
        throw err;
      }
    }
  };

  const restore = async (): Promise<void> => {
    const existing = (await client.call(
      "tasks.board",
      { ...opts.teamArg, ...projectArg, includeClosed: true },
      { signal: opts.signal },
    )) as UplinkTaskCard[];
    if (opts.signal.aborted) return;
    const existingList = Array.isArray(existing) ? existing : [];
    const PROBE_BATCH_SIZE = 8;

    if (opts.initialState) {
      // Restart with persisted task state: adopt any crashed pre-flush writes (Room-side
      // provenance markers, unseen Room-origin Board posts, and uncheckpointed historical
      // prerequisite promotions) BEFORE offline Board `/events` drain, while leaving genuinely
      // offline-created Room tasks unseen for `startLive()` catch-up.
      let adopted = false;
      const adoptedInboundCandidates: Array<{ task: UplinkTaskCard; boardTaskId: string; footerCompleted: boolean }> = [];
      const unmappedProbeCandidates: UplinkTaskCard[] = [];
      for (const t of existingList) {
        if (uplinkToBoardTask.has(t.taskId)) continue;
        const isHistorical = historicalUplinkTaskIds.has(t.taskId);
        if (seenUplinkTaskIds.has(t.taskId) && !isHistorical) continue;
        const link = extractBoardTaskLink(t.description);
        if (
          link &&
          link.origin === boardOrigin &&
          link.channel === opts.boardChannel &&
          !boardToUplinkTask.has(link.boardTaskId)
        ) {
          historicalUplinkTaskIds.delete(t.taskId);
          seenBoardTaskIds.add(link.boardTaskId);
          seenUplinkTaskIds.add(t.taskId);
          opts.seenBoardIds.add(link.boardTaskId);
          boardToUplinkTask.set(link.boardTaskId, t.taskId);
          uplinkToBoardTask.set(t.taskId, link.boardTaskId);
          boardTaskTitle.set(link.boardTaskId, t.title);
          if (link.completed) completedBoardTaskIds.add(link.boardTaskId);
          adoptedInboundCandidates.push({
            task: t,
            boardTaskId: link.boardTaskId,
            footerCompleted: link.completed,
          });
          adopted = true;
        } else {
          unmappedProbeCandidates.push(t);
        }
      }

      // Probe live Board dependencies for adopted inbound tasks so offline Room `needs` edits
      // are compared against Board's actual dependencies rather than silently treated as synced.
      for (let i = 0; i < adoptedInboundCandidates.length; i += PROBE_BATCH_SIZE) {
        if (opts.signal.aborted) return;
        const batch = adoptedInboundCandidates.slice(i, i + PROBE_BATCH_SIZE);
        const probedBatch = await Promise.all(
          batch.map(async (entry) => ({
            entry,
            live: await probeLiveBoardTask(entry.boardTaskId),
          })),
        );
        for (const { entry, live } of probedBatch) {
          if (live?.state === "completed") {
            completedBoardTaskIds.add(entry.boardTaskId);
          }
          const baselineNeedsKey =
            live?.needs !== undefined && !completedBoardTaskIds.has(entry.boardTaskId)
              ? canonicalNeedsKey(live.needs.filter((id) => !completedBoardTaskIds.has(id)))
              : canonicalNeedsKey(mapUplinkNeedsToBoard(entry.task.needs));
          // Initialize from original inbound creation state (`not_started`, open) so any offline
          // Room move or closure after the crash still publishes its status update in `startLive()`.
          lastSyncedUplink.set(entry.task.taskId, {
            column: "not_started",
            closed: false,
            needsKey: baselineNeedsKey,
          });
          adoptedUnreconciledNeeds.add(entry.task.taskId);
        }
      }

      for (let i = 0; i < unmappedProbeCandidates.length; i += PROBE_BATCH_SIZE) {
        if (opts.signal.aborted) return;
        const batch = unmappedProbeCandidates.slice(i, i + PROBE_BATCH_SIZE);
        const results = await Promise.all(
          batch.map(async (t) => {
            const clientId = uplinkTaskBoardClientId(
              opts.boardBase,
              opts.boardChannel,
              opts.projectId,
              t.taskId,
            );
            const probed = await probePostedBoardTask(clientId);
            return { task: t, probed };
          }),
        );
        for (const { task: t, probed } of results) {
          if (probed.found && !boardToUplinkTask.has(probed.boardTaskId)) {
            historicalUplinkTaskIds.delete(t.taskId);
            seenBoardTaskIds.add(probed.boardTaskId);
            seenUplinkTaskIds.add(t.taskId);
            opts.seenBoardIds.add(probed.boardTaskId);
            boardToUplinkTask.set(probed.boardTaskId, t.taskId);
            uplinkToBoardTask.set(t.taskId, probed.boardTaskId);
            boardTaskTitle.set(probed.boardTaskId, t.title);
            if (probed.state === "completed") completedBoardTaskIds.add(probed.boardTaskId);
            const baselineNeedsKey =
              probed.needs !== undefined && !completedBoardTaskIds.has(probed.boardTaskId)
                ? canonicalNeedsKey(probed.needs.filter((id) => !completedBoardTaskIds.has(id)))
                : canonicalNeedsKey(mapUplinkNeedsToBoard(t.needs));
            // Initialize from original creation state (`not_started`, open) so any offline Room
            // column move or closure after the uncheckpointed POST /tasks publishes to Board.
            lastSyncedUplink.set(t.taskId, {
              column: "not_started",
              closed: false,
              needsKey: baselineNeedsKey,
            });
            adoptedUnreconciledNeeds.add(t.taskId);
            adopted = true;
          }
        }
      }
      if (adopted) notifyStateChanged();
      return;
    }

    // First-run baseline scan (no persisted task state yet): restore Board <-> Room task mappings
    // for both Board-imported tasks (via server-origin-scoped provenance markers) and previously
    // pushed open Room-origin tasks (via GET /posts/:clientId), and mark remaining pre-existing
    // Room tasks historical so first startup never floods Board with old team tasks.
    const restoredBoardOriginTasks: Array<{
      task: UplinkTaskCard;
      boardTaskId: string;
      footerCompleted: boolean;
    }> = [];
    const roomOriginOpenCandidates: UplinkTaskCard[] = [];
    for (const t of existingList) {
      seenUplinkTaskIds.add(t.taskId);
      const link = extractBoardTaskLink(t.description);
      if (
        link &&
        link.origin === boardOrigin &&
        link.channel === opts.boardChannel &&
        !boardToUplinkTask.has(link.boardTaskId)
      ) {
        seenBoardTaskIds.add(link.boardTaskId);
        opts.seenBoardIds.add(link.boardTaskId);
        boardToUplinkTask.set(link.boardTaskId, t.taskId);
        uplinkToBoardTask.set(t.taskId, link.boardTaskId);
        boardTaskTitle.set(link.boardTaskId, t.title);
        restoredBoardOriginTasks.push({
          task: t,
          boardTaskId: link.boardTaskId,
          footerCompleted: link.completed,
        });
      } else if (t.closedAt === undefined) {
        roomOriginOpenCandidates.push(t);
      } else {
        historicalUplinkTaskIds.add(t.taskId);
      }
    }
    const offlineReopened: Array<{ boardTaskId: string; uplinkTaskId: string }> = [];
    const restoredRawBoardNeeds = new Map<string, readonly string[]>();
    for (let i = 0; i < restoredBoardOriginTasks.length; i += PROBE_BATCH_SIZE) {
      if (opts.signal.aborted) return;
      const batch = restoredBoardOriginTasks.slice(i, i + PROBE_BATCH_SIZE);
      const states = await Promise.all(
        batch.map(async (entry) => ({
          entry,
          live: await probeLiveBoardTask(entry.boardTaskId),
        })),
      );
      for (const { entry, live } of states) {
        if (live?.needs !== undefined) {
          restoredRawBoardNeeds.set(entry.task.taskId, live.needs);
        }
        const liveState = live?.state ?? null;
        if (liveState === "completed") {
          completedBoardTaskIds.add(entry.boardTaskId);
          if (!entry.footerCompleted && entry.task.closedAt === undefined && !opts.signal.aborted) {
            const refreshedDesc = upsertBoardStatusFooter(
              entry.task.description,
              opts.boardBase,
              opts.boardChannel,
              entry.boardTaskId,
              "completed",
            );
            try {
              await client.call(
                "tasks.update",
                { ...opts.teamArg, taskId: entry.task.taskId, description: refreshedDesc },
                { signal: opts.signal },
              );
            } catch (err) {
              if (isPermanentRoomError(err)) opts.onError?.(err as Error);
              else throw err;
            }
          }
        } else if (entry.footerCompleted && liveState && !opts.signal.aborted) {
          offlineReopened.push({
            boardTaskId: entry.boardTaskId,
            uplinkTaskId: entry.task.taskId,
          });
          if (entry.task.closedAt === undefined) {
            const refreshedDesc = upsertBoardStatusFooter(
              entry.task.description,
              opts.boardBase,
              opts.boardChannel,
              entry.boardTaskId,
              liveState,
            );
            try {
              await client.call(
                "tasks.update",
                { ...opts.teamArg, taskId: entry.task.taskId, description: refreshedDesc },
                { signal: opts.signal },
              );
            } catch (err) {
              if (isPermanentRoomError(err)) opts.onError?.(err as Error);
              else throw err;
            }
          }
        }
      }
    }
    for (let i = 0; i < roomOriginOpenCandidates.length; i += PROBE_BATCH_SIZE) {
      if (opts.signal.aborted) return;
      const batch = roomOriginOpenCandidates.slice(i, i + PROBE_BATCH_SIZE);
      const results = await Promise.all(
        batch.map(async (t) => {
          const clientId = uplinkTaskBoardClientId(
            opts.boardBase,
            opts.boardChannel,
            opts.projectId,
            t.taskId,
          );
          const probed = await probePostedBoardTask(clientId);
          return { task: t, probed };
        }),
      );
      for (const { task: t, probed } of results) {
        if (probed.found && !boardToUplinkTask.has(probed.boardTaskId)) {
          seenBoardTaskIds.add(probed.boardTaskId);
          opts.seenBoardIds.add(probed.boardTaskId);
          boardToUplinkTask.set(probed.boardTaskId, t.taskId);
          uplinkToBoardTask.set(t.taskId, probed.boardTaskId);
          boardTaskTitle.set(probed.boardTaskId, t.title);
          if (probed.needs !== undefined) {
            restoredRawBoardNeeds.set(t.taskId, probed.needs);
          }
          if (probed.state === "completed") {
            completedBoardTaskIds.add(probed.boardTaskId);
            if (t.closedAt === undefined && !opts.signal.aborted) {
              const refreshedDesc = upsertBoardStatusFooter(
                t.description,
                opts.boardBase,
                opts.boardChannel,
                probed.boardTaskId,
                "completed",
              );
              try {
                await client.call(
                  "tasks.update",
                  { ...opts.teamArg, taskId: t.taskId, description: refreshedDesc },
                  { signal: opts.signal },
                );
              } catch (err) {
                if (isPermanentRoomError(err)) opts.onError?.(err as Error);
                else throw err;
              }
            }
          }
        } else {
          historicalUplinkTaskIds.add(t.taskId);
        }
      }
    }
    let reconciledOfflineDeps = false;
    for (const boardTaskId of completedBoardTaskIds) {
      if (opts.signal.aborted) return;
      const uplinkTaskId = boardToUplinkTask.get(boardTaskId);
      if (!uplinkTaskId) continue;
      const hasBlockedRoomDep = existingList.some(
        (c) => c.closedAt === undefined && c.needs?.some((n) => n.taskId === uplinkTaskId),
      );
      if (hasBlockedRoomDep) {
        await releaseRoomDependentsForCompletedBoardTask(boardTaskId, uplinkTaskId);
        reconciledOfflineDeps = true;
      }
    }
    for (const { boardTaskId, uplinkTaskId } of offlineReopened) {
      if (opts.signal.aborted) return;
      await reconcileDependentsForReopenedBoardTask(boardTaskId, uplinkTaskId);
      reconciledOfflineDeps = true;
    }
    let baselineList = existingList;
    if (reconciledOfflineDeps && !opts.signal.aborted) {
      const refreshed = (await client.call(
        "tasks.board",
        { ...opts.teamArg, ...projectArg, includeClosed: true },
        { signal: opts.signal },
      )) as UplinkTaskCard[];
      if (Array.isArray(refreshed)) baselineList = refreshed;
    }
    let hasOfflineRoomNeedsEdits = false;
    for (const t of baselineList) {
      const boardId = uplinkToBoardTask.get(t.taskId);
      if (!boardId) continue;
      const rawBoardNeeds = restoredRawBoardNeeds.get(t.taskId);
      const roomNeedsKey = canonicalNeedsKey(mapUplinkNeedsToBoard(t.needs));
      const baselineNeedsKey =
        rawBoardNeeds !== undefined && !completedBoardTaskIds.has(boardId)
          ? canonicalNeedsKey(rawBoardNeeds.filter((id) => !completedBoardTaskIds.has(id)))
          : roomNeedsKey;
      const hasUnmappedOpenRoomNeed =
        t.closedAt === undefined &&
        (t.needs?.some((n) => !n.closed && !uplinkToBoardTask.has(n.taskId)) ?? false);
      if (t.closedAt === undefined && (baselineNeedsKey !== roomNeedsKey || hasUnmappedOpenRoomNeed)) {
        hasOfflineRoomNeedsEdits = true;
      }
      lastSyncedUplink.set(t.taskId, {
        column: t.column,
        closed: t.closedAt !== undefined,
        needsKey: baselineNeedsKey,
      });
    }
    if (hasOfflineRoomNeedsEdits && !opts.signal.aborted) {
      await processTasksSnapshot(baselineList, inboundNeedsVersion);
    }
    initialized = true;
    notifyStateChanged();
  };

  const startLive = async (): Promise<void> => {
    if (stopped || opts.signal.aborted) return;
    if (adoptedUnreconciledNeeds.size > 0) {
      adoptedUnreconciledNeeds.clear();
      notifyStateChanged();
    }
    liveStarted = true;
    if (opts.initialState) {
      // Catch up offline Room task creates, closures, column changes, and dependency edits now
      // that offline Board `/events` have finished draining.
      const fresh = (await client.call(
        "tasks.board",
        { ...opts.teamArg, ...projectArg, includeClosed: true },
        { signal: opts.signal },
      )) as UplinkTaskCard[];
      if (stopped || opts.signal.aborted) return;
      const list = Array.isArray(fresh) ? fresh : [];
      const catchUp = taskChain.then(() => processTasksSnapshot(list, inboundNeedsVersion));
      taskChain = catchUp;
      await catchUp;
      if (stopped || opts.signal.aborted) return;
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
  };

  return {
    restore,
    startLive,
    async start() {
      await restore();
      if (!stopped && !opts.signal.aborted) {
        await startLive();
      }
    },
    exportState(): PersistedTaskSyncState | undefined {
      if (!initialized) return undefined;
      const mappings: PersistedTaskMapping[] = [];
      for (const [uplinkTaskId, boardTaskId] of uplinkToBoardTask.entries()) {
        const synced = lastSyncedUplink.get(uplinkTaskId);
        mappings.push({
          boardTaskId,
          uplinkTaskId,
          title: boardTaskTitle.get(boardTaskId) ?? `Vercel Board task #${boardTaskId}`,
          column: synced?.column ?? "not_started",
          closed: synced?.closed ?? false,
          needsKey: synced?.needsKey ?? "",
          ...(adoptedUnreconciledNeeds.has(uplinkTaskId) ? { needsReconcile: true } : {}),
        });
      }
      return {
        ...(opts.projectId ? { projectId: opts.projectId } : {}),
        claimKey: serializedClaimKey,
        historicalUplinkTaskIds: Array.from(historicalUplinkTaskIds),
        permanentlyFailedUplinkTaskIds: Array.from(permanentlyFailedUplinkTaskIds),
        completedBoardTaskIds: Array.from(completedBoardTaskIds),
        seenBoardTaskIds: Array.from(seenBoardTaskIds),
        seenUplinkTaskIds: Array.from(seenUplinkTaskIds),
        mappings,
      };
    },

    reconcilePendingCreates,

    async handleBoardEvent(row: BoardTaskEventRow): Promise<boolean> {
      if (!row.type.startsWith("task.")) return false;
      await reconcilePendingCreates();
      if (opts.signal.aborted) return true;

      const boardTaskId = String(row.message?.id ?? row.payload?.id ?? "");
      if (!boardTaskId) return true;

      if (row.type === "task.completed" && !boardToUplinkTask.has(boardTaskId)) {
        completedBoardTaskIds.add(boardTaskId);
        notifyStateChanged();
      } else if (
        TASK_STATE_EVENTS.has(row.type) &&
        row.message?.task?.state !== "completed" &&
        !boardToUplinkTask.has(boardTaskId)
      ) {
        if (completedBoardTaskIds.delete(boardTaskId)) notifyStateChanged();
      }

      if (row.type === "task.created") {
        if (seenBoardTaskIds.has(boardTaskId)) return true;

        const msg = row.message ?? {
          id: boardTaskId,
          channel: opts.boardChannel,
          task: { needs: row.payload?.needs },
        };
        const boardNeeds = row.payload?.needs ?? row.message?.task?.needs ?? [];
        await importBoardTask(boardTaskId, msg, boardNeeds, new Set(), true);
        return true;
      }

      const uplinkTaskId = boardToUplinkTask.get(boardTaskId);
      if (!uplinkTaskId) {
        // If a pre-bridge historical Board task is edited to depend on an already-bridged task
        // (e.g. after a dependency reversal), import it from live Board state to preserve the DAG.
        if (row.type === "task.needs_changed") {
          const boardNeeds = row.payload?.needs ?? row.message?.task?.needs ?? [];
          if (boardNeeds.some((id) => boardToUplinkTask.has(id))) {
            const live = await fetchBoardTaskLive(boardTaskId);
            if (live.ok && live.msg.task?.state !== "completed") {
              await importBoardTask(boardTaskId, live.msg, live.msg.task?.needs, new Set(), false);
            }
          }
        }
        return true;
      }

      if (row.type === "task.needs_changed") {
        let boardNeeds = row.payload?.needs ?? row.message?.task?.needs ?? [];
        const prev = lastSyncedUplink.get(uplinkTaskId);
        const needsAdoptedReconcile = adoptedUnreconciledNeeds.has(uplinkTaskId);
        const allKnown = boardNeeds.every(
          (id) => boardToUplinkTask.has(id) || completedBoardTaskIds.has(id),
        );
        if (!needsAdoptedReconcile && allKnown && prev) {
          const activeBoardNeeds = boardNeeds.filter((id) => !completedBoardTaskIds.has(id));
          if (prev.needsKey === canonicalNeedsKey(activeBoardNeeds)) {
            return true;
          }
        }

        let resolved = await resolveBoardNeedsToUplink(boardNeeds, new Set([boardTaskId]));
        if (!resolved.ok && resolved.cycle) {
          const live = await fetchBoardTaskLive(boardTaskId);
          if (!live.ok) return true;
          boardNeeds = live.msg.task?.needs ?? [];
          resolved = await resolveBoardNeedsToUplink(boardNeeds, new Set([boardTaskId]));
        }
        if (!resolved.ok) {
          if (resolved.cycle) {
            opts.onError?.(
              new Error(`Vercel Board task dependency cycle detected involving #${boardTaskId}`),
            );
          }
          return true;
        }

        const nextNeedsKey = canonicalNeedsKey(resolved.bridgedBoardNeeds);
        if (!needsAdoptedReconcile && prev && prev.needsKey === nextNeedsKey) return true;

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
            const clearedReconcile = adoptedUnreconciledNeeds.delete(uplinkTaskId);
            if (prev) {
              prev.needsKey = nextNeedsKey;
              notifyStateChanged();
            } else if (clearedReconcile) {
              notifyStateChanged();
            }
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
        const eventEpoch = typeof row.payload?.epoch === "number" ? row.payload.epoch : undefined;
        if (row.type === "task.claimed") {
          if (
            consumeSelfClaimEpoch(boardTaskId, eventEpoch, false) ||
            completedBoardTaskIds.has(boardTaskId) ||
            row.message?.task?.state === "completed"
          ) {
            return true;
          }
        }
        if (row.type === "task.released" && consumeSelfClaimEpoch(boardTaskId, eventEpoch, true)) {
          return true;
        }
        if (row.type === "task.completed" && consumeSelfClaimEpoch(boardTaskId, eventEpoch, true)) {
          completedBoardTaskIds.add(boardTaskId);
          for (const entry of lastSyncedUplink.values()) {
            const stripped = removeNeedFromKey(entry.needsKey, boardTaskId);
            if (stripped !== entry.needsKey) {
              entry.needsKey = stripped;
            }
          }
          const prev = lastSyncedUplink.get(uplinkTaskId);
          if (prev && !prev.closed) {
            // Our POST /complete committed on Board before its HTTP response dropped: reconcile
            // `prev.closed` here so the retry pass does not fall back to posting a duplicate reply.
            prev.closed = true;
            opts.onTaskSync?.({
              direction: "room_to_board",
              action: "state_changed",
              boardTaskId,
              uplinkTaskId,
              title: boardTaskTitle.get(boardTaskId) ?? `Vercel Board task #${boardTaskId}`,
              state: "completed",
              at: new Date().toISOString(),
            });
          }
          notifyStateChanged();
          return true;
        }
        const state = row.message?.task?.state ?? row.type.slice("task.".length);
        const stateLine = formatBoardStateLine(row, state);
        const isCompleted = row.type === "task.completed" || state === "completed";
        const isReopened = row.type === "task.reopened";
        // Hold the inbound barrier continuously across the status update AND dependent
        // reconciliation so a concurrent Room watch snapshot cannot observe updated
        // `completedBoardTaskIds` before dependent `lastSyncedUplink.needsKey` is reconciled.
        let needPostStateRefresh = false;
        await withBarrier(opts.inFlightBoardToRoom, async () => {
          if (isCompleted) {
            completedBoardTaskIds.add(boardTaskId);
            notifyStateChanged();
          } else {
            if (completedBoardTaskIds.delete(boardTaskId)) notifyStateChanged();
          }
          try {
            const current = (await client.call(
              "tasks.get",
              { ...opts.teamArg, taskId: uplinkTaskId },
              { signal: opts.signal },
            )) as UplinkTaskCard;
            const description = upsertBoardStatusFooter(
              current.description,
              opts.boardBase,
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
          } catch (err) {
            if (isPermanentRoomError(err)) {
              opts.onError?.(err as Error);
              return;
            }
            throw err;
          }
          if (isCompleted) {
            if (await releaseRoomDependentsForCompletedBoardTask(boardTaskId, uplinkTaskId)) {
              needPostStateRefresh = true;
            }
          } else if (isReopened) {
            await reconcileDependentsForReopenedBoardTask(boardTaskId, uplinkTaskId);
            needPostStateRefresh = true;
          }
        });
        if (liveStarted && needPostStateRefresh && !opts.signal.aborted) {
          const fresh = (await client.call(
            "tasks.board",
            { ...opts.teamArg, ...projectArg, includeClosed: true },
            { signal: opts.signal },
          )) as UplinkTaskCard[];
          if (!opts.signal.aborted && Array.isArray(fresh)) {
            enqueueTasksSnapshot(fresh);
          }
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
