/**
 * Atomic, scope-validated disk persistence (`--state-file`) for local Uplink Room event commands:
 * `uplink wait`, `uplink tail`, and `uplink listen` (direct WebSocket and `--via-mcp`).
 *
 * Persists the latest durable cursor (`addr:<seq>`, `run:<ms>`, `pair:<seq>`) and bounded
 * already-handled `eventId` history so repeated turns, shell loops, and restarted listeners never
 * miss offline events or re-trigger handlers on already-consumed deliveries.
 */
import { randomBytes } from "node:crypto";
import { mkdir, readFile, rename, unlink, writeFile } from "node:fs/promises";
import { dirname } from "node:path";
import type { EventFilter } from "./eventFilters.ts";

export const LOCAL_EVENTS_STATE_VERSION = 1;
export const MULTI_STREAM_STATE_VERSION = 2;
export const DEFAULT_MAX_LOCAL_EVENT_IDS = 4_096;

export type PersistentLocalEventName =
  | "room.message.addressed"
  | "room.run.changed"
  | "room.pair.message";

export type LocalEventsScope = {
  /** Normalized Uplink Room base URL. */
  url: string;
  /** Event stream name. */
  name: PersistentLocalEventName;
  /**
   * Non-secret authenticated caller identity (`memberId` for team streams, or
   * `pair-agent:<id>` / `pair-person:<id>` / `pair-run:<id>` for Pairs).
   */
  memberId: string;
  teamId?: string;
  channelId?: string;
  pairId?: string;
  runIds?: string[];
  /** Canonical JSON encoding of active event filters (`"{}"` when unfiltered). */
  filterKey: string;
};

export type LocalEventsPersistedState = {
  version: 1;
  scope: LocalEventsScope;
  cursor: string | null;
  seenEventIds: string[];
  updatedAt: string;
};

export type LocalEventsSnapshot = {
  cursor: string | null;
  seenEventIds: readonly string[];
};

function stableFilterKey(filter?: EventFilter): string {
  if (!filter) return "{}";
  const normalized: Record<string, unknown> = {};
  if (filter.threadId !== undefined) normalized.threadId = filter.threadId.trim();
  if (filter.from !== undefined) {
    normalized.from = filter.from
      .trim()
      .replace(/^<@([^>]+)>$/, "$1")
      .replace(/^@+/, "")
      .toLowerCase();
  }
  if (filter.text !== undefined) normalized.text = filter.text.toLowerCase();
  if (filter.reasons && filter.reasons.length > 0) {
    normalized.reasons = [...new Set(filter.reasons)].sort();
  }
  const keys = Object.keys(normalized).sort();
  return `{${keys.map((k) => `${JSON.stringify(k)}:${JSON.stringify(normalized[k])}`).join(",")}}`;
}

/** Normalizes `(url, name, memberId, target args, filter)` into a deterministic scope descriptor. */
export function buildLocalEventsScope(params: {
  url: string;
  name: PersistentLocalEventName;
  memberId: string;
  teamId?: string;
  channelId?: string;
  pairId?: string;
  runIds?: readonly string[];
  filter?: EventFilter;
}): LocalEventsScope {
  const normalizedUrl = normalizeLocalEventsUrl(params.url);
  const memberId = params.memberId.trim();
  if (!memberId) {
    throw new Error("memberId must be a non-empty authenticated identity.");
  }
  const sortedRunIds = params.runIds?.length
    ? [...new Set(params.runIds.map((id) => id.trim()).filter(Boolean))].sort()
    : undefined;
  return {
    url: normalizedUrl,
    name: params.name,
    memberId,
    ...(params.teamId ? { teamId: params.teamId } : {}),
    ...(params.channelId ? { channelId: params.channelId } : {}),
    ...(params.pairId ? { pairId: params.pairId } : {}),
    ...(sortedRunIds?.length ? { runIds: sortedRunIds } : {}),
    filterKey: stableFilterKey(params.filter),
  };
}

