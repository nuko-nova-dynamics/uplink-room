/**
 * First-party SEP-3415 (`io.modelcontextprotocol/events`) Standard Webhooks verification,
 * replay protection, and lightweight HTTP receiver SDK for Uplink Room remote connectors.
 *
 * Runtime-agnostic primitives (`verifyStandardWebhook`, `McpWebhookReplayGuard`,
 * `handleMcpWebhookDelivery`) work in Node, Cloudflare Workers, Vercel Functions, or any
 * HTTP framework; `startMcpWebhookReceiver` adds a bounded `node:http` server with optional
 * `/.well-known/mcp-webhook-receiver.json` discovery.
 */
import { createHmac, randomBytes, timingSafeEqual } from "node:crypto";
import { createServer, type IncomingMessage, type Server, type ServerResponse } from "node:http";

/** SEP-3415 recommended maximum webhook delivery payload size (256 KiB). */
export const MAX_WEBHOOK_BODY_BYTES = 256 * 1024;
/** Standard Webhooks default timestamp freshness tolerance (±5 minutes). */
export const DEFAULT_FRESHNESS_TOLERANCE_SEC = 5 * 60;
/** Maximum cursor length accepted on `gap` envelopes (16 KiB). */
export const MAX_GAP_CURSOR_BYTES = 16 * 1024;
/** Default replay window retained by `McpWebhookReplayGuard` (7 days). */
export const DEFAULT_MAX_REPLAY_AGE_SEC = 7 * 24 * 3600;
/** Default maximum remembered delivery IDs before advancing the replay floor. */
export const DEFAULT_MAX_REPLAY_ENTRIES = 1_000;

export type HeaderBag =
  | Headers
  | Record<string, string | readonly string[] | undefined>;

export type WebhookEventOccurrence = {
  eventId: string;
  name: string;
  timestamp: string;
  data: Record<string, unknown>;
  cursor?: string | null;
};

export type WebhookTerminatedError = {
  code?: number;
  message?: string;
  data?: unknown;
};

export type VerifyWebhookResult =
  | { ok: true; id: string; timestampSec: number; matchedSecretIndex: number }
  | { ok: false; reason: string; stale?: boolean };

export type ReplayGuardState = {
  floorSec?: number;
  recent: Array<[id: string, timestampSec: number]>;
};

export type McpWebhookHook = {
  /** One active `whsec_...` secret, or an array of accepted secrets during rotation. */
  secret: string | readonly string[];
  /** Invoked for each verified SEP-3415 EventOccurrence. Throw/reject to return HTTP 503 for retry. */
  onEvent: (event: WebhookEventOccurrence, subscriptionId: string | undefined) => Promise<void> | void;
  /** Invoked when the server delivers a signed SEP-3415 `{ type: "gap", cursor }` notice. */
  onGap?: (cursor: string | null, subscriptionId: string | undefined) => Promise<void> | void;
  /** Invoked when the server delivers a signed SEP-3415 `{ type: "terminated", error }` notice. */
  onTerminated?: (
    error: WebhookTerminatedError | undefined,
    subscriptionId: string | undefined,
  ) => Promise<void> | void;
  /** Optional replay guard (recommended; persists deduplication across restarts). */
  replay?: McpWebhookReplayGuard;
  /** Called right after replay commit to persist updated state; throwing rolls back commit and returns 503. */
  onAccepted?: (kind: "event" | "gap" | "terminated") => Promise<void> | void;
};

export type WebhookDeliveryOutcome = {
  status: number;
  body?: unknown;
  reason?: string;
};

function decodeBase64Strict(encoded: string): Buffer | null {
  if (!encoded || encoded.length % 4 !== 0 || !/^[A-Za-z0-9+/]+={0,2}$/.test(encoded)) {
    return null;
  }
  const buf = Buffer.from(encoded, "base64");
  if (buf.toString("base64") !== encoded) return null;
  return buf;
}

function decodeWhsecSecret(secret: string): Buffer | null {
  if (!secret.startsWith("whsec_")) return null;
  const raw = decodeBase64Strict(secret.slice("whsec_".length));
  if (!raw || raw.byteLength < 24 || raw.byteLength > 64) return null;
  return raw;
}

