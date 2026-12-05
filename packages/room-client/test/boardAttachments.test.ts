import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { api } from "@uplink-room/backend/api";
import { describe, expect, test } from "vitest";
import {
  AttachmentSizeError,
  BOARD_ATTACHMENT_DIRECT_MAX_BYTES,
  formatSkippedAttachmentsNote,
  isSvgAttachment,
  normalizeMimeType,
  readResponseBytesCapped,
  resolveRoomUploadTarget,
  ROOM_MAX_FILE_BYTES,
  ROOM_MAX_IMAGE_BYTES,
  roomMaxBytesForAttachment,
  sanitizeAttachmentName,
  sniffMagicMimeType,
  transferBoardAttachmentsToRoom,
  transferRoomAttachmentsToBoard,
} from "../src/boardAttachments.ts";
import { boardIdempotencyKey, bridgeBoardAndRoom, type BoardSyncEvent } from "../src/boardSync.ts";
import { BOARD_SYNC_STATE_VERSION, createBoardSyncStateWriter, loadBoardSyncState } from "../src/boardSyncState.ts";
import { main } from "../src/cli.ts";
import { RoomApiError, RoomClient } from "../src/client.ts";
import type { RoomWatchFn } from "../src/mcpEvents.ts";
import { fetchTo, newBackend, newTeamWithAgent, SITE_URL } from "./support.ts";

// Minimal valid 1x1 PNG bytes (exact PNG signature + IHDR + IDAT + IEND).
const PNG_BYTES = new Uint8Array([
  0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
  0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
  0x89, 0x00, 0x00, 0x00, 0x0a, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x00, 0x01, 0x00, 0x00,
  0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae,
  0x42, 0x60, 0x82,
]);
const PDF_BYTES = new TextEncoder().encode("%PDF-1.4\n1 0 obj<<>>endobj\n%%EOF\n");
const TXT_BYTES = new TextEncoder().encode("deploy logs: all green\n");
const SVG_BYTES = new TextEncoder().encode('<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>');

type StoredBoardAttachment = {
  id: string;
  name: string;
  type: string;
  size: number;
  bytes: Uint8Array;
};

type FakeBoardMessage = {
  id: string;
  channel: string;
  text: string;
  re?: string | null;
  author: { id: string; name: string; handle: string };
  attachments: Array<{ id: string; name: string; type: string; size: number }>;
};

class FakeBoardWithBlobs {
  events: Array<{ cursor: string; type: string; message: FakeBoardMessage; actor?: { id: string; name: string } }> = [];
  messages = new Map<string, FakeBoardMessage>();
  blobs = new Map<string, StoredBoardAttachment>();
  waiters = new Set<() => void>();
  nextId = 1;
  nextAttId = 1;
  noBlobStore = false;
  failNextAttachmentDownloadStatus: number | null = null;
  failNextMessagePostStatus: number | null = null;
  downloadAttempts = 0;

  storeBlob(name: string, type: string, bytes: Uint8Array): StoredBoardAttachment {
    const id = `att_${String(this.nextAttId++).padStart(4, "0")}`;
    const entry: StoredBoardAttachment = { id, name, type, size: bytes.byteLength, bytes: new Uint8Array(bytes) };
    this.blobs.set(id, entry);
    return entry;
  }

  postExternal(
    channel: string,
    text: string,
    author: { id: string; name: string; handle: string },
    attachments: StoredBoardAttachment[] = [],
    re?: string,
  ): FakeBoardMessage {
    const id = String(this.nextId++);
    const msg: FakeBoardMessage = {
      id,
      channel,
      text,
      re: re ?? null,
      author,
      attachments: attachments.map(({ id: attId, name, type, size }) => ({ id: attId, name, type, size })),
    };
    this.messages.set(id, msg);
    this.events.push({ cursor: String(this.events.length + 1), type: "message.posted", message: msg, actor: author });
    for (const wake of Array.from(this.waiters)) wake();
    this.waiters.clear();
    return msg;
  }

