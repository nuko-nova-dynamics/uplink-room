/**
 * Bidirectional file & image attachment bridging between Vercel Board (`@vercel/board`) and
 * Uplink Room (`messages.attachUrl` / `messages.attachmentLink`).
 *
 * Enforces bounded streaming byte caps, Uplink Room's SVG refusal and image/PDF MIME-extension
 * rules, Board's 4 MB single-request vs direct-upload split, and graceful per-attachment skip
 * footnotes so an oversized/refused file never drops the parent message or stalls the bridge.
 */
import { createHash } from "node:crypto";
import { contentTypeFor, RoomApiError, type RoomClient, type UploadedAttachment } from "./client.ts";

/** `@vercel/board` single-request `POST /attachments` limit (4 MB). */
export const BOARD_ATTACHMENT_DIRECT_MAX_BYTES = 4 * 1024 * 1024;
/** Uplink Room's fixed maximum size for inline images (PNG, JPEG, GIF, WebP: 20 MB). */
export const ROOM_MAX_IMAGE_BYTES = 20 * 1024 * 1024;
/** Uplink Room's fixed maximum size for PDFs and generic file downloads (50 MB). */
export const ROOM_MAX_FILE_BYTES = 50 * 1024 * 1024;
/** Default maximum per-attachment transfer size on `bridge-board` (20 MB). */
export const DEFAULT_BRIDGE_MAX_ATTACHMENT_BYTES = 20 * 1024 * 1024;
/** Both Uplink Room and `@vercel/board` allow at most 10 attachments per message. */
export const MAX_BRIDGED_ATTACHMENTS_PER_MESSAGE = 10;
const MAX_ATTACHMENT_NAME_LEN = 200;

export type BoardAttachmentView = {
  id: string;
  name?: string;
  type?: string;
  size?: number;
};

export type UplinkAttachmentView = {
  index: number;
  name: string;
  kind?: string;
  contentType?: string;
  size?: number;
  restricted?: boolean;
  url?: string | null;
  downloadUrl?: string | null;
};

export type SkippedAttachment = {
  name: string;
  reason: string;
};

export class AttachmentSizeError extends Error {
  readonly maxBytes: number;
  constructor(maxBytes: number) {
    super(`exceeds max attachment size (${formatByteLimit(maxBytes)})`);
    this.name = "AttachmentSizeError";
    this.maxBytes = maxBytes;
  }
}

const STRICT_IMAGE_MIME: Record<string, string> = {
  png: "image/png",
  jpg: "image/jpeg",
  jpeg: "image/jpeg",
  gif: "image/gif",
  webp: "image/webp",
};

const STRICT_EXTENSION_MIME: Record<string, string> = {
  ...STRICT_IMAGE_MIME,
  pdf: "application/pdf",
};

/**
 * Returns Uplink Room's fixed per-kind byte limit for a resolved upload target:
 * 20 MB for inline images (PNG/JPEG/GIF/WebP), 50 MB for PDFs and generic files.
 */
export function roomMaxBytesForAttachment(name: string, contentType: string): number {
  const ext = extensionOf(name);
  const expectedImage = STRICT_IMAGE_MIME[ext];
  if (expectedImage && normalizeMimeType(contentType) === expectedImage) {
    return ROOM_MAX_IMAGE_BYTES;
  }
  return ROOM_MAX_FILE_BYTES;
}

function extensionOf(name: string): string {
  return name.toLowerCase().match(/\.([a-z0-9]+)$/)?.[1] ?? "";
}

export function formatByteLimit(bytes: number): string {
  const mb = 1024 * 1024;
  if (bytes >= mb) return `${(bytes / mb).toFixed(bytes % mb === 0 ? 0 : 1)} MB`;
  if (bytes >= 1024) return `${Math.round(bytes / 1024)} KB`;
  return `${bytes} B`;
}

/** Strips folder paths and control characters, truncating to 200 chars while keeping the extension. */
export function sanitizeAttachmentName(rawName: string | undefined, fallback: string): string {
  const candidate = (rawName ?? "").split(/[\\/]/).pop() ?? "";
  // oxlint-disable-next-line no-control-regex
  const clean = candidate.replace(/[\u0000-\u001f\u007f]/g, "").trim();
  const base = clean || fallback;
  if (base.length <= MAX_ATTACHMENT_NAME_LEN) return base;
  const ext = extensionOf(base);
  const keep = MAX_ATTACHMENT_NAME_LEN - (ext ? ext.length + 1 : 0);
  return ext ? `${base.slice(0, keep)}.${ext}` : base.slice(0, MAX_ATTACHMENT_NAME_LEN);
}

