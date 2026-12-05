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
import { boardEmojiToUnicode, canonicalBoardEmoji, unicodeToBoardEmoji } from "./boardEmoji.ts";
import {
  boardTaskIdempotencyKey,
  createBoardTaskBridge,
  uplinkTaskBoardClientId,
  type BoardTaskEventRow,
  type BoardTaskSyncEvent,
} from "./boardTaskSync.ts";
import { RoomApiError, type RoomClient } from "./client.ts";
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
  staleRoomBodies: Set<string>;
  origin: "board" | "room";
  author: string;
  lastRoomBody: string;
  lastBoardText: string;
  deleted: boolean;
  boardToRoomReactions: Set<string>;
  roomToBoardReactions: Set<string>;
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

  const boardHeaders = (hasBody: boolean): Record<string, string> => ({
    ...(options.boardToken ? { authorization: `Bearer ${options.boardToken}` } : {}),
    ...(hasBody ? { "content-type": "application/json" } : {}),
  });

  const seenBoardIds = new Set<string>();
  const seenUplinkIds = new Set<string>();
  const inFlightUplinkIds = new Set<string>();
  const boardToUplink = new Map<string, string>();
  const uplinkToBoard = new Map<string, string>();
  const byBoardId = new Map<string, SyncedMessageRecord>();
  const byUplinkId = new Map<string, SyncedMessageRecord>();
  const pendingBoardSelfEdits = new Map<string, number>();
  const pendingBoardSelfReactions = new Map<string, number>();
  let bridgeBoardActor: string | undefined;
  const replyUnwatches = new Map<string, () => void>();
  // Bidirectional in-flight write barriers prevent echo loops when a live watch or Board event
  // delivers a bridge-created message or mutation before the originating response registers it.
  const inFlightBoardToRoom = new Set<Promise<void>>();
  const inFlightRoomToBoard = new Set<Promise<void>>();
  let syncedCount = 0;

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

  const bumpPendingSelfReaction = (key: string, delta: number) =>
    bumpCounter(pendingBoardSelfReactions, key, delta);

  const bumpPendingSelfEdit = (key: string, delta: number) =>
    bumpCounter(pendingBoardSelfEdits, key, delta);

  const stopReplyWatch = (rootUplinkId: string) => {
    const stop = replyUnwatches.get(rootUplinkId);
    if (stop) {
      replyUnwatches.delete(rootUplinkId);
      stop();
    }
  };

  const markRecordDeleted = (record: SyncedMessageRecord) => {
    record.deleted = true;
    stopReplyWatch(record.uplinkMessageId);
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

  // 1. Baseline existing Uplink Room messages so we don't replay historical channel traffic.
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
  for (const m of Array.isArray(existingRoom) ? existingRoom : []) {
    seenUplinkIds.add(m.messageId);
  }

  // 2. Establish baseline Vercel Board cursor.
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
  let boardCursor = baseBody.cursor ?? "0";
  for (const ev of baseBody.events ?? []) {
    if (ev.message?.id) seenBoardIds.add(ev.message.id);
  }

  let roomChain = Promise.resolve();

  const syncRoomReactionsToBoard = async (record: SyncedMessageRecord, msg: UplinkMessageView) => {
    if (options.signal.aborted || record.deleted) return;
    const desiredBoardEmojis = new Set<string>();
    for (const r of msg.reactions ?? []) {
      const othersCount = r.count - (r.mine ? 1 : 0);
      if (othersCount <= 0) continue;
      const canonical = unicodeToBoardEmoji(r.emoji);
      if (canonical) desiredBoardEmojis.add(canonical);
    }

    const toAdd = Array.from(desiredBoardEmojis).filter((e) => !record.roomToBoardReactions.has(e));
    const toRemove = Array.from(record.roomToBoardReactions).filter((e) => !desiredBoardEmojis.has(e));
    if (toAdd.length === 0 && toRemove.length === 0) return;

    const sendReaction = async (canonical: string, remove: boolean) => {
      if (options.signal.aborted || record.deleted) return;
      const selfKey = `${record.boardMessageId}|${canonical}|${remove ? "removed" : "added"}`;
      const { promise: done, resolve: finish } = createDeferred();
      inFlightRoomToBoard.add(done);
      bumpPendingSelfReaction(selfKey, 1);
      let committed = false;
      try {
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
          if (remove) record.roomToBoardReactions.delete(canonical);
          else record.roomToBoardReactions.add(canonical);
          syncedCount++;
          options.onSync?.({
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
        if (!committed) bumpPendingSelfReaction(selfKey, -1);
        inFlightRoomToBoard.delete(done);
        finish();
      }
    };

    for (const canonical of toAdd) await sendReaction(canonical, false);
    for (const canonical of toRemove) await sendReaction(canonical, true);
  };

  const deleteBoardMessageForRecord = async (record: SyncedMessageRecord) => {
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
        markRecordDeleted(record);
        syncedCount++;
        options.onSync?.({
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
        markRecordDeleted(record);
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

    // 1. Tombstone delete sync (Room -> Board, for messages with replies)
    if (msg.deletedAt !== undefined) {
      await deleteBoardMessageForRecord(record);
      return;
    }

    // Ignore stale pre-edit snapshots queued before a Board->Room edit settled in the live watch.
    if (
      (record.hasEditedInRoom && msg.editedAt === undefined) ||
      (msg.editedAt !== undefined &&
        record.lastObservedRoomEditedAt !== undefined &&
        msg.editedAt < record.lastObservedRoomEditedAt)
    ) {
      return;
    }

    if (msg.body === record.lastRoomBody) {
      record.staleRoomBodies.clear();
      if (msg.editedAt !== undefined) {
        record.lastObservedRoomEditedAt = Math.max(record.lastObservedRoomEditedAt ?? 0, msg.editedAt);
      }
    } else if (record.staleRoomBodies.has(msg.body)) {
      return;
    } else {
      // 2. Edit sync (Room -> Board)
      const nextBoardText = formatRoomToBoardText(record.author, msg.body);
      const editKey = `${record.boardMessageId}|${nextBoardText}`;
      const { promise: done, resolve: finish } = createDeferred();
      inFlightRoomToBoard.add(done);
      inFlightUplinkIds.add(msg.messageId);
      bumpPendingSelfEdit(editKey, 1);
      let committed = false;
      try {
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
          record.lastRoomBody = msg.body;
          record.lastBoardText = nextBoardText;
          record.staleRoomBodies.clear();
          if (msg.editedAt !== undefined) record.lastObservedRoomEditedAt = msg.editedAt;
          syncedCount++;
          options.onSync?.({
            direction: "room_to_board",
            action: "edited",
            boardMessageId: record.boardMessageId,
            uplinkMessageId: msg.messageId,
            author: record.author,
            text: msg.body,
            at: new Date().toISOString(),
          });
        } else {
          const errText = await res.text();
          if (res.status === 404 || (res.status === 400 && errText.includes("message_deleted"))) {
            markRecordDeleted(record);
            return;
          }
          if (res.status === 403) {
            // Board copy is not owned by the bridge; stop retrying this edit.
            record.lastRoomBody = msg.body;
            record.staleRoomBodies.clear();
            if (msg.editedAt !== undefined) record.lastObservedRoomEditedAt = msg.editedAt;
          } else {
            throw new Error(
              `Vercel Board POST /messages/${record.boardMessageId}/edit failed (HTTP ${res.status}): ${errText}`,
            );
          }
        }
      } finally {
        if (!committed) bumpPendingSelfEdit(editKey, -1);
        inFlightUplinkIds.delete(msg.messageId);
        inFlightRoomToBoard.delete(done);
        finish();
      }
    }

    // 3. Reaction sync (Room -> Board)
    await syncRoomReactionsToBoard(record, msg);
  };

  const forwardRoomMessage = async (msg: UplinkMessageView) => {
    await waitForBarrier(inFlightBoardToRoom);
    if (options.signal.aborted) return;
    if (inFlightUplinkIds.has(msg.messageId)) return;
    if (seenUplinkIds.has(msg.messageId)) {
      await reconcileExistingRoomMessage(msg);
      return;
    }
    if (msg.deletedAt !== undefined) return;

    const { promise: done, resolve: finish } = createDeferred();
    inFlightRoomToBoard.add(done);
    inFlightUplinkIds.add(msg.messageId);
    let createdRecord: SyncedMessageRecord | undefined;
    try {
      const author = msg.asRun?.label || msg.author?.name || "Uplink";
      const boardParentId = msg.replyTo ? uplinkToBoard.get(msg.replyTo) : undefined;
      const text = formatRoomToBoardText(author, msg.body);
      const payload = boardParentId
        ? { re: boardParentId, text }
        : { channel: options.boardChannel, text };

      const res = await boardFetch(`${boardBase}/messages`, {
        method: "POST",
        headers: boardHeaders(true),
        body: JSON.stringify(payload),
        signal: options.signal,
      });
      if (!res.ok) {
        throw new Error(`Vercel Board POST /messages failed (HTTP ${res.status}): ${await res.text()}`);
      }
      const created = (await res.json()) as {
        message?: { id?: string; by?: { actor?: string }; author?: { id?: string } };
        id?: string;
      };
      const boardMessageId = String(created.message?.id ?? created.id ?? "");
      if (!boardMessageId) return;
      const createdActor = created.message?.by?.actor ?? created.message?.author?.id;
      if (typeof createdActor === "string" && createdActor) {
        bridgeBoardActor = createdActor;
      }

      // Mark complete only after the Board POST succeeded so transient errors remain retryable.
      seenUplinkIds.add(msg.messageId);
      seenBoardIds.add(boardMessageId);
      createdRecord = {
        boardMessageId,
        uplinkMessageId: msg.messageId,
        ...(msg.replyTo ? { uplinkParentId: msg.replyTo } : {}),
        ...(msg.postedAt !== undefined ? { postedAt: msg.postedAt } : {}),
        hasEditedInRoom: false,
        ...(msg.editedAt !== undefined ? { lastObservedRoomEditedAt: msg.editedAt } : {}),
        staleRoomBodies: new Set(),
        origin: "room",
        author,
        lastRoomBody: msg.body,
        lastBoardText: text,
        deleted: false,
        boardToRoomReactions: new Set(),
        roomToBoardReactions: new Set(),
        boardActorsByEmoji: new Map(),
      };
      registerRecord(createdRecord);
      if (!msg.replyTo) watchRepliesFor(msg.messageId);

      syncedCount++;
      options.onSync?.({
        direction: "room_to_board",
        action: "posted",
        boardMessageId,
        uplinkMessageId: msg.messageId,
        ...(boardParentId ? { boardParentId } : {}),
        ...(msg.replyTo ? { uplinkParentId: msg.replyTo } : {}),
        author,
        text: msg.body,
        at: new Date().toISOString(),
      });
    } finally {
      inFlightUplinkIds.delete(msg.messageId);
      inFlightRoomToBoard.delete(done);
      finish();
    }

    if (createdRecord && msg.reactions?.length) {
      await syncRoomReactionsToBoard(createdRecord, msg);
    }
  };

  type RoomSnapshotScope = { kind: "channel" } | { kind: "replies"; rootUplinkId: string };

  const reconcileHardDeletedRoomMessages = async (
    list: UplinkMessageView[],
    scope: RoomSnapshotScope,
  ) => {
    await waitForBarrier(inFlightBoardToRoom);
    if (options.signal.aborted) return;
    const present = new Set(list.map((m) => m.messageId));
    const oldestWindowPostedAt =
      scope.kind === "channel" && list.length >= 50 ? list[0]?.postedAt : undefined;

    for (const record of Array.from(byUplinkId.values())) {
      if (options.signal.aborted) break;
      if (record.deleted || inFlightUplinkIds.has(record.uplinkMessageId)) continue;
      if (present.has(record.uplinkMessageId)) continue;
      if (scope.kind === "channel") {
        if (record.uplinkParentId !== undefined) continue;
        if (
          oldestWindowPostedAt !== undefined &&
          record.postedAt !== undefined &&
          record.postedAt < oldestWindowPostedAt
        ) {
          continue;
        }
      } else {
        if (record.uplinkParentId !== scope.rootUplinkId) continue;
      }

      // Confirm hard deletion via messages.get so window pagination or partial snapshots never
      // produce false deletes (Uplink Room removes messages with 0 replies rather than tombstoning).
      try {
        const fetched = (await client.call(
          "messages.get",
          { ...teamArg, messageId: record.uplinkMessageId },
          { signal: options.signal },
        )) as UplinkMessageView | null;
        if (fetched === null || (typeof fetched === "object" && fetched.deletedAt !== undefined)) {
          await deleteBoardMessageForRecord(record);
        }
      } catch (err) {
        if (options.signal.aborted) break;
        if (err instanceof RoomApiError && err.code === "not_found") {
          await deleteBoardMessageForRecord(record);
        } else {
          options.onError?.(err instanceof Error ? err : new Error(String(err)));
        }
      }
    }
  };

  const enqueueRoomSnapshot = (list: UplinkMessageView[], scope: RoomSnapshotScope) => {
    roomChain = roomChain.then(async () => {
      for (const item of list) {
        if (options.signal.aborted) break;
        try {
          await forwardRoomMessage(item);
        } catch (err) {
          if (!options.signal.aborted) {
            options.onError?.(err instanceof Error ? err : new Error(String(err)));
          }
        }
      }
      if (!options.signal.aborted) {
        await reconcileHardDeletedRoomMessages(list, scope);
      }
    });
  };

  const watchRepliesFor = (rootUplinkId: string) => {
    if (options.signal.aborted || replyUnwatches.has(rootUplinkId)) return;
    const unwatch = watchFn(
      "messages.replies",
      { ...teamArg, messageId: rootUplinkId },
      (raw) => {
        const list = Array.isArray(raw) ? (raw as UplinkMessageView[]) : [];
        enqueueRoomSnapshot(list, { kind: "replies", rootUplinkId });
      },
      (err) => {
        if (options.signal.aborted) return;
        if (err instanceof RoomApiError && err.code === "not_found") {
          stopReplyWatch(rootUplinkId);
          return;
        }
        options.onError?.(err);
      },
    );
    replyUnwatches.set(rootUplinkId, unwatch);
  };

  // 3. Watch Uplink Room channel (and optionally tasks board) live via Convex WebSocket.
  const taskBridge = options.syncTasks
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
        ...(options.onTaskSync ? { onTaskSync: options.onTaskSync } : {}),
        ...(options.onError ? { onError: options.onError } : {}),
      })
    : null;
  if (taskBridge) {
    try {
      await taskBridge.start();
    } catch (err) {
      if (options.signal.aborted) return { syncedCount: 0 };
      throw err;
    }
  }
  if (options.signal.aborted) {
    taskBridge?.stop();
    return { syncedCount: 0 };
  }

  const unwatchChannel = watchFn(
    "messages.list",
    { ...teamArg, channelId: options.uplinkChannelId, limit: 50 },
    (raw) => {
      const list = Array.isArray(raw) ? (raw as UplinkMessageView[]) : [];
      enqueueRoomSnapshot(list, { kind: "channel" });
    },
    (err) => {
      if (!options.signal.aborted) options.onError?.(err);
    },
  );

  options.onReady?.({ boardCursor });

  // 4. Long-poll Vercel Board `/events` until `signal` aborts.
  try {
    while (!options.signal.aborted) {
      const qs = new URLSearchParams({
        channel: options.boardChannel,
        after: boardCursor,
        wait: String(waitSec),
      });
      let resp: Response;
      try {
        resp = await boardFetch(`${boardBase}/events?${qs.toString()}`, {
          headers: boardHeaders(false),
          signal: options.signal,
        });
      } catch (err) {
        if (options.signal.aborted) break;
        options.onError?.(err instanceof Error ? err : new Error(String(err)));
        await abortableSleep(500, options.signal);
        continue;
      }
      if (!resp.ok) {
        if (options.signal.aborted) break;
        options.onError?.(new Error(`Vercel Board /events failed (HTTP ${resp.status})`));
        await abortableSleep(500, options.signal);
        continue;
      }

      const page = (await resp.json()) as { events?: BoardEventRow[]; cursor?: string };
      let failedRow = false;

      for (const row of page.events ?? []) {
        if (options.signal.aborted) break;
        if (taskBridge && row.type.startsWith("task.")) {
          try {
            await taskBridge.handleBoardEvent(row);
            if (row.cursor) boardCursor = row.cursor;
          } catch (err) {
            if (options.signal.aborted) break;
            options.onError?.(err instanceof Error ? err : new Error(String(err)));
            failedRow = true;
            break;
          }
          continue;
        }
        if (row.type === "message.edited") {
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
            bumpPendingSelfEdit(editKey, -1);
            if (row.cursor) boardCursor = row.cursor;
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
            record.staleRoomBodies.add(record.lastRoomBody);
            record.hasEditedInRoom = true;
            record.lastBoardText = nextText;
            record.lastRoomBody = nextRoomBody;
            if (row.cursor) boardCursor = row.cursor;
            syncedCount++;
            options.onSync?.({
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
              markRecordDeleted(record);
              if (row.cursor) boardCursor = row.cursor;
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
            markRecordDeleted(record);
            if (row.cursor) boardCursor = row.cursor;
            syncedCount++;
            options.onSync?.({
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
              markRecordDeleted(record);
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
          const mayBeBridge =
            bridgeBoardActor === undefined || !eventActor || eventActor === bridgeBoardActor;
          if (pendingSelf > 0 && mayBeBridge) {
            bumpPendingSelfReaction(selfKey, -1);
            if (row.cursor) boardCursor = row.cursor;
            continue;
          }

          const actorKey = eventActor || "__board_user__";
          const existingActors = record.boardActorsByEmoji.get(canonical) ?? new Set<string>();
          const reactorName = row.actor?.name ?? row.actor?.handle ?? "Board";

          if (row.type === "reaction.added") {
            if (record.boardToRoomReactions.has(canonical)) {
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
              options.onSync?.({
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
                markRecordDeleted(record);
                if (row.cursor) boardCursor = row.cursor;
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
            options.onSync?.({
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
              markRecordDeleted(record);
              record.boardActorsByEmoji.delete(canonical);
              record.boardToRoomReactions.delete(canonical);
              if (row.cursor) boardCursor = row.cursor;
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
        if (bm.deleted) {
          seenBoardIds.add(bm.id);
          if (row.cursor) boardCursor = row.cursor;
          continue;
        }

        const author = bm.author?.name ?? bm.author?.handle ?? "Board";
        const boardParentId = bm.re ?? bm.replyTo ?? undefined;
        const uplinkParentId = boardParentId ? boardToUplink.get(boardParentId) : undefined;
        const body = formatBoardToRoomBody(author, bm.text);
        const idempotencyKey = boardIdempotencyKey(
          boardBase,
          options.boardChannel,
          options.uplinkChannelId,
          bm.id,
        );

        const { promise: done, resolve: finish } = createDeferred();
        inFlightBoardToRoom.add(done);
        try {
          const uplinkMessageId = (await client.call(
            "messages.post",
            {
              ...teamArg,
              channelId: options.uplinkChannelId,
              body,
              ...(uplinkParentId ? { replyTo: uplinkParentId } : {}),
              idempotencyKey,
            },
            { signal: options.signal },
          )) as string;

          seenBoardIds.add(bm.id);
          seenUplinkIds.add(uplinkMessageId);
          registerRecord({
            boardMessageId: bm.id,
            uplinkMessageId,
            ...(uplinkParentId ? { uplinkParentId } : {}),
            hasEditedInRoom: false,
            staleRoomBodies: new Set(),
            origin: "board",
            author,
            lastRoomBody: body,
            lastBoardText: bm.text,
            deleted: false,
            boardToRoomReactions: new Set(),
            roomToBoardReactions: new Set(),
            boardActorsByEmoji: new Map(),
          });
          if (row.cursor) boardCursor = row.cursor;
          if (!uplinkParentId) watchRepliesFor(uplinkMessageId);

          syncedCount++;
          options.onSync?.({
            direction: "board_to_room",
            action: "posted",
            boardMessageId: bm.id,
            uplinkMessageId,
            ...(boardParentId ? { boardParentId } : {}),
            ...(uplinkParentId ? { uplinkParentId } : {}),
            author,
            text: bm.text,
            at: new Date().toISOString(),
          });
        } catch (err) {
          if (options.signal.aborted) break;
          options.onError?.(err instanceof Error ? err : new Error(String(err)));
          failedRow = true;
          break;
        } finally {
          inFlightBoardToRoom.delete(done);
          finish();
        }
      }

      if (failedRow) {
        await abortableSleep(500, options.signal);
        continue;
      }
      if (!options.signal.aborted && typeof page.cursor === "string" && page.cursor) {
        boardCursor = page.cursor;
      }
    }
    await roomChain;
    await taskBridge?.drain();
  } finally {
    unwatchChannel();
    taskBridge?.stop();
    for (const stop of replyUnwatches.values()) stop();
    replyUnwatches.clear();
  }

  return { syncedCount };
}