function getHeader(headers: HeaderBag, name: string): string | undefined {
  const lower = name.toLowerCase();
  if (headers instanceof Headers) {
    return headers.get(lower) ?? undefined;
  }
  for (const [k, v] of Object.entries(headers)) {
    if (k.toLowerCase() === lower) {
      if (Array.isArray(v)) return v.join(", ");
      return typeof v === "string" ? v : undefined;
    }
  }
  return undefined;
}

/** Generates a cryptographically random 32-byte Standard Webhooks signing secret (`whsec_<base64>`). */
export function generateWhsecSecret(byteLength = 32): string {
  if (!Number.isInteger(byteLength) || byteLength < 24 || byteLength > 64) {
    throw new Error("Standard Webhooks secret byteLength must be an integer between 24 and 64.");
  }
  return `whsec_${randomBytes(byteLength).toString("base64")}`;
}

/** Computes a Standard Webhooks `v1,<base64>` HMAC-SHA256 signature over `${webhookId}.${timestampSec}.${rawBody}`. */
export function signStandardWebhook(
  secret: string,
  webhookId: string,
  timestampSec: number,
  rawBody: string,
): string {
  const key = decodeWhsecSecret(secret);
  if (!key) {
    throw new Error("Invalid Standard Webhooks secret: expected whsec_ followed by base64 of 24..64 bytes.");
  }
  const digest = createHmac("sha256", key)
    .update(`${webhookId}.${timestampSec}.${rawBody}`, "utf8")
    .digest("base64");
  return `v1,${digest}`;
}

/**
 * Verifies Standard Webhooks `webhook-id`, `webhook-timestamp`, and `webhook-signature` headers
 * (including space-separated multi-signatures during secret rotation) with constant-time comparison.
 */
export function verifyStandardWebhook(
  secrets: string | readonly string[],
  headers: HeaderBag,
  rawBody: string,
  options: { nowSec?: number; toleranceSec?: number } = {},
): VerifyWebhookResult {
  const id = getHeader(headers, "webhook-id")?.trim() ?? "";
  const rawTs = getHeader(headers, "webhook-timestamp")?.trim() ?? "";
  const rawSig = getHeader(headers, "webhook-signature")?.trim() ?? "";

  if (!id || /\s/.test(id) || !rawTs || !rawSig) {
    return { ok: false, reason: "Missing required Standard Webhooks headers." };
  }
  if (!/^\d+$/.test(rawTs)) {
    return { ok: false, reason: "Invalid webhook-timestamp header." };
  }
  const timestampSec = Number(rawTs);
  if (!Number.isSafeInteger(timestampSec)) {
    return { ok: false, reason: "Invalid webhook-timestamp header." };
  }

  const secretList = typeof secrets === "string" ? [secrets] : secrets;
  const decodedKeys: Array<{ idx: number; key: Buffer }> = [];
  for (let i = 0; i < secretList.length; i++) {
    const key = decodeWhsecSecret(secretList[i]!);
    if (key) decodedKeys.push({ idx: i, key });
  }
  if (decodedKeys.length === 0) {
    return { ok: false, reason: "No valid whsec_ signing secret configured." };
  }

  const sigTokens = rawSig.split(/\s+/).filter(Boolean);
  const candidateMacs: Buffer[] = [];
  for (const token of sigTokens) {
    if (!token.startsWith("v1,")) continue;
    const mac = decodeBase64Strict(token.slice(3));
    if (mac) candidateMacs.push(mac);
  }
  if (candidateMacs.length === 0) {
    return { ok: false, reason: "No valid v1 signature found." };
  }

  // Authenticate the HMAC signature before checking timestamp freshness so forged stale requests
  // receive 401 rather than 410 and cannot probe clock skew without a valid secret.
  let matchedSecretIndex = -1;
  const signedPayload = `${id}.${timestampSec}.${rawBody}`;
  for (const { idx, key } of decodedKeys) {
    const expected = createHmac("sha256", key).update(signedPayload, "utf8").digest();
    for (const got of candidateMacs) {
      if (got.length === expected.length && timingSafeEqual(got, expected)) {
        matchedSecretIndex = idx;
        break;
      }
    }
    if (matchedSecretIndex !== -1) break;
  }
  if (matchedSecretIndex === -1) {
    return { ok: false, reason: "No matching v1 signature." };
  }

  const nowSec = options.nowSec ?? Math.floor(Date.now() / 1000);
  const toleranceSec = Math.max(0, options.toleranceSec ?? DEFAULT_FRESHNESS_TOLERANCE_SEC);
  if (nowSec - timestampSec > toleranceSec) {
    return { ok: false, reason: "Webhook timestamp is older than the allowed tolerance.", stale: true };
  }
  if (timestampSec - nowSec > toleranceSec) {
    return { ok: false, reason: "Webhook timestamp is too far in the future." };
  }

  return { ok: true, id, timestampSec, matchedSecretIndex };
}

