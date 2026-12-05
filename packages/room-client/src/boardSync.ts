/**
 * Bidirectional, zero-polling live sync between a Vercel Board channel (`@vercel/board`) and an
 * Uplink Room channel (`RoomClient.watch` Convex WebSocket <-> Vercel Board `GET /events` long-poll).
 *
 * - Board -> Room: `GET /events?channel=<ch>&after=<cursor>&wait=<sec>` -> `messages.post` with
 *   a scoped `idempotencyKey` and optional `<@memberId>` mention to wake agents, plus live sync
 *   of `message.edited`, `message.deleted`, `reaction.added`, and `reaction.removed`.
 * - Room -> Board: live `RoomClient.watch` on `messages.list` + bridged thread `messages.replies`
 *   -> `POST /messages`, `/messages/:id/edit`, `/messages/:id/delete`, and `/messages/:id/reactions`,
 *   preserving root/reply threading (`re` <-> `replyTo`) and speaking run identity (`asRun.label`)
 *   with in-flight barrier-coordinated echo suppression.
 */
import { createHash } from "node:crypto";
import {
  DEFAULT_BRIDGE_MAX_ATTACHMENT_BYTES,
  formatSkippedAttachmentsNote,
  transferBoardAttachmentsToRoom,
  transferRoomAttachmentsToBoard,
  type BoardAttachmentView,
  type SkippedAttachment,
  type UplinkAttachmentView,
} from "./boardAttachments.ts";
import { boardEmojiToUnicode, canonicalBoardEmoji, unicodeToBoardEmoji } from "./boardEmoji.ts";
import {
  BOARD_SYNC_STATE_VERSION,
  createBoardSyncStateWriter,
  loadBoardSyncState,
  type BoardSyncStateWriter,
  type PendingBoardCreate,
  type PendingRoomCreate,
  type PersistedBoardSyncState,
  type PersistedMessageRecord,
} from "./boardSyncState.ts";
import {
  boardTaskIdempotencyKey,
  createBoardTaskBridge,
  uplinkTaskBoardClientId,
  type BoardTaskBridge,
  type BoardTaskEventRow,
  type BoardTaskSyncEvent,
} from "./boardTaskSync.ts";
import { RoomApiError, type RoomClient, type UploadedAttachment } from "./client.ts";
import type { RoomWatchFn } from "./mcpEvents.ts";

export {
  boardEmojiToUnicode,
  boardTaskIdempotencyKey,
  canonicalBoardEmoji,
  unicodeToBoardEmoji,
  uplinkTaskBoardClientId,
  type BoardTaskSyncEvent,
};

export type BoardSyncAction =
  | "posted"
  | "edited"
  | "deleted"
  | "reaction_added"
  | "reaction_removed";

export type BoardSyncEvent = {
  direction: "board_to_room" | "room_to_board";
  action?: BoardSyncAction;
  boardMessageId: string;
  uplinkMessageId: string;
  boardParentId?: string;
  uplinkParentId?: string;
  author: string;
  text: string;
  emoji?: string;
  /** Number of attachments transferred with this message (omitted when 0). */
  attachmentCount?: number;
  at: string;
};

export type BridgeBoardOptions = {
  /** Base URL of the Vercel Board HTTP endpoint (e.g. `http://127.0.0.1:4100` or `https://.../api/board`). */
  boardUrl: string;
  /** Vercel Board channel path (e.g. `dev`). */
  boardChannel: string;
  /** Optional Bearer token for authenticated Vercel Boards (`BOARD_TOKEN`). */
  boardToken?: string;
  /** Target Uplink Room channelId. */
  uplinkChannelId: string;
  /** Optional Uplink Room teamId (needed only for multi-team CLI sign-ins). */
  teamId?: string;
  /** Optional Uplink Room memberId to `<@memberId>`-mention on messages arriving from Board (wakes agents via MCP Events). */
  mentionMemberId?: string;
  /** Also bidirectionally sync Vercel Board tasks with Uplink Room `tasks` (including DAG `needs`). */
  syncTasks?: boolean;
  /** With `syncTasks`, optional Uplink Room projectId to scope synced tasks to. */
  projectId?: string;
  /** Optional path to a JSON state file for durable cursor & message-mapping persistence across restarts. */
  stateFile?: string;
  /**
   * Maximum size in bytes per bridged file/image attachment (default 20 MB; set `0` to disable
   * attachment binary syncing).
   */
  maxAttachmentBytes?: number;
  /** Long-poll wait duration in seconds for Board `GET /events` (default 20, max 300). */
  waitSec?: number;
  /** AbortSignal to stop the bridge cleanly. */
  signal: AbortSignal;
  /** Custom fetch for Board HTTP calls (for tests). */
  boardFetch?: typeof fetch;
  /** Custom RoomClient.watch implementation (for tests). */
  watch?: RoomWatchFn;
  /** Called once both Board cursor and Room watch are live. */
  onReady?: (info: { boardCursor: string }) => void;
  /** Called on every synced message in either direction. */
  onSync?: (event: BoardSyncEvent) => void;
  /** Called on every synced task event in either direction (when `syncTasks` is enabled). */
  onTaskSync?: (event: BoardTaskSyncEvent) => void;
  /** Called on recoverable sync errors. */
  onError?: (error: Error) => void;
};

type BoardMessageView = {
  id: string;
  channel: string;
  text: string;
  re?: string | null;
  replyTo?: string | null;
  createdAt?: string;
  deleted?: boolean;
  by?: { actor?: string };
  author?: { id?: string; name?: string; handle?: string };
  reactions?: Record<string, string[]>;
  attachments?: BoardAttachmentView[];
};

type BoardEventRow = BoardTaskEventRow & {
  cursor: string;
  type: string;
  actor?: { id?: string; name?: string; handle?: string };
  payload?: {
    id?: string;
    text?: string;
    emoji?: string;
    by?: { actor?: string };
  };
  message?: BoardMessageView & BoardTaskEventRow["message"];
};

type UplinkReactionView = {
  emoji: string;
  count: number;
  mine?: boolean;
};

type UplinkMessageView = {
  messageId: string;
  body: string;
  replyTo?: string;
  postedAt?: number;
  editedAt?: number;
  deletedAt?: number;
  reactions?: UplinkReactionView[];
  attachments?: UplinkAttachmentView[];
  author?: { name?: string };
  asRun?: { runId?: string; label?: string } | null;
};

type SyncedMessageRecord = {
  boardMessageId: string;
  uplinkMessageId: string;
  uplinkParentId?: string;
  postedAt?: number;
  hasEditedInRoom: boolean;
  lastObservedRoomEditedAt?: number;
  origin: "board" | "room";
  author: string;
  lastRoomBody: string;
  lastBoardText: string;
  deleted: boolean;
  hardDeleted?: boolean;
  boardToRoomReactions: Set<string>;
  roomToBoardReactions: Set<string>;
  userOwnedRoomReactions: Set<string>;
  boardActorsByEmoji: Map<string, Set<string>>;
};

/**
 * Builds a collision-free idempotency key (<= 200 chars, scoped by Board URL, Board channel,
 * destination Uplink Room channel, and Board message ID) so independent bridges never collide.
 */
export function boardIdempotencyKey(
  boardBase: string,
  boardChannel: string,
  uplinkChannelId: string,
  boardMessageId: string,
): string {
  const digest = createHash("sha256")
    .update(JSON.stringify([boardBase, boardChannel, uplinkChannelId, boardMessageId]))
    .digest("base64url")
    .slice(0, 32);
  return `board:${digest}`;
}

function createDeferred(): { promise: Promise<void>; resolve: () => void } {
  let resolve!: () => void;
  const promise = new Promise<void>((r) => {
    resolve = r;
  });
  return { promise, resolve };
}

async function abortableSleep(ms: number, signal: AbortSignal): Promise<void> {
  if (signal.aborted) return;
  await new Promise<void>((resolve) => {
    const timer = setTimeout(() => {
      signal.removeEventListener("abort", onAbort);
      resolve();
    }, ms);
    const onAbort = () => {
      clearTimeout(timer);
      resolve();
    };
    signal.addEventListener("abort", onAbort, { once: true });
  });
}