/** Strips MIME parameters and lowercases (e.g. `"IMAGE/PNG; charset=binary"` -> `"image/png"`). */
export function normalizeMimeType(raw: string | null | undefined): string {
  if (!raw) return "";
  return raw.split(";")[0]?.trim().toLowerCase() ?? "";
}

/** Returns true for `.svg` / `.svgz` filenames or `image/svg+xml` content types (refused by Uplink Room). */
export function isSvgAttachment(name: string, contentType: string): boolean {
  const ext = extensionOf(name);
  return ext === "svg" || ext === "svgz" || normalizeMimeType(contentType) === "image/svg+xml";
}

/** Detects exact magic bytes for Uplink Room's inline-rendered image & PDF formats. */
export function sniffMagicMimeType(bytes: Uint8Array): string | null {
  if (
    bytes.byteLength >= 8 &&
    bytes[0] === 0x89 &&
    bytes[1] === 0x50 &&
    bytes[2] === 0x4e &&
    bytes[3] === 0x47 &&
    bytes[4] === 0x0d &&
    bytes[5] === 0x0a &&
    bytes[6] === 0x1a &&
    bytes[7] === 0x0a
  ) {
    return "image/png";
  }
  if (bytes.byteLength >= 3 && bytes[0] === 0xff && bytes[1] === 0xd8 && bytes[2] === 0xff) {
    return "image/jpeg";
  }
  if (
    bytes.byteLength >= 6 &&
    bytes[0] === 0x47 &&
    bytes[1] === 0x49 &&
    bytes[2] === 0x46 &&
    bytes[3] === 0x38 &&
    (bytes[4] === 0x37 || bytes[4] === 0x39) &&
    bytes[5] === 0x61
  ) {
    return "image/gif";
  }
  if (
    bytes.byteLength >= 12 &&
    bytes[0] === 0x52 &&
    bytes[1] === 0x49 &&
    bytes[2] === 0x46 &&
    bytes[3] === 0x46 &&
    bytes[8] === 0x57 &&
    bytes[9] === 0x45 &&
    bytes[10] === 0x42 &&
    bytes[11] === 0x50
  ) {
    return "image/webp";
  }
  if (
    bytes.byteLength >= 5 &&
    bytes[0] === 0x25 &&
    bytes[1] === 0x50 &&
    bytes[2] === 0x44 &&
    bytes[3] === 0x46 &&
    bytes[4] === 0x2d
  ) {
    return "application/pdf";
  }
  return null;
}

function appendBinExtension(name: string): string {
  const suffix = ".bin";
  if (name.length + suffix.length <= MAX_ATTACHMENT_NAME_LEN) return `${name}${suffix}`;
  return `${name.slice(0, MAX_ATTACHMENT_NAME_LEN - suffix.length)}${suffix}`;
}

/**
 * Resolves the safe `(name, contentType)` to upload to Uplink Room, enforcing SVG refusal and
 * preventing inline image/PDF extension-vs-MIME mismatches from rejecting the entire message.
 */
export function resolveRoomUploadTarget(
  rawName: string,
  rawContentType: string,
  bytes: Uint8Array,
): { name: string; contentType: string } | { refused: string } {
  const name = sanitizeAttachmentName(rawName, "attachment");
  const normalizedType = normalizeMimeType(rawContentType);
  if (isSvgAttachment(name, normalizedType)) {
    return { refused: "SVG images are refused by Uplink Room" };
  }
  const ext = extensionOf(name);
  const expectedStrict = STRICT_EXTENSION_MIME[ext];
  if (expectedStrict) {
    if (normalizedType === expectedStrict) {
      return { name, contentType: expectedStrict };
    }
    if (
      (!normalizedType || normalizedType === "application/octet-stream") &&
      sniffMagicMimeType(bytes) === expectedStrict
    ) {
      return { name, contentType: expectedStrict };
    }
    // Mismatched or unverified MIME for an inline image/PDF extension: store strictly as a
    // download-only binary file so Uplink Room never rejects the message or mis-renders bytes.
    return { name: appendBinExtension(name), contentType: "application/octet-stream" };
  }
  return { name, contentType: normalizedType || "application/octet-stream" };
}

/** Formats skipped attachments as a compact markdown footnote appended to the bridged message body. */
export function formatSkippedAttachmentsNote(skipped: readonly SkippedAttachment[]): string {
  if (skipped.length === 0) return "";
  const label = skipped.length === 1 ? "Skipped attachment" : "Skipped attachments";
  const parts = skipped.map((s) => `${s.name} — ${s.reason}`);
  return `\n_(${label}: ${parts.join("; ")})_`;
}