/**
 * Deduplicates signed webhook deliveries across retries and restarts using bounded ID memory
 * backed by a monotonic timestamp floor once capacity is exceeded.
 */
export class McpWebhookReplayGuard {
  readonly state: ReplayGuardState;
  readonly #maxEntries: number;
  readonly #maxAgeSec: number;
  readonly #inFlight = new Set<string>();
  #epoch = 0;
  #persistChain: Promise<void> = Promise.resolve();

  constructor(
    state?: ReplayGuardState,
    options: { maxEntries?: number; maxAgeSec?: number } = {},
  ) {
    this.#maxEntries = Math.max(1, Math.floor(options.maxEntries ?? DEFAULT_MAX_REPLAY_ENTRIES));
    this.#maxAgeSec = Math.max(60, Math.floor(options.maxAgeSec ?? DEFAULT_MAX_REPLAY_AGE_SEC));
    this.state = {
      ...(typeof state?.floorSec === "number" && Number.isFinite(state.floorSec)
        ? { floorSec: state.floorSec }
        : {}),
      recent: Array.isArray(state?.recent)
        ? state.recent
            .filter((entry): entry is [string, number] => Array.isArray(entry) && typeof entry[0] === "string" && typeof entry[1] === "number")
            .map(([id, ts]) => [id, ts])
        : [],
    };
  }

  /**
   * Reserves `id` for processing. Returns:
   * - `undefined` when caller should process and follow with `commit`, `commitWith`, or `abort`
   * - `"busy"` when concurrently in flight (respond HTTP 503)
   * - `"duplicate"` when already accepted (respond HTTP 200)
   * - `"too_old"` or `"replayed_before_floor"` when stale/evicted (respond HTTP 410)
   */
  begin(
    id: string,
    timestampSec: number,
    nowSec = Math.floor(Date.now() / 1000),
  ): "duplicate" | "busy" | "too_old" | "replayed_before_floor" | undefined {
    // Check in-flight before `recent` so a duplicate arriving while `onAccepted` persists state
    // receives 503 (`busy`) instead of prematurely returning 200 before persistence succeeds.
    if (this.#inFlight.has(id)) return "busy";
    if (this.state.recent.some(([seen]) => seen === id)) return "duplicate";
    if (timestampSec < nowSec - this.#maxAgeSec) return "too_old";
    if (this.state.floorSec !== undefined && timestampSec < this.state.floorSec) {
      return "replayed_before_floor";
    }
    this.#inFlight.add(id);
    return undefined;
  }

  #applyCommit(id: string, timestampSec: number, nowSec: number): () => void {
    const commitEpoch = ++this.#epoch;
    const snapshotFloor = this.state.floorSec;
    const snapshotRecent = this.state.recent.map(([k, t]): [string, number] => [k, t]);

    this.state.recent.push([id, timestampSec]);
    const minTs = nowSec - this.#maxAgeSec;
    this.state.recent = this.state.recent.filter(([, ts]) => ts >= minTs);
    if (this.state.recent.length > this.#maxEntries) {
      this.state.recent.sort((a, b) => a[1] - b[1]);
      const newestTs = this.state.recent[this.state.recent.length - 1]![1];
      // Evict whole timestamp buckets strictly older than `newestTs` so `floorSec <= newestTs`
      // always holds and unseen deliveries sharing the current second are never rejected with 410.
      let evictCount = 0;
      let maxEvictedTs: number | undefined;
      while (
        this.state.recent.length - evictCount > this.#maxEntries &&
        this.state.recent[evictCount]![1] < newestTs
      ) {
        const bucketTs = this.state.recent[evictCount]![1];
        while (
          evictCount < this.state.recent.length &&
          this.state.recent[evictCount]![1] === bucketTs
        ) {
          evictCount++;
        }
        maxEvictedTs = bucketTs;
      }
      if (evictCount > 0 && maxEvictedTs !== undefined) {
        this.state.recent.splice(0, evictCount);
        this.state.floorSec = Math.max(this.state.floorSec ?? 0, maxEvictedTs + 1);
      }
    }

    return () => {
      if (this.#epoch === commitEpoch) {
        if (snapshotFloor === undefined) delete this.state.floorSec;
        else this.state.floorSec = snapshotFloor;
        this.state.recent = snapshotRecent;
      } else {
        // Another delivery committed concurrently; remove only this ID so accepted siblings are preserved.
        this.state.recent = this.state.recent.filter(([seen]) => seen !== id);
      }
    };
  }

  /** Marks `id` accepted synchronously and returns a rollback callback. */
  commit(id: string, timestampSec: number, nowSec = Math.floor(Date.now() / 1000)): () => void {
    const undo = this.#applyCommit(id, timestampSec, nowSec);
    this.#inFlight.delete(id);
    return undo;
  }

  /**
   * Serializes commit + `persist` across concurrent deliveries, keeps `id` marked in-flight while
   * `persist` runs so retries get 503 instead of a premature 200, and rolls back cleanly without
   * resurrecting earlier failed commits if `persist` throws.
   */
  async commitWith(
    id: string,
    timestampSec: number,
    persist?: () => Promise<void> | void,
    nowSec = Math.floor(Date.now() / 1000),
  ): Promise<void> {
    const prev = this.#persistChain;
    let release!: () => void;
    this.#persistChain = new Promise<void>((resolve) => {
      release = resolve;
    });
    await prev;
    let undo: (() => void) | undefined;
    try {
      undo = this.#applyCommit(id, timestampSec, nowSec);
      await persist?.();
    } catch (error) {
      undo?.();
      throw error;
    } finally {
      this.#inFlight.delete(id);
      release();
    }
  }

  /** Releases an in-flight `id` after a handler failure so retries can proceed. */
  abort(id: string): void {
    this.#inFlight.delete(id);
  }
}