export async function bridgeBoardAndRoom(
  client: RoomClient,
  options: BridgeBoardOptions,
): Promise<{ syncedCount: number }> {
  if (options.signal.aborted) return { syncedCount: 0 };

  const boardBase = options.boardUrl.replace(/\/+$/, "");
  const boardFetch = options.boardFetch ?? ((input, init) => globalThis.fetch(input, init));
  const watchFn: RoomWatchFn =
    options.watch ?? ((fn, args, onUpdate, onError) => client.watch(fn, args, onUpdate, onError));
  const teamArg = options.teamId ? { teamId: options.teamId } : {};
  const waitSec = Math.max(1, Math.min(Math.floor(options.waitSec ?? 20), 300));
  const maxAttachmentBytes = Math.max(
    0,
    Math.floor(options.maxAttachmentBytes ?? DEFAULT_BRIDGE_MAX_ATTACHMENT_BYTES),
  );
  const loopAc = new AbortController();
  const onCallerAbort = () => loopAc.abort();
  options.signal.addEventListener("abort", onCallerAbort, { once: true });
  let channelAccessLost = false;
  const isStopped = () => options.signal.aborted || channelAccessLost;

  const boardHeaders = (hasBody: boolean): Record<string, string> => ({
    ...(options.boardToken ? { authorization: `Bearer ${options.boardToken}` } : {}),
    ...(hasBody ? { "content-type": "application/json" } : {}),
  });

  const seenBoardIds = new Set<string>();
  const seenUplinkIds = new Set<string>();
  const baselineUplinkIds = new Set<string>();
  const evictedUplinkIds = new Set<string>();
  const inFlightUplinkIds = new Set<string>();
  const boardToUplink = new Map<string, string>();
  const uplinkToBoard = new Map<string, string>();
  const byBoardId = new Map<string, SyncedMessageRecord>();
  const byUplinkId = new Map<string, SyncedMessageRecord>();
  const pendingBoardSelfEdits = new Map<string, number>();
  const ambiguousSelfEdits = new Set<string>();
  const pendingBoardSelfReactions = new Map<string, number>();
  const ambiguousSelfReactions = new Set<string>();
  const pendingRoomCreates = new Map<string, PendingRoomCreate>();
  const pendingBoardCreates = new Map<string, PendingBoardCreate>();
  const reconciledUnmatchedPendingBoardIds = new Set<string>();
  const preparedBoardUploads = new Map<
    string,
    { attachments: UploadedAttachment[]; roomBody: string }
  >();
  const preparedRoomUploads = new Map<
    string,
    { attachmentsKey: string; boardAttachmentIds: string[]; skipped: SkippedAttachment[] }
  >();
  const roomAttachmentsKey = (attachments: readonly UplinkAttachmentView[] | undefined): string =>
    JSON.stringify(
      (attachments ?? []).map((a) => [a.index, a.name, a.contentType ?? "", a.size ?? -1]),
    );
  const cacheBounded = <V>(map: Map<string, V>, key: string, value: V, cap = 200) => {
    if (map.has(key)) map.delete(key);
    map.set(key, value);
    while (map.size > cap) {
      const oldest = map.keys().next().value;
      if (oldest === undefined) break;
      map.delete(oldest);
    }
  };
  const knownExternalBoardActors = new Set<string>();
  let roomBaselineAt: number | undefined;
  let roomHighWaterAt: number | undefined;
  let roomHighWaterId: string | undefined;
  let maxObservedTopLevel: { postedAt: number; messageId: string } | undefined;
  let bridgeBoardActor: string | undefined;
  let meEndpointMissing = false;

  const ensureBridgeBoardActor = async () => {
    if (bridgeBoardActor !== undefined || meEndpointMissing || options.signal.aborted) return;
    try {
      const meResp = await boardFetch(`${boardBase}/me`, {
        headers: boardHeaders(false),
        signal: options.signal,
      });
      if (meResp.ok) {
        const meBody = (await meResp.json()) as { actor?: string; id?: string };
        const actor = meBody.actor ?? meBody.id;
        if (typeof actor === "string" && actor) bridgeBoardActor = actor;
      } else if (meResp.status === 404 || meResp.status === 405) {
        meEndpointMissing = true;
      }
    } catch {
      // Transient error or unsupported /me; keep retrying lazily if needed.
    }
  };
  const replyUnwatches = new Map<string, () => void>();
  const scrolledRootUnwatches = new Map<string, () => void>();
  const latestRoomSnapshots = new Map<string, UplinkMessageView>();
  const pendingDeletionCheckIds = new Map<string, boolean>();
  const failedRoomIds = new Set<string>();
  let roomRetryTimer: ReturnType<typeof setTimeout> | undefined;
  let roomRetryAttempt = 0;
  // Bidirectional in-flight write barriers prevent echo loops when a live watch or Board event
  // delivers a bridge-created message or mutation before the originating response registers it.
  const inFlightBoardToRoom = new Set<Promise<void>>();
  const inFlightRoomToBoard = new Set<Promise<void>>();
  let syncedCount = 0;

  const clearRoomRetryTimer = () => {
    if (roomRetryTimer !== undefined) {
      clearTimeout(roomRetryTimer);
      roomRetryTimer = undefined;
    }
  };
  options.signal.addEventListener("abort", clearRoomRetryTimer, { once: true });

  const stopAllRoomWatchesForAccessLoss = (err: Error) => {
    if (channelAccessLost) return;
    channelAccessLost = true;
    clearRoomRetryTimer();
    failedRoomIds.clear();
    pendingDeletionCheckIds.clear();
    for (const stop of replyUnwatches.values()) stop();
    replyUnwatches.clear();
    for (const stop of scrolledRootUnwatches.values()) stop();
    scrolledRootUnwatches.clear();
    loopAc.abort();
    options.onError?.(err);
  };

  /**
   * Confirms the bridge still has access to `uplinkChannelId` before interpreting `messages.get === null`
   * or `not_found` as a hard deletion (Uplink Room also returns `null` / `not_found` when a member is
   * removed from a private channel).
   */
  const confirmChannelAccess = async (): Promise<boolean> => {
    if (isStopped()) return false;
    try {
      await client.call(
        "messages.list",
        { ...teamArg, channelId: options.uplinkChannelId, limit: 1 },
        { signal: loopAc.signal },
      );
      return true;
    } catch (err) {
      if (isStopped()) return false;
      if (
        err instanceof RoomApiError &&
        (err.code === "not_found" || err.code === "forbidden" || err.code === "unauthenticated")
      ) {
        stopAllRoomWatchesForAccessLoss(err);
        return false;
      }
      throw err;
    }
  };

  const formatBoardToRoomBody = (author: string, text: string): string => {
    const mention = options.mentionMemberId ? `<@${options.mentionMemberId}> ` : "";
    return `${mention}**${author}** (via Vercel Board #${options.boardChannel}): ${text}`;
  };

  const formatRoomToBoardText = (author: string, body: string): string =>
    `**${author}** (via Uplink Room): ${body}`;

  const bumpCounter = (map: Map<string, number>, key: string, delta: number) => {
    const next = (map.get(key) ?? 0) + delta;
    if (next <= 0) map.delete(key);
    else map.set(key, next);
  };

  const bumpPendingSelfReaction = (key: string, delta: number) => {
    bumpCounter(pendingBoardSelfReactions, key, delta);
    stateWriter?.schedule();
  };

  const bumpPendingSelfEdit = (key: string, delta: number) => {
    bumpCounter(pendingBoardSelfEdits, key, delta);
    stateWriter?.schedule();
  };

  const syncHighWaterFromObserved = () => {
    if (!maxObservedTopLevel || failedRoomIds.size > 0) return;
    if (
      roomHighWaterAt === undefined ||
      maxObservedTopLevel.postedAt > roomHighWaterAt ||
      (maxObservedTopLevel.postedAt === roomHighWaterAt &&
        roomHighWaterId !== maxObservedTopLevel.messageId)
    ) {
      roomHighWaterAt = maxObservedTopLevel.postedAt;
      roomHighWaterId = maxObservedTopLevel.messageId;
      stateWriter?.schedule();
    }
  };

  const noteProcessedTopLevelRoomMessage = (msg: UplinkMessageView) => {
    if (msg.replyTo !== undefined || typeof msg.postedAt !== "number") return;
    if (!maxObservedTopLevel || msg.postedAt >= maxObservedTopLevel.postedAt) {
      maxObservedTopLevel = { postedAt: msg.postedAt, messageId: msg.messageId };
    }
    syncHighWaterFromObserved();
  };

  const stopReplyWatch = (rootUplinkId: string) => {
    const stop = replyUnwatches.get(rootUplinkId);
    if (stop) {
      replyUnwatches.delete(rootUplinkId);
      stop();
    }
  };

  const stopScrolledRootWatch = (rootUplinkId: string) => {
    const stop = scrolledRootUnwatches.get(rootUplinkId);
    if (stop) {
      scrolledRootUnwatches.delete(rootUplinkId);
      stop();
    }
  };

  const markRecordDeleted = (record: SyncedMessageRecord, hardDeleted = false) => {
    record.deleted = true;
    if (hardDeleted) record.hardDeleted = true;
    failedRoomIds.delete(record.uplinkMessageId);
    pendingDeletionCheckIds.delete(record.uplinkMessageId);
    latestRoomSnapshots.delete(record.uplinkMessageId);
    stopScrolledRootWatch(record.uplinkMessageId);
    // Keep reply watches alive when a root is merely tombstoned (surviving replies still exist);
    // stop the reply watch once the root is confirmed hard-deleted (or on `not_found`).
    if (hardDeleted) {
      stopReplyWatch(record.uplinkMessageId);
    }
    stateWriter?.schedule();
  };

  const registerRecord = (record: SyncedMessageRecord) => {
    boardToUplink.set(record.boardMessageId, record.uplinkMessageId);
    uplinkToBoard.set(record.uplinkMessageId, record.boardMessageId);
    byBoardId.set(record.boardMessageId, record);
    byUplinkId.set(record.uplinkMessageId, record);
  };

  const waitForBarrier = async (set: Set<Promise<void>>) => {
    while (set.size > 0 && !options.signal.aborted) {
      await Promise.all(set);
    }
  };

  let boardCursor = "0";
  let taskBoardCursor: string | undefined;
  let stateWriter: BoardSyncStateWriter | undefined;
  let taskBridge: BoardTaskBridge | null = null;
  let preservedLoadedTasks: PersistedBoardSyncState["tasks"];

  const serializeState = (): PersistedBoardSyncState => {
    const records: PersistedMessageRecord[] = [];
    for (const rec of byUplinkId.values()) {
      records.push({
        boardMessageId: rec.boardMessageId,
        uplinkMessageId: rec.uplinkMessageId,
        ...(rec.uplinkParentId !== undefined ? { uplinkParentId: rec.uplinkParentId } : {}),
        ...(rec.postedAt !== undefined ? { postedAt: rec.postedAt } : {}),
        hasEditedInRoom: rec.hasEditedInRoom,
        ...(rec.lastObservedRoomEditedAt !== undefined
          ? { lastObservedRoomEditedAt: rec.lastObservedRoomEditedAt }
          : {}),
        origin: rec.origin,
        author: rec.author,
        lastRoomBody: rec.lastRoomBody,
        lastBoardText: rec.lastBoardText,
        deleted: rec.deleted,
        ...(rec.hardDeleted ? { hardDeleted: true } : {}),
        boardToRoomReactions: Array.from(rec.boardToRoomReactions),
        roomToBoardReactions: Array.from(rec.roomToBoardReactions),
        userOwnedRoomReactions: Array.from(rec.userOwnedRoomReactions),
        boardActorsByEmoji: Array.from(rec.boardActorsByEmoji.entries()).map(([emoji, actors]) => [
          emoji,
          Array.from(actors),
        ]),
      });
    }
    const rawTasks = taskBridge ? taskBridge.exportState() : preservedLoadedTasks;
    const persistedTasks = rawTasks
      ? {
          ...rawTasks,
          ...(taskBridge && taskBoardCursor ? { taskBoardCursor } : {}),
        }
      : undefined;
    return {
      version: BOARD_SYNC_STATE_VERSION,
      boardBase,
      boardChannel: options.boardChannel,
      uplinkChannelId: options.uplinkChannelId,
      boardCursor,
      ...(bridgeBoardActor ? { bridgeBoardActor } : {}),
      knownExternalBoardActors: Array.from(knownExternalBoardActors),
      ...(roomBaselineAt !== undefined ? { roomBaselineAt } : {}),
      ...(roomHighWaterAt !== undefined ? { roomHighWaterAt } : {}),
      ...(roomHighWaterId ? { roomHighWaterId } : {}),
      baselineUplinkIds: Array.from(baselineUplinkIds),
      evictedUplinkIds: Array.from(evictedUplinkIds),
      seenBoardIds: Array.from(seenBoardIds),
      seenUplinkIds: Array.from(seenUplinkIds),
      pendingBoardSelfEdits: Array.from(pendingBoardSelfEdits.entries()),
      ambiguousSelfEdits: Array.from(ambiguousSelfEdits),
      pendingBoardSelfReactions: Array.from(pendingBoardSelfReactions.entries()),
      ambiguousSelfReactions: Array.from(ambiguousSelfReactions),
      pendingRoomCreates: Array.from(pendingRoomCreates.values()),
      pendingBoardCreates: Array.from(pendingBoardCreates.values()),
      records,
      ...(persistedTasks ? { tasks: persistedTasks } : {}),
      updatedAt: new Date().toISOString(),
    };
  };

  const emitSync = (ev: BoardSyncEvent) => {
    stateWriter?.schedule();
    options.onSync?.(ev);
  };

  // 0. Load persisted bridge state (when `--state-file` is set and already exists).
  const loadedState = options.stateFile
    ? await loadBoardSyncState(options.stateFile, {
        boardBase,
        boardChannel: options.boardChannel,
        uplinkChannelId: options.uplinkChannelId,
        ...(options.syncTasks ? { syncTasks: true } : {}),
        ...(options.projectId ? { projectId: options.projectId } : {}),
      })
    : null;
  if (options.signal.aborted) return { syncedCount: 0 };
  preservedLoadedTasks = loadedState?.tasks
    ? {
        ...loadedState.tasks,
        taskBoardCursor: loadedState.tasks.taskBoardCursor ?? loadedState.boardCursor,
      }
    : undefined;
  if (options.syncTasks && preservedLoadedTasks?.taskBoardCursor) {
    taskBoardCursor = preservedLoadedTasks.taskBoardCursor;
  }

  if (loadedState) {
    boardCursor = loadedState.boardCursor;
    if (loadedState.bridgeBoardActor) bridgeBoardActor = loadedState.bridgeBoardActor;
    for (const actor of loadedState.knownExternalBoardActors) knownExternalBoardActors.add(actor);
    if (loadedState.roomBaselineAt !== undefined) roomBaselineAt = loadedState.roomBaselineAt;
    if (loadedState.roomHighWaterAt !== undefined) roomHighWaterAt = loadedState.roomHighWaterAt;
    if (loadedState.roomHighWaterId) roomHighWaterId = loadedState.roomHighWaterId;
    if (roomHighWaterAt !== undefined && roomHighWaterId) {
      maxObservedTopLevel = { postedAt: roomHighWaterAt, messageId: roomHighWaterId };
    }
    for (const id of loadedState.baselineUplinkIds) baselineUplinkIds.add(id);
    for (const id of loadedState.evictedUplinkIds) evictedUplinkIds.add(id);
    for (const id of loadedState.seenBoardIds) seenBoardIds.add(id);
    for (const id of loadedState.seenUplinkIds) seenUplinkIds.add(id);
    for (const [key, count] of loadedState.pendingBoardSelfEdits) pendingBoardSelfEdits.set(key, count);
    for (const key of loadedState.ambiguousSelfEdits) ambiguousSelfEdits.add(key);
    for (const [key, count] of loadedState.pendingBoardSelfReactions) {
      pendingBoardSelfReactions.set(key, count);
    }
    for (const key of loadedState.ambiguousSelfReactions) ambiguousSelfReactions.add(key);
    for (const pending of loadedState.pendingRoomCreates) {
      pendingRoomCreates.set(pending.uplinkMessageId, pending);
    }
    for (const pending of loadedState.pendingBoardCreates) {
      pendingBoardCreates.set(pending.boardMessageId, pending);
    }
    for (const rec of loadedState.records) {
      seenBoardIds.add(rec.boardMessageId);
      seenUplinkIds.add(rec.uplinkMessageId);
      registerRecord({
        boardMessageId: rec.boardMessageId,
        uplinkMessageId: rec.uplinkMessageId,
        ...(rec.uplinkParentId !== undefined ? { uplinkParentId: rec.uplinkParentId } : {}),
        ...(rec.postedAt !== undefined ? { postedAt: rec.postedAt } : {}),
        hasEditedInRoom: rec.hasEditedInRoom,
        ...(rec.lastObservedRoomEditedAt !== undefined
          ? { lastObservedRoomEditedAt: rec.lastObservedRoomEditedAt }
          : {}),
        origin: rec.origin,
        author: rec.author,
        lastRoomBody: rec.lastRoomBody,
        lastBoardText: rec.lastBoardText,
        deleted: rec.deleted,
        ...(rec.hardDeleted ? { hardDeleted: true } : {}),
        boardToRoomReactions: new Set(rec.boardToRoomReactions),
        roomToBoardReactions: new Set(rec.roomToBoardReactions),
        userOwnedRoomReactions: new Set(rec.userOwnedRoomReactions),
        boardActorsByEmoji: new Map(
          rec.boardActorsByEmoji.map(([emoji, actors]) => [emoji, new Set(actors)]),
        ),
      });
    }
    await ensureBridgeBoardActor();
    if (options.signal.aborted) return { syncedCount: 0 };
  } else {
    // 1. Fresh start: baseline existing Uplink Room messages so we don't replay historical channel traffic.
    let existingRoom: UplinkMessageView[];
    try {
      existingRoom = (await client.call(
        "messages.list",
        {
          ...teamArg,
          channelId: options.uplinkChannelId,
          limit: 50,
        },
        { signal: options.signal },
      )) as UplinkMessageView[];
    } catch (err) {
      if (options.signal.aborted) return { syncedCount: 0 };
      throw err;
    }
    if (options.signal.aborted) return { syncedCount: 0 };
    const existingList = Array.isArray(existingRoom) ? existingRoom : [];
    for (const m of existingList) {
      seenUplinkIds.add(m.messageId);
      baselineUplinkIds.add(m.messageId);
      if (typeof m.postedAt === "number") {
        if (roomBaselineAt === undefined || m.postedAt >= roomBaselineAt) {
          roomBaselineAt = m.postedAt;
          roomHighWaterAt = m.postedAt;
          roomHighWaterId = m.messageId;
          maxObservedTopLevel = { postedAt: m.postedAt, messageId: m.messageId };
        }
      }
    }

    // 2. Establish baseline Vercel Board cursor and (when supported) bridge Board actor identity.
    await ensureBridgeBoardActor();
    if (options.signal.aborted) return { syncedCount: 0 };

    let baseResp: Response;
    try {
      baseResp = await boardFetch(
        `${boardBase}/events?channel=${encodeURIComponent(options.boardChannel)}&last=1`,
        { headers: boardHeaders(false), signal: options.signal },
      );
    } catch (err) {
      if (options.signal.aborted) return { syncedCount: 0 };
      throw err;
    }
    if (options.signal.aborted) return { syncedCount: 0 };
    if (!baseResp.ok) {
      throw new Error(`Vercel Board /events baseline failed (HTTP ${baseResp.status})`);
    }
    const baseBody = (await baseResp.json()) as { cursor?: string; events?: BoardEventRow[] };
    boardCursor = baseBody.cursor ?? "0";
    for (const ev of baseBody.events ?? []) {
      if (ev.message?.id) seenBoardIds.add(ev.message.id);
    }
  }

  if (options.stateFile) {
    stateWriter = createBoardSyncStateWriter(options.stateFile, serializeState, options.onError);
    if (!loadedState) {
      await stateWriter.flush();
    }
  }

  let roomChain = Promise.resolve();

  const syncRoomReactionsToBoard = async (record: SyncedMessageRecord, msg: UplinkMessageView) => {
    if (options.signal.aborted || record.deleted) return;
    const desiredBoardEmojis = new Set<string>();
    const observedAllMine = new Set<string>();
    const observedUserOwned = new Set<string>();
    for (const r of msg.reactions ?? []) {
      const canonical = unicodeToBoardEmoji(r.emoji);
      if (!canonical) continue;
      if (r.mine) observedAllMine.add(canonical);
      // Only exclude `mine` when the bridge itself mirrored that emoji from Board -> Room;
      // when running under a person's CLI sign-in, their own desktop reactions also have `mine: true`.
      const bridgeMirrored = r.mine && record.boardToRoomReactions.has(canonical);
      if (r.mine && !bridgeMirrored) {
        observedUserOwned.add(canonical);
      }
      const roomOriginCount = r.count - (bridgeMirrored ? 1 : 0);
      if (roomOriginCount <= 0) continue;
      desiredBoardEmojis.add(canonical);
    }
    // Invalidate cached bridge ownership if the Room identity removed a bridge-created reaction.
    for (const canonical of Array.from(record.boardToRoomReactions)) {
      if (!observedAllMine.has(canonical)) {
        record.boardToRoomReactions.delete(canonical);
      }
    }
    record.userOwnedRoomReactions.clear();
    for (const canonical of observedUserOwned) {
      record.userOwnedRoomReactions.add(canonical);
    }

    // If the bridge's own Room identity withdrew a reaction that external Board actors still hold,
    // transfer ownership to the bridge in Room so both sides remain convergent.
    for (const [canonical, actors] of record.boardActorsByEmoji.entries()) {
      if (actors.size === 0) continue;
      if (observedUserOwned.has(canonical) || record.boardToRoomReactions.has(canonical)) continue;
      const unicode = boardEmojiToUnicode(canonical);
      if (!unicode) continue;
      const { promise: done, resolve: finish } = createDeferred();
      inFlightBoardToRoom.add(done);
      try {
        await client.call(
          "messages.react",
          { ...teamArg, messageId: record.uplinkMessageId, emoji: unicode },
          { signal: loopAc.signal },
        );
        record.boardToRoomReactions.add(canonical);
      } catch (err) {
        if (isStopped()) return;
        if (err instanceof RoomApiError && err.code === "not_found") {
          if (await confirmChannelAccess()) markRecordDeleted(record, true);
          return;
        }
        if (!(err instanceof RoomApiError && (err.code === "invalid" || err.code === "forbidden"))) {
          throw err;
        }
      } finally {
        inFlightBoardToRoom.delete(done);
        finish();
      }
    }

    const toAdd = Array.from(desiredBoardEmojis).filter((e) => !record.roomToBoardReactions.has(e));
    const toRemove = Array.from(record.roomToBoardReactions).filter((e) => !desiredBoardEmojis.has(e));
    if (toAdd.length === 0 && toRemove.length === 0) return;

    const sendReaction = async (canonical: string, remove: boolean) => {
      if (options.signal.aborted || record.deleted) return;
      await ensureBridgeBoardActor();
      if (options.signal.aborted || record.deleted) return;
      const selfKey = `${record.boardMessageId}|${canonical}|${remove ? "removed" : "added"}`;
      const { promise: done, resolve: finish } = createDeferred();
      inFlightRoomToBoard.add(done);
      if (!ambiguousSelfReactions.delete(selfKey)) {
        bumpPendingSelfReaction(selfKey, 1);
      }
      ambiguousSelfReactions.add(selfKey);
      let committed = false;
      let confirmedNotCommitted = false;
      try {
        if (stateWriter) {
          try {
            await stateWriter.flush();
          } catch (err) {
            confirmedNotCommitted = true;
            ambiguousSelfReactions.delete(selfKey);
            throw err;
          }
        }
        if (options.signal.aborted || record.deleted) {
          confirmedNotCommitted = true;
          ambiguousSelfReactions.delete(selfKey);
          return;
        }
        const res = await boardFetch(
          `${boardBase}/messages/${encodeURIComponent(record.boardMessageId)}/reactions`,
          {
            method: "POST",
            headers: boardHeaders(true),
            body: JSON.stringify(remove ? { emoji: canonical, remove: true } : { emoji: canonical }),
            signal: options.signal,
          },
        );
        if (res.ok) {
          committed = true;
          ambiguousSelfReactions.delete(selfKey);
          if (remove) record.roomToBoardReactions.delete(canonical);
          else record.roomToBoardReactions.add(canonical);
          syncedCount++;
          emitSync({
            direction: "room_to_board",
            action: remove ? "reaction_removed" : "reaction_added",
            boardMessageId: record.boardMessageId,
            uplinkMessageId: record.uplinkMessageId,
            author: record.author,
            text: "",
            emoji: boardEmojiToUnicode(canonical) ?? canonical,
            at: new Date().toISOString(),
          });
          return;
        }
        confirmedNotCommitted = true;
        ambiguousSelfReactions.delete(selfKey);
        const errText = await res.text();
        if (res.status === 404 || (res.status === 400 && errText.includes("message_deleted"))) {
          markRecordDeleted(record);
          return;
        }
        if (res.status === 403 || res.status === 400) {
          if (remove) record.roomToBoardReactions.delete(canonical);
          return;
        }
        throw new Error(
          `Vercel Board POST /messages/${record.boardMessageId}/reactions failed (HTTP ${res.status}): ${errText}`,
        );
      } finally {
        if (confirmedNotCommitted) {
          bumpPendingSelfReaction(selfKey, -1);
        } else if (!committed) {
          // Ambiguous outcome (network/timeout before HTTP response): preserve echo tracking.
          ambiguousSelfReactions.add(selfKey);
          stateWriter?.schedule();
        }
        inFlightRoomToBoard.delete(done);
        finish();
      }
    };

    for (const canonical of toAdd) await sendReaction(canonical, false);
    for (const canonical of toRemove) await sendReaction(canonical, true);
  };

  const deleteBoardMessageForRecord = async (record: SyncedMessageRecord, hardDeleted = false) => {
    if (options.signal.aborted || record.deleted) return;
    const { promise: done, resolve: finish } = createDeferred();
    inFlightRoomToBoard.add(done);
    inFlightUplinkIds.add(record.uplinkMessageId);
    try {
      const res = await boardFetch(
        `${boardBase}/messages/${encodeURIComponent(record.boardMessageId)}/delete`,
        {
          method: "POST",
          headers: boardHeaders(true),
          body: JSON.stringify({}),
          signal: options.signal,
        },
      );
      if (res.ok) {
        markRecordDeleted(record, hardDeleted);
        syncedCount++;
        emitSync({
          direction: "room_to_board",
          action: "deleted",
          boardMessageId: record.boardMessageId,
          uplinkMessageId: record.uplinkMessageId,
          author: record.author,
          text: "",
          at: new Date().toISOString(),
        });
        return;
      }
      if (res.status === 403 || res.status === 404) {
        markRecordDeleted(record, hardDeleted);
        return;
      }
      throw new Error(
        `Vercel Board POST /messages/${record.boardMessageId}/delete failed (HTTP ${res.status}): ${await res.text()}`,
      );
    } finally {
      inFlightUplinkIds.delete(record.uplinkMessageId);
      inFlightRoomToBoard.delete(done);
      finish();
    }
  };

  const reconcileExistingRoomMessage = async (msg: UplinkMessageView) => {
    const record = byUplinkId.get(msg.messageId);
    if (!record || record.deleted) return;
    if (msg.postedAt !== undefined && record.postedAt === undefined) {
      record.postedAt = msg.postedAt;
    }

    // 1. Tombstone delete sync (Room -> Board, for messages with surviving replies)
    if (msg.deletedAt !== undefined) {
      await deleteBoardMessageForRecord(record, false);
      return;
    }

    // Ignore stale pre-edit snapshots using authoritative Room editedAt version ordering.
    if (
      (record.hasEditedInRoom && msg.editedAt === undefined) ||
      (msg.editedAt !== undefined &&
        record.lastObservedRoomEditedAt !== undefined &&
        msg.editedAt < record.lastObservedRoomEditedAt)
    ) {
      return;
    }

    if (msg.body === record.lastRoomBody) {
      if (msg.editedAt !== undefined) {
        record.lastObservedRoomEditedAt = Math.max(record.lastObservedRoomEditedAt ?? 0, msg.editedAt);
      }
    } else {
      // 2. Edit sync (Room -> Board)
      const nextBoardText = formatRoomToBoardText(record.author, msg.body);
      const editKey = `${record.boardMessageId}|${nextBoardText}`;
      const { promise: done, resolve: finish } = createDeferred();
      inFlightRoomToBoard.add(done);
      inFlightUplinkIds.add(msg.messageId);
      if (!ambiguousSelfEdits.delete(editKey)) {
        bumpPendingSelfEdit(editKey, 1);
      }
      ambiguousSelfEdits.add(editKey);
      let committed = false;
      let confirmedNotCommitted = false;
      try {
        if (stateWriter) {
          try {
            await stateWriter.flush();
          } catch (err) {
            confirmedNotCommitted = true;
            ambiguousSelfEdits.delete(editKey);
            throw err;
          }
        }
        if (options.signal.aborted || record.deleted) {
          confirmedNotCommitted = true;
          ambiguousSelfEdits.delete(editKey);
          return;
        }
        const res = await boardFetch(
          `${boardBase}/messages/${encodeURIComponent(record.boardMessageId)}/edit`,
          {
            method: "POST",
            headers: boardHeaders(true),
            body: JSON.stringify({ text: nextBoardText }),
            signal: options.signal,
          },
        );
        if (res.ok) {
          committed = true;
          ambiguousSelfEdits.delete(editKey);
          record.lastRoomBody = msg.body;
          record.lastBoardText = nextBoardText;
          if (msg.editedAt !== undefined) {
            record.lastObservedRoomEditedAt = Math.max(record.lastObservedRoomEditedAt ?? 0, msg.editedAt);
          }
          syncedCount++;
          emitSync({
            direction: "room_to_board",
            action: "edited",
            boardMessageId: record.boardMessageId,
            uplinkMessageId: msg.messageId,
            author: record.author,
            text: msg.body,
            at: new Date().toISOString(),
          });
        } else {
          confirmedNotCommitted = true;
          ambiguousSelfEdits.delete(editKey);
          const errText = await res.text();
          if (res.status === 404 || (res.status === 400 && errText.includes("message_deleted"))) {
            markRecordDeleted(record, false);
            return;
          }
          if (res.status === 403) {
            // Board copy is not owned by the bridge; stop retrying this edit.
            record.lastRoomBody = msg.body;
            if (msg.editedAt !== undefined) {
              record.lastObservedRoomEditedAt = Math.max(record.lastObservedRoomEditedAt ?? 0, msg.editedAt);
            }
          } else {
            throw new Error(
              `Vercel Board POST /messages/${record.boardMessageId}/edit failed (HTTP ${res.status}): ${errText}`,
            );
          }
        }
      } finally {
        if (confirmedNotCommitted) {
          bumpPendingSelfEdit(editKey, -1);
        } else if (!committed) {
          // Ambiguous outcome (network error/timeout after Board may have committed): keep pending
          // self-edit entry so the resulting Board `message.edited` event is recognized as our echo.
          ambiguousSelfEdits.add(editKey);
          stateWriter?.schedule();
        }
        inFlightUplinkIds.delete(msg.messageId);
        inFlightRoomToBoard.delete(done);
        finish();
      }
    }

    // 3. Reaction sync (Room -> Board)
    await syncRoomReactionsToBoard(record, msg);
    noteProcessedTopLevelRoomMessage(msg);
  };

  let pendingReconcilePromise: Promise<void> | null = null;

  const tryAdoptPendingRoomCreate = (
    bm: BoardMessageView,
    evActor: string | undefined,
    attachReplyWatch: boolean,
    eventCursor?: string,
  ): SyncedMessageRecord | null => {
    if (pendingRoomCreates.size === 0 || !bm.id) return null;
    if (seenBoardIds.has(bm.id) || byBoardId.has(bm.id)) return null;
    if (bridgeBoardActor && evActor && evActor !== bridgeBoardActor) return null;
    const evParent = bm.re ?? bm.replyTo ?? undefined;
    for (const pending of pendingRoomCreates.values()) {
      if (bm.text !== pending.boardText || evParent !== pending.boardParentId) continue;
      if (typeof evActor === "string" && evActor && !bridgeBoardActor) {
        bridgeBoardActor = evActor;
      }
      seenBoardIds.add(bm.id);
      seenUplinkIds.add(pending.uplinkMessageId);
      const adopted: SyncedMessageRecord = {
        boardMessageId: bm.id,
        uplinkMessageId: pending.uplinkMessageId,
        ...(pending.uplinkParentId ? { uplinkParentId: pending.uplinkParentId } : {}),
        ...(pending.postedAt !== undefined ? { postedAt: pending.postedAt } : {}),
        hasEditedInRoom: false,
        ...(pending.editedAt !== undefined ? { lastObservedRoomEditedAt: pending.editedAt } : {}),
        origin: "room",
        author: pending.author,
        lastRoomBody: pending.roomBody,
        lastBoardText: pending.boardText,
        deleted: false,
        boardToRoomReactions: new Set(),
        roomToBoardReactions: new Set(),
        userOwnedRoomReactions: new Set(),
        boardActorsByEmoji: new Map(),
      };
      registerRecord(adopted);
      pendingRoomCreates.delete(pending.uplinkMessageId);
      preparedRoomUploads.delete(pending.uplinkMessageId);
      failedRoomIds.delete(pending.uplinkMessageId);
      if (eventCursor) boardCursor = eventCursor;
      if (attachReplyWatch && !pending.uplinkParentId) {
        watchRepliesFor(pending.uplinkMessageId);
      }
      stateWriter?.schedule();
      return adopted;
    }
    return null;
  };

  const reconcilePendingRoomCreates = async (attachReplyWatch: boolean): Promise<void> => {
    if (pendingRoomCreates.size === 0 || isStopped()) return;
    if (pendingReconcilePromise) {
      await pendingReconcilePromise;
      return;
    }
    const run = (async () => {
      let scanCursor = boardCursor;
      let changed = false;
      let reachedTail = false;
      const maxPages = 100;
      for (let pageIndex = 0; pageIndex < maxPages && !isStopped(); pageIndex++) {
        const qs = new URLSearchParams({
          channel: options.boardChannel,
          after: scanCursor,
          wait: "0",
        });
        const resp = await boardFetch(`${boardBase}/events?${qs.toString()}`, {
          headers: boardHeaders(false),
          signal: loopAc.signal,
        });
        if (!resp.ok) {
          throw new Error(`Vercel Board /events reconcile failed (HTTP ${resp.status})`);
        }
        const page = (await resp.json()) as { events?: BoardEventRow[]; cursor?: string };
        const rows = page.events ?? [];
        for (const row of rows) {
          if (row.type !== "message.posted" || !row.message?.id) continue;
          const evActor = row.actor?.id ?? row.message.by?.actor ?? row.message.author?.id;
          if (tryAdoptPendingRoomCreate(row.message, evActor, attachReplyWatch)) {
            changed = true;
          }
        }
        const nextCursor = typeof page.cursor === "string" && page.cursor ? page.cursor : scanCursor;
        if (rows.length === 0 || nextCursor === scanCursor) {
          reachedTail = true;
          break;
        }
        if (pendingRoomCreates.size === 0) break;
        scanCursor = nextCursor;
      }
      if (reachedTail && !isStopped()) {
        for (const pending of Array.from(pendingRoomCreates.values())) {
          if (!inFlightUplinkIds.has(pending.uplinkMessageId)) {
            pendingRoomCreates.delete(pending.uplinkMessageId);
            changed = true;
          }
        }
      }
      if (changed && stateWriter) {
        await stateWriter.flush();
      }
    })();
    pendingReconcilePromise = run;
    try {
      await run;
    } finally {
      pendingReconcilePromise = null;
    }
  };

  const forwardRoomMessage = async (msg: UplinkMessageView) => {
    await waitForBarrier(inFlightBoardToRoom);
    if (options.signal.aborted) return;
    if (inFlightUplinkIds.has(msg.messageId)) return;
    if (pendingRoomCreates.has(msg.messageId)) {
      await reconcilePendingRoomCreates(true);
      if (options.signal.aborted) return;
    }
    if (seenUplinkIds.has(msg.messageId)) {
      await reconcileExistingRoomMessage(msg);
      return;
    }
    // Preserve suppression for evicted bridged records (both roots and thread replies) AND
    // pre-bridge historical roots independently of maxSeenIds pruning, without ever suppressing
    // post-bridge undelivered messages.
    if (
      !byUplinkId.has(msg.messageId) &&
      (evictedUplinkIds.has(msg.messageId) ||
        (!msg.replyTo &&
          (baselineUplinkIds.has(msg.messageId) ||
            (roomBaselineAt !== undefined && msg.postedAt !== undefined && msg.postedAt < roomBaselineAt))))
    ) {
      seenUplinkIds.add(msg.messageId);
      return;
    }
    if (msg.deletedAt !== undefined) return;

    const { promise: done, resolve: finish } = createDeferred();
    inFlightRoomToBoard.add(done);
    inFlightUplinkIds.add(msg.messageId);
    let createdRecord: SyncedMessageRecord | undefined;
    let confirmedNotCommitted = false;
    try {
      const author = msg.asRun?.label || msg.author?.name || "Uplink";
      const boardParentId = msg.replyTo ? uplinkToBoard.get(msg.replyTo) : undefined;
      let boardAttachmentIds: string[] = [];
      let skippedRoomAttachments: SkippedAttachment[] = [];
      const currentAttKey = roomAttachmentsKey(msg.attachments);
      const cachedRoomUpload = preparedRoomUploads.get(msg.messageId);
      if (cachedRoomUpload && cachedRoomUpload.attachmentsKey === currentAttKey) {
        boardAttachmentIds = cachedRoomUpload.boardAttachmentIds;
        skippedRoomAttachments = cachedRoomUpload.skipped;
      } else {
        if (cachedRoomUpload) preparedRoomUploads.delete(msg.messageId);
        if (msg.attachments?.length && maxAttachmentBytes > 0) {
          const transferred = await transferRoomAttachmentsToBoard({
            client,
            ...(options.teamId ? { teamId: options.teamId } : {}),
            boardBase,
            boardHeaders,
            boardFetch,
            messageId: msg.messageId,
            attachments: msg.attachments,
            maxBytes: maxAttachmentBytes,
            signal: options.signal,
          });
          if (options.signal.aborted) {
            confirmedNotCommitted = true;
            return;
          }
          boardAttachmentIds = transferred.boardAttachmentIds;
          skippedRoomAttachments = transferred.skipped;
          if (boardAttachmentIds.length > 0 || skippedRoomAttachments.length > 0) {
            cacheBounded(preparedRoomUploads, msg.messageId, {
              attachmentsKey: currentAttKey,
              boardAttachmentIds,
              skipped: skippedRoomAttachments,
            });
          }
        }
      }
      const text = `${formatRoomToBoardText(author, msg.body)}${formatSkippedAttachmentsNote(skippedRoomAttachments)}`;
      const payload = boardParentId
        ? {
            re: boardParentId,
            text,
            ...(boardAttachmentIds.length ? { attachments: boardAttachmentIds } : {}),
          }
        : {
            channel: options.boardChannel,
            text,
            ...(boardAttachmentIds.length ? { attachments: boardAttachmentIds } : {}),
          };

      // Write-ahead pending-create record flushed BEFORE POST /messages so a crash between Board
      // commit and post-success state save reconciles without duplicating the Board message or
      // echoing it back into Room.
      pendingRoomCreates.set(msg.messageId, {
        uplinkMessageId: msg.messageId,
        ...(msg.replyTo ? { uplinkParentId: msg.replyTo } : {}),
        ...(boardParentId ? { boardParentId } : {}),
        author,
        roomBody: msg.body,
        boardText: text,
        ...(msg.postedAt !== undefined ? { postedAt: msg.postedAt } : {}),
        ...(msg.editedAt !== undefined ? { editedAt: msg.editedAt } : {}),
      });
      if (stateWriter) {
        try {
          await stateWriter.flush();
        } catch (err) {
          confirmedNotCommitted = true;
          throw err;
        }
      }
      if (options.signal.aborted) {
        confirmedNotCommitted = true;
        return;
      }

      const res = await boardFetch(`${boardBase}/messages`, {
        method: "POST",
        headers: boardHeaders(true),
        body: JSON.stringify(payload),
        signal: options.signal,
      });
      if (!res.ok) {
        confirmedNotCommitted = true;
        if (res.status === 400 || res.status === 404) {
          preparedRoomUploads.delete(msg.messageId);
        }
        throw new Error(`Vercel Board POST /messages failed (HTTP ${res.status}): ${await res.text()}`);
      }
      const created = (await res.json()) as {
        message?: { id?: string; by?: { actor?: string }; author?: { id?: string } };
        id?: string;
      };
      const boardMessageId = String(created.message?.id ?? created.id ?? "");
      if (!boardMessageId) {
        confirmedNotCommitted = true;
        return;
      }
      const createdActor = created.message?.by?.actor ?? created.message?.author?.id;
      if (typeof createdActor === "string" && createdActor) {
        bridgeBoardActor = createdActor;
      }

      // Mark complete only after the Board POST succeeded so transient errors remain retryable.
      pendingRoomCreates.delete(msg.messageId);
      preparedRoomUploads.delete(msg.messageId);
      seenUplinkIds.add(msg.messageId);
      seenBoardIds.add(boardMessageId);
      createdRecord = {
        boardMessageId,
        uplinkMessageId: msg.messageId,
        ...(msg.replyTo ? { uplinkParentId: msg.replyTo } : {}),
        ...(msg.postedAt !== undefined ? { postedAt: msg.postedAt } : {}),
        hasEditedInRoom: false,
        ...(msg.editedAt !== undefined ? { lastObservedRoomEditedAt: msg.editedAt } : {}),
        origin: "room",
        author,
        lastRoomBody: msg.body,
        lastBoardText: text,
        deleted: false,
        boardToRoomReactions: new Set(),
        roomToBoardReactions: new Set(),
        userOwnedRoomReactions: new Set(),
        boardActorsByEmoji: new Map(),
      };
      registerRecord(createdRecord);
      noteProcessedTopLevelRoomMessage(msg);
      if (!msg.replyTo) watchRepliesFor(msg.messageId);

      syncedCount++;
      emitSync({
        direction: "room_to_board",
        action: "posted",
        boardMessageId,
        uplinkMessageId: msg.messageId,
        ...(boardParentId ? { boardParentId } : {}),
        ...(msg.replyTo ? { uplinkParentId: msg.replyTo } : {}),
        author,
        text: msg.body,
        ...(boardAttachmentIds.length ? { attachmentCount: boardAttachmentIds.length } : {}),
        at: new Date().toISOString(),
      });
    } finally {
      if (confirmedNotCommitted) {
        pendingRoomCreates.delete(msg.messageId);
        stateWriter?.schedule();
      } else if (!createdRecord) {
        stateWriter?.schedule();
      }
      inFlightUplinkIds.delete(msg.messageId);
      inFlightRoomToBoard.delete(done);
      finish();
    }

    if (createdRecord && msg.reactions?.length) {
      await syncRoomReactionsToBoard(createdRecord, msg);
    }
  };

  const confirmRoomDeletionOrRefresh = async (
    record: SyncedMessageRecord,
    allowScrolledWatch: boolean,
  ): Promise<void> => {
    if (isStopped() || record.deleted) {
      pendingDeletionCheckIds.delete(record.uplinkMessageId);
      failedRoomIds.delete(record.uplinkMessageId);
      return;
    }
    try {
      const fetched = (await client.call(
        "messages.get",
        { ...teamArg, messageId: record.uplinkMessageId },
        { signal: loopAc.signal },
      )) as UplinkMessageView | null;
      if (fetched === null) {
        if (!(await confirmChannelAccess())) return;
        pendingDeletionCheckIds.delete(record.uplinkMessageId);
        latestRoomSnapshots.delete(record.uplinkMessageId);
        await deleteBoardMessageForRecord(record, true);
        failedRoomIds.delete(record.uplinkMessageId);
      } else if (typeof fetched === "object" && !Array.isArray(fetched)) {
        pendingDeletionCheckIds.delete(record.uplinkMessageId);
        latestRoomSnapshots.set(record.uplinkMessageId, fetched);
        if (fetched.deletedAt !== undefined) {
          await deleteBoardMessageForRecord(record, false);
          failedRoomIds.delete(record.uplinkMessageId);
        } else {
          if (allowScrolledWatch) {
            // Root scrolled past the 50-message channel window: attach a live messages.get watch
            // so future edits, reactions, and deletions still sync immediately.
            watchScrolledRoot(record);
          }
          await reconcileExistingRoomMessage(fetched);
          failedRoomIds.delete(record.uplinkMessageId);
        }
      }
    } catch (err) {
      if (isStopped()) return;
      if (err instanceof RoomApiError && err.code === "not_found") {
        try {
          if (!(await confirmChannelAccess())) return;
          pendingDeletionCheckIds.delete(record.uplinkMessageId);
          latestRoomSnapshots.delete(record.uplinkMessageId);
          await deleteBoardMessageForRecord(record, true);
          failedRoomIds.delete(record.uplinkMessageId);
        } catch (delErr) {
          if (!isStopped()) {
            failedRoomIds.add(record.uplinkMessageId);
            options.onError?.(delErr instanceof Error ? delErr : new Error(String(delErr)));
            scheduleRoomRetry();
          }
        }
      } else {
        failedRoomIds.add(record.uplinkMessageId);
        options.onError?.(err instanceof Error ? err : new Error(String(err)));
        scheduleRoomRetry();
      }
    }
  };

  const scheduleRoomRetry = () => {
    if (isStopped() || failedRoomIds.size === 0 || roomRetryTimer !== undefined) return;
    const delayMs = Math.min(5_000, 120 * 2 ** roomRetryAttempt);
    roomRetryAttempt++;
    roomRetryTimer = setTimeout(() => {
      roomRetryTimer = undefined;
      if (isStopped() || failedRoomIds.size === 0) return;
      roomChain = roomChain.then(async () => {
        for (const messageId of Array.from(failedRoomIds)) {
          if (isStopped()) break;
          const record = byUplinkId.get(messageId);
          const snap = latestRoomSnapshots.get(messageId);
          try {
            if (record && !record.deleted && pendingDeletionCheckIds.has(messageId)) {
              const allowScrolledWatch = pendingDeletionCheckIds.get(messageId) ?? false;
              await confirmRoomDeletionOrRefresh(record, allowScrolledWatch);
            } else if (record && !record.deleted && !snap) {
              if (!(await confirmChannelAccess())) break;
              await deleteBoardMessageForRecord(record, true);
              failedRoomIds.delete(messageId);
            } else if (!record && snap) {
              // Revalidate uncreated Room messages/replies before retrying POST so items deleted
              // before their first Board delivery are canceled rather than resurrected on Board.
              const latest = (await client.call(
                "messages.get",
                { ...teamArg, messageId },
                { signal: loopAc.signal },
              )) as UplinkMessageView | null;
              if (latest === null) {
                if (!(await confirmChannelAccess())) break;
                latestRoomSnapshots.delete(messageId);
                preparedRoomUploads.delete(messageId);
                pendingDeletionCheckIds.delete(messageId);
                failedRoomIds.delete(messageId);
              } else if (latest.deletedAt !== undefined) {
                latestRoomSnapshots.delete(messageId);
                preparedRoomUploads.delete(messageId);
                pendingDeletionCheckIds.delete(messageId);
                failedRoomIds.delete(messageId);
              } else {
                latestRoomSnapshots.set(messageId, latest);
                await forwardRoomMessage(latest);
                failedRoomIds.delete(messageId);
              }
            } else if (snap) {
              await forwardRoomMessage(snap);
              failedRoomIds.delete(messageId);
            } else {
              pendingDeletionCheckIds.delete(messageId);
              failedRoomIds.delete(messageId);
            }
          } catch (err) {
            if (!isStopped()) {
              if (err instanceof RoomApiError && err.code === "not_found" && !record) {
                try {
                  if (await confirmChannelAccess()) {
                    latestRoomSnapshots.delete(messageId);
                    pendingDeletionCheckIds.delete(messageId);
                    failedRoomIds.delete(messageId);
                  }
                } catch (accErr) {
                  if (!isStopped()) {
                    options.onError?.(accErr instanceof Error ? accErr : new Error(String(accErr)));
                  }
                }
              } else {
                options.onError?.(err instanceof Error ? err : new Error(String(err)));
              }
            }
          }
        }
        if (failedRoomIds.size === 0) {
          roomRetryAttempt = 0;
          syncHighWaterFromObserved();
        } else {
          scheduleRoomRetry();
        }
      });
    }, delayMs);
  };

  const watchScrolledRoot = (record: SyncedMessageRecord) => {
    if (
      isStopped() ||
      record.deleted ||
      scrolledRootUnwatches.has(record.uplinkMessageId)
    ) {
      return;
    }
    const rootId = record.uplinkMessageId;
    const unwatch = watchFn(
      "messages.get",
      { ...teamArg, messageId: rootId },
      (raw) => {
        roomChain = roomChain.then(async () => {
          if (isStopped() || record.deleted) return;
          if (raw === null) {
            try {
              if (!(await confirmChannelAccess())) return;
              pendingDeletionCheckIds.delete(rootId);
              latestRoomSnapshots.delete(rootId);
              await deleteBoardMessageForRecord(record, true);
              failedRoomIds.delete(rootId);
            } catch (err) {
              if (!isStopped()) {
                pendingDeletionCheckIds.set(rootId, false);
                failedRoomIds.add(rootId);
                options.onError?.(err instanceof Error ? err : new Error(String(err)));
                scheduleRoomRetry();
              }
            }
            return;
          }
          if (typeof raw === "object" && !Array.isArray(raw) && "messageId" in raw) {
            const view = raw as UplinkMessageView;
            pendingDeletionCheckIds.delete(rootId);
            latestRoomSnapshots.set(view.messageId, view);
            try {
              await forwardRoomMessage(view);
              failedRoomIds.delete(view.messageId);
            } catch (err) {
              if (!isStopped()) {
                failedRoomIds.add(view.messageId);
                options.onError?.(err instanceof Error ? err : new Error(String(err)));
                scheduleRoomRetry();
              }
            }
          }
        });
      },
      (err) => {
        if (isStopped()) return;
        if (err instanceof RoomApiError && err.code === "not_found") {
          roomChain = roomChain.then(async () => {
            if (isStopped() || record.deleted) return;
            try {
              if (!(await confirmChannelAccess())) return;
              pendingDeletionCheckIds.delete(rootId);
              latestRoomSnapshots.delete(rootId);
              await deleteBoardMessageForRecord(record, true);
              failedRoomIds.delete(rootId);
            } catch (delErr) {
              if (!isStopped()) {
                pendingDeletionCheckIds.set(rootId, false);
                failedRoomIds.add(rootId);
                options.onError?.(delErr instanceof Error ? delErr : new Error(String(delErr)));
                scheduleRoomRetry();
              }
            }
          });
          return;
        }
        options.onError?.(err);
      },
    );
    scrolledRootUnwatches.set(rootId, unwatch);
  };

  type RoomSnapshotScope = { kind: "channel" } | { kind: "replies"; rootUplinkId: string };

  const reconcileHardDeletedRoomMessages = async (
    list: UplinkMessageView[],
    scope: RoomSnapshotScope,
  ) => {
    await waitForBarrier(inFlightBoardToRoom);
    if (isStopped()) return;
    const present = new Set(list.map((m) => m.messageId));

    // Cancel pending create retries for messages/replies deleted in Room before first Board delivery.
    for (const failedId of Array.from(failedRoomIds)) {
      if (isStopped()) break;
      if (byUplinkId.has(failedId) || present.has(failedId)) continue;
      const snap = latestRoomSnapshots.get(failedId);
      if (!snap) continue;
      const inScope =
        scope.kind === "channel"
          ? snap.replyTo === undefined && list.length < 50
          : snap.replyTo === scope.rootUplinkId;
      if (!inScope) continue;
      try {
        const fetched = (await client.call(
          "messages.get",
          { ...teamArg, messageId: failedId },
          { signal: loopAc.signal },
        )) as UplinkMessageView | null;
        if (fetched === null) {
          if (!(await confirmChannelAccess())) break;
          latestRoomSnapshots.delete(failedId);
          pendingDeletionCheckIds.delete(failedId);
          failedRoomIds.delete(failedId);
        } else if (fetched.deletedAt !== undefined) {
          latestRoomSnapshots.delete(failedId);
          pendingDeletionCheckIds.delete(failedId);
          failedRoomIds.delete(failedId);
        }
      } catch (err) {
        if (isStopped()) break;
        if (err instanceof RoomApiError && err.code === "not_found") {
          try {
            if (await confirmChannelAccess()) {
              latestRoomSnapshots.delete(failedId);
              pendingDeletionCheckIds.delete(failedId);
              failedRoomIds.delete(failedId);
            }
          } catch {
            // Keep failedId queued; scheduleRoomRetry will revalidate on next backoff attempt.
          }
        }
      }
    }

    for (const record of Array.from(byUplinkId.values())) {
      if (isStopped()) break;
      if (record.deleted || inFlightUplinkIds.has(record.uplinkMessageId)) continue;
      if (present.has(record.uplinkMessageId)) {
        if (scope.kind === "channel") stopScrolledRootWatch(record.uplinkMessageId);
        continue;
      }
      if (scope.kind === "channel") {
        if (record.uplinkParentId !== undefined) continue;
        // Already being watched directly after scrolling past the 50-message channel window.
        if (scrolledRootUnwatches.has(record.uplinkMessageId)) continue;
      } else {
        if (record.uplinkParentId !== scope.rootUplinkId) continue;
      }

      // Confirm hard deletion via messages.get so window pagination or partial snapshots never
      // produce false deletes (Uplink Room removes messages with 0 replies rather than tombstoning).
      const allowScrolledWatch = scope.kind === "channel" && list.length >= 50;
      pendingDeletionCheckIds.set(record.uplinkMessageId, allowScrolledWatch);
      await confirmRoomDeletionOrRefresh(record, allowScrolledWatch);
    }
  };

  const enqueueRoomSnapshot = (list: UplinkMessageView[], scope: RoomSnapshotScope) => {
    roomChain = roomChain.then(async () => {
      if (isStopped()) return;
      for (const item of list) {
        if (isStopped()) break;
        pendingDeletionCheckIds.delete(item.messageId);
        latestRoomSnapshots.set(item.messageId, item);
        try {
          await forwardRoomMessage(item);
          failedRoomIds.delete(item.messageId);
        } catch (err) {
          if (!isStopped()) {
            failedRoomIds.add(item.messageId);
            options.onError?.(err instanceof Error ? err : new Error(String(err)));
            scheduleRoomRetry();
          }
        }
      }
      if (!isStopped()) {
        await reconcileHardDeletedRoomMessages(list, scope);
      }
      if (failedRoomIds.size === 0) {
        roomRetryAttempt = 0;
        syncHighWaterFromObserved();
      }
    });
  };

  const watchRepliesFor = (rootUplinkId: string) => {
    if (isStopped() || replyUnwatches.has(rootUplinkId)) return;
    const unwatch = watchFn(
      "messages.replies",
      { ...teamArg, messageId: rootUplinkId },
      (raw) => {
        const list = Array.isArray(raw) ? (raw as UplinkMessageView[]) : [];
        enqueueRoomSnapshot(list, { kind: "replies", rootUplinkId });
      },
      (err) => {
        if (isStopped()) return;
        if (err instanceof RoomApiError && err.code === "not_found") {
          stopReplyWatch(rootUplinkId);
          // Distinguish root hard-deletion (after deleting the last reply under a tombstoned root)
          // from losing access to a private channel before deleting any Board copies.
          roomChain = roomChain.then(async () => {
            if (isStopped()) return;
            try {
              if (!(await confirmChannelAccess())) return;
            } catch (accErr) {
              if (!isStopped()) {
                for (const record of byUplinkId.values()) {
                  if (!record.deleted && record.uplinkParentId === rootUplinkId) {
                    pendingDeletionCheckIds.set(record.uplinkMessageId, false);
                    failedRoomIds.add(record.uplinkMessageId);
                  }
                }
                const rootRecord = byUplinkId.get(rootUplinkId);
                if (rootRecord && !rootRecord.deleted) {
                  pendingDeletionCheckIds.set(rootUplinkId, false);
                  failedRoomIds.add(rootUplinkId);
                }
                options.onError?.(accErr instanceof Error ? accErr : new Error(String(accErr)));
                scheduleRoomRetry();
              }
              return;
            }
            await reconcileHardDeletedRoomMessages([], { kind: "replies", rootUplinkId });
            const rootRecord = byUplinkId.get(rootUplinkId);
            if (rootRecord && !rootRecord.deleted) {
              pendingDeletionCheckIds.set(rootUplinkId, false);
              await confirmRoomDeletionOrRefresh(rootRecord, false);
            }
            if (failedRoomIds.size === 0) {
              roomRetryAttempt = 0;
            }
          });
          return;
        }
        options.onError?.(err);
      },
    );
    replyUnwatches.set(rootUplinkId, unwatch);
  };

  // 3. Initialize task bridge Phase 1 (hydrate persisted mappings or baseline existing tasks).
  //    Phase 2 (`startLive()`) runs AFTER offline Board `/events` drain so offline Board task
  //    events never race with outbound Room task catch-up.
  taskBridge = options.syncTasks
    ? createBoardTaskBridge(client, {
        boardBase,
        boardChannel: options.boardChannel,
        boardHeaders,
        boardFetch,
        watchFn,
        teamArg,
        ...(options.projectId ? { projectId: options.projectId } : {}),
        signal: options.signal,
        seenBoardIds,
        inFlightBoardToRoom,
        inFlightRoomToBoard,
        getBridgeBoardActor: () => bridgeBoardActor,
        ...(loadedState?.tasks ? { initialState: loadedState.tasks } : {}),
        onStateChanged: () => stateWriter?.schedule(),
        ...(options.onTaskSync ? { onTaskSync: options.onTaskSync } : {}),
        ...(options.onError ? { onError: options.onError } : {}),
      })
    : null;
  if (taskBridge) {
    try {
      await taskBridge.restore();
      if (!loadedState?.tasks) {
        taskBoardCursor = boardCursor;
      }
      if ((!loadedState?.tasks || !loadedState.tasks.claimKey) && stateWriter && !options.signal.aborted) {
        await stateWriter.flush();
      }
    } catch (err) {
      if (options.signal.aborted) return { syncedCount: 0 };
      throw err;
    }
  }
  if (options.signal.aborted) {
    taskBridge?.stop();
    return { syncedCount: 0 };
  }

  const catchUpOfflineRoomMessages = async () => {
    if (isStopped()) return;
    const boundaryAt = roomHighWaterAt ?? roomBaselineAt;
    const collected: UplinkMessageView[] = [];
    const collectedIds = new Set<string>();
    const seenCursors = new Set<string>();
    let cursor: string | null = null;
    let wasPaginated = false;

    while (!isStopped()) {
      let raw: unknown;
      try {
        raw = await client.call(
          "messages.list",
          { ...teamArg, channelId: options.uplinkChannelId, cursor, limit: 50 },
          { signal: loopAc.signal },
        );
      } catch (err) {
        if (isStopped()) return;
        if (
          err instanceof RoomApiError &&
          (err.code === "not_found" || err.code === "forbidden" || err.code === "unauthenticated")
        ) {
          stopAllRoomWatchesForAccessLoss(err);
          return;
        }
        throw err;
      }
      if (isStopped()) return;

      if (Array.isArray(raw)) {
        for (const item of raw as UplinkMessageView[]) {
          if (!collectedIds.has(item.messageId)) {
            collectedIds.add(item.messageId);
            collected.push(item);
          }
        }
        break;
      }

      const pageObj = raw as {
        page?: UplinkMessageView[];
        continueCursor?: string;
        isDone?: boolean;
      };
      wasPaginated = true;
      const pageItems = Array.isArray(pageObj.page) ? pageObj.page : [];
      let hitBoundary = false;
      for (const item of pageItems) {
        if (!collectedIds.has(item.messageId)) {
          collectedIds.add(item.messageId);
          collected.push(item);
        }
        if (
          (roomHighWaterId !== undefined && item.messageId === roomHighWaterId) ||
          (boundaryAt !== undefined && item.postedAt !== undefined && item.postedAt < boundaryAt)
        ) {
          hitBoundary = true;
        }
      }
      if (
        pageObj.isDone ||
        hitBoundary ||
        pageItems.length === 0 ||
        typeof pageObj.continueCursor !== "string" ||
        !pageObj.continueCursor ||
        seenCursors.has(pageObj.continueCursor)
      ) {
        break;
      }
      seenCursors.add(pageObj.continueCursor);
      cursor = pageObj.continueCursor;
    }

    // Never forward a partial newest-first slice if stopped mid-pagination, so high-water never
    // advances past unprocessed older offline messages.
    if (isStopped()) return;

    if (wasPaginated) collected.reverse();

    for (const item of collected) {
      if (isStopped()) break;
      pendingDeletionCheckIds.delete(item.messageId);
      latestRoomSnapshots.set(item.messageId, item);
      try {
        await forwardRoomMessage(item);
        failedRoomIds.delete(item.messageId);
      } catch (err) {
        if (!isStopped()) {
          failedRoomIds.add(item.messageId);
          options.onError?.(err instanceof Error ? err : new Error(String(err)));
          scheduleRoomRetry();
        }
      }
    }
    if (failedRoomIds.size === 0) {
      roomRetryAttempt = 0;
      syncHighWaterFromObserved();
    }
  };

  const processBoardEventPage = async (
    page: { events?: BoardEventRow[]; cursor?: string },
    attachReplyWatch: boolean,
  ): Promise<{ failedRow: boolean }> => {
    let failedRow = false;

    for (const row of page.events ?? []) {
      if (isStopped()) break;
      if (taskBridge && row.type.startsWith("task.")) {
        try {
          await taskBridge.handleBoardEvent(row);
          if (row.cursor) {
            boardCursor = row.cursor;
            taskBoardCursor = row.cursor;
          }
          stateWriter?.schedule();
        } catch (err) {
          if (options.signal.aborted) break;
          options.onError?.(err instanceof Error ? err : new Error(String(err)));
          failedRow = true;
          break;
        }
        continue;
      }
      if (row.type === "message.edited") {
        if (taskBridge) {
          let handledByTaskBridge = false;
          try {
            handledByTaskBridge = await taskBridge.handleBoardEvent(row);
          } catch (err) {
            if (options.signal.aborted) break;
            options.onError?.(err instanceof Error ? err : new Error(String(err)));
            failedRow = true;
            break;
          }
          if (handledByTaskBridge) {
            if (row.cursor) {
              boardCursor = row.cursor;
              taskBoardCursor = row.cursor;
            }
            stateWriter?.schedule();
            continue;
          }
        }
        await waitForBarrier(inFlightRoomToBoard);
        if (options.signal.aborted) break;
        const boardMessageId = String(row.payload?.id ?? row.message?.id ?? "");
        const record = byBoardId.get(boardMessageId);
        const nextText =
          typeof row.payload?.text === "string"
            ? row.payload.text
            : typeof row.message?.text === "string"
              ? row.message.text
              : undefined;
        if (!record || record.deleted || nextText === undefined) {
          if (row.cursor) boardCursor = row.cursor;
          continue;
        }
        const editKey = `${boardMessageId}|${nextText}`;
        const pendingEdit = pendingBoardSelfEdits.get(editKey) ?? 0;
        const editActor =
          typeof row.payload?.by?.actor === "string"
            ? row.payload.by.actor
            : typeof row.actor?.id === "string"
              ? row.actor.id
              : "";
        const mayBeBridge =
          bridgeBoardActor === undefined || !editActor || editActor === bridgeBoardActor;
        if (pendingEdit > 0 && mayBeBridge) {
          const wasAmbiguous = ambiguousSelfEdits.delete(editKey);
          if (wasAmbiguous) {
            record.lastBoardText = nextText;
            const snap = latestRoomSnapshots.get(record.uplinkMessageId);
            if (snap && formatRoomToBoardText(record.author, snap.body) === nextText) {
              record.lastRoomBody = snap.body;
              if (snap.editedAt !== undefined) {
                record.lastObservedRoomEditedAt = Math.max(
                  record.lastObservedRoomEditedAt ?? 0,
                  snap.editedAt,
                );
              }
            }
          }
          // Advance cursor BEFORE decrementing counter so the checkpoint snapshot commits both together.
          if (row.cursor) boardCursor = row.cursor;
          bumpPendingSelfEdit(editKey, -1);
          continue;
        }
        if (nextText === record.lastBoardText) {
          if (row.cursor) boardCursor = row.cursor;
          continue;
        }
        const nextRoomBody = formatBoardToRoomBody(record.author, nextText);
        const { promise: done, resolve: finish } = createDeferred();
        inFlightBoardToRoom.add(done);
        try {
          await client.call(
            "messages.edit",
            { ...teamArg, messageId: record.uplinkMessageId, body: nextRoomBody },
            { signal: options.signal },
          );
          record.hasEditedInRoom = true;
          record.lastBoardText = nextText;
          record.lastRoomBody = nextRoomBody;
          // Capture the server-assigned editedAt version so older queued snapshots are rejected
          // while legitimate newer reverts back to a previous body still propagate.
          try {
            const postEdit = (await client.call(
              "messages.get",
              { ...teamArg, messageId: record.uplinkMessageId },
              { signal: options.signal },
            )) as UplinkMessageView | null;
            if (postEdit && typeof postEdit.editedAt === "number") {
              record.lastObservedRoomEditedAt = Math.max(
                record.lastObservedRoomEditedAt ?? 0,
                postEdit.editedAt,
              );
            }
          } catch {
            // Best-effort version read; hasEditedInRoom still rejects pre-edit snapshots.
          }
          if (row.cursor) boardCursor = row.cursor;
          syncedCount++;
          emitSync({
            direction: "board_to_room",
            action: "edited",
            boardMessageId,
            uplinkMessageId: record.uplinkMessageId,
            author: record.author,
            text: nextText,
            at: new Date().toISOString(),
          });
        } catch (err) {
          if (options.signal.aborted) break;
          if (err instanceof RoomApiError && err.code === "not_found") {
            if (row.cursor) boardCursor = row.cursor;
            markRecordDeleted(record, true);
          } else if (err instanceof RoomApiError && (err.code === "forbidden" || err.code === "invalid")) {
            // Room copy is authored by another Room member or invalid; record text and keep advancing.
            record.lastBoardText = nextText;
            if (row.cursor) boardCursor = row.cursor;
          } else {
            options.onError?.(err instanceof Error ? err : new Error(String(err)));
            failedRow = true;
            break;
          }
        } finally {
          inFlightBoardToRoom.delete(done);
          finish();
        }
        continue;
      }

      if (row.type === "message.deleted") {
        await waitForBarrier(inFlightRoomToBoard);
        if (options.signal.aborted) break;
        const boardMessageId = String(row.payload?.id ?? row.message?.id ?? "");
        const record = byBoardId.get(boardMessageId);
        if (!record || record.deleted) {
          if (row.cursor) boardCursor = row.cursor;
          continue;
        }
        const { promise: done, resolve: finish } = createDeferred();
        inFlightBoardToRoom.add(done);
        try {
          await client.call(
            "messages.delete",
            { ...teamArg, messageId: record.uplinkMessageId },
            { signal: options.signal },
          );
          if (row.cursor) boardCursor = row.cursor;
          markRecordDeleted(record, false);
          syncedCount++;
          emitSync({
            direction: "board_to_room",
            action: "deleted",
            boardMessageId,
            uplinkMessageId: record.uplinkMessageId,
            author: record.author,
            text: "",
            at: new Date().toISOString(),
          });
        } catch (err) {
          if (options.signal.aborted) break;
          if (err instanceof RoomApiError && (err.code === "not_found" || err.code === "forbidden")) {
            if (row.cursor) boardCursor = row.cursor;
            markRecordDeleted(record, err.code === "not_found");
          } else {
            options.onError?.(err instanceof Error ? err : new Error(String(err)));
            failedRow = true;
            break;
          }
        } finally {
          inFlightBoardToRoom.delete(done);
          finish();
        }
        continue;
      }

      if (row.type === "reaction.added" || row.type === "reaction.removed") {
        await waitForBarrier(inFlightRoomToBoard);
        if (options.signal.aborted) break;
        const boardMessageId = String(row.payload?.id ?? row.message?.id ?? "");
        const rawEmoji = typeof row.payload?.emoji === "string" ? row.payload.emoji : "";
        const canonical = canonicalBoardEmoji(rawEmoji);
        const unicode = canonical ? boardEmojiToUnicode(canonical) : null;
        const record = byBoardId.get(boardMessageId);
        if (!record || record.deleted || !canonical || !unicode) {
          if (row.cursor) boardCursor = row.cursor;
          continue;
        }
        const eventActor =
          typeof row.payload?.by?.actor === "string"
            ? row.payload.by.actor
            : typeof row.actor?.id === "string"
              ? row.actor.id
              : "";
        const selfKey = `${boardMessageId}|${canonical}|${row.type === "reaction.removed" ? "removed" : "added"}`;
        const pendingSelf = pendingBoardSelfReactions.get(selfKey) ?? 0;
        const isKnownExternal = Boolean(eventActor) && knownExternalBoardActors.has(eventActor);
        const mayBeBridge =
          bridgeBoardActor !== undefined
            ? !eventActor || eventActor === bridgeBoardActor
            : !isKnownExternal;
        if (pendingSelf > 0 && mayBeBridge) {
          const wasAmbiguous = ambiguousSelfReactions.delete(selfKey);
          if (wasAmbiguous) {
            if (row.type === "reaction.removed") record.roomToBoardReactions.delete(canonical);
            else record.roomToBoardReactions.add(canonical);
          }
          // Advance cursor BEFORE decrementing counter so the checkpoint snapshot commits both together.
          if (row.cursor) boardCursor = row.cursor;
          bumpPendingSelfReaction(selfKey, -1);
          continue;
        }

        const actorKey = eventActor || "__board_user__";
        const existingActors = record.boardActorsByEmoji.get(canonical) ?? new Set<string>();
        const reactorName = row.actor?.name ?? row.actor?.handle ?? "Board";

        if (row.type === "reaction.added") {
          if (record.boardToRoomReactions.has(canonical) || record.userOwnedRoomReactions.has(canonical)) {
            existingActors.add(actorKey);
            record.boardActorsByEmoji.set(canonical, existingActors);
            if (row.cursor) boardCursor = row.cursor;
            continue;
          }
          const { promise: done, resolve: finish } = createDeferred();
          inFlightBoardToRoom.add(done);
          try {
            await client.call(
              "messages.react",
              { ...teamArg, messageId: record.uplinkMessageId, emoji: unicode },
              { signal: options.signal },
            );
            const nextActors = new Set(existingActors);
            nextActors.add(actorKey);
            record.boardActorsByEmoji.set(canonical, nextActors);
            record.boardToRoomReactions.add(canonical);
            if (row.cursor) boardCursor = row.cursor;
            syncedCount++;
            emitSync({
              direction: "board_to_room",
              action: "reaction_added",
              boardMessageId,
              uplinkMessageId: record.uplinkMessageId,
              author: reactorName,
              text: "",
              emoji: unicode,
              at: new Date().toISOString(),
            });
          } catch (err) {
            if (options.signal.aborted) break;
            if (err instanceof RoomApiError && err.code === "not_found") {
              if (row.cursor) boardCursor = row.cursor;
              markRecordDeleted(record, true);
            } else if (
              err instanceof RoomApiError &&
              (err.code === "invalid" || err.code === "forbidden")
            ) {
              if (row.cursor) boardCursor = row.cursor;
            } else {
              options.onError?.(err instanceof Error ? err : new Error(String(err)));
              failedRow = true;
              break;
            }
          } finally {
            inFlightBoardToRoom.delete(done);
            finish();
          }
          continue;
        }

        // reaction.removed
        const remaining = new Set(existingActors);
        remaining.delete(actorKey);
        if (remaining.size > 0 || !record.boardToRoomReactions.has(canonical)) {
          if (remaining.size > 0) record.boardActorsByEmoji.set(canonical, remaining);
          else record.boardActorsByEmoji.delete(canonical);
          if (row.cursor) boardCursor = row.cursor;
          continue;
        }
        const { promise: done, resolve: finish } = createDeferred();
        inFlightBoardToRoom.add(done);
        try {
          await client.call(
            "messages.unreact",
            { ...teamArg, messageId: record.uplinkMessageId, emoji: unicode },
            { signal: options.signal },
          );
          record.boardActorsByEmoji.delete(canonical);
          record.boardToRoomReactions.delete(canonical);
          if (row.cursor) boardCursor = row.cursor;
          syncedCount++;
          emitSync({
            direction: "board_to_room",
            action: "reaction_removed",
            boardMessageId,
            uplinkMessageId: record.uplinkMessageId,
            author: reactorName,
            text: "",
            emoji: unicode,
            at: new Date().toISOString(),
          });
        } catch (err) {
          if (options.signal.aborted) break;
          if (err instanceof RoomApiError && err.code === "not_found") {
            record.boardActorsByEmoji.delete(canonical);
            record.boardToRoomReactions.delete(canonical);
            if (row.cursor) boardCursor = row.cursor;
            markRecordDeleted(record, true);
          } else if (
            err instanceof RoomApiError &&
            (err.code === "invalid" || err.code === "forbidden")
          ) {
            record.boardActorsByEmoji.delete(canonical);
            record.boardToRoomReactions.delete(canonical);
            if (row.cursor) boardCursor = row.cursor;
          } else {
            options.onError?.(err instanceof Error ? err : new Error(String(err)));
            failedRow = true;
            break;
          }
        } finally {
          inFlightBoardToRoom.delete(done);
          finish();
        }
        continue;
      }

      if (row.type !== "message.posted" || !row.message?.id) {
        if (row.cursor) boardCursor = row.cursor;
        continue;
      }
      await waitForBarrier(inFlightRoomToBoard);
      if (options.signal.aborted) break;
      if (taskBridge) {
        try {
          await taskBridge.reconcilePendingCreates();
        } catch (err) {
          if (options.signal.aborted) break;
          options.onError?.(err instanceof Error ? err : new Error(String(err)));
          failedRow = true;
          break;
        }
      }
      const bm = row.message;
      if (seenBoardIds.has(bm.id)) {
        const existing = byBoardId.get(bm.id);
        if (existing?.origin === "room") {
          const actor = row.actor?.id ?? bm.by?.actor ?? bm.author?.id;
          if (typeof actor === "string" && actor) bridgeBoardActor = actor;
        }
        if (row.cursor) boardCursor = row.cursor;
        continue;
      }
      if (pendingRoomCreates.size > 0) {
        const evActor = row.actor?.id ?? bm.by?.actor ?? bm.author?.id;
        if (tryAdoptPendingRoomCreate(bm, evActor, attachReplyWatch, row.cursor)) {
          continue;
        }
      }
      if (bm.deleted) {
        seenBoardIds.add(bm.id);
        pendingBoardCreates.delete(bm.id);
        reconciledUnmatchedPendingBoardIds.delete(bm.id);
        preparedBoardUploads.delete(bm.id);
        if (row.cursor) boardCursor = row.cursor;
        continue;
      }

      const author = bm.author?.name ?? bm.author?.handle ?? "Board";
      const externalActor = row.actor?.id ?? bm.by?.actor ?? bm.author?.id;
      if (typeof externalActor === "string" && externalActor && externalActor !== bridgeBoardActor) {
        knownExternalBoardActors.add(externalActor);
      }
      const boardParentId = bm.re ?? bm.replyTo ?? undefined;
      const uplinkParentId = boardParentId ? boardToUplink.get(boardParentId) : undefined;
      const idempotencyKey = boardIdempotencyKey(
        boardBase,
        options.boardChannel,
        options.uplinkChannelId,
        bm.id,
      );

      // If an earlier attempt timed out after writing pendingBoardCreates, reconcile against
      // live Room history first so retries never conflict or re-upload already-committed messages.
      if (pendingBoardCreates.has(bm.id) && !reconciledUnmatchedPendingBoardIds.has(bm.id)) {
        try {
          await reconcilePendingBoardCreates();
        } catch (err) {
          if (options.signal.aborted) break;
          options.onError?.(err instanceof Error ? err : new Error(String(err)));
          failedRow = true;
          break;
        }
        if (seenBoardIds.has(bm.id)) {
          preparedBoardUploads.delete(bm.id);
          reconciledUnmatchedPendingBoardIds.delete(bm.id);
          if (row.cursor) boardCursor = row.cursor;
          continue;
        }
      }

      let uploadedAttachments: UploadedAttachment[] = [];
      let body = formatBoardToRoomBody(author, bm.text);
      const cachedBoardUpload = preparedBoardUploads.get(bm.id);
      if (cachedBoardUpload) {
        uploadedAttachments = cachedBoardUpload.attachments;
        body = cachedBoardUpload.roomBody;
      } else if (bm.attachments?.length && maxAttachmentBytes > 0) {
        try {
          const transferred = await transferBoardAttachmentsToRoom({
            client,
            ...(options.teamId ? { teamId: options.teamId } : {}),
            boardBase,
            boardHeaders,
            boardFetch,
            attachments: bm.attachments,
            maxBytes: maxAttachmentBytes,
            signal: options.signal,
          });
          if (options.signal.aborted) break;
          uploadedAttachments = transferred.uploaded;
          body = `${formatBoardToRoomBody(author, bm.text)}${formatSkippedAttachmentsNote(transferred.skipped)}`;
          if (uploadedAttachments.length > 0 || transferred.skipped.length > 0) {
            cacheBounded(preparedBoardUploads, bm.id, {
              attachments: uploadedAttachments,
              roomBody: body,
            });
          }
        } catch (err) {
          if (options.signal.aborted) break;
          options.onError?.(err instanceof Error ? err : new Error(String(err)));
          failedRow = true;
          break;
        }
      }

      const { promise: done, resolve: finish } = createDeferred();
      inFlightBoardToRoom.add(done);
      let committed = false;
      let confirmedNotCommitted = false;
      try {
        // Write-ahead pending inbound create flushed BEFORE messages.post (including prepared
        // attachment arguments) so crash recovery replays the exact original request & fingerprint
        // even if the committed Room message was deleted before restart.
        pendingBoardCreates.set(bm.id, {
          boardMessageId: bm.id,
          ...(boardParentId ? { boardParentId } : {}),
          ...(uplinkParentId ? { uplinkParentId } : {}),
          author,
          boardText: bm.text,
          roomBody: body,
          ...(uploadedAttachments.length ? { attachments: uploadedAttachments } : {}),
          ...(row.cursor ? { cursor: row.cursor } : {}),
        });
        reconciledUnmatchedPendingBoardIds.delete(bm.id);
        if (stateWriter) {
          try {
            await stateWriter.flush();
          } catch (err) {
            confirmedNotCommitted = true;
            throw err;
          }
        }
        if (options.signal.aborted) {
          confirmedNotCommitted = true;
          break;
        }
        const uplinkMessageId = (await client.call(
          "messages.post",
          {
            ...teamArg,
            channelId: options.uplinkChannelId,
            body,
            ...(uplinkParentId ? { replyTo: uplinkParentId } : {}),
            ...(uploadedAttachments.length ? { attachments: uploadedAttachments } : {}),
            idempotencyKey,
          },
          { signal: options.signal },
        )) as string;

        committed = true;
        pendingBoardCreates.delete(bm.id);
        reconciledUnmatchedPendingBoardIds.delete(bm.id);
        preparedBoardUploads.delete(bm.id);
        seenBoardIds.add(bm.id);
        seenUplinkIds.add(uplinkMessageId);
        registerRecord({
          boardMessageId: bm.id,
          uplinkMessageId,
          ...(uplinkParentId ? { uplinkParentId } : {}),
          hasEditedInRoom: false,
          origin: "board",
          author,
          lastRoomBody: body,
          lastBoardText: bm.text,
          deleted: false,
          boardToRoomReactions: new Set(),
          roomToBoardReactions: new Set(),
          userOwnedRoomReactions: new Set(),
          boardActorsByEmoji: new Map(),
        });
        if (row.cursor) boardCursor = row.cursor;
        if (attachReplyWatch && !uplinkParentId) watchRepliesFor(uplinkMessageId);

        syncedCount++;
        emitSync({
          direction: "board_to_room",
          action: "posted",
          boardMessageId: bm.id,
          uplinkMessageId,
          ...(boardParentId ? { boardParentId } : {}),
          ...(uplinkParentId ? { uplinkParentId } : {}),
          author,
          text: bm.text,
          ...(uploadedAttachments.length ? { attachmentCount: uploadedAttachments.length } : {}),
          at: new Date().toISOString(),
        });
      } catch (err) {
        if (
          err instanceof RoomApiError &&
          (err.code === "invalid" || err.code === "forbidden" || err.code === "not_found")
        ) {
          confirmedNotCommitted = true;
          preparedBoardUploads.delete(bm.id);
        } else if (err instanceof RoomApiError && err.code === "conflict") {
          preparedBoardUploads.delete(bm.id);
        }
        if (options.signal.aborted) break;
        options.onError?.(err instanceof Error ? err : new Error(String(err)));
        failedRow = true;
        break;
      } finally {
        if (confirmedNotCommitted) {
          pendingBoardCreates.delete(bm.id);
          reconciledUnmatchedPendingBoardIds.delete(bm.id);
          stateWriter?.schedule();
        } else if (!committed) {
          stateWriter?.schedule();
        }
        inFlightBoardToRoom.delete(done);
        finish();
      }
    }

    if (failedRow) {
      stateWriter?.schedule();
      return { failedRow: true };
    }
    if (!isStopped() && typeof page.cursor === "string" && page.cursor && page.cursor !== boardCursor) {
      boardCursor = page.cursor;
      stateWriter?.schedule();
    }
    return { failedRow: false };
  };

  /**
   * Reconciles write-ahead inbound Board->Room creates against live Uplink Room history before
   * Board replay or outbound Room catch-up runs, so crash recovery remains duplicate-free even
   * after the backend's 24-hour idempotency retention window expires.
   */
  const reconcilePendingBoardCreates = async (): Promise<void> => {
    if (pendingBoardCreates.size === 0 || isStopped()) return;
    const pendingList = Array.from(pendingBoardCreates.values());
    const needsRoots = pendingList.some((p) => !p.uplinkParentId);
    const parentIds = new Set(
      pendingList.map((p) => p.uplinkParentId).filter((id): id is string => Boolean(id)),
    );

    const rootCandidates: UplinkMessageView[] = [];
    if (needsRoots) {
      const boundaryAt = roomHighWaterAt ?? roomBaselineAt;
      const seenIds = new Set<string>();
      const seenCursors = new Set<string>();
      let cursor: string | null = null;
      let wasPaginated = false;
      while (!isStopped()) {
        const raw = await client.call(
          "messages.list",
          { ...teamArg, channelId: options.uplinkChannelId, cursor, limit: 50 },
          { signal: loopAc.signal },
        );
        if (isStopped()) return;
        if (Array.isArray(raw)) {
          for (const item of raw as UplinkMessageView[]) {
            if (!seenIds.has(item.messageId)) {
              seenIds.add(item.messageId);
              rootCandidates.push(item);
            }
          }
          break;
        }
        const pageObj = raw as {
          page?: UplinkMessageView[];
          continueCursor?: string;
          isDone?: boolean;
        };
        wasPaginated = true;
        const pageItems = Array.isArray(pageObj.page) ? pageObj.page : [];
        let hitBoundary = false;
        for (const item of pageItems) {
          if (!seenIds.has(item.messageId)) {
            seenIds.add(item.messageId);
            rootCandidates.push(item);
          }
          if (
            (roomHighWaterId !== undefined && item.messageId === roomHighWaterId) ||
            (boundaryAt !== undefined && item.postedAt !== undefined && item.postedAt < boundaryAt)
          ) {
            hitBoundary = true;
          }
        }
        if (
          pageObj.isDone ||
          hitBoundary ||
          pageItems.length === 0 ||
          typeof pageObj.continueCursor !== "string" ||
          !pageObj.continueCursor ||
          seenCursors.has(pageObj.continueCursor)
        ) {
          break;
        }
        seenCursors.add(pageObj.continueCursor);
        cursor = pageObj.continueCursor;
      }
      if (isStopped()) return;
      if (wasPaginated) rootCandidates.reverse();
    }

    const repliesByParent = new Map<string, UplinkMessageView[]>();
    for (const parentId of parentIds) {
      if (isStopped()) return;
      try {
        const raw = await client.call(
          "messages.replies",
          { ...teamArg, messageId: parentId },
          { signal: loopAc.signal },
        );
        if (Array.isArray(raw)) {
          repliesByParent.set(parentId, raw as UplinkMessageView[]);
        }
      } catch (err) {
        if (err instanceof RoomApiError && err.code === "not_found") {
          repliesByParent.set(parentId, []);
        } else {
          throw err;
        }
      }
    }
    if (isStopped()) return;

    let changed = false;
    for (const pending of pendingList) {
      if (seenBoardIds.has(pending.boardMessageId) || byBoardId.has(pending.boardMessageId)) {
        pendingBoardCreates.delete(pending.boardMessageId);
        changed = true;
        continue;
      }
      const pool = pending.uplinkParentId
        ? (repliesByParent.get(pending.uplinkParentId) ?? [])
        : rootCandidates;
      const match = pool.find(
        (m) =>
          !byUplinkId.has(m.messageId) &&
          !baselineUplinkIds.has(m.messageId) &&
          !evictedUplinkIds.has(m.messageId) &&
          m.deletedAt === undefined &&
          (m.replyTo ?? undefined) === pending.uplinkParentId &&
          m.body === pending.roomBody,
      );
      if (match) {
        preparedBoardUploads.delete(pending.boardMessageId);
        reconciledUnmatchedPendingBoardIds.delete(pending.boardMessageId);
        seenBoardIds.add(pending.boardMessageId);
        seenUplinkIds.add(match.messageId);
        registerRecord({
          boardMessageId: pending.boardMessageId,
          uplinkMessageId: match.messageId,
          ...(pending.uplinkParentId ? { uplinkParentId: pending.uplinkParentId } : {}),
          ...(match.postedAt !== undefined ? { postedAt: match.postedAt } : {}),
          hasEditedInRoom: false,
          ...(match.editedAt !== undefined ? { lastObservedRoomEditedAt: match.editedAt } : {}),
          origin: "board",
          author: pending.author,
          lastRoomBody: pending.roomBody,
          lastBoardText: pending.boardText,
          deleted: false,
          boardToRoomReactions: new Set(),
          roomToBoardReactions: new Set(),
          userOwnedRoomReactions: new Set(),
          boardActorsByEmoji: new Map(),
        });
        pendingBoardCreates.delete(pending.boardMessageId);
        changed = true;
      } else if (pending.attachments && pending.attachments.length > 0) {
        // Keep persisted prepared attachment arguments across intermediate restarts until Board
        // replay retries the exact original messages.post fingerprint (so a committed-and-deleted
        // Room message still hits the backend idempotency cache without a 409 conflict).
        cacheBounded(preparedBoardUploads, pending.boardMessageId, {
          attachments: pending.attachments,
          roomBody: pending.roomBody,
        });
        reconciledUnmatchedPendingBoardIds.add(pending.boardMessageId);
      } else {
        pendingBoardCreates.delete(pending.boardMessageId);
        changed = true;
      }
    }
    if (changed && stateWriter) {
      await stateWriter.flush();
    }
  };

  /**
   * When a `--state-file` was reused temporarily without `--tasks`, `boardCursor` advanced past
   * skipped `task.*` events while `taskBoardCursor` stayed pinned to the last task-enabled cursor.
   * Replay only `task.*` events in `(taskBoardCursor, boardCursor]` before normal offline catch-up.
   */
  const drainDeferredBoardTaskEvents = async () => {
    if (!taskBridge || !taskBoardCursor || taskBoardCursor === boardCursor) return;
    const targetCursor = boardCursor;
    const targetIsInt = /^\d+$/.test(targetCursor);
    const targetBig = targetIsInt ? BigInt(targetCursor) : null;
    const seenCursors = new Set<string>();

    while (!isStopped() && taskBoardCursor !== targetCursor) {
      const qs = new URLSearchParams({
        channel: options.boardChannel,
        after: taskBoardCursor,
        wait: "0",
      });
      const resp = await boardFetch(`${boardBase}/events?${qs.toString()}`, {
        headers: boardHeaders(false),
        signal: loopAc.signal,
      });
      if (!resp.ok) {
        throw new Error(`Vercel Board /events task catch-up failed (HTTP ${resp.status})`);
      }
      const page = (await resp.json()) as { events?: BoardEventRow[]; cursor?: string };
      const rows = page.events ?? [];
      if (rows.length === 0) {
        taskBoardCursor = targetCursor;
        break;
      }
      const prevCursor: string = taskBoardCursor;
      let reachedTarget = false;
      for (const row of rows) {
        if (isStopped()) break;
        if (targetBig !== null && row.cursor && /^\d+$/.test(row.cursor) && BigInt(row.cursor) > targetBig) {
          taskBoardCursor = targetCursor;
          reachedTarget = true;
          break;
        }
        if (row.type.startsWith("task.") || row.type === "message.edited") {
          await taskBridge.handleBoardEvent(row);
        }
        if (row.cursor) {
          taskBoardCursor = row.cursor;
          stateWriter?.schedule();
          if (row.cursor === targetCursor) {
            reachedTarget = true;
            break;
          }
        }
      }
      if (reachedTarget) break;
      if (taskBoardCursor === prevCursor || seenCursors.has(taskBoardCursor)) {
        taskBoardCursor = targetCursor;
        break;
      }
      seenCursors.add(taskBoardCursor);
    }
    if (!isStopped() && stateWriter) {
      await stateWriter.flush();
    }
  };

  const drainOfflineBoardEvents = async () => {
    const seenCursors = new Set<string>();
    while (!isStopped()) {
      const qs = new URLSearchParams({
        channel: options.boardChannel,
        after: boardCursor,
        wait: "0",
      });
      const resp = await boardFetch(`${boardBase}/events?${qs.toString()}`, {
        headers: boardHeaders(false),
        signal: loopAc.signal,
      });
      if (!resp.ok) {
        throw new Error(`Vercel Board /events catch-up failed (HTTP ${resp.status})`);
      }
      const page = (await resp.json()) as { events?: BoardEventRow[]; cursor?: string };
      const prevCursor = boardCursor;
      const { failedRow } = await processBoardEventPage(page, false);
      if (failedRow) {
        throw new Error("Vercel Board startup catch-up failed before outbound Room sync could resume");
      }
      if (taskBridge) {
        taskBoardCursor = boardCursor;
      }
      const rows = page.events ?? [];
      if (rows.length === 0 || boardCursor === prevCursor || seenCursors.has(boardCursor)) {
        break;
      }
      seenCursors.add(boardCursor);
    }
    if (!isStopped() && stateWriter) {
      await stateWriter.flush();
    }
  };

  let unwatchChannel: (() => void) | undefined;

  // 4. Reconcile restored state, attach live Room watches, and long-poll Vercel Board `/events`.
  try {
    // On restart from persisted state:
    //  a) Reconcile write-ahead outbound Room->Board creates against Board `/events?wait=0`.
    //  b) Drain offline/crashed inbound Board->Room events (recovering any uncheckpointed Room
    //     creates via `idempotencyKey` and consuming pending self-edit/reaction echoes BEFORE
    //     outbound Room catch-up inspects Room messages).
    //  c) Paginate all offline top-level Room messages back to the persisted high-water boundary
    //     before starting live watches and Board long-polling.
    if (loadedState) {
      if (pendingRoomCreates.size > 0) {
        try {
          await reconcilePendingRoomCreates(false);
        } catch (err) {
          if (isStopped()) return { syncedCount };
          throw err;
        }
      }
      if (isStopped()) return { syncedCount };
      if (pendingBoardCreates.size > 0) {
        try {
          await reconcilePendingBoardCreates();
        } catch (err) {
          if (isStopped()) return { syncedCount };
          throw err;
        }
      }
      if (isStopped()) return { syncedCount };
      if (taskBridge && taskBoardCursor && taskBoardCursor !== boardCursor) {
        try {
          await drainDeferredBoardTaskEvents();
        } catch (err) {
          if (isStopped()) return { syncedCount };
          throw err;
        }
      }
      if (isStopped()) return { syncedCount };
      try {
        await drainOfflineBoardEvents();
      } catch (err) {
        if (isStopped()) return { syncedCount };
        throw err;
      }
      if (isStopped()) return { syncedCount };
      const catchUpDone = roomChain.then(() => catchUpOfflineRoomMessages());
      roomChain = catchUpDone;
      try {
        await catchUpDone;
      } catch (err) {
        if (isStopped()) return { syncedCount };
        throw err;
      }
      if (isStopped()) return { syncedCount };
    }

    if (taskBridge) {
      try {
        await taskBridge.startLive();
        if (loadedState?.tasks && stateWriter && !isStopped()) {
          await stateWriter.flush();
        }
      } catch (err) {
        if (isStopped()) return { syncedCount };
        throw err;
      }
      if (isStopped()) return { syncedCount };
    }

    unwatchChannel = watchFn(
      "messages.list",
      { ...teamArg, channelId: options.uplinkChannelId, limit: 50 },
      (raw) => {
        const list = Array.isArray(raw) ? (raw as UplinkMessageView[]) : [];
        enqueueRoomSnapshot(list, { kind: "channel" });
      },
      (err) => {
        if (isStopped()) return;
        if (
          err instanceof RoomApiError &&
          (err.code === "not_found" || err.code === "forbidden" || err.code === "unauthenticated")
        ) {
          stopAllRoomWatchesForAccessLoss(err);
          return;
        }
        options.onError?.(err);
      },
    );

    // Re-attach thread reply watches for restored root messages (including tombstoned roots with
    // potentially surviving replies) before signaling ready so offline replies/edits/deletes catch up.
    if (loadedState) {
      for (const rec of byUplinkId.values()) {
        if (!rec.uplinkParentId && !rec.hardDeleted) {
          watchRepliesFor(rec.uplinkMessageId);
        }
      }
    }

    options.onReady?.({ boardCursor });

    while (!isStopped()) {
      const qs = new URLSearchParams({
        channel: options.boardChannel,
        after: boardCursor,
        wait: String(waitSec),
      });
      let resp: Response;
      try {
        resp = await boardFetch(`${boardBase}/events?${qs.toString()}`, {
          headers: boardHeaders(false),
          signal: loopAc.signal,
        });
      } catch (err) {
        if (isStopped()) break;
        options.onError?.(err instanceof Error ? err : new Error(String(err)));
        await abortableSleep(500, loopAc.signal);
        continue;
      }
      if (!resp.ok) {
        if (isStopped()) break;
        options.onError?.(new Error(`Vercel Board /events failed (HTTP ${resp.status})`));
        await abortableSleep(500, loopAc.signal);
        continue;
      }

      const page = (await resp.json()) as { events?: BoardEventRow[]; cursor?: string };
      const { failedRow } = await processBoardEventPage(page, true);
      if (!failedRow && taskBridge) {
        taskBoardCursor = boardCursor;
      }
      if (failedRow) {
        await abortableSleep(500, loopAc.signal);
      }
    }
    await roomChain;
    await taskBridge?.drain();
  } finally {
    clearRoomRetryTimer();
    options.signal.removeEventListener("abort", clearRoomRetryTimer);
    options.signal.removeEventListener("abort", onCallerAbort);
    unwatchChannel?.();
    taskBridge?.stop();
    for (const stop of replyUnwatches.values()) stop();
    replyUnwatches.clear();
    for (const stop of scrolledRootUnwatches.values()) stop();
    scrolledRootUnwatches.clear();
    await roomChain.catch(() => {});
    await taskBridge?.drain().catch(() => {});
    await stateWriter
      ?.flush()
      .catch((err) => options.onError?.(err instanceof Error ? err : new Error(String(err))));
  }

  return { syncedCount };
}
