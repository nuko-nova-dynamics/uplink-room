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

export type PersistedBoardSyncState = {
  version: typeof BOARD_SYNC_STATE_VERSION;
  boardBase: string;
  boardChannel: string;
  uplinkChannelId: string;
  boardCursor: string;
  bridgeBoardActor?: string;
  knownExternalBoardActors: string[];
  seenBoardIds: string[];
  seenUplinkIds: string[];
  records: PersistedMessageRecord[];
  updatedAt: string;
};

export type BoardSyncStateScope = {
  boardBase: string;
  boardChannel: string;
  uplinkChannelId: string;
};

function isStringArray(value: unknown): value is string[] {
  return Array.isArray(value) && value.every((v) => typeof v === "string");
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
    seenBoardIds: isStringArray(obj.seenBoardIds) ? [...obj.seenBoardIds] : [],
    seenUplinkIds: isStringArray(obj.seenUplinkIds) ? [...obj.seenUplinkIds] : [],
    records,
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
  if (records.length > maxRecords) {
    const active = records.filter((r) => !r.deleted);
    const deleted = records.filter((r) => r.deleted);
    if (active.length >= maxRecords) {
      records = active.slice(active.length - maxRecords);
    } else {
      const keepDeleted = maxRecords - active.length;
      records = [...deleted.slice(deleted.length - keepDeleted), ...active];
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
  const pinnedUplink = new Set(records.map((r) => r.uplinkMessageId));

  return {
    ...state,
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
  let dirty = false;
  let activeWrite: Promise<void> | null = null;

  const runLoop = async () => {
    while (dirty) {
      dirty = false;
      try {
        await saveBoardSyncStateAtomic(filePath, buildSnapshot());
      } catch (err) {
        onError?.(err instanceof Error ? err : new Error(String(err)));
      }
    }
  };

  const trigger = () => {
    dirty = true;
    if (!activeWrite) {
      activeWrite = runLoop().finally(() => {
        activeWrite = null;
        if (dirty) trigger();
      });
    }
  };

  return {
    schedule: trigger,
    async flush() {
      trigger();
      while (activeWrite) {
        await activeWrite;
      }
    },
  };
}