/**
 * Pure SEP-3415 webhook delivery handler: enforces payload size, Standard Webhooks HMAC &
 * freshness, signed verification challenge echo, replay deduplication, and `event`/`gap`/`terminated`
 * dispatch. Returns HTTP status + optional JSON response body.
 */
export async function handleMcpWebhookDelivery(
  hook: McpWebhookHook,
  headers: HeaderBag,
  rawBody: string,
  options: { nowSec?: number; toleranceSec?: number; maxBodyBytes?: number } = {},
): Promise<WebhookDeliveryOutcome> {
  const maxBodyBytes = options.maxBodyBytes ?? MAX_WEBHOOK_BODY_BYTES;
  if (Buffer.byteLength(rawBody, "utf8") > maxBodyBytes) {
    return { status: 413, reason: `Payload exceeds ${maxBodyBytes} byte limit.` };
  }

  const verdict = verifyStandardWebhook(hook.secret, headers, rawBody, {
    ...(options.nowSec !== undefined ? { nowSec: options.nowSec } : {}),
    ...(options.toleranceSec !== undefined ? { toleranceSec: options.toleranceSec } : {}),
  });
  if (!verdict.ok) {
    return { status: verdict.stale ? 410 : 401, reason: verdict.reason };
  }

  let parsed: unknown;
  try {
    parsed = JSON.parse(rawBody);
  } catch {
    return { status: 400, reason: "Webhook body is not valid JSON." };
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    return { status: 400, reason: "Webhook body must be a JSON object." };
  }
  const body = parsed as Record<string, unknown>;

  // Signed SEP-3415 verification challenge: stateless, never recorded in replay guard.
  if (body.type === "verification") {
    if (typeof body.challenge !== "string" || body.challenge.length === 0) {
      return { status: 400, reason: "Verification challenge must be a non-empty string." };
    }
    return { status: 200, body: { challenge: body.challenge } };
  }

  const refused = hook.replay?.begin(verdict.id, verdict.timestampSec, options.nowSec);
  if (refused === "duplicate") return { status: 200, reason: "duplicate" };
  if (refused === "busy") return { status: 503, reason: "in_progress" };
  if (refused) return { status: 410, reason: refused };

  const subscriptionId = getHeader(headers, "x-mcp-subscription-id");
  let deliveryKind: "event" | "gap" | "terminated" = "event";
  try {
    if (typeof body.type === "string") {
      if (body.type === "gap") {
        deliveryKind = "gap";
        const cursor =
          typeof body.cursor === "string" && Buffer.byteLength(body.cursor, "utf8") <= MAX_GAP_CURSOR_BYTES
            ? body.cursor
            : null;
        await hook.onGap?.(cursor, subscriptionId);
      } else if (body.type === "terminated") {
        deliveryKind = "terminated";
        const rawErr =
          body.error && typeof body.error === "object" && !Array.isArray(body.error)
            ? (body.error as Record<string, unknown>)
            : undefined;
        const err: WebhookTerminatedError | undefined = rawErr
          ? {
              ...(typeof rawErr.code === "number" ? { code: rawErr.code } : {}),
              ...(typeof rawErr.message === "string" ? { message: rawErr.message } : {}),
              ...(rawErr.data !== undefined ? { data: rawErr.data } : {}),
            }
          : undefined;
        await hook.onTerminated?.(err, subscriptionId);
      } else {
        hook.replay?.abort(verdict.id);
        return { status: 400, reason: `Unknown webhook envelope type: ${body.type}` };
      }
    } else {
      if (
        typeof body.eventId !== "string" ||
        !body.eventId ||
        typeof body.name !== "string" ||
        !body.name
      ) {
        hook.replay?.abort(verdict.id);
        return { status: 400, reason: "EventOccurrence must include non-empty eventId and name." };
      }
      const occurrence: WebhookEventOccurrence = {
        eventId: body.eventId,
        name: body.name,
        timestamp: typeof body.timestamp === "string" ? body.timestamp : new Date().toISOString(),
        data:
          body.data && typeof body.data === "object" && !Array.isArray(body.data)
            ? (body.data as Record<string, unknown>)
            : {},
        ...(typeof body.cursor === "string" || body.cursor === null ? { cursor: body.cursor } : {}),
      };
      await hook.onEvent(occurrence, subscriptionId);
    }

    const persist = hook.onAccepted ? () => hook.onAccepted!(deliveryKind) : undefined;
    if (hook.replay) {
      await hook.replay.commitWith(verdict.id, verdict.timestampSec, persist, options.nowSec);
    } else {
      await persist?.();
    }
    return { status: 200 };
  } catch {
    hook.replay?.abort(verdict.id);
    return { status: 503, reason: "handler_failed" };
  }
}