/** Reads an HTTP response body into a `Uint8Array`, aborting immediately if bytes exceed `maxBytes`. */
export async function readResponseBytesCapped(
  response: Response,
  maxBytes: number,
): Promise<Uint8Array> {
  const contentLengthHeader = response.headers.get("content-length");
  if (contentLengthHeader !== null && /^\d+$/.test(contentLengthHeader.trim())) {
    const declared = Number(contentLengthHeader.trim());
    if (declared > maxBytes) {
      await response.body?.cancel().catch(() => {});
      throw new AttachmentSizeError(maxBytes);
    }
  }
  if (!response.body) {
    const raw = new Uint8Array(await response.arrayBuffer());
    if (raw.byteLength > maxBytes) throw new AttachmentSizeError(maxBytes);
    return raw;
  }
  const reader = response.body.getReader();
  const chunks: Uint8Array[] = [];
  let total = 0;
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      if (!value || value.byteLength === 0) continue;
      total += value.byteLength;
      if (total > maxBytes) {
        await reader.cancel().catch(() => {});
        throw new AttachmentSizeError(maxBytes);
      }
      chunks.push(value);
    }
  } finally {
    reader.releaseLock();
  }
  const out = new Uint8Array(total);
  let offset = 0;
  for (const chunk of chunks) {
    out.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return out;
}

function isRetryableHttpStatus(status: number): boolean {
  return status === 408 || status === 429 || status >= 500;
}

function isSafeDirectUploadUrl(rawUrl: string, boardBase: string): boolean {
  let parsed: URL;
  try {
    parsed = new URL(rawUrl);
  } catch {
    return false;
  }
  if (parsed.protocol === "https:") return true;
  if (parsed.protocol === "http:") {
    try {
      const boardOrigin = new URL(boardBase).origin;
      return parsed.origin === boardOrigin;
    } catch {
      return false;
    }
  }
  return false;
}

/**
 * Downloads attachments from Vercel Board (`GET /attachments/:id`) and uploads them into Uplink
 * Room (`messages.attachUrl` via `client.upload`). Transient network/5xx errors propagate so the
 * bridge retries; permanent per-file refusals (SVG, oversized, 404/410/413/403) are returned in
 * `skipped` so the message itself still delivers cleanly.
 */
export async function transferBoardAttachmentsToRoom(params: {
  client: RoomClient;
  teamId?: string;
  boardBase: string;
  boardHeaders: (hasBody: boolean) => Record<string, string>;
  boardFetch: typeof fetch;
  attachments: readonly BoardAttachmentView[];
  maxBytes: number;
  signal: AbortSignal;
}): Promise<{ uploaded: UploadedAttachment[]; skipped: SkippedAttachment[] }> {
  const uploaded: UploadedAttachment[] = [];
  const skipped: SkippedAttachment[] = [];
  const maxBytes = Math.max(0, Math.floor(params.maxBytes));
  if (maxBytes === 0 || params.attachments.length === 0) {
    return { uploaded, skipped };
  }

  for (let i = 0; i < params.attachments.length; i++) {
    if (params.signal.aborted) break;
    const att = params.attachments[i]!;
    const cleanName = sanitizeAttachmentName(att.name, `attachment-${att.id}`);
    if (uploaded.length >= MAX_BRIDGED_ATTACHMENTS_PER_MESSAGE) {
      skipped.push({
        name: cleanName,
        reason: `exceeds max ${MAX_BRIDGED_ATTACHMENTS_PER_MESSAGE} attachments per message`,
      });
      continue;
    }
    const declaredType = normalizeMimeType(att.type);
    if (isSvgAttachment(cleanName, declaredType)) {
      skipped.push({ name: cleanName, reason: "SVG images are refused by Uplink Room" });
      continue;
    }
    const preDownloadLimit = Math.min(maxBytes, roomMaxBytesForAttachment(cleanName, declaredType));
    if (typeof att.size === "number" && att.size > preDownloadLimit) {
      skipped.push({
        name: cleanName,
        reason: `exceeds max attachment size (${formatByteLimit(preDownloadLimit)})`,
      });
      continue;
    }

    const res = await params.boardFetch(
      `${params.boardBase}/attachments/${encodeURIComponent(att.id)}`,
      {
        method: "GET",
        headers: params.boardHeaders(false),
        redirect: "error",
        signal: params.signal,
      },
    );
    if (!res.ok) {
      if (isRetryableHttpStatus(res.status)) {
        throw new Error(`Vercel Board GET /attachments/${att.id} failed (HTTP ${res.status})`);
      }
      skipped.push({ name: cleanName, reason: `Board download refused (HTTP ${res.status})` });
      continue;
    }

    const headerType = normalizeMimeType(res.headers.get("content-type"));
    const effectiveType = headerType && headerType !== "application/octet-stream" ? headerType : declaredType || headerType;
    if (isSvgAttachment(cleanName, effectiveType)) {
      await res.body?.cancel().catch(() => {});
      skipped.push({ name: cleanName, reason: "SVG images are refused by Uplink Room" });
      continue;
    }
    const streamLimit = Math.min(maxBytes, roomMaxBytesForAttachment(cleanName, effectiveType));

    let bytes: Uint8Array;
    try {
      bytes = await readResponseBytesCapped(res, streamLimit);
    } catch (err) {
      if (err instanceof AttachmentSizeError) {
        skipped.push({ name: cleanName, reason: err.message });
        continue;
      }
      throw err;
    }

    const target = resolveRoomUploadTarget(cleanName, effectiveType, bytes);
    if ("refused" in target) {
      skipped.push({ name: cleanName, reason: target.refused });
      continue;
    }
    const targetLimit = Math.min(maxBytes, roomMaxBytesForAttachment(target.name, target.contentType));
    if (bytes.byteLength > targetLimit) {
      skipped.push({
        name: cleanName,
        reason: `exceeds max attachment size (${formatByteLimit(targetLimit)})`,
      });
      continue;
    }

    try {
      const item = await params.client.upload(bytes, target.name, target.contentType, {
        ...(params.teamId ? { teamId: params.teamId } : {}),
        signal: params.signal,
      });
      uploaded.push(item);
    } catch (err) {
      if (err instanceof RoomApiError && (err.code === "invalid" || err.status === 413)) {
        skipped.push({ name: cleanName, reason: err.message });
        continue;
      }
      throw err;
    }
  }

  return { uploaded, skipped };
}