export function normalizeLocalEventsUrl(url: string): string {
  try {
    return new URL(url).href.replace(/\/+$/, "");
  } catch {
    return url.replace(/\/+$/, "");
  }
}

function parseLocalCursor(cursor: string | null): { prefix: string; seq: number } | null {
  if (typeof cursor !== "string") return null;
  const match = /^(addr|run|pair|task):(\d+)$/.exec(cursor);
  if (!match) return null;
  const seq = Number(match[2]);
  if (!Number.isSafeInteger(seq)) return null;
  return { prefix: match[1]!, seq };
}

/**
 * Prevents cursor regression for monotonically numbered local cursors (`addr:<n>`, `run:<ms>`,
 * `pair:<n>`), while allowing advancement from `null` or across explicit changes.
 */
export function shouldAdvanceLocalCursor(current: string | null, candidate: string): boolean {
  if (current === null) return true;
  const cur = parseLocalCursor(current);
  const cand = parseLocalCursor(candidate);
  if (cur && cand && cur.prefix === cand.prefix) {
    return cand.seq > cur.seq;
  }
  return candidate !== current;
}

/**
 * Computes the safe replay cursor to persist after handling an event.
 *
 * `room.message.addressed` and `room.pair.message` allocate strictly unique per-event sequence
 * numbers, so `ev.cursor` advances past only that event. `room.run.changed` cursors are millisecond
 * `stateChangedAt` timestamps queried with strict `>` (`runs.changes`), so multiple runs can share
 * the same timestamp; persisting `run:<ms - 1>` together with `seenEventIds` ensures unhandled
 * sibling runs at the same millisecond are replayed on restart while already-handled ones are
 * suppressed.
 */
export function durableReplayCursorForEvent(
  name: PersistentLocalEventName,
  eventCursor: string,
): string {
  if (name !== "room.run.changed") return eventCursor;
  const parsed = parseLocalCursor(eventCursor);
  if (!parsed || parsed.prefix !== "run") return eventCursor;
  return `run:${Math.max(0, parsed.seq - 1)}`;
}

/** Keeps unique event IDs in insertion order, retaining the newest `maxEntries`. */
export function normalizeLocalSeenEventIds(
  ids: Iterable<string>,
  maxEntries = DEFAULT_MAX_LOCAL_EVENT_IDS,
): string[] {
  const cap = Math.max(16, Math.floor(maxEntries));
  const set = new Set<string>();
  for (const id of ids) {
    if (typeof id !== "string" || !id) continue;
    if (set.has(id)) set.delete(id);
    set.add(id);
  }
  const list = Array.from(set);
  return list.length > cap ? list.slice(-cap) : list;
}

/**
 * Records an `eventId` in a live insertion-ordered `Set` and prunes the oldest entries once
 * `seenSet.size` exceeds `maxEntries`, keeping both live memory and checkpoint serialization O(1).
 */
export function recordLocalSeenEventId(
  seenSet: Set<string>,
  eventId: string,
  maxEntries = DEFAULT_MAX_LOCAL_EVENT_IDS,
): void {
  if (!eventId) return;
  const cap = Math.max(16, Math.floor(maxEntries));
  if (seenSet.has(eventId)) seenSet.delete(eventId);
  seenSet.add(eventId);
  while (seenSet.size > cap) {
    const oldest = seenSet.values().next().value;
    if (oldest === undefined) break;
    seenSet.delete(oldest);
  }
}

function scopesEqual(a: LocalEventsScope, b: LocalEventsScope): boolean {
  if (
    a.url !== b.url ||
    a.name !== b.name ||
    a.memberId !== b.memberId ||
    a.teamId !== b.teamId ||
    a.channelId !== b.channelId ||
    a.pairId !== b.pairId ||
    a.filterKey !== b.filterKey
  ) {
    return false;
  }
  const aRuns = a.runIds ?? [];
  const bRuns = b.runIds ?? [];
  if (aRuns.length !== bRuns.length) return false;
  return aRuns.every((id, idx) => id === bRuns[idx]);
}

