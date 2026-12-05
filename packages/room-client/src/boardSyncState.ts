/**
 * Durable, atomic state persistence (`--state-file`) for `bridgeBoardAndRoom` (`uplink bridge-board`).
 *
 * Persists the Vercel Board `/events` cursor, baseline seen IDs, and bridged message mappings
 * (including edit baselines and reaction ownership sets) using write-to-temp + atomic rename so a
 * bridge restart resumes seamlessly, catches up offline activity in both directions, and continues
 * syncing edits, deletes, reactions, and thread replies for pre-restart messages with zero duplicates.
 */
import { mkdir, readFile, rename, unlink, writeFile } from "node:fs/promises";
import { dirname } from "node:path";

export const BOARD_SYNC_STATE_VERSION = 1;
export const DEFAULT_MAX_PERSISTED_RECORDS = 5_000;
export const DEFAULT_MAX_PERSISTED_SEEN_IDS = 5_000;

export type PersistedMessageRecord = {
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
  boardToRoomReactions: string[];
  roomToBoardReactions: string[];
  userOwnedRoomReactions: string[];
  boardActorsByEmoji: Array<[emoji: string, actors: string[]]>;
};

export type PendingRoomCreate = {
  uplinkMessageId: string;
  uplinkParentId?: string;
  boardParentId?: string;
  author: string;
  roomBody: string;
  boardText: string;
  postedAt?: number;
  editedAt?: number;
};

export type PersistedPendingAttachment = {
  uploadId: string;
  storageId: string;
  name: string;
};

export type PendingBoardCreate = {
  boardMessageId: string;
  boardParentId?: string;
  uplinkParentId?: string;
  author: string;
  boardText: string;
  roomBody: string;
  attachments?: PersistedPendingAttachment[];
  cursor?: string;
};

export type PersistedTaskMapping = {
  boardTaskId: string;
  uplinkTaskId: string;
  title: string;
  column: string;
  closed: boolean;
  needsKey: string;
  /** Canonical user-facing task text (stripped of bridge status footer) last synced between Room and Board. */
  textKey?: string;
  /** True while an adopted pre-flush task still awaits offline Board dependency replay before `startLive()`. */
  needsReconcile?: boolean;
};

export type PersistedTaskSyncState = {
  projectId?: string;
  /** Last Vercel Board `/events` cursor processed by task sync (preserved across temporary `--no-tasks` runs). */
  taskBoardCursor?: string;
  /** 32-byte base64url HMAC key for deriving idempotent `@vercel/board` claim tokens across restarts. */
  claimKey?: string;
  /** Pending bridge-authored Board task edits (`${boardTaskId}|${text}`) awaiting echo suppression across restarts. */
  pendingSelfTaskEdits?: Array<[key: string, count: number]>;
  historicalUplinkTaskIds: string[];
  permanentlyFailedUplinkTaskIds: string[];
  completedBoardTaskIds: string[];
  seenBoardTaskIds: string[];
  seenUplinkTaskIds: string[];
  mappings: PersistedTaskMapping[];
};

export type PersistedBoardSyncState = {
  version: typeof BOARD_SYNC_STATE_VERSION;
  boardBase: string;
  boardChannel: string;
  uplinkChannelId: string;
  boardCursor: string;
  bridgeBoardActor?: string;
  knownExternalBoardActors: string[];
  roomBaselineAt?: number;
  roomHighWaterAt?: number;
  roomHighWaterId?: string;
  baselineUplinkIds: string[];
  evictedUplinkIds: string[];
  seenBoardIds: string[];
  seenUplinkIds: string[];
  pendingBoardSelfEdits: Array<[key: string, count: number]>;
  ambiguousSelfEdits: string[];
  pendingBoardSelfReactions: Array<[key: string, count: number]>;
  ambiguousSelfReactions: string[];
  pendingRoomCreates: PendingRoomCreate[];
  pendingBoardCreates: PendingBoardCreate[];
  records: PersistedMessageRecord[];
  tasks?: PersistedTaskSyncState;
  updatedAt: string;
};

