/**
 * Atomic, scope-validated disk persistence for remote SEP-3415 (`io.modelcontextprotocol/events`)
 * CLI subscriptions and pollers (`uplink events subscribe --state-file` and `uplink events poll --state-file`).
 *
 * Persists the latest durable cursor, bounded seen `eventId` dedup history, and Standard Webhooks
 * `McpWebhookReplayGuard` state so restarts resume without missing offline events or re-triggering
 * handlers for already-processed deliveries.
 */
import { randomBytes } from "node:crypto";
import { mkdir, readFile, rename, unlink, writeFile } from "node:fs/promises";
import { dirname } from "node:path";
import type { ReplayGuardState } from "./mcpWebhookReceiver.ts";

export const REMOTE_EVENTS_STATE_VERSION = 1;
export const DEFAULT_MAX_PERSISTED_EVENT_IDS = 4_096;

export type RemoteEventsScope = {
  /** Normalized remote MCP endpoint URL. */
  url: string;
  /** SEP-3415 event type name (e.g. `room.message.addressed`). */
  name: string;
  /** Canonical JSON encoding of event arguments (`"{}"` when omitted). */
  argsKey: string;
};

export type RemoteEventsPersistedState = {
  version: 1;
  scope: RemoteEventsScope;
  cursor: string | null;
  seenEventIds: string[];
  replay: ReplayGuardState;
  updatedAt: string;
};

export type RemoteEventsSnapshot = {
  cursor: string | null;
  seenEventIds: readonly string[];
  replay: ReplayGuardState;
};

function stableJson(value: unknown): string {
  if (value === null || typeof value !== "object") {
    return JSON.stringify(value);
  }
  if (Array.isArray(value)) {
    return `[${value.map((item) => (item === undefined ? "null" : stableJson(item))).join(",")}]`;
  }
  const obj = value as Record<string, unknown>;
  const keys = Object.keys(obj)
    .filter((k) => obj[k] !== undefined)
    .sort();
  return `{${keys.map((k) => `${JSON.stringify(k)}:${stableJson(obj[k])}`).join(",")}}`;
}

/** Normalizes `(url, name, args)` into a deterministic scope descriptor for state-file matching. */
export function buildRemoteEventsScope(
  url: string,
  name: string,
  args?: Record<string, unknown>,
): RemoteEventsScope {
  let normalizedUrl = url;
  try {
    normalizedUrl = new URL(url).href;
  } catch {
    // Keep raw string if already validated elsewhere.
  }
  return {
    url: normalizedUrl,
    name,
    argsKey: stableJson(args ?? {}),
  };
}

/** Keeps unique event IDs in insertion order, retaining the newest `maxEntries`. */
export function normalizeSeenEventIds(
  ids: Iterable<string>,
  maxEntries = DEFAULT_MAX_PERSISTED_EVENT_IDS,
): string[] {
  const cap = Math.max(16, Math.floor(maxEntries));
  const set = new Set<string>();
  for (const id of ids) {
    if (typeof id !== "string" || !id) continue;
    // Refresh insertion order if repeated so the newest occurrence stays near the tail.
    if (set.has(id)) set.delete(id);
    set.add(id);
  }
  const list = Array.from(set);
  return list.length > cap ? list.slice(-cap) : list;
}

export function cloneReplayState(state: ReplayGuardState | undefined): ReplayGuardState {
  if (!state) return { recent: [] };
  const recent: Array<[string, number]> = [];
  if (Array.isArray(state.recent)) {
    for (const entry of state.recent) {
      if (
        Array.isArray(entry) &&
        typeof entry[0] === "string" &&
        entry[0].length > 0 &&
        typeof entry[1] === "number" &&
        Number.isFinite(entry[1])
      ) {
        recent.push([entry[0], entry[1]]);
      }
    }
  }
  return {
    ...(typeof state.floorSec === "number" && Number.isFinite(state.floorSec)
      ? { floorSec: state.floorSec }
      : {}),
    recent,
  };
}

/**
 * Loads and validates a persisted remote MCP events state file against `expectedScope`.
 * Returns `undefined` when the file does not exist yet (`ENOENT`), and throws on corrupt JSON,
 * unsupported schema versions, or scope mismatches so unrelated streams never overwrite each other.
 */