function formatScopeSummary(s: LocalEventsScope): string {
  const parts = [`${s.name} @ ${s.url}`];
  parts.push(`member=${s.memberId}`);
  if (s.teamId) parts.push(`team=${s.teamId}`);
  if (s.channelId) parts.push(`channel=${s.channelId}`);
  if (s.pairId) parts.push(`pair=${s.pairId}`);
  if (s.runIds?.length) parts.push(`runs=${s.runIds.join(",")}`);
  if (s.filterKey !== "{}") parts.push(`filter=${s.filterKey}`);
  return parts.join(" ");
}

function parsePersistedStateFile(
  filePath: string,
  raw: string,
  maxEventIds: number,
): LocalEventsPersistedState {
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch (err) {
    throw new Error(
      `Invalid JSON in events state file "${filePath}": ${err instanceof Error ? err.message : String(err)}`,
    );
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    throw new Error(`Invalid events state file "${filePath}": expected a JSON object.`);
  }
  const obj = parsed as Record<string, unknown>;
  if (obj.version !== LOCAL_EVENTS_STATE_VERSION) {
    if (obj.version === MULTI_STREAM_STATE_VERSION) {
      throw new Error(
        `State file "${filePath}" belongs to a multi-stream (--event) subscription (version ${MULTI_STREAM_STATE_VERSION}), not a single-stream subscription. Use a separate --state-file.`,
      );
    }
    throw new Error(
      `Unsupported events state file version in "${filePath}": expected ${LOCAL_EVENTS_STATE_VERSION}, got ${String(obj.version)}.`,
    );
  }

  const rawScope = obj.scope;
  if (!rawScope || typeof rawScope !== "object" || Array.isArray(rawScope)) {
    throw new Error(`Invalid events state file "${filePath}": missing scope metadata.`);
  }
  const s = rawScope as Record<string, unknown>;
  if (
    typeof s.url !== "string" ||
    (s.name !== "room.message.addressed" && s.name !== "room.run.changed" && s.name !== "room.pair.message") ||
    typeof s.memberId !== "string" ||
    !s.memberId.trim() ||
    typeof s.filterKey !== "string" ||
    (s.teamId !== undefined && typeof s.teamId !== "string") ||
    (s.channelId !== undefined && typeof s.channelId !== "string") ||
    (s.pairId !== undefined && typeof s.pairId !== "string") ||
    (s.runIds !== undefined &&
      (!Array.isArray(s.runIds) || !s.runIds.every((id) => typeof id === "string")))
  ) {
    throw new Error(`Invalid events state file "${filePath}": malformed scope metadata.`);
  }

  const loadedScope: LocalEventsScope = {
    url: s.url,
    name: s.name,
    memberId: s.memberId.trim(),
    ...(typeof s.teamId === "string" ? { teamId: s.teamId } : {}),
    ...(typeof s.channelId === "string" ? { channelId: s.channelId } : {}),
    ...(typeof s.pairId === "string" ? { pairId: s.pairId } : {}),
    ...(Array.isArray(s.runIds) && s.runIds.length > 0 ? { runIds: [...(s.runIds as string[])].sort() } : {}),
    filterKey: s.filterKey,
  };

  if (obj.cursor !== null && typeof obj.cursor !== "string") {
    throw new Error(`Invalid events state file "${filePath}": cursor must be a string or null.`);
  }

  const rawSeen = Array.isArray(obj.seenEventIds)
    ? obj.seenEventIds.filter((id): id is string => typeof id === "string" && id.length > 0)
    : [];

  return {
    version: LOCAL_EVENTS_STATE_VERSION,
    scope: loadedScope,
    cursor: obj.cursor,
    seenEventIds: normalizeLocalSeenEventIds(rawSeen, maxEventIds),
    updatedAt: typeof obj.updatedAt === "string" ? obj.updatedAt : new Date().toISOString(),
  };
}

/**
 * Fast local preflight check before making network calls: fails immediately on corrupt JSON,
 * unsupported schema version, or an obvious `(url, name)` mismatch.
 */