export type BoardSyncStateScope = {
  boardBase: string;
  boardChannel: string;
  uplinkChannelId: string;
  syncTasks?: boolean;
  projectId?: string;
};

function isStringArray(value: unknown): value is string[] {
  return Array.isArray(value) && value.every((v) => typeof v === "string");
}

function parseCounterEntries(raw: unknown): Array<[string, number]> | null {
  if (raw === undefined) return [];
  if (!Array.isArray(raw)) return null;
  const out: Array<[string, number]> = [];
  for (const pair of raw) {
    if (
      !Array.isArray(pair) ||
      typeof pair[0] !== "string" ||
      typeof pair[1] !== "number" ||
      !Number.isInteger(pair[1]) ||
      pair[1] < 1
    ) {
      return null;
    }
    out.push([pair[0], pair[1]]);
  }
  return out;
}

function parsePendingRoomCreates(raw: unknown): PendingRoomCreate[] | null {
  if (raw === undefined) return [];
  if (!Array.isArray(raw)) return null;
  const out: PendingRoomCreate[] = [];
  for (const item of raw) {
    if (!item || typeof item !== "object" || Array.isArray(item)) return null;
    const o = item as Record<string, unknown>;
    if (
      typeof o.uplinkMessageId !== "string" ||
      !o.uplinkMessageId ||
      typeof o.author !== "string" ||
      typeof o.roomBody !== "string" ||
      typeof o.boardText !== "string"
    ) {
      return null;
    }
    out.push({
      uplinkMessageId: o.uplinkMessageId,
      ...(typeof o.uplinkParentId === "string" ? { uplinkParentId: o.uplinkParentId } : {}),
      ...(typeof o.boardParentId === "string" ? { boardParentId: o.boardParentId } : {}),
      author: o.author,
      roomBody: o.roomBody,
      boardText: o.boardText,
      ...(typeof o.postedAt === "number" && Number.isFinite(o.postedAt) ? { postedAt: o.postedAt } : {}),
      ...(typeof o.editedAt === "number" && Number.isFinite(o.editedAt) ? { editedAt: o.editedAt } : {}),
    });
  }
  return out;
}

function parsePendingBoardCreates(raw: unknown): PendingBoardCreate[] | null {
  if (raw === undefined) return [];
  if (!Array.isArray(raw)) return null;
  const out: PendingBoardCreate[] = [];
  for (const item of raw) {
    if (!item || typeof item !== "object" || Array.isArray(item)) return null;
    const o = item as Record<string, unknown>;
    if (
      typeof o.boardMessageId !== "string" ||
      !o.boardMessageId ||
      typeof o.author !== "string" ||
      typeof o.boardText !== "string" ||
      typeof o.roomBody !== "string"
    ) {
      return null;
    }
    let attachments: PersistedPendingAttachment[] | undefined;
    if (o.attachments !== undefined) {
      if (!Array.isArray(o.attachments)) return null;
      attachments = [];
      for (const att of o.attachments) {
        if (!att || typeof att !== "object" || Array.isArray(att)) return null;
        const a = att as Record<string, unknown>;
        if (
          typeof a.uploadId !== "string" ||
          !a.uploadId ||
          typeof a.storageId !== "string" ||
          !a.storageId ||
          typeof a.name !== "string" ||
          !a.name
        ) {
          return null;
        }
        attachments.push({ uploadId: a.uploadId, storageId: a.storageId, name: a.name });
      }
    }
    out.push({
      boardMessageId: o.boardMessageId,
      ...(typeof o.boardParentId === "string" ? { boardParentId: o.boardParentId } : {}),
      ...(typeof o.uplinkParentId === "string" ? { uplinkParentId: o.uplinkParentId } : {}),
      author: o.author,
      boardText: o.boardText,
      roomBody: o.roomBody,
      ...(attachments && attachments.length > 0 ? { attachments } : {}),
      ...(typeof o.cursor === "string" && o.cursor ? { cursor: o.cursor } : {}),
    });
  }
  return out;
}