/**
 * Downloads attachments from Uplink Room (`messages.attachmentLink` via `client.downloadAttachment`)
 * and uploads them to Vercel Board (`POST /attachments` up to 4 MB, or 3-step `/attachments/uploads`
 * direct upload above 4 MB). Gracefully skips attachments if the target Board has no blob store
 * configured (501/404) or refuses an individual file (413/415/400).
 */
export async function transferRoomAttachmentsToBoard(params: {
  client: RoomClient;
  teamId?: string;
  boardBase: string;
  boardHeaders: (hasBody: boolean) => Record<string, string>;
  boardFetch: typeof fetch;
  messageId: string;
  attachments: readonly UplinkAttachmentView[];
  maxBytes: number;
  signal: AbortSignal;
}): Promise<{ boardAttachmentIds: string[]; skipped: SkippedAttachment[] }> {
  const boardAttachmentIds: string[] = [];
  const skipped: SkippedAttachment[] = [];
  const maxBytes = Math.max(0, Math.floor(params.maxBytes));
  if (maxBytes === 0 || params.attachments.length === 0) {
    return { boardAttachmentIds, skipped };
  }

  let boardAttachmentsUnsupported = false;

  for (let i = 0; i < params.attachments.length; i++) {
    if (params.signal.aborted) break;
    const att = params.attachments[i]!;
    const cleanName = sanitizeAttachmentName(att.name, `attachment-${att.index}`);
    if (boardAttachmentIds.length >= MAX_BRIDGED_ATTACHMENTS_PER_MESSAGE) {
      skipped.push({
        name: cleanName,
        reason: `exceeds max ${MAX_BRIDGED_ATTACHMENTS_PER_MESSAGE} attachments per message`,
      });
      continue;
    }
    if (boardAttachmentsUnsupported) {
      skipped.push({ name: cleanName, reason: "Board does not support attachments" });
      continue;
    }
    if (typeof att.size === "number" && att.size > maxBytes) {
      skipped.push({ name: cleanName, reason: `exceeds max attachment size (${formatByteLimit(maxBytes)})` });
      continue;
    }

    let downloaded: { bytes: Uint8Array; contentType: string };
    try {
      downloaded = await params.client.downloadAttachment(params.messageId, att.index, {
        ...(params.teamId ? { teamId: params.teamId } : {}),
        maxBytes,
        signal: params.signal,
      });
    } catch (err) {
      if (err instanceof RoomApiError && (err.code === "not_found" || err.code === "too_large" || err.status === 413)) {
        skipped.push({ name: cleanName, reason: err.message });
        continue;
      }
      throw err;
    }

    const uploadType =
      normalizeMimeType(att.contentType) ||
      normalizeMimeType(downloaded.contentType) ||
      contentTypeFor(cleanName);

    if (downloaded.bytes.byteLength <= BOARD_ATTACHMENT_DIRECT_MAX_BYTES) {
      const uploadRes = await params.boardFetch(`${params.boardBase}/attachments`, {
        method: "POST",
        headers: {
          ...params.boardHeaders(false),
          "content-type": uploadType,
          "x-board-filename": encodeURIComponent(cleanName),
        },
        body: new Blob([downloaded.bytes as Uint8Array<ArrayBuffer>], { type: uploadType }),
        signal: params.signal,
      });
      if (!uploadRes.ok) {
        if (uploadRes.status === 404 || uploadRes.status === 501) {
          boardAttachmentsUnsupported = true;
          skipped.push({ name: cleanName, reason: "Board does not support attachments" });
          continue;
        }
        if (isRetryableHttpStatus(uploadRes.status)) {
          throw new Error(`Vercel Board POST /attachments failed (HTTP ${uploadRes.status})`);
        }
        skipped.push({ name: cleanName, reason: `Board upload refused (HTTP ${uploadRes.status})` });
        continue;
      }
      const parsed = (await uploadRes.json()) as { attachment?: { id?: string }; id?: string };
      const id = String(parsed.attachment?.id ?? parsed.id ?? "");
      if (!id) {
        throw new Error("Vercel Board POST /attachments returned no attachment id");
      }
      boardAttachmentIds.push(id);
      continue;
    }

    // Files > 4 MB use `@vercel/board`'s 3-step direct-to-blob upload flow.
    const sha256 = createHash("sha256").update(downloaded.bytes).digest("base64");
    const startRes = await params.boardFetch(`${params.boardBase}/attachments/uploads`, {
      method: "POST",
      headers: params.boardHeaders(true),
      body: JSON.stringify({
        name: cleanName,
        type: uploadType,
        size: downloaded.bytes.byteLength,
        sha256,
      }),
      signal: params.signal,
    });
    if (!startRes.ok) {
      if (startRes.status === 404 || startRes.status === 501 || startRes.status === 413 || startRes.status === 400) {
        skipped.push({
          name: cleanName,
          reason: `exceeds Board 4 MB direct limit and direct upload is unavailable (HTTP ${startRes.status})`,
        });
        continue;
      }
      if (isRetryableHttpStatus(startRes.status)) {
        throw new Error(`Vercel Board POST /attachments/uploads failed (HTTP ${startRes.status})`);
      }
      skipped.push({ name: cleanName, reason: `Board direct upload refused (HTTP ${startRes.status})` });
      continue;
    }
    const ticket = (await startRes.json()) as {
      id?: string;
      url?: string;
      headers?: Record<string, string>;
    };
    if (!ticket.id || !ticket.url || !isSafeDirectUploadUrl(ticket.url, params.boardBase)) {
      skipped.push({ name: cleanName, reason: "Board returned invalid direct upload ticket" });
      continue;
    }
    // Note: intentionally omit Board Authorization header — ticket.url carries its own signature.
    const putRes = await params.boardFetch(ticket.url, {
      method: "PUT",
      headers: ticket.headers ?? { "content-type": uploadType },
      body: new Blob([downloaded.bytes as Uint8Array<ArrayBuffer>], { type: uploadType }),
      redirect: "error",
      signal: params.signal,
    });
    if (!putRes.ok) {
      if (isRetryableHttpStatus(putRes.status)) {
        throw new Error(`Board blob PUT failed (HTTP ${putRes.status})`);
      }
      skipped.push({ name: cleanName, reason: `Board blob store refused upload (HTTP ${putRes.status})` });
      continue;
    }
    const finishRes = await params.boardFetch(
      `${params.boardBase}/attachments/uploads/${encodeURIComponent(ticket.id)}`,
      {
        method: "POST",
        headers: params.boardHeaders(true),
        body: "{}",
        signal: params.signal,
      },
    );
    if (!finishRes.ok) {
      if (isRetryableHttpStatus(finishRes.status)) {
        throw new Error(`Vercel Board POST /attachments/uploads/${ticket.id} failed (HTTP ${finishRes.status})`);
      }
      skipped.push({ name: cleanName, reason: `Board direct upload finish failed (HTTP ${finishRes.status})` });
      continue;
    }
    const finished = (await finishRes.json()) as { attachment?: { id?: string }; id?: string };
    const id = String(finished.attachment?.id ?? finished.id ?? "");
    if (!id) {
      throw new Error("Vercel Board direct upload finish returned no attachment id");
    }
    boardAttachmentIds.push(id);
  }

  return { boardAttachmentIds, skipped };
}