export async function preflightLocalEventsStateFile(
  filePath: string,
  expected: { url: string; name: PersistentLocalEventName },
  maxEventIds = DEFAULT_MAX_LOCAL_EVENT_IDS,
): Promise<void> {
  let raw: string;
  try {
    raw = await readFile(filePath, "utf8");
  } catch (err) {
    if ((err as NodeJS.ErrnoException | undefined)?.code === "ENOENT") {
      return;
    }
    throw err;
  }
  const parsed = parsePersistedStateFile(filePath, raw, maxEventIds);
  const normalizedUrl = normalizeLocalEventsUrl(expected.url);
  if (parsed.scope.url !== normalizedUrl || parsed.scope.name !== expected.name) {
    throw new Error(
      `State file "${filePath}" belongs to (${formatScopeSummary(parsed.scope)}), ` +
        `not (${expected.name} @ ${normalizedUrl}). Use a separate --state-file.`,
    );
  }
}

/**
 * Loads and validates a persisted local events state file against `expectedScope`.
 * Returns `undefined` when the file does not exist (`ENOENT`), and throws on corrupt JSON,
 * unsupported version, or scope mismatch before opening any WebSocket or child process.
 */
export async function loadLocalEventsState(
  filePath: string,
  expectedScope: LocalEventsScope,
  maxEventIds = DEFAULT_MAX_LOCAL_EVENT_IDS,
): Promise<LocalEventsPersistedState | undefined> {
  let raw: string;
  try {
    raw = await readFile(filePath, "utf8");
  } catch (err) {
    if ((err as NodeJS.ErrnoException | undefined)?.code === "ENOENT") {
      return undefined;
    }
    throw err;
  }
  const parsed = parsePersistedStateFile(filePath, raw, maxEventIds);
  if (!scopesEqual(parsed.scope, expectedScope)) {
    throw new Error(
      `State file "${filePath}" belongs to (${formatScopeSummary(parsed.scope)}), ` +
        `not (${formatScopeSummary(expectedScope)}). Use a separate --state-file.`,
    );
  }
  return {
    ...parsed,
    scope: expectedScope,
  };
}

async function atomicWriteFile(filePath: string, payload: string): Promise<void> {
  await mkdir(dirname(filePath), { recursive: true });
  const tmpPath = `${filePath}.${process.pid}.${randomBytes(6).toString("hex")}.tmp`;
  await writeFile(tmpPath, payload, { encoding: "utf8", mode: 0o600 });
  const maxAttempts = process.platform === "win32" ? 4 : 1;
  for (let attempt = 1; attempt <= maxAttempts; attempt++) {
    try {
      await rename(tmpPath, filePath);
      return;
    } catch (err) {
      const code = (err as NodeJS.ErrnoException | undefined)?.code;
      const retryableWin =
        attempt < maxAttempts && (code === "EPERM" || code === "EACCES" || code === "EBUSY");
      if (retryableWin) {
        await new Promise((r) => setTimeout(r, 15 * attempt));
        continue;
      }
      await unlink(tmpPath).catch(() => {});
      throw err;
    }
  }
}

/**
 * Serialized atomic writer for `LocalEventsPersistedState`.
 * Evaluates `getSnapshot()` inside the write queue so overlapping saves always persist the newest state.
 */
export class LocalEventsStateStore {
  readonly filePath: string;
  readonly scope: LocalEventsScope;
  readonly #maxEventIds: number;
  #writeChain: Promise<void> = Promise.resolve();

  constructor(
    filePath: string,
    scope: LocalEventsScope,
    options: { maxEventIds?: number } = {},
  ) {
    this.filePath = filePath;
    this.scope = scope;
    this.#maxEventIds = Math.max(16, Math.floor(options.maxEventIds ?? DEFAULT_MAX_LOCAL_EVENT_IDS));
  }