function parseTaskSyncState(raw: unknown): PersistedTaskSyncState | null {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return null;
  const o = raw as Record<string, unknown>;
  if (o.projectId !== undefined && (typeof o.projectId !== "string" || !o.projectId)) return null;
  if (o.taskBoardCursor !== undefined && (typeof o.taskBoardCursor !== "string" || !o.taskBoardCursor)) {
    return null;
  }
  if (o.claimKey !== undefined && (typeof o.claimKey !== "string" || !/^[A-Za-z0-9_-]{43}$/.test(o.claimKey))) {
    return null;
  }
  const pendingSelfTaskEdits = parseCounterEntries(o.pendingSelfTaskEdits);
  if (!pendingSelfTaskEdits) return null;
  if (
    !isStringArray(o.historicalUplinkTaskIds) ||
    !isStringArray(o.permanentlyFailedUplinkTaskIds) ||
    !isStringArray(o.completedBoardTaskIds) ||
    !isStringArray(o.seenBoardTaskIds) ||
    !isStringArray(o.seenUplinkTaskIds) ||
    !Array.isArray(o.mappings)
  ) {
    return null;
  }
  const mappings: PersistedTaskMapping[] = [];
  for (const item of o.mappings) {
    if (!item || typeof item !== "object" || Array.isArray(item)) return null;
    const m = item as Record<string, unknown>;
    if (
      typeof m.boardTaskId !== "string" ||
      !m.boardTaskId ||
      typeof m.uplinkTaskId !== "string" ||
      !m.uplinkTaskId ||
      typeof m.title !== "string" ||
      typeof m.column !== "string" ||
      typeof m.closed !== "boolean" ||
      typeof m.needsKey !== "string" ||
      (m.textKey !== undefined && typeof m.textKey !== "string") ||
      (m.needsReconcile !== undefined && typeof m.needsReconcile !== "boolean")
    ) {
      return null;
    }
    mappings.push({
      boardTaskId: m.boardTaskId,
      uplinkTaskId: m.uplinkTaskId,
      title: m.title,
      column: m.column,
      closed: m.closed,
      needsKey: m.needsKey,
      ...(typeof m.textKey === "string" ? { textKey: m.textKey } : {}),
      ...(m.needsReconcile === true ? { needsReconcile: true } : {}),
    });
  }
  return {
    ...(typeof o.projectId === "string" ? { projectId: o.projectId } : {}),
    ...(typeof o.taskBoardCursor === "string" ? { taskBoardCursor: o.taskBoardCursor } : {}),
    ...(typeof o.claimKey === "string" ? { claimKey: o.claimKey } : {}),
    ...(pendingSelfTaskEdits.length > 0 ? { pendingSelfTaskEdits } : {}),
    historicalUplinkTaskIds: [...o.historicalUplinkTaskIds],
    permanentlyFailedUplinkTaskIds: [...o.permanentlyFailedUplinkTaskIds],
    completedBoardTaskIds: [...o.completedBoardTaskIds],
    seenBoardTaskIds: [...o.seenBoardTaskIds],
    seenUplinkTaskIds: [...o.seenUplinkTaskIds],
    mappings,
  };
}