export type StartMcpWebhookReceiverOptions = {
  /** Bind host (default `"127.0.0.1"`). */
  host?: string;
  /** Bind port (default `0` for OS-assigned ephemeral port). */
  port?: number;
  /** Maximum request payload bytes accepted before returning 413 (default 256 KiB). */
  maxBodyBytes?: number;
  /** Serve `GET /.well-known/mcp-webhook-receiver.json` listing registered hook paths/prefixes. */
  wellKnown?: boolean;
  /** Explicit receiver path prefixes for `/.well-known/mcp-webhook-receiver.json` (defaults to registered paths). */
  wellKnownPrefixes?: readonly string[];
};

export type McpWebhookReceiverHandle = {
  readonly port: number;
  readonly baseUrl: string;
  /** Registers a webhook handler at `customPath` (or a random `/hooks/<token>` path) and returns its path and URL. */
  add: (hook: McpWebhookHook, customPath?: string) => { path: string; url: string };
  /** Unregisters a previously registered hook path. */
  remove: (path: string) => void;
  /** Stops the HTTP server cleanly. */
  close: () => Promise<void>;
};

async function readBoundedRequestBody(
  req: IncomingMessage,
  maxBytes: number,
): Promise<{ ok: true; text: string } | { ok: false; status: number }> {
  return await new Promise((resolve) => {
    const chunks: Buffer[] = [];
    let total = 0;
    let settled = false;
    const finish = (res: { ok: true; text: string } | { ok: false; status: number }) => {
      if (settled) return;
      settled = true;
      resolve(res);
    };
    req.on("data", (chunk: Buffer | string) => {
      if (settled) return;
      const buf = typeof chunk === "string" ? Buffer.from(chunk, "utf8") : chunk;
      total += buf.byteLength;
      if (total > maxBytes) {
        req.pause();
        finish({ ok: false, status: 413 });
        return;
      }
      chunks.push(buf);
    });
    req.once("end", () => {
      finish({ ok: true, text: Buffer.concat(chunks).toString("utf8") });
    });
    req.once("error", () => {
      finish({ ok: false, status: 400 });
    });
  });
}