  fetch: typeof fetch = async (input, init) => {
    const url = new URL(typeof input === "string" ? input : input instanceof URL ? input.href : input.url);
    const method = (init?.method ?? "GET").toUpperCase();

    if (method === "GET" && url.pathname === "/events") {
      const after = Number(url.searchParams.get("after") ?? "0");
      const waitSec = Number(url.searchParams.get("wait") ?? "0");
      if (url.searchParams.get("after") === null) {
        return Response.json({ events: [], cursor: String(this.events.length) });
      }
      let slice = this.events.slice(after);
      if (slice.length === 0 && waitSec > 0 && !init?.signal?.aborted) {
        await new Promise<void>((resolve) => {
          const timer = setTimeout(() => {
            this.waiters.delete(wake);
            resolve();
          }, Math.min(waitSec * 1000, 150));
          const wake = () => {
            clearTimeout(timer);
            resolve();
          };
          this.waiters.add(wake);
          init?.signal?.addEventListener(
            "abort",
            () => {
              clearTimeout(timer);
              this.waiters.delete(wake);
              resolve();
            },
            { once: true },
          );
        });
        slice = this.events.slice(after);
      }
      return Response.json({
        events: slice,
        cursor: slice.length > 0 ? slice[slice.length - 1]!.cursor : String(after),
      });
    }

    if (method === "GET" && url.pathname.startsWith("/attachments/")) {
      this.downloadAttempts++;
      if (this.failNextAttachmentDownloadStatus !== null) {
        const status = this.failNextAttachmentDownloadStatus;
        this.failNextAttachmentDownloadStatus = null;
        return new Response("transient error", { status });
      }
      const id = decodeURIComponent(url.pathname.slice("/attachments/".length));
      const blob = this.blobs.get(id);
      if (!blob) return new Response("not found", { status: 404 });
      return new Response(new Uint8Array(blob.bytes), {
        status: 200,
        headers: { "content-type": blob.type, "content-length": String(blob.size) },
      });
    }

    if (method === "POST" && url.pathname === "/attachments") {
      if (this.noBlobStore) {
        return Response.json({ error: "no_blob_store" }, { status: 501 });
      }
      const headers = new Headers(init?.headers);
      const rawName = headers.get("x-board-filename");
      const name = rawName ? decodeURIComponent(rawName) : "file.bin";
      const type = headers.get("content-type") ?? "application/octet-stream";
      const bytes = new Uint8Array(await new Response(init?.body).arrayBuffer());
      const stored = this.storeBlob(name, type, bytes);
      return Response.json({
        attachment: { id: stored.id, name: stored.name, type: stored.type, size: stored.size },
      });
    }

    if (method === "POST" && url.pathname === "/messages") {
      if (this.failNextMessagePostStatus !== null) {
        const status = this.failNextMessagePostStatus;
        this.failNextMessagePostStatus = null;
        return new Response("transient post error", { status });
      }
      const body = JSON.parse(String(init?.body ?? "{}")) as {
        channel?: string;
        re?: string;
        text?: string;
        attachments?: string[];
      };
      const parent = body.re ? this.messages.get(body.re) : undefined;
      const channel = body.channel ?? parent?.channel ?? "dev";
      const resolvedAtts = (body.attachments ?? []).map((id) => {
        const b = this.blobs.get(id);
        if (!b) throw new Error(`Unknown board attachment ${id}`);
        return { id: b.id, name: b.name, type: b.type, size: b.size };
      });
      const id = String(this.nextId++);
      const msg: FakeBoardMessage = {
        id,
        channel,
        text: body.text ?? "",
        re: body.re ?? null,
        author: { id: "bridge:uplink", name: "Uplink Bridge", handle: "uplink-bridge" },
        attachments: resolvedAtts,
      };
      this.messages.set(id, msg);
      this.events.push({
        cursor: String(this.events.length + 1),
        type: "message.posted",
        message: msg,
        actor: msg.author,
      });
      for (const wake of Array.from(this.waiters)) wake();
      this.waiters.clear();
      return Response.json({ message: msg });
    }

    return new Response("not found", { status: 404 });
  };
}

function createWatchHub(t: ReturnType<typeof newBackend>, key: string) {
  const client = new RoomClient({ url: SITE_URL, key, fetch: fetchTo(t) });
  const subs = new Set<{
    fn: string;
    args: Record<string, unknown>;
    onUpdate: (v: unknown) => void;
    onError?: (err: RoomApiError) => void;
  }>();
  const watch: RoomWatchFn = (fn, args, onUpdate, onError) => {
    const entry = { fn, args, onUpdate, ...(onError ? { onError } : {}) };
    subs.add(entry);
    void client
      .call(fn, args)
      .then((v) => {
        if (subs.has(entry)) onUpdate(v);
      })
      .catch((err: unknown) => {
        if (subs.has(entry)) {
          onError?.(err instanceof RoomApiError ? err : new RoomApiError("watch_failed", String(err), 0));
        }
      });
    return () => {
      subs.delete(entry);
    };
  };
  const notify = async () => {
    for (const entry of Array.from(subs)) {
      try {
        const v = await client.call(entry.fn, entry.args);
        if (subs.has(entry)) entry.onUpdate(v);
      } catch (err) {
        if (subs.has(entry)) {
          entry.onError?.(err instanceof RoomApiError ? err : new RoomApiError("watch_failed", String(err), 0));
        }
      }
    }
  };
  return { client, watch, notify };
}