function parseRecord(raw: unknown): PersistedMessageRecord | null {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return null;
  const obj = raw as Record<string, unknown>;
  if (
    typeof obj.boardMessageId !== "string" ||
    !obj.boardMessageId ||
    typeof obj.uplinkMessageId !== "string" ||
    !obj.uplinkMessageId ||
    (obj.origin !== "board" && obj.origin !== "room") ||
    typeof obj.author !== "string" ||
    typeof obj.lastRoomBody !== "string" ||
    typeof obj.lastBoardText !== "string" ||
    typeof obj.deleted !== "boolean"
  ) {
    return null;
  }
  const actors: Array<[string, string[]]> = [];
  if (Array.isArray(obj.boardActorsByEmoji)) {
    for (const pair of obj.boardActorsByEmoji) {
      if (Array.isArray(pair) && typeof pair[0] === "string" && isStringArray(pair[1])) {
        actors.push([pair[0], [...pair[1]]]);
      }
    }
  }
  return {
    boardMessageId: obj.boardMessageId,
    uplinkMessageId: obj.uplinkMessageId,
    ...(typeof obj.uplinkParentId === "string" ? { uplinkParentId: obj.uplinkParentId } : {}),
    ...(typeof obj.postedAt === "number" && Number.isFinite(obj.postedAt) ? { postedAt: obj.postedAt } : {}),
    hasEditedInRoom: obj.hasEditedInRoom === true,
    ...(typeof obj.lastObservedRoomEditedAt === "number" && Number.isFinite(obj.lastObservedRoomEditedAt)
      ? { lastObservedRoomEditedAt: obj.lastObservedRoomEditedAt }
      : {}),
    origin: obj.origin,
    author: obj.author,
    lastRoomBody: obj.lastRoomBody,
    lastBoardText: obj.lastBoardText,
    deleted: obj.deleted,
    ...(obj.hardDeleted === true ? { hardDeleted: true } : {}),
    boardToRoomReactions: isStringArray(obj.boardToRoomReactions) ? [...obj.boardToRoomReactions] : [],
    roomToBoardReactions: isStringArray(obj.roomToBoardReactions) ? [...obj.roomToBoardReactions] : [],
    userOwnedRoomReactions: isStringArray(obj.userOwnedRoomReactions) ? [...obj.userOwnedRoomReactions] : [],
    boardActorsByEmoji: actors,
  };
}

/**
 * Loads and validates a persisted board-bridge state file. Returns `null` when the file does not
 * exist yet; throws when the file is malformed, has an unsupported version, or belongs to a
 * different `(boardBase, boardChannel, uplinkChannelId)` bridge pair.
 */