  async save(getSnapshot: () => LocalEventsSnapshot): Promise<void> {
    const run = this.#writeChain.then(async () => {
      const snap = getSnapshot();
      const doc: LocalEventsPersistedState = {
        version: LOCAL_EVENTS_STATE_VERSION,
        scope: this.scope,
        cursor: snap.cursor,
        seenEventIds: normalizeLocalSeenEventIds(snap.seenEventIds, this.#maxEventIds),
        updatedAt: new Date().toISOString(),
      };
      await atomicWriteFile(this.filePath, `${JSON.stringify(doc, null, 2)}\n`);
    });
    this.#writeChain = run.catch(() => {});
    await run;
  }

  async drain(): Promise<void> {
    await this.#writeChain;
  }
}

// --- Multi-stream durable state persistence (`--event ... --state-file`, schema v2) ---

export type MultiStreamEventsScope = {
  /** Normalized Uplink Room base URL. */
  url: string;
  /** Canonical sorted list of persistent event streams. */
  names: PersistentLocalEventName[];
  /** Non-secret authenticated team member identity (`members.me`). */
  memberId: string;
  /** Non-secret authenticated Pair participant identity when `room.pair.message` is included. */
  pairMemberId?: string;
  teamId?: string;
  channelId?: string;
  pairId?: string;
  runIds?: string[];
  /** Canonical JSON encoding of active filters per stream (for every stream in `names`). */
  filterKeys: Partial<Record<PersistentLocalEventName, string>>;
};

export type MultiStreamEventsPersistedState = {
  version: 2;
  scope: MultiStreamEventsScope;
  cursors: Partial<Record<PersistentLocalEventName, string | null>>;
  /** Per-stream bounded handled event IDs so rewinding or burst traffic on one stream never affects another. */
  seenEventIds: Partial<Record<PersistentLocalEventName, string[]>>;
  updatedAt: string;
};

export type MultiStreamEventsSnapshot = {
  cursors: Partial<Record<PersistentLocalEventName, string | null>>;
  seenEventIds: Partial<Record<PersistentLocalEventName, readonly string[]>>;
};

function isPersistentLocalEventName(value: unknown): value is PersistentLocalEventName {
  return (
    value === "room.message.addressed" ||
    value === "room.run.changed" ||
    value === "room.pair.message"
  );
}

/** Normalizes multi-stream target parameters and caller identity into a deterministic scope descriptor. */
export function buildMultiStreamEventsScope(params: {
  url: string;
  names: readonly PersistentLocalEventName[];
  memberId: string;
  pairMemberId?: string;
  teamId?: string;
  channelId?: string;
  pairId?: string;
  runIds?: readonly string[];
  filtersByStream?: ReadonlyMap<PersistentLocalEventName, EventFilter>;
}): MultiStreamEventsScope {
  const normalizedUrl = normalizeLocalEventsUrl(params.url);
  const sortedNames = [...new Set(params.names)].sort() as PersistentLocalEventName[];
  if (sortedNames.length < 2) {
    throw new Error("Multi-stream events scope requires at least two persistent event streams.");
  }
  const memberId = params.memberId.trim();
  if (!memberId) {
    throw new Error("memberId must be a non-empty authenticated identity.");
  }
  const pairMemberId = params.pairMemberId?.trim() || undefined;
  if (sortedNames.includes("room.pair.message") && !pairMemberId) {
    throw new Error("pairMemberId must be a non-empty Pair participant identity when room.pair.message is included.");
  }
  const sortedRunIds = params.runIds?.length
    ? [...new Set(params.runIds.map((id) => id.trim()).filter(Boolean))].sort()
    : undefined;
  const filterKeys: Partial<Record<PersistentLocalEventName, string>> = {};
  for (const name of sortedNames) {
    filterKeys[name] = stableFilterKey(params.filtersByStream?.get(name));
  }
  return {
    url: normalizedUrl,
    names: sortedNames,
    memberId,
    ...(pairMemberId ? { pairMemberId } : {}),
    ...(params.teamId ? { teamId: params.teamId } : {}),
    ...(params.channelId ? { channelId: params.channelId } : {}),
    ...(params.pairId ? { pairId: params.pairId } : {}),
    ...(sortedRunIds?.length ? { runIds: sortedRunIds } : {}),
    filterKeys,
  };
}