/** Starts a bounded local HTTP server implementing SEP-3415 Standard Webhooks delivery and verification. */
export async function startMcpWebhookReceiver(
  options: StartMcpWebhookReceiverOptions = {},
): Promise<McpWebhookReceiverHandle> {
  const host = options.host ?? "127.0.0.1";
  const maxBodyBytes = options.maxBodyBytes ?? MAX_WEBHOOK_BODY_BYTES;
  const hooks = new Map<string, McpWebhookHook>();
  let closing = false;

  const sendJson = (
    res: ServerResponse,
    status: number,
    body?: unknown,
    extraHeaders: Record<string, string> = {},
  ) => {
    if (res.headersSent) return;
    const headers: Record<string, string> = {
      ...(closing ? { connection: "close" } : {}),
      ...extraHeaders,
    };
    if (closing) {
      res.once("finish", () => server.closeIdleConnections?.());
    }
    if (body === undefined) {
      res.writeHead(status, headers);
      res.end();
      return;
    }
    const text = JSON.stringify(body);
    res.writeHead(status, {
      "content-type": "application/json",
      "content-length": String(Buffer.byteLength(text, "utf8")),
      ...headers,
    });
    res.end(text);
  };

  const server: Server = createServer((req, res) => {
    void (async () => {
      let pathname: string;
      try {
        pathname = new URL(req.url ?? "/", "http://127.0.0.1").pathname;
      } catch {
        sendJson(res, 400);
        return;
      }

      if (options.wellKnown && pathname === "/.well-known/mcp-webhook-receiver.json") {
        if (req.method !== "GET") {
          sendJson(res, 405, undefined, { allow: "GET" });
          return;
        }
        const receivers = options.wellKnownPrefixes
          ? [...options.wellKnownPrefixes]
          : Array.from(hooks.keys());
        sendJson(res, 200, { receivers });
        return;
      }

      const hook = hooks.get(pathname);
      if (!hook) {
        sendJson(res, 404);
        return;
      }
      if (req.method !== "POST") {
        sendJson(res, 405, undefined, { allow: "POST" });
        return;
      }

      const contentLength = Number(req.headers["content-length"]);
      if (Number.isFinite(contentLength) && contentLength > maxBodyBytes) {
        res.once("finish", () => req.destroy());
        sendJson(res, 413, undefined, { connection: "close" });
        return;
      }

      const bodyRes = await readBoundedRequestBody(req, maxBodyBytes);
      if (!bodyRes.ok) {
        if (bodyRes.status === 413) {
          res.once("finish", () => req.destroy());
          sendJson(res, 413, undefined, { connection: "close" });
        } else {
          sendJson(res, bodyRes.status);
        }
        return;
      }

      const outcome = await handleMcpWebhookDelivery(hook, req.headers, bodyRes.text, {
        maxBodyBytes,
      });
      sendJson(res, outcome.status, outcome.body);
    })().catch(() => {
      sendJson(res, 500);
    });
  });

  server.on("clientError", (_err, socket) => {
    socket.destroy();
  });

  await new Promise<void>((resolve, reject) => {
    server.once("error", reject);
    server.listen(options.port ?? 0, host, () => resolve());
  });

  const addr = server.address() as { port: number };
  const urlHost = host.includes(":") && !host.startsWith("[") ? `[${host}]` : host;
  const baseUrl = `http://${urlHost}:${addr.port}`;

  return {
    port: addr.port,
    baseUrl,
    add(hook: McpWebhookHook, customPath?: string) {
      const path = customPath
        ? customPath.startsWith("/")
          ? customPath
          : `/${customPath}`
        : `/hooks/${randomBytes(18).toString("base64url")}`;
      hooks.set(path, hook);
      return { path, url: `${baseUrl}${path}` };
    },
    remove(path: string) {
      hooks.delete(path);
    },
    async close() {
      closing = true;
      const done = new Promise<void>((resolve) => server.close(() => resolve()));
      server.closeIdleConnections?.();
      const sweep = setInterval(() => server.closeIdleConnections?.(), 25);
      try {
        await done;
      } finally {
        clearInterval(sweep);
      }
    },
  };
}