export async function loadBoardSyncState(
  filePath: string,
  expectedScope: BoardSyncStateScope,
): Promise<PersistedBoardSyncState | null> {
  let rawText: string;
  try {
    rawText = await readFile(filePath, "utf8");
  } catch (err) {
    if ((err as NodeJS.ErrnoException)?.code === "ENOENT") return null;
    throw err;
  }

  let parsed: unknown;
  try {
    parsed = JSON.parse(rawText);
  } catch (err) {
    throw new Error(
      `Invalid bridge state file ${filePath}: not valid JSON (${err instanceof Error ? err.message : String(err)}).`,
    );
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    throw new Error(`Invalid bridge state file ${filePath}: expected a JSON object.`);
  }
  const obj = parsed as Record<string, unknown>;
  if (obj.version !== BOARD_SYNC_STATE_VERSION) {
    throw new Error(
      `Unsupported bridge state file version in ${filePath}: expected ${BOARD_SYNC_STATE_VERSION}, found ${String(obj.version)}.`,
    );
  }
  if (
    typeof obj.boardBase !== "string" ||
    !obj.boardBase ||
    typeof obj.boardChannel !== "string" ||
    !obj.boardChannel ||
    typeof obj.uplinkChannelId !== "string" ||
    !obj.uplinkChannelId ||
    typeof obj.boardCursor !== "string" ||
    !obj.boardCursor
  ) {
    throw new Error(`Invalid bridge state file ${filePath}: missing required bridge metadata.`);
  }
  if (
    obj.boardBase !== expectedScope.boardBase ||
    obj.boardChannel !== expectedScope.boardChannel ||
    obj.uplinkChannelId !== expectedScope.uplinkChannelId
  ) {
    throw new Error(
      `Bridge state file ${filePath} belongs to (${obj.boardBase} #${obj.boardChannel} <-> ${obj.uplinkChannelId}), not (${expectedScope.boardBase} #${expectedScope.boardChannel} <-> ${expectedScope.uplinkChannelId}). Use a separate --state-file per channel bridge.`,
    );
  }
  if (!Array.isArray(obj.records)) {
    throw new Error(`Invalid bridge state file ${filePath}: records must be an array.`);
  }
  const records: PersistedMessageRecord[] = [];
  for (const item of obj.records) {
    const rec = parseRecord(item);
    if (!rec) {
      throw new Error(`Invalid bridge state file ${filePath}: malformed record entry.`);
    }
    records.push(rec);
  }

  const pendingBoardSelfEdits = parseCounterEntries(obj.pendingBoardSelfEdits);
  const pendingBoardSelfReactions = parseCounterEntries(obj.pendingBoardSelfReactions);
  const pendingRoomCreates = parsePendingRoomCreates(obj.pendingRoomCreates);
  const pendingBoardCreates = parsePendingBoardCreates(obj.pendingBoardCreates);
  if (
    !pendingBoardSelfEdits ||
    !pendingBoardSelfReactions ||
    !pendingRoomCreates ||
    !pendingBoardCreates
  ) {
    throw new Error(`Invalid bridge state file ${filePath}: malformed pending sync metadata.`);
  }
  let tasks: PersistedTaskSyncState | undefined;
  if (obj.tasks !== undefined) {
    const parsedTasks = parseTaskSyncState(obj.tasks);
    if (!parsedTasks) {
      throw new Error(`Invalid bridge state file ${filePath}: malformed task sync metadata.`);
    }
    if (expectedScope.syncTasks && (parsedTasks.projectId ?? undefined) !== (expectedScope.projectId ?? undefined)) {
      throw new Error(
        `Bridge state file ${filePath} task sync belongs to project ${parsedTasks.projectId ?? "(team board)"}, not ${expectedScope.projectId ?? "(team board)"}. Use a separate --state-file per project.`,
      );
    }
    tasks = parsedTasks;
  }

  return {
    version: BOARD_SYNC_STATE_VERSION,
    boardBase: obj.boardBase,
    boardChannel: obj.boardChannel,
    uplinkChannelId: obj.uplinkChannelId,
    boardCursor: obj.boardCursor,
    ...(typeof obj.bridgeBoardActor === "string" && obj.bridgeBoardActor
      ? { bridgeBoardActor: obj.bridgeBoardActor }
      : {}),
    knownExternalBoardActors: isStringArray(obj.knownExternalBoardActors) ? [...obj.knownExternalBoardActors] : [],
    ...(typeof obj.roomBaselineAt === "number" && Number.isFinite(obj.roomBaselineAt)
      ? { roomBaselineAt: obj.roomBaselineAt }
      : {}),
    ...(typeof obj.roomHighWaterAt === "number" && Number.isFinite(obj.roomHighWaterAt)
      ? { roomHighWaterAt: obj.roomHighWaterAt }
      : {}),
    ...(typeof obj.roomHighWaterId === "string" && obj.roomHighWaterId
      ? { roomHighWaterId: obj.roomHighWaterId }
      : {}),
    baselineUplinkIds: isStringArray(obj.baselineUplinkIds) ? [...obj.baselineUplinkIds] : [],
    evictedUplinkIds: isStringArray(obj.evictedUplinkIds) ? [...obj.evictedUplinkIds] : [],
    seenBoardIds: isStringArray(obj.seenBoardIds) ? [...obj.seenBoardIds] : [],
    seenUplinkIds: isStringArray(obj.seenUplinkIds) ? [...obj.seenUplinkIds] : [],
    pendingBoardSelfEdits,
    ambiguousSelfEdits: isStringArray(obj.ambiguousSelfEdits) ? [...obj.ambiguousSelfEdits] : [],
    pendingBoardSelfReactions,
    ambiguousSelfReactions: isStringArray(obj.ambiguousSelfReactions) ? [...obj.ambiguousSelfReactions] : [],
    pendingRoomCreates,
    pendingBoardCreates,
    records,
    ...(tasks ? { tasks } : {}),
    updatedAt: typeof obj.updatedAt === "string" ? obj.updatedAt : new Date().toISOString(),
  };
}