async function waitFor(pred: () => boolean | Promise<boolean>, label: string, ms = 4000): Promise<void> {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    if (await pred()) return;
    await new Promise((r) => setTimeout(r, 20));
  }
  throw new Error(`Timed out waiting for ${label}`);
}

describe("boardAttachments helpers and bidirectional bridge-board attachment sync", () => {
  test("unit helpers enforce SVG refusal, magic-byte sniffing, MIME downgrade, name sanitization, and streaming byte caps", async () => {
    expect(sanitizeAttachmentName("../../etc/passwd\u0000.png", "fallback")).toBe("passwd.png");
    expect(sanitizeAttachmentName("", "fallback.bin")).toBe("fallback.bin");
    expect(normalizeMimeType("IMAGE/PNG; charset=binary")).toBe("image/png");
    expect(isSvgAttachment("icon.SVG", "application/octet-stream")).toBe(true);
    expect(isSvgAttachment("sneaky.txt", "image/svg+xml; charset=utf-8")).toBe(true);
    expect(isSvgAttachment("photo.png", "image/png")).toBe(false);

    expect(sniffMagicMimeType(PNG_BYTES)).toBe("image/png");
    expect(sniffMagicMimeType(PDF_BYTES)).toBe("application/pdf");
    expect(sniffMagicMimeType(TXT_BYTES)).toBeNull();

    // Valid PNG with exact MIME -> kept inline as image/png
    expect(resolveRoomUploadTarget("shot.png", "image/png", PNG_BYTES)).toEqual({
      name: "shot.png",
      contentType: "image/png",
    });
    // Valid PNG with generic octet-stream -> magic bytes confirm image/png
    expect(resolveRoomUploadTarget("shot.png", "application/octet-stream", PNG_BYTES)).toEqual({
      name: "shot.png",
      contentType: "image/png",
    });
    // Spoofed/mismatched `.png` holding plain text -> downgraded to safe download-only `.png.bin`
    expect(resolveRoomUploadTarget("fake.png", "text/plain", TXT_BYTES)).toEqual({
      name: "fake.png.bin",
      contentType: "application/octet-stream",
    });
    // SVG refused
    expect(resolveRoomUploadTarget("xss.svg", "image/svg+xml", SVG_BYTES)).toEqual({
      refused: "SVG images are refused by Uplink Room",
    });

    expect(formatSkippedAttachmentsNote([])).toBe("");
    expect(formatSkippedAttachmentsNote([{ name: "a.svg", reason: "SVG refused" }])).toBe(
      "\n_(Skipped attachment: a.svg — SVG refused)_",
    );

    // Streaming cap refuses both declared content-length and undeclared oversized chunks
    const declaredBig = new Response(new Uint8Array(100), { headers: { "content-length": "999" } });
    await expect(readResponseBytesCapped(declaredBig, 100)).rejects.toBeInstanceOf(AttachmentSizeError);
    const streamBig = new Response(
      new ReadableStream<Uint8Array>({
        start(ctrl) {
          ctrl.enqueue(new Uint8Array(60));
          ctrl.enqueue(new Uint8Array(60));
          ctrl.close();
        },
      }),
    );
    await expect(readResponseBytesCapped(streamBig, 100)).rejects.toBeInstanceOf(AttachmentSizeError);
  });

  test("Board -> Room transfers PNG/text attachments with exact bytes, skips SVG & oversized files with footnote, retries transient 503, and avoids echo", async () => {
    const t = newBackend();
    const { key, generalId } = await newTeamWithAgent(t, ["room.read", "messages.post"]);
    const hub = createWatchHub(t, key);
    const board = new FakeBoardWithBlobs();
    const synced: BoardSyncEvent[] = [];
    const errors: Error[] = [];
    const ac = new AbortController();

    let ready = false;
    const bridgePromise = bridgeBoardAndRoom(hub.client, {
      boardUrl: "http://board.test",
      boardChannel: "dev",
      uplinkChannelId: generalId,
      maxAttachmentBytes: 256,
      signal: ac.signal,
      boardFetch: board.fetch,
      watch: hub.watch,
      onReady: () => {
        ready = true;
      },
      onSync: (ev) => synced.push(ev),
      onError: (err) => errors.push(err),
    });

    try {
      await waitFor(() => ready, "bridge ready");

      const pngAtt = board.storeBlob("screenshot.png", "image/png", PNG_BYTES);
      const txtAtt = board.storeBlob("notes.txt", "text/plain", TXT_BYTES);
      const svgAtt = board.storeBlob("logo.svg", "image/svg+xml", SVG_BYTES);
      const bigAtt = board.storeBlob("huge.bin", "application/octet-stream", new Uint8Array(512));

      // Inject a transient 503 on the first attachment download to verify clean retry!
      board.failNextAttachmentDownloadStatus = 503;

      board.postExternal(
        "dev",
        "Check these build artifacts",
        { id: "alice", name: "Alice", handle: "alice" },
        [pngAtt, txtAtt, svgAtt, bigAtt],
      );

      await waitFor(
        () => synced.some((e) => e.direction === "board_to_room" && e.action === "posted"),
        "Board -> Room attachment message synced",
      );

      const ev = synced.find((e) => e.direction === "board_to_room" && e.action === "posted")!;
      expect(ev.attachmentCount).toBe(2);
      expect(errors.some((e) => e.message.includes("HTTP 503"))).toBe(true);

      const roomMsg = (await hub.client.call("messages.get", { messageId: ev.uplinkMessageId })) as {
        body: string;
        attachments: Array<{ index: number; name: string; contentType: string; size: number }>;
      };
      expect(roomMsg.body).toContain("Check these build artifacts");
      expect(roomMsg.body).toContain("Skipped attachments:");
      expect(roomMsg.body).toContain("logo.svg");
      expect(roomMsg.body).toContain("huge.bin");
      expect(roomMsg.attachments.map((a) => a.name)).toEqual(["screenshot.png", "notes.txt"]);

      // Download back from Uplink Room via messages.attachmentLink and verify byte-for-byte equality!
      const dlPng = await hub.client.downloadAttachment(ev.uplinkMessageId, 0);
      expect(Array.from(dlPng.bytes)).toEqual(Array.from(PNG_BYTES));
      const dlTxt = await hub.client.downloadAttachment(ev.uplinkMessageId, 1);
      expect(Array.from(dlTxt.bytes)).toEqual(Array.from(TXT_BYTES));

      // Notify Room watch and confirm ZERO echo back to Board!
      await hub.notify();
      await new Promise((r) => setTimeout(r, 80));
      expect(synced.filter((e) => e.direction === "room_to_board")).toHaveLength(0);

      // Attachment-only Board message (empty text + PNG) also bridges cleanly!
      const onlyPng = board.storeBlob("only.png", "application/octet-stream", PNG_BYTES);
      board.postExternal("dev", "", { id: "alice", name: "Alice", handle: "alice" }, [onlyPng]);
      await waitFor(
        () => synced.filter((e) => e.direction === "board_to_room" && e.action === "posted").length === 2,
        "attachment-only message synced",
      );
      const ev2 = synced.filter((e) => e.direction === "board_to_room" && e.action === "posted")[1]!;
      expect(ev2.attachmentCount).toBe(1);
      const roomMsg2 = (await hub.client.call("messages.get", { messageId: ev2.uplinkMessageId })) as {
        attachments: Array<{ name: string; contentType: string }>;
      };
      // Octet-stream PNG was magic-sniffed to exact image/png!
      expect(roomMsg2.attachments).toEqual([expect.objectContaining({ name: "only.png", contentType: "image/png" })]);
    } finally {
      ac.abort();
      await bridgePromise;
    }
  });

  test("Room -> Board transfers attachments from private channels & thread replies with exact bytes, handles 501 no-blob-store, and avoids echo", async () => {
    const t = newBackend();
    const { teamId, admin, key } = await newTeamWithAgent(t, ["room.read", "messages.post"]);
    const hub = createWatchHub(t, key);
    const { memberId: agentMemberId } = (await hub.client.call("members.me")) as { memberId: string };

    // Use a PRIVATE channel so `url` and `downloadUrl` are null, proving `messages.attachmentLink` works!
    const privateChannelId = await admin.mutation(api.channels.createPrivate, {
      teamId,
      name: "secret-bridge",
      memberIds: [agentMemberId as never],
    });
    const board = new FakeBoardWithBlobs();
    const synced: BoardSyncEvent[] = [];
    const ac = new AbortController();

    let ready = false;
    const bridgePromise = bridgeBoardAndRoom(hub.client, {
      boardUrl: "http://board.test",
      boardChannel: "sec",
      uplinkChannelId: privateChannelId,
      signal: ac.signal,
      boardFetch: board.fetch,
      watch: hub.watch,
      onReady: () => {
        ready = true;
      },
      onSync: (ev) => synced.push(ev),
    });

    try {
      await waitFor(() => ready, "private channel bridge ready");

      // Upload a PNG and a PDF into the private Room channel and post!
      const upPng = await hub.client.upload(PNG_BYTES, "diag.png", "image/png");
      const upPdf = await hub.client.upload(PDF_BYTES, "spec.pdf", "application/pdf");
      const roomMsgId = (await hub.client.call("messages.post", {
        channelId: privateChannelId,
        body: "Private channel report",
        attachments: [upPng, upPdf],
      })) as string;
      await hub.notify();

      await waitFor(
        () => synced.some((e) => e.direction === "room_to_board" && e.uplinkMessageId === roomMsgId),
        "Room -> Board private attachment sync",
      );
      const ev = synced.find((e) => e.uplinkMessageId === roomMsgId)!;
      expect(ev.attachmentCount).toBe(2);

      const boardMsg = board.messages.get(ev.boardMessageId)!;
      expect(boardMsg.attachments.map((a) => ({ name: a.name, type: a.type }))).toEqual([
        { name: "diag.png", type: "image/png" },
        { name: "spec.pdf", type: "application/pdf" },
      ]);
      expect(Array.from(board.blobs.get(boardMsg.attachments[0]!.id)!.bytes)).toEqual(Array.from(PNG_BYTES));
      expect(Array.from(board.blobs.get(boardMsg.attachments[1]!.id)!.bytes)).toEqual(Array.from(PDF_BYTES));

      // Thread reply with attachment also syncs under `re: boardMsg.id`!
      const upTxt = await hub.client.upload(TXT_BYTES, "reply.txt", "text/plain");
      const replyId = (await hub.client.call("messages.post", {
        channelId: privateChannelId,
        replyTo: roomMsgId,
        body: "Follow-up log",
        attachments: [upTxt],
      })) as string;
      await hub.notify();

      await waitFor(
        () => synced.some((e) => e.direction === "room_to_board" && e.uplinkMessageId === replyId),
        "Room -> Board reply attachment sync",
      );
      const replyEv = synced.find((e) => e.uplinkMessageId === replyId)!;
      expect(replyEv.boardParentId).toBe(ev.boardMessageId);
      expect(replyEv.attachmentCount).toBe(1);
      const boardReply = board.messages.get(replyEv.boardMessageId)!;
      expect(boardReply.re).toBe(ev.boardMessageId);
      expect(Array.from(board.blobs.get(boardReply.attachments[0]!.id)!.bytes)).toEqual(Array.from(TXT_BYTES));

      // Simulate a Board without a blob store (501): text still delivers with skipped footnote!
      board.noBlobStore = true;
      const upPng2 = await hub.client.upload(PNG_BYTES, "noblog.png", "image/png");
      const msgNoBlob = (await hub.client.call("messages.post", {
        channelId: privateChannelId,
        body: "Fallback text",
        attachments: [upPng2],
      })) as string;
      await hub.notify();

      await waitFor(
        () => synced.some((e) => e.direction === "room_to_board" && e.uplinkMessageId === msgNoBlob),
        "Room -> Board 501 fallback sync",
      );
      const noBlobEv = synced.find((e) => e.uplinkMessageId === msgNoBlob)!;
      expect(noBlobEv.attachmentCount).toBeUndefined();
      expect(board.messages.get(noBlobEv.boardMessageId)!.text).toContain("Board does not support attachments");

      // Confirm zero echo back to Room!
      await new Promise((r) => setTimeout(r, 120));
      expect(synced.filter((e) => e.direction === "board_to_room")).toHaveLength(0);
    } finally {
      ac.abort();
      await bridgePromise;
    }
  });

  test("Board -> Room retry after dropped messages.post response (504) reuses cached upload with identical idempotencyKey without duplicating blobs", async () => {
    const t = newBackend();
    const { key, generalId } = await newTeamWithAgent(t, ["room.read", "messages.post"]);
    let uploadPosts = 0;
    let dropFirstMessagePost = true;
    const baseFetch = fetchTo(t);
    const flakyFetch: typeof fetch = async (input, init) => {
      const req = new Request(input, init);
      const url = new URL(req.url);
      if (url.pathname.startsWith("/api/storage/upload")) {
        uploadPosts++;
      }
      if (url.pathname === "/api/v1/call") {
        const rawBody = await req.clone().text();
        const parsed = JSON.parse(rawBody) as { fn?: string };
        if (parsed.fn === "messages.post" && dropFirstMessagePost) {
          dropFirstMessagePost = false;
          // Commit the mutation on the backend, then simulate a 504 dropped response!
          await baseFetch(req);
          return new Response("gateway timeout", { status: 504 });
        }
      }
      return baseFetch(req);
    };
    const client = new RoomClient({ url: SITE_URL, key, fetch: flakyFetch });
    const watch: RoomWatchFn = (fn, args, onUpdate) => {
      void client.call(fn, args).then((v) => onUpdate(v));
      return () => {};
    };
    const board = new FakeBoardWithBlobs();
    const synced: BoardSyncEvent[] = [];
    const ac = new AbortController();
    let ready = false;
    const bridgePromise = bridgeBoardAndRoom(client, {
      boardUrl: "http://board.test",
      boardChannel: "dev",
      uplinkChannelId: generalId,
      signal: ac.signal,
      boardFetch: board.fetch,
      watch,
      onReady: () => {
        ready = true;
      },
      onSync: (ev) => synced.push(ev),
    });

    try {
      await waitFor(() => ready, "flaky bridge ready");
      const pngAtt = board.storeBlob("retry.png", "image/png", PNG_BYTES);
      board.postExternal("dev", "Retry me cleanly", { id: "alice", name: "Alice", handle: "alice" }, [pngAtt]);

      await waitFor(
        () => board.events.length > 0 && uploadPosts === 1 && !dropFirstMessagePost,
        "first attempt committed and dropped",
      );
      // Wait for retry reconciliation to adopt the already-committed Room message cleanly.
      await waitFor(async () => {
        const msgs = (await client.call("messages.list", { channelId: generalId })) as Array<{
          body: string;
          attachments?: Array<{ name: string }>;
        }>;
        return msgs.some((m) => m.body.includes("Retry me cleanly"));
      }, "message visible in room");
      await new Promise((r) => setTimeout(r, 250));
      const msgs = (await client.call("messages.list", { channelId: generalId })) as Array<{
        body: string;
        attachments?: Array<{ name: string }>;
      }>;
      const matches = msgs.filter((m) => m.body.includes("Retry me cleanly"));
      expect(matches).toHaveLength(1);
      expect(matches[0]!.attachments?.map((a) => a.name)).toEqual(["retry.png"]);
      // Must NOT have uploaded the PNG a second time!
      expect(uploadPosts).toBe(1);
    } finally {
      ac.abort();
      await bridgePromise;
    }
  });

  test("Room -> Board >4 MB files use 3-step direct upload without leaking Board Authorization to blob PUT", async () => {
    const t = newBackend();
    const { key, generalId } = await newTeamWithAgent(t, ["room.read", "messages.post"]);
    const client = new RoomClient({ url: SITE_URL, key, fetch: fetchTo(t) });
    const bigPayload = new Uint8Array(BOARD_ATTACHMENT_DIRECT_MAX_BYTES + 16);
    bigPayload.fill(0x41);
    const up = await client.upload(bigPayload, "archive.bin", "application/octet-stream");
    const msgId = (await client.call("messages.post", {
      channelId: generalId,
      body: "Large artifact",
      attachments: [up],
    })) as string;

    const calls: Array<{ method: string; url: string; auth: string | null }> = [];
    let putBytesLen = 0;
    const mockBoardFetch: typeof fetch = async (input, init) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
      const method = (init?.method ?? "GET").toUpperCase();
      const headers = new Headers(init?.headers);
      calls.push({ method, url, auth: headers.get("authorization") });
      if (method === "POST" && url === "https://board.example/attachments/uploads") {
        return Response.json({
          id: "tkt_1",
          url: "https://blob.example/signed-put/tkt_1",
          headers: { "x-signed": "yes" },
        });
      }
      if (method === "PUT" && url === "https://blob.example/signed-put/tkt_1") {
        putBytesLen = (await new Response(init?.body).arrayBuffer()).byteLength;
        return new Response(null, { status: 200 });
      }
      if (method === "POST" && url === "https://board.example/attachments/uploads/tkt_1") {
        return Response.json({ attachment: { id: "att_direct_1" } });
      }
      return new Response("unexpected", { status: 404 });
    };

    const res = await transferRoomAttachmentsToBoard({
      client,
      boardBase: "https://board.example",
      boardHeaders: (hasBody) => ({
        authorization: "Bearer board_secret_tok",
        ...(hasBody ? { "content-type": "application/json" } : {}),
      }),
      boardFetch: mockBoardFetch,
      messageId: msgId,
      attachments: [{ index: 0, name: "archive.bin", contentType: "application/octet-stream", size: bigPayload.byteLength }],
      maxBytes: 10 * 1024 * 1024,
      signal: new AbortController().signal,
    });

    expect(res.skipped).toEqual([]);
    expect(res.boardAttachmentIds).toEqual(["att_direct_1"]);
    expect(putBytesLen).toBe(bigPayload.byteLength);
    // Board Authorization header MUST NOT be sent to the third-party blob PUT URL!
    expect(calls).toEqual([
      { method: "POST", url: "https://board.example/attachments/uploads", auth: "Bearer board_secret_tok" },
      { method: "PUT", url: "https://blob.example/signed-put/tkt_1", auth: null },
      { method: "POST", url: "https://board.example/attachments/uploads/tkt_1", auth: "Bearer board_secret_tok" },
    ]);
  });

  test("CLI bridge-board validates --max-attachment-mb bounds before network calls", async () => {
    let stderr = "";
    const code = await main(
      [
        "bridge-board",
        "--board-url",
        "http://127.0.0.1:4100",
        "--board-channel",
        "dev",
        "--channel",
        "ch_1",
        "--max-attachment-mb",
        "100",
      ],
      {
        env: { UPLINK_URL: SITE_URL, UPLINK_AGENT_KEY: "uk_test" },
        stdout: () => {},
        stderr: (s) => {
          stderr += s;
        },
      },
    );
    expect(code).not.toBe(0);
    expect(stderr).toContain("--max-attachment-mb must be a number between 0 and 50");
  });

  test("enforces Uplink Room's fixed 20 MB image limit even when maxAttachmentBytes > 20 MB", async () => {
    expect(roomMaxBytesForAttachment("big.png", "image/png")).toBe(ROOM_MAX_IMAGE_BYTES);
    expect(roomMaxBytesForAttachment("doc.pdf", "application/pdf")).toBe(ROOM_MAX_FILE_BYTES);
    expect(roomMaxBytesForAttachment("archive.zip", "application/zip")).toBe(ROOM_MAX_FILE_BYTES);

    const t = newBackend();
    const { key } = await newTeamWithAgent(t, ["room.read", "messages.post"]);
    const client = new RoomClient({ url: SITE_URL, key, fetch: fetchTo(t) });
    let downloadCalls = 0;
    const res = await transferBoardAttachmentsToRoom({
      client,
      boardBase: "http://board.test",
      boardHeaders: () => ({}),
      boardFetch: async () => {
        downloadCalls++;
        return new Response(PNG_BYTES, { status: 200, headers: { "content-type": "image/png" } });
      },
      attachments: [
        { id: "att_huge_img", name: "poster.png", type: "image/png", size: ROOM_MAX_IMAGE_BYTES + 1024 },
        { id: "att_ok_img", name: "thumb.png", type: "image/png", size: PNG_BYTES.byteLength },
      ],
      maxBytes: 35 * 1024 * 1024,
      signal: new AbortController().signal,
    });

    // Oversized >20 MB image was skipped pre-download without uploading; smaller image succeeded!
    expect(downloadCalls).toBe(1);
    expect(res.uploaded.map((u) => u.name)).toEqual(["thumb.png"]);
    expect(res.skipped).toEqual([
      { name: "poster.png", reason: "exceeds max attachment size (20 MB)" },
    ]);
  });

  test("Room -> Board invalidates prepared upload cache when Room author edits body or removes an attachment before retry", async () => {
    const t = newBackend();
    const { key, generalId } = await newTeamWithAgent(t, ["room.read", "messages.post"]);
    const hub = createWatchHub(t, key);
    const board = new FakeBoardWithBlobs();
    const synced: BoardSyncEvent[] = [];
    const errors: Error[] = [];
    const ac = new AbortController();
    let ready = false;

    const bridgePromise = bridgeBoardAndRoom(hub.client, {
      boardUrl: "http://board.test",
      boardChannel: "dev",
      uplinkChannelId: generalId,
      signal: ac.signal,
      boardFetch: board.fetch,
      watch: hub.watch,
      onReady: () => {
        ready = true;
      },
      onSync: (ev) => synced.push(ev),
      onError: (err) => errors.push(err),
    });

    try {
      await waitFor(() => ready, "bridge ready");

      const upA = await hub.client.upload(PNG_BYTES, "keep.png", "image/png");
      const upB = await hub.client.upload(TXT_BYTES, "drop.txt", "text/plain");
      board.failNextMessagePostStatus = 503;

      const msgId = (await hub.client.call("messages.post", {
        channelId: generalId,
        body: "Draft v1",
        attachments: [upA, upB],
      })) as string;
      await hub.notify();

      // Wait for first POST /messages attempt to fail with 503 (leaving preparedRoomUploads populated).
      await waitFor(() => errors.some((e) => e.message.includes("HTTP 503")), "initial 503 failure");

      // Before retry runs, author edits body to "Draft v2" AND removes attachment index 1 (`drop.txt`)!
      await hub.client.call("messages.edit", {
        messageId: msgId,
        body: "Draft v2",
        removeAttachments: [1],
      });

      // Retry should invalidate the stale cache and publish "Draft v2" with ONLY `keep.png`!
      await waitFor(
        () => synced.some((e) => e.direction === "room_to_board" && e.uplinkMessageId === msgId),
        "edited Room message synced after 503 retry",
      );
      const ev = synced.find((e) => e.uplinkMessageId === msgId)!;
      expect(ev.attachmentCount).toBe(1);
      const posted = board.messages.get(ev.boardMessageId)!;
      expect(posted.text).toContain("Draft v2");
      expect(posted.text).not.toContain("Draft v1");
      expect(posted.attachments.map((a) => a.name)).toEqual(["keep.png"]);
    } finally {
      ac.abort();
      await bridgePromise;
    }
  });

  test("Board -> Room persists prepared attachment args in PendingBoardCreate so crash recovery survives deletion of the committed Room message without 409 conflict", async () => {
    const t = newBackend();
    const { key, generalId } = await newTeamWithAgent(t, ["room.read", "messages.post"]);
    const client = new RoomClient({ url: SITE_URL, key, fetch: fetchTo(t) });
    const dir = await mkdtemp(join(tmpdir(), "uplink-board-att-wal-"));
    const stateFile = join(dir, "state.json");

    try {
      const board = new FakeBoardWithBlobs();
      const pngAtt = board.storeBlob("crash.png", "image/png", PNG_BYTES);
      const bm = board.postExternal(
        "dev",
        "Crash with attachment",
        { id: "alice", name: "Alice", handle: "alice" },
        [pngAtt],
      );

      // Simulate Run 1: uploaded PNG, flushed PendingBoardCreate WITH attachments, committed
      // messages.post with boardIdempotencyKey, crashed before recording completion, AND then
      // someone deleted the committed Room message before Run 2 started!
      const uploaded = await client.upload(PNG_BYTES, "crash.png", "image/png");
      const roomBody = `**Alice** (via Vercel Board #dev): ${bm.text}`;
      const idemKey = boardIdempotencyKey("http://board.test", "dev", generalId, bm.id);
      const originalMsgId = (await client.call("messages.post", {
        channelId: generalId,
        body: roomBody,
        attachments: [uploaded],
        idempotencyKey: idemKey,
      })) as string;
      await client.call("messages.delete", { messageId: originalMsgId });

      const scope = {
        boardBase: "http://board.test",
        boardChannel: "dev",
        uplinkChannelId: generalId,
      };
      const writer = createBoardSyncStateWriter(stateFile, () => ({
        version: BOARD_SYNC_STATE_VERSION,
        ...scope,
        boardCursor: "0",
        knownExternalBoardActors: [],
        baselineUplinkIds: [],
        evictedUplinkIds: [],
        seenBoardIds: [],
        seenUplinkIds: [],
        pendingBoardSelfEdits: [],
        ambiguousSelfEdits: [],
        pendingBoardSelfReactions: [],
        ambiguousSelfReactions: [],
        pendingRoomCreates: [],
        pendingBoardCreates: [
          {
            boardMessageId: bm.id,
            author: "Alice",
            boardText: bm.text,
            roomBody,
            attachments: [uploaded],
            cursor: "1",
          },
        ],
        records: [],
        updatedAt: new Date().toISOString(),
      }));
      await writer.flush();

      // Run 2 restarts from stateFile: reconcilePendingBoardCreates won't find the deleted message,
      // MUST preserve `attachments: [uploaded]` so replaying `bm.id` reuses the exact original
      // fingerprint and succeeds via Convex's idempotency cache with ZERO 409 conflict & ZERO re-download!
      const synced: BoardSyncEvent[] = [];
      const errors: Error[] = [];
      const ac = new AbortController();
      const hub = createWatchHub(t, key);
      const bridgePromise = bridgeBoardAndRoom(hub.client, {
        boardUrl: "http://board.test",
        boardChannel: "dev",
        uplinkChannelId: generalId,
        stateFile,
        signal: ac.signal,
        boardFetch: board.fetch,
        watch: hub.watch,
        onSync: (ev) => synced.push(ev),
        onError: (err) => errors.push(err),
      });

      try {
        await waitFor(
          () => synced.some((e) => e.direction === "board_to_room" && e.boardMessageId === bm.id),
          "WAL attachment replay succeeded without conflict",
        );
        expect(errors).toEqual([]);
        expect(board.downloadAttempts).toBe(0);
        expect(synced[0]!.uplinkMessageId).toBe(originalMsgId);
      } finally {
        ac.abort();
        await bridgePromise;
      }

      const saved = await loadBoardSyncState(stateFile, scope);
      expect(saved?.pendingBoardCreates).toEqual([]);
      expect(saved?.boardCursor).toBe("1");
    } finally {
      await rm(dir, { recursive: true, force: true }).catch(() => {});
    }
  });
});