function multiScopesEqual(a: MultiStreamEventsScope, b: MultiStreamEventsScope): boolean {
  if (
    a.url !== b.url ||
    a.memberId !== b.memberId ||
    a.pairMemberId !== b.pairMemberId ||
    a.teamId !== b.teamId ||
    a.channelId !== b.channelId ||
    a.pairId !== b.pairId ||
    a.names.length !== b.names.length
  ) {
    return false;
  }
  for (let i = 0; i < a.names.length; i++) {
    const name = a.names[i]!;
    if (name !== b.names[i]) return false;
    if ((a.filterKeys[name] ?? "{}") !== (b.filterKeys[name] ?? "{}")) return false;
  }
  const aRuns = a.runIds ?? [];
  const bRuns = b.runIds ?? [];
  if (aRuns.length !== bRuns.length) return false;
  return aRuns.every((id, idx) => id === bRuns[idx]);
}

function formatMultiScopeSummary(s: MultiStreamEventsScope): string {
  const parts = [`[${s.names.join(",")}] @ ${s.url}`];
  parts.push(`member=${s.memberId}`);
  if (s.pairMemberId) parts.push(`pairMember=${s.pairMemberId}`);
  if (s.teamId) parts.push(`team=${s.teamId}`);
  if (s.channelId) parts.push(`channel=${s.channelId}`);
  if (s.pairId) parts.push(`pair=${s.pairId}`);
  if (s.runIds?.length) parts.push(`runs=${s.runIds.join(",")}`);
  const nonEmptyFilters = s.names
    .filter((name) => (s.filterKeys[name] ?? "{}") !== "{}")
    .map((name) => `${name}=${s.filterKeys[name]}`);
  if (nonEmptyFilters.length > 0) parts.push(`filters=${nonEmptyFilters.join(";")}`);
  return parts.join(" ");
}