/** Bounds persisted records and seen ID sets, evicting oldest deleted records first. */
export function pruneBoardSyncState(
  state: PersistedBoardSyncState,
  options: { maxRecords?: number; maxSeenIds?: number } = {},
): PersistedBoardSyncState {
  const maxRecords = Math.max(1, Math.floor(options.maxRecords ?? DEFAULT_MAX_PERSISTED_RECORDS));
  const maxSeenIds = Math.max(maxRecords, Math.floor(options.maxSeenIds ?? DEFAULT_MAX_PERSISTED_SEEN_IDS));

  let records = state.records;
  const evictedSet = new Set(state.evictedUplinkIds);
  if (records.length > maxRecords) {
    const active = records.filter((r) => !r.deleted);
    const deleted = records.filter((r) => r.deleted);
    const activeRoots = active.filter((r) => r.uplinkParentId === undefined);
    const activeReplies = active.filter((r) => r.uplinkParentId !== undefined);
    const tombstonedRootById = new Map<string, PersistedMessageRecord>();
    for (const r of deleted) {
      if (!r.hardDeleted && r.uplinkParentId === undefined) {
        tombstonedRootById.set(r.uplinkMessageId, r);
      }
    }

    // 1. Retain newest active roots first (up to maxRecords).
    const keptRoots: PersistedMessageRecord[] =
      activeRoots.length >= maxRecords ? activeRoots.slice(activeRoots.length - maxRecords) : [...activeRoots];
    const keptIds = new Set(keptRoots.map((r) => r.uplinkMessageId));

    // 2. Fill remaining capacity with newest active replies, reserving any tombstoned parent root
    //    needed so restart re-attaches `messages.replies` watches for surviving threads.
    const keptRepliesRev: PersistedMessageRecord[] = [];
    for (let i = activeReplies.length - 1; i >= 0 && keptRoots.length + keptRepliesRev.length < maxRecords; i--) {
      const reply = activeReplies[i]!;
      const parentId = reply.uplinkParentId;
      const tombParent = parentId && !keptIds.has(parentId) ? tombstonedRootById.get(parentId) : undefined;
      if (tombParent) {
        if (keptRoots.length + keptRepliesRev.length + 2 > maxRecords) continue;
        keptRoots.push(tombParent);
        keptIds.add(tombParent.uplinkMessageId);
      }
      keptRepliesRev.push(reply);
      keptIds.add(reply.uplinkMessageId);
    }
    keptRepliesRev.reverse();

    // 3. Fill any leftover slots with newest remaining deleted records.
    const used = keptRoots.length + keptRepliesRev.length;
    const keptDeleted: PersistedMessageRecord[] = [];
    if (used < maxRecords) {
      const remainingDeleted = deleted.filter((r) => !keptIds.has(r.uplinkMessageId));
      const keepDel = maxRecords - used;
      const deletedRoots = remainingDeleted.filter((r) => r.uplinkParentId === undefined);
      const deletedReplies = remainingDeleted.filter((r) => r.uplinkParentId !== undefined);
      const chosen =
        deletedRoots.length >= keepDel
          ? deletedRoots.slice(deletedRoots.length - keepDel)
          : [...deletedRoots, ...deletedReplies.slice(deletedReplies.length - (keepDel - deletedRoots.length))];
      keptDeleted.push(...chosen);
    }
    records = [...keptDeleted, ...keptRoots, ...keptRepliesRev];

    // Preserve exact ID suppression for EVERY evicted record (both roots AND thread replies)
    // without advancing roomBaselineAt, so evicted messages are never re-created on Board AND
    // older undelivered/failed messages are never accidentally suppressed!
    const retainedUplinkIds = new Set(records.map((r) => r.uplinkMessageId));
    for (const rec of state.records) {
      if (!retainedUplinkIds.has(rec.uplinkMessageId)) {
        evictedSet.add(rec.uplinkMessageId);
      }
    }
  }

  const boundSeen = (ids: string[], pinned: Set<string>): string[] => {
    const unique: string[] = [];
    const seen = new Set<string>();
    for (const id of ids) {
      if (!seen.has(id)) {
        seen.add(id);
        unique.push(id);
      }
    }
    for (const id of pinned) {
      if (!seen.has(id)) {
        seen.add(id);
        unique.push(id);
      }
    }
    if (unique.length <= maxSeenIds) return unique;
    const unpinned = unique.filter((id) => !pinned.has(id));
    const pinnedList = unique.filter((id) => pinned.has(id));
    if (pinnedList.length >= maxSeenIds) return pinnedList.slice(pinnedList.length - maxSeenIds);
    const keepUnpinned = maxSeenIds - pinnedList.length;
    return [...unpinned.slice(unpinned.length - keepUnpinned), ...pinnedList];
  };

  const pinnedBoard = new Set(records.map((r) => r.boardMessageId));
  if (state.tasks) {
    for (const m of state.tasks.mappings) pinnedBoard.add(m.boardTaskId);
  }
  const pinnedUplink = new Set(records.map((r) => r.uplinkMessageId));

  return {
    ...state,
    evictedUplinkIds: Array.from(evictedSet),
    records,
    seenBoardIds: boundSeen(state.seenBoardIds, pinnedBoard),
    seenUplinkIds: boundSeen(state.seenUplinkIds, pinnedUplink),
  };
}

