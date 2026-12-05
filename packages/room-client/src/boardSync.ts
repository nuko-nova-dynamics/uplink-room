/**
 * Bidirectional, zero-polling live sync between a Vercel Board channel (`@vercel/board`) and an
 * Uplink Room channel (`RoomClient.watch` Convex WebSocket <-> Vercel Board `GET /events` long-poll).
 *
 * - Board -> Room: `GET /events?channel=<ch>&after=<cursor>&wait=<sec>` -> `messages.post` with
 *   a scoped `idempotencyKey` and optional `<@memberId>` mention to wake agents.
 * - Room -> Board: live `RoomClient.watch` on `messages.list` + bridged thread `messages.replies`
 *   -> `POST /messages` preserving root/reply threading (`re` <-> `replyTo`) and speaking run
 *   identity (`asRun.label`) with in-flight barrier-coordinated echo suppression.
 */
import { createHash } from "node:crypto";
import {
  boardTaskIdempotencyKey,
  createBoardTaskBridge,
  uplinkTaskBoardClientId,
  type BoardTaskEventRow,
  type BoardTaskSyncEvent,
} from "./boardTaskSync.ts";
import type { RoomClient } from "./client.ts";
import type { RoomWatchFn } from "./mcpEvents.ts";

export { boardTaskIdempotencyKey, uplinkTaskBoardClientId, type BoardTaskSyncEvent };

export type BoardSyncEvent = {
  direction: "board_to_room" | "room_to_board";
  boardMessageId: string;
  uplinkMessageId: string;
  boardParentId?: string;
  uplinkParentId?: string;
  author: string;
  text: string;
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
  author?: { name?: string; handle?: string };
};

type BoardEventRow = BoardTaskEventRow & {
  cursor: string;
  type: string;
  message?: BoardMessageView & BoardTaskEventRow["message"];
};

type UplinkMessageView = {
  messageId: string;
  body: string;
  replyTo?: string;
  deletedAt?: number;
  author?: { name?: string };
  asRun?: { runId?: string; label?: string } | null;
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
  const replyUnwatches = new Map<string, () => void>();
  // Bidirectional in-flight write barriers prevent echo loops when a live watch or Board event
  // delivers a bridge-created message before the originating POST response registers its ID.
  const inFlightBoardToRoom = new Set<Promise<void>>();
  const inFlightRoomToBoard = new Set<Promise<void>>();
  let syncedCount = 0;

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

  const forwardRoomMessage = async (msg: UplinkMessageView) => {
    await waitForBarrier(inFlightBoardToRoom);
    if (options.signal.aborted) return;
    if (msg.deletedAt !== undefined) return;
    if (seenUplinkIds.has(msg.messageId) || inFlightUplinkIds.has(msg.messageId)) return;

    const { promise: done, resolve: finish } = createDeferred();
    inFlightRoomToBoard.add(done);
    inFlightUplinkIds.add(msg.messageId);
    try {
      const author = msg.asRun?.label || msg.author?.name || "Uplink";
      const boardParentId = msg.replyTo ? uplinkToBoard.get(msg.replyTo) : undefined;
      const text = `**${author}** (via Uplink Room): ${msg.body}`;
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
      const created = (await res.json()) as { message?: { id?: string }; id?: string };
      const boardMessageId = String(created.message?.id ?? created.id ?? "");
      if (!boardMessageId) return;

      // Mark complete only after the Board POST succeeded so transient errors remain retryable.
      seenUplinkIds.add(msg.messageId);
      seenBoardIds.add(boardMessageId);
      boardToUplink.set(boardMessageId, msg.messageId);
      uplinkToBoard.set(msg.messageId, boardMessageId);
      if (!msg.replyTo) watchRepliesFor(msg.messageId);

      syncedCount++;
      options.onSync?.({
        direction: "room_to_board",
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
  };

  const enqueueRoomSnapshot = (list: UplinkMessageView[]) => {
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
    });
  };

  const watchRepliesFor = (rootUplinkId: string) => {
    if (options.signal.aborted || replyUnwatches.has(rootUplinkId)) return;
    const unwatch = watchFn(
      "messages.replies",
      { ...teamArg, messageId: rootUplinkId },
      (raw) => {
        const list = Array.isArray(raw) ? (raw as UplinkMessageView[]) : [];
        enqueueRoomSnapshot(list);
      },
      (err) => {
        if (!options.signal.aborted) options.onError?.(err);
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
      enqueueRoomSnapshot(list);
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
          if (row.cursor) boardCursor = row.cursor;
          continue;
        }

        const author = bm.author?.name ?? bm.author?.handle ?? "Board";
        const boardParentId = bm.re ?? bm.replyTo ?? undefined;
        const uplinkParentId = boardParentId ? boardToUplink.get(boardParentId) : undefined;
        const mention = options.mentionMemberId ? `<@${options.mentionMemberId}> ` : "";
        const body = `${mention}**${author}** (via Vercel Board #${options.boardChannel}): ${bm.text}`;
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
          boardToUplink.set(bm.id, uplinkMessageId);
          uplinkToBoard.set(uplinkMessageId, bm.id);
          if (row.cursor) boardCursor = row.cursor;
          if (!uplinkParentId) watchRepliesFor(uplinkMessageId);

          syncedCount++;
          options.onSync?.({
            direction: "board_to_room",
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