export async function loadRemoteEventsState(
  filePath: string,
  expectedScope: RemoteEventsScope,
  maxEventIds = DEFAULT_MAX_PERSISTED_EVENT_IDS,
): Promise<RemoteEventsPersistedState | undefined> {
  let raw: string;
  try {
    raw = await readFile(filePath, "utf8");
  } catch (err) {
    if ((err as NodeJS.ErrnoException | undefined)?.code === "ENOENT") {
      return undefined;
    }
    throw err;
  }

  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch (err) {
    throw new Error(
      `Invalid JSON in remote events state file "${filePath}": ${err instanceof Error ? err.message : String(err)}`,
    );
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    throw new Error(`Invalid remote events state file "${filePath}": expected a JSON object.`);
  }
  const obj = parsed as Record<string, unknown>;
  if (obj.version !== REMOTE_EVENTS_STATE_VERSION) {
    throw new Error(
      `Unsupported remote events state file version in "${filePath}": expected ${REMOTE_EVENTS_STATE_VERSION}, got ${String(obj.version)}.`,
    );
  }

  const rawScope = obj.scope;
  if (!rawScope || typeof rawScope !== "object" || Array.isArray(rawScope)) {
    throw new Error(`Invalid remote events state file "${filePath}": missing scope metadata.`);
  }
  const scopeObj = rawScope as Record<string, unknown>;
  if (
    typeof scopeObj.url !== "string" ||
    typeof scopeObj.name !== "string" ||
    typeof scopeObj.argsKey !== "string"
  ) {
    throw new Error(`Invalid remote events state file "${filePath}": malformed scope metadata.`);
  }
  if (
    scopeObj.url !== expectedScope.url ||
    scopeObj.name !== expectedScope.name ||
    scopeObj.argsKey !== expectedScope.argsKey
  ) {
    throw new Error(
      `State file "${filePath}" belongs to (${scopeObj.name} @ ${scopeObj.url} args=${scopeObj.argsKey}), ` +
        `not (${expectedScope.name} @ ${expectedScope.url} args=${expectedScope.argsKey}). Use a separate --state-file.`,
    );
  }

  if (obj.cursor !== null && typeof obj.cursor !== "string") {
    throw new Error(`Invalid remote events state file "${filePath}": cursor must be a string or null.`);
  }

  const rawSeen = Array.isArray(obj.seenEventIds)
    ? obj.seenEventIds.filter((id): id is string => typeof id === "string" && id.length > 0)
    : [];
  const rawReplay =
    obj.replay && typeof obj.replay === "object" && !Array.isArray(obj.replay)
      ? (obj.replay as ReplayGuardState)
      : undefined;

  return {
    version: REMOTE_EVENTS_STATE_VERSION,
    scope: expectedScope,
    cursor: obj.cursor,
    seenEventIds: normalizeSeenEventIds(rawSeen, maxEventIds),
    replay: cloneReplayState(rawReplay),
    updatedAt: typeof obj.updatedAt === "string" ? obj.updatedAt : new Date().toISOString(),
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
 * Serialized atomic writer for `RemoteEventsPersistedState`.
 * Evaluates `getSnapshot()` inside the write queue so overlapping saves can never overwrite a
 * newer cursor or replay snapshot with an older one.
 */
export class RemoteEventsStateStore {
  readonly filePath: string;
  readonly scope: RemoteEventsScope;
  readonly #maxEventIds: number;
  #writeChain: Promise<void> = Promise.resolve();

  constructor(
    filePath: string,
    scope: RemoteEventsScope,
    options: { maxEventIds?: number } = {},
  ) {
    this.filePath = filePath;
    this.scope = scope;
    this.#maxEventIds = Math.max(16, Math.floor(options.maxEventIds ?? DEFAULT_MAX_PERSISTED_EVENT_IDS));
  }

  async save(getSnapshot: () => RemoteEventsSnapshot): Promise<void> {
    const run = this.#writeChain.then(async () => {
      const snap = getSnapshot();
      const doc: RemoteEventsPersistedState = {
        version: REMOTE_EVENTS_STATE_VERSION,
        scope: this.scope,
        cursor: snap.cursor,
        seenEventIds: normalizeSeenEventIds(snap.seenEventIds, this.#maxEventIds),
        replay: cloneReplayState(snap.replay),
        updatedAt: new Date().toISOString(),
      };
      await atomicWriteFile(this.filePath, `${JSON.stringify(doc, null, 2)}\n`);
    });
    // Keep the chain usable even if one disk write fails so retries can succeed later.
    this.#writeChain = run.catch(() => {});
    await run;
  }

  async drain(): Promise<void> {
    await this.#writeChain;
  }
}