/** Atomically writes `state` to `filePath` via temp file + rename (mode 0o600). */
export async function saveBoardSyncStateAtomic(
  filePath: string,
  state: PersistedBoardSyncState,
  options: { maxRecords?: number; maxSeenIds?: number } = {},
): Promise<void> {
  const pruned = pruneBoardSyncState(state, options);
  const payload = `${JSON.stringify(pruned, null, 2)}\n`;
  await mkdir(dirname(filePath), { recursive: true });
  const tmpPath = `${filePath}.${process.pid}.${Date.now()}.${Math.random().toString(36).slice(2, 8)}.tmp`;
  try {
    await writeFile(tmpPath, payload, { encoding: "utf8", mode: 0o600 });
    await rename(tmpPath, filePath);
  } catch (err) {
    await unlink(tmpPath).catch(() => {});
    throw err;
  }
}

export type BoardSyncStateWriter = {
  /** Schedules a coalesced atomic save without blocking the hot sync path. */
  schedule: () => void;
  /** Flushes any in-flight and dirty state writes to disk. */
  flush: () => Promise<void>;
};

/**
 * Creates a coalesced, serialized atomic writer so rapid sync bursts never race overlapping
 * temp-file renames while guaranteeing the latest state is always flushed on shutdown.
 */
export function createBoardSyncStateWriter(
  filePath: string,
  buildSnapshot: () => PersistedBoardSyncState,
  onError?: (err: Error) => void,
): BoardSyncStateWriter {
  let generation = 0;
  let completedGeneration = 0;
  let lastWriteError: Error | null = null;
  let activeWrite: Promise<void> | null = null;

  const runLoop = async () => {
    while (completedGeneration < generation) {
      const targetGen = generation;
      try {
        await saveBoardSyncStateAtomic(filePath, buildSnapshot());
        lastWriteError = null;
      } catch (err) {
        const error = err instanceof Error ? err : new Error(String(err));
        lastWriteError = error;
        onError?.(error);
      }
      completedGeneration = targetGen;
    }
  };

  const ensureRunning = () => {
    if (!activeWrite) {
      activeWrite = runLoop().finally(() => {
        activeWrite = null;
        if (completedGeneration < generation) ensureRunning();
      });
    }
  };

  return {
    schedule() {
      generation++;
      ensureRunning();
    },
    async flush() {
      const wanted = ++generation;
      while (completedGeneration < wanted) {
        ensureRunning();
        await activeWrite;
      }
      if (lastWriteError) throw lastWriteError;
    },
  };
}