function parsePersistedMultiStreamStateFile(
  filePath: string,
  raw: string,
  maxEventIds: number,
): MultiStreamEventsPersistedState {
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch (err) {
    throw new Error(
      `Invalid JSON in events state file "${filePath}": ${err instanceof Error ? err.message : String(err)}`,
    );
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    throw new Error(`Invalid events state file "${filePath}": expected a JSON object.`);
  }
  const obj = parsed as Record<string, unknown>;
  if (obj.version !== MULTI_STREAM_STATE_VERSION) {
    if (obj.version === LOCAL_EVENTS_STATE_VERSION) {
      throw new Error(
        `State file "${filePath}" belongs to a single-stream subscription (version ${LOCAL_EVENTS_STATE_VERSION}), not a multi-stream (--event) subscription. Use a separate --state-file.`,
      );
    }
    throw new Error(
      `Unsupported events state file version in "${filePath}": expected ${MULTI_STREAM_STATE_VERSION}, got ${String(obj.version)}.`,
    );
  }

  const rawScope = obj.scope;
  if (!rawScope || typeof rawScope !== "object" || Array.isArray(rawScope)) {
    throw new Error(`Invalid events state file "${filePath}": missing scope metadata.`);
  }
  const s = rawScope as Record<string, unknown>;
  if (
    typeof s.url !== "string" ||
    !Array.isArray(s.names) ||
    s.names.length < 2 ||
    !s.names.every((n) => isPersistentLocalEventName(n)) ||
    typeof s.memberId !== "string" ||
    !s.memberId.trim() ||
    (s.pairMemberId !== undefined && (typeof s.pairMemberId !== "string" || !s.pairMemberId.trim())) ||
    (s.teamId !== undefined && typeof s.teamId !== "string") ||
    (s.channelId !== undefined && typeof s.channelId !== "string") ||
    (s.pairId !== undefined && typeof s.pairId !== "string") ||
    (s.runIds !== undefined &&
      (!Array.isArray(s.runIds) || !s.runIds.every((id) => typeof id === "string"))) ||
    !s.filterKeys ||
    typeof s.filterKeys !== "object" ||
    Array.isArray(s.filterKeys)
  ) {
    throw new Error(`Invalid events state file "${filePath}": malformed multi-stream scope metadata.`);
  }

  const sortedNames = [...new Set(s.names as PersistentLocalEventName[])].sort() as PersistentLocalEventName[];
  if (sortedNames.length < 2) {
    throw new Error(`Invalid events state file "${filePath}": multi-stream scope requires at least two streams.`);
  }
  if (sortedNames.includes("room.pair.message") && typeof s.pairMemberId !== "string") {
    throw new Error(`Invalid events state file "${filePath}": missing pairMemberId in multi-stream scope.`);
  }
  const rawFilterKeys = s.filterKeys as Record<string, unknown>;
  const filterKeys: Partial<Record<PersistentLocalEventName, string>> = {};
  for (const name of sortedNames) {
    const val = rawFilterKeys[name];
    if (typeof val !== "string") {
      throw new Error(`Invalid events state file "${filePath}": malformed filterKeys for ${name}.`);
    }
    filterKeys[name] = val;
  }

  const loadedScope: MultiStreamEventsScope = {
    url: s.url,
    names: sortedNames,
    memberId: s.memberId.trim(),
    ...(typeof s.pairMemberId === "string" ? { pairMemberId: s.pairMemberId.trim() } : {}),
    ...(typeof s.teamId === "string" ? { teamId: s.teamId } : {}),
    ...(typeof s.channelId === "string" ? { channelId: s.channelId } : {}),
    ...(typeof s.pairId === "string" ? { pairId: s.pairId } : {}),
    ...(Array.isArray(s.runIds) && s.runIds.length > 0 ? { runIds: [...(s.runIds as string[])].sort() } : {}),
    filterKeys,
  };

  if (!obj.cursors || typeof obj.cursors !== "object" || Array.isArray(obj.cursors)) {
    throw new Error(`Invalid events state file "${filePath}": cursors must be an object.`);
  }
  const rawCursors = obj.cursors as Record<string, unknown>;
  const cursors: Partial<Record<PersistentLocalEventName, string | null>> = {};
  for (const name of sortedNames) {
    const cur = rawCursors[name];
    if (cur !== undefined && cur !== null && typeof cur !== "string") {
      throw new Error(`Invalid events state file "${filePath}": cursor for ${name} must be a string or null.`);
    }
    cursors[name] = cur === undefined ? null : cur;
  }

  if (!obj.seenEventIds || typeof obj.seenEventIds !== "object" || Array.isArray(obj.seenEventIds)) {
    throw new Error(`Invalid events state file "${filePath}": seenEventIds must be an object keyed by stream name.`);
  }
  const rawSeenByStream = obj.seenEventIds as Record<string, unknown>;
  const seenEventIds: Partial<Record<PersistentLocalEventName, string[]>> = {};
  for (const name of sortedNames) {
    const rawList = rawSeenByStream[name];
    if (rawList !== undefined && !Array.isArray(rawList)) {
      throw new Error(`Invalid events state file "${filePath}": seenEventIds for ${name} must be an array.`);
    }
    const filtered = Array.isArray(rawList)
      ? rawList.filter((id): id is string => typeof id === "string" && id.length > 0)
      : [];
    seenEventIds[name] = normalizeLocalSeenEventIds(filtered, maxEventIds);
  }

  return {
    version: MULTI_STREAM_STATE_VERSION,
    scope: loadedScope,
    cursors,
    seenEventIds,
    updatedAt: typeof obj.updatedAt === "string" ? obj.updatedAt : new Date().toISOString(),
  };
}

/**
 * Fast local preflight check before making network calls: fails immediately on corrupt JSON,
 * unsupported schema version (including single-stream v1 files), or an obvious `(url, names)` mismatch.
 */
export async function preflightMultiStreamEventsStateFile(
  filePath: string,
  expected: { url: string; names: readonly PersistentLocalEventName[] },
  maxEventIds = DEFAULT_MAX_LOCAL_EVENT_IDS,
): Promise<void> {
  let raw: string;
  try {
    raw = await readFile(filePath, "utf8");
  } catch (err) {
    if ((err as NodeJS.ErrnoException | undefined)?.code === "ENOENT") {
      return;
    }
    throw err;
  }
  const parsed = parsePersistedMultiStreamStateFile(filePath, raw, maxEventIds);
  const normalizedUrl = normalizeLocalEventsUrl(expected.url);
  const expectedNames = [...new Set(expected.names)].sort();
  const namesMatch =
    parsed.scope.names.length === expectedNames.length &&
    parsed.scope.names.every((n, i) => n === expectedNames[i]);
  if (parsed.scope.url !== normalizedUrl || !namesMatch) {
    throw new Error(
      `State file "${filePath}" belongs to (${formatMultiScopeSummary(parsed.scope)}), ` +
        `not ([${expectedNames.join(",")}] @ ${normalizedUrl}). Use a separate --state-file.`,
    );
  }
}

/**
 * Loads and validates a persisted multi-stream state file against `expectedScope`.
 * Returns `undefined` when the file does not exist (`ENOENT`).
 */
export async function loadMultiStreamEventsState(
  filePath: string,
  expectedScope: MultiStreamEventsScope,
  maxEventIds = DEFAULT_MAX_LOCAL_EVENT_IDS,
): Promise<MultiStreamEventsPersistedState | undefined> {
  let raw: string;
  try {
    raw = await readFile(filePath, "utf8");
  } catch (err) {
    if ((err as NodeJS.ErrnoException | undefined)?.code === "ENOENT") {
      return undefined;
    }
    throw err;
  }
  const parsed = parsePersistedMultiStreamStateFile(filePath, raw, maxEventIds);
  if (!multiScopesEqual(parsed.scope, expectedScope)) {
    throw new Error(
      `State file "${filePath}" belongs to (${formatMultiScopeSummary(parsed.scope)}), ` +
        `not (${formatMultiScopeSummary(expectedScope)}). Use a separate --state-file.`,
    );
  }
  return {
    ...parsed,
    scope: expectedScope,
  };
}

/**
 * Serialized atomic writer for `MultiStreamEventsPersistedState` (schema v2).
 */
export class MultiStreamEventsStateStore {
  readonly filePath: string;
  readonly scope: MultiStreamEventsScope;
  readonly #maxEventIds: number;
  #writeChain: Promise<void> = Promise.resolve();

  constructor(
    filePath: string,
    scope: MultiStreamEventsScope,
    options: { maxEventIds?: number } = {},
  ) {
    this.filePath = filePath;
    this.scope = scope;
    this.#maxEventIds = Math.max(16, Math.floor(options.maxEventIds ?? DEFAULT_MAX_LOCAL_EVENT_IDS));
  }

  async save(getSnapshot: () => MultiStreamEventsSnapshot): Promise<void> {
    const run = this.#writeChain.then(async () => {
      const snap = getSnapshot();
      const cursors: Partial<Record<PersistentLocalEventName, string | null>> = {};
      const seenEventIds: Partial<Record<PersistentLocalEventName, string[]>> = {};
      for (const name of this.scope.names) {
        const cur = snap.cursors[name];
        cursors[name] = cur === undefined ? null : cur;
        seenEventIds[name] = normalizeLocalSeenEventIds(snap.seenEventIds[name] ?? [], this.#maxEventIds);
      }
      const doc: MultiStreamEventsPersistedState = {
        version: MULTI_STREAM_STATE_VERSION,
        scope: this.scope,
        cursors,
        seenEventIds,
        updatedAt: new Date().toISOString(),
      };
      await atomicWriteFile(this.filePath, `${JSON.stringify(doc, null, 2)}\n`);
    });
    this.#writeChain = run.catch(() => {});
    await run;
  }

  async drain(): Promise<void> {
    await this.#writeChain;
  }
}
