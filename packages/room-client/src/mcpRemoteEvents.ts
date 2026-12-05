/**
 * First-party SEP-3415 (`io.modelcontextprotocol/events`, protocol `2026-07-28`) remote HTTP client
 * and managed webhook subscription SDK for Uplink Room `/mcp` (and any compliant SEP-3415 server).
 *
 * Provides:
 *  - `McpRemoteEventsClient`: `discover`, `listEvents`, `poll`, `pollAll`, `subscribeWebhook`,
 *    and `unsubscribe` over Streamable HTTP (JSON or SSE responses) with SEP-3415 routing headers.
 *  - `subscribeRemoteMcpWebhook`: full managed webhook lifecycle combining `startMcpWebhookReceiver`,
 *    automatic renewal + Standard Webhooks secret rotation before `refreshBefore`, automatic
 *    `events/poll` recovery on signed `{ type: "gap", cursor }` envelopes with `eventId` dedup,
 *    and clean `events/unsubscribe` + server teardown on close/abort.
 */
import { AsyncLocalStorage } from "node:async_hooks";
import {
  McpWebhookReplayGuard,
  generateWhsecSecret,
  startMcpWebhookReceiver,
  type McpWebhookReceiverHandle,
  type ReplayGuardState,
  type WebhookEventOccurrence,
  type WebhookTerminatedError,
} from "./mcpWebhookReceiver.ts";

export const MCP_EVENTS_PROTOCOL_VERSION = "2026-07-28";
export const MCP_EVENTS_EXTENSION = "io.modelcontextprotocol/events";

export class McpJsonRpcError extends Error {
  readonly code: number;
  readonly data?: unknown;
  readonly httpStatus?: number;

  constructor(message: string, code: number, options: { data?: unknown; httpStatus?: number } = {}) {
    super(message);
    this.name = "McpJsonRpcError";
    this.code = code;
    if (options.data !== undefined) this.data = options.data;
    if (options.httpStatus !== undefined) this.httpStatus = options.httpStatus;
  }
}

export type McpRemoteEventsClientOptions = {
  /** Remote MCP endpoint URL (e.g. `https://example.convex.site/mcp`). */
  url: string;
  /** Optional OAuth Bearer access token (or async supplier invoked per request for token refresh). */
  token?: string | (() => string | Promise<string>);
  /** Client identification sent in `_meta["io.modelcontextprotocol/clientInfo"]`. */
  clientInfo?: { name: string; version: string };
  /** MCP protocol version header & `_meta` value (default `"2026-07-28"`). */
  protocolVersion?: string;
  /** Custom `fetch` implementation (for tests or custom routing). */
  fetch?: typeof fetch;
};

export type McpServerDiscoverResult = {
  protocolVersion?: string;
  serverInfo?: { name?: string; version?: string };
  capabilities?: Record<string, unknown>;
  eventsSupported: boolean;
  eventsExtension?: Record<string, unknown>;
};

export type McpEventDescriptor = {
  name: string;
  description?: string;
  delivery?: string[];
  inputSchema?: Record<string, unknown>;
  payloadSchema?: Record<string, unknown>;
  outputSchema?: Record<string, unknown>;
};

export type McpEventsListResult = {
  events: McpEventDescriptor[];
  nextCursor?: string;
};

export type McpEventsPollParams = {
  name: string;
  arguments?: Record<string, unknown>;
  cursor: string | null;
  /** Maximum events per page (sent as SEP-3415 `maxEvents`). */
  maxEvents?: number;
  /** Alias for `maxEvents`. */
  limit?: number;
  maxAgeMs?: number;
};

export type McpEventsPollResult = {
  resultType?: string;
  events: WebhookEventOccurrence[];
  cursor: string | null;
  truncated: boolean;
  hasMore: boolean;
  nextPollMs?: number;
};

export type McpEventsSubscribeWebhookParams = {
  name: string;
  arguments?: Record<string, unknown>;
  url: string;
  secret: string;
  cursor?: string | null;
  ttlMs?: number | null;
  maxAgeMs?: number;
};

export type McpEventsDeliveryStatus = {
  active: boolean;
  lastDeliveryAt: string | null;
  lastError: string | null;
  failedSince?: string;
};

export type McpEventsSubscribeResult = {
  resultType?: string;
  id: string;
  refreshBefore?: string;
  cursor?: string | null;
  truncated?: boolean;
  deliveryStatus?: McpEventsDeliveryStatus;
};

export type McpEventsUnsubscribeParams = {
  name: string;
  arguments?: Record<string, unknown>;
  url: string;
};

export type McpEventsUnsubscribeResult = {
  resultType?: string;
  unsubscribed?: boolean;
};

function parseSseJsonRpc(raw: string, expectedId: number): Record<string, unknown> | null {
  let matched: Record<string, unknown> | null = null;
  const blocks = raw.split(/\r?\n\r?\n/);
  for (const block of blocks) {
    const dataLines: string[] = [];
    for (const line of block.split(/\r?\n/)) {
      if (line.startsWith("data:")) {
        dataLines.push(line.slice(5).trimStart());
      }
    }
    if (dataLines.length === 0) continue;
    const payload = dataLines.join("\n").trim();
    if (!payload) continue;
    try {
      const parsed = JSON.parse(payload) as unknown;
      if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) continue;
      const obj = parsed as Record<string, unknown>;
      if (obj.id === expectedId && ("result" in obj || "error" in obj)) {
        return obj;
      }
      if ("result" in obj || "error" in obj) {
        matched = obj;
      }
    } catch {
      // Skip non-JSON SSE comments/keep-alives.
    }
  }
  return matched;
}

function encodeMcpRoutingHeader(value: string): string {
  // Printable US-ASCII without whitespace or the SEP-2243 `=?base64?...?=` sentinel passes directly;
  // otherwise encode using the SEP-2243 base64 sentinel understood by `decodeMcpHeaderValue`.
  if (
    /^[\x21-\x7e]+$/.test(value) &&
    !(value.startsWith("=?base64?") && value.endsWith("?="))
  ) {
    return value;
  }
  return `=?base64?${Buffer.from(value, "utf8").toString("base64")}?=`;
}

function normalizeOccurrence(raw: unknown): WebhookEventOccurrence | null {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return null;
  const obj = raw as Record<string, unknown>;
  if (typeof obj.eventId !== "string" || !obj.eventId || typeof obj.name !== "string" || !obj.name) {
    return null;
  }
  return {
    eventId: obj.eventId,
    name: obj.name,
    timestamp: typeof obj.timestamp === "string" ? obj.timestamp : new Date().toISOString(),
    data:
      obj.data && typeof obj.data === "object" && !Array.isArray(obj.data)
        ? (obj.data as Record<string, unknown>)
        : {},
    ...(typeof obj.cursor === "string" || obj.cursor === null ? { cursor: obj.cursor } : {}),
  };
}

/**
 * Stateless JSON-RPC 2.0 Streamable HTTP client for SEP-3415 (`io.modelcontextprotocol/events`).
 */
export class McpRemoteEventsClient {
  readonly url: string;
  readonly protocolVersion: string;
  readonly clientInfo: { name: string; version: string };
  readonly #token?: string | (() => string | Promise<string>);
  readonly #fetch: typeof fetch;
  #nextId = 1;

  constructor(options: McpRemoteEventsClientOptions) {
    this.url = options.url;
    this.protocolVersion = options.protocolVersion ?? MCP_EVENTS_PROTOCOL_VERSION;
    this.clientInfo = options.clientInfo ?? { name: "uplink-room-client", version: "1.0.0" };
    if (options.token !== undefined) this.#token = options.token;
    this.#fetch = options.fetch ?? ((input, init) => globalThis.fetch(input, init));
  }

  async call(
    method: string,
    params: Record<string, unknown> = {},
    options: { signal?: AbortSignal } = {},
  ): Promise<Record<string, unknown>> {
    const id = this.#nextId++;
    const headers: Record<string, string> = {
      "content-type": "application/json",
      accept: "application/json, text/event-stream",
      "mcp-protocol-version": this.protocolVersion,
      "mcp-method": encodeMcpRoutingHeader(method),
    };
    if (
      (method === "events/poll" ||
        method === "events/subscribe" ||
        method === "events/unsubscribe" ||
        method === "tools/call") &&
      typeof params.name === "string" &&
      params.name.length > 0
    ) {
      headers["mcp-name"] = encodeMcpRoutingHeader(params.name);
    }
    if (this.#token !== undefined) {
      const token = typeof this.#token === "function" ? await this.#token() : this.#token;
      if (token) headers.authorization = `Bearer ${token}`;
    }

    const body = JSON.stringify({
      jsonrpc: "2.0",
      id,
      method,
      params: {
        ...params,
        _meta: {
          "io.modelcontextprotocol/protocolVersion": this.protocolVersion,
          "io.modelcontextprotocol/clientInfo": this.clientInfo,
          "io.modelcontextprotocol/clientCapabilities": {
            extensions: { [MCP_EVENTS_EXTENSION]: {} },
          },
        },
      },
    });

    const response = await this.#fetch(this.url, {
      method: "POST",
      headers,
      body,
      ...(options.signal ? { signal: options.signal } : {}),
    });

    const contentType = (response.headers.get("content-type") ?? "").toLowerCase();
    const rawText = await response.text();

    let rpc: Record<string, unknown> | null = null;
    if (contentType.includes("text/event-stream")) {
      rpc = parseSseJsonRpc(rawText, id);
    } else if (rawText.trim()) {
      try {
        const parsed = JSON.parse(rawText) as unknown;
        if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
          rpc = parsed as Record<string, unknown>;
        }
      } catch {
        // Non-JSON error body handled below.
      }
    }

    if (rpc && rpc.error && typeof rpc.error === "object" && !Array.isArray(rpc.error)) {
      const errObj = rpc.error as Record<string, unknown>;
      const code = typeof errObj.code === "number" ? errObj.code : -32000;
      const message =
        typeof errObj.message === "string" && errObj.message
          ? errObj.message
          : `MCP ${method} failed (code ${code})`;
      throw new McpJsonRpcError(message, code, {
        ...(errObj.data !== undefined ? { data: errObj.data } : {}),
        httpStatus: response.status,
      });
    }

    if (!response.ok) {
      throw new McpJsonRpcError(
        `MCP ${method} failed with HTTP ${response.status}${rawText ? `: ${rawText.slice(0, 200)}` : ""}`,
        -32000,
        { httpStatus: response.status },
      );
    }

    if (!rpc || !("result" in rpc) || !rpc.result || typeof rpc.result !== "object" || Array.isArray(rpc.result)) {
      throw new McpJsonRpcError(`MCP ${method} returned malformed JSON-RPC result.`, -32603, {
        httpStatus: response.status,
      });
    }
    return rpc.result as Record<string, unknown>;
  }

  async discover(options: { signal?: AbortSignal } = {}): Promise<McpServerDiscoverResult> {
    const result = await this.call("server/discover", {}, options);
    const capabilities =
      result.capabilities && typeof result.capabilities === "object" && !Array.isArray(result.capabilities)
        ? (result.capabilities as Record<string, unknown>)
        : undefined;
    const extensions =
      capabilities?.extensions &&
      typeof capabilities.extensions === "object" &&
      !Array.isArray(capabilities.extensions)
        ? (capabilities.extensions as Record<string, unknown>)
        : undefined;
    const rawExt = extensions?.[MCP_EVENTS_EXTENSION];
    const eventsSupported = rawExt !== undefined && rawExt !== false && rawExt !== null;
    const eventsExtension =
      rawExt && typeof rawExt === "object" && !Array.isArray(rawExt)
        ? (rawExt as Record<string, unknown>)
        : undefined;
    const serverInfo =
      result.serverInfo && typeof result.serverInfo === "object" && !Array.isArray(result.serverInfo)
        ? (result.serverInfo as { name?: string; version?: string })
        : undefined;
    return {
      ...(typeof result.protocolVersion === "string" ? { protocolVersion: result.protocolVersion } : {}),
      ...(serverInfo ? { serverInfo } : {}),
      ...(capabilities ? { capabilities } : {}),
      eventsSupported,
      ...(eventsExtension ? { eventsExtension } : {}),
    };
  }

  async listEvents(options: { cursor?: string; signal?: AbortSignal } = {}): Promise<McpEventsListResult> {
    const result = await this.call(
      "events/list",
      options.cursor !== undefined ? { cursor: options.cursor } : {},
      options,
    );
    const rawEvents = Array.isArray(result.events) ? result.events : [];
    const events: McpEventDescriptor[] = [];
    for (const item of rawEvents) {
      if (!item || typeof item !== "object" || Array.isArray(item)) continue;
      const obj = item as Record<string, unknown>;
      if (typeof obj.name !== "string" || !obj.name) continue;
      events.push({
        name: obj.name,
        ...(typeof obj.description === "string" ? { description: obj.description } : {}),
        ...(Array.isArray(obj.delivery)
          ? { delivery: obj.delivery.filter((d): d is string => typeof d === "string") }
          : {}),
        ...(obj.inputSchema && typeof obj.inputSchema === "object" && !Array.isArray(obj.inputSchema)
          ? { inputSchema: obj.inputSchema as Record<string, unknown> }
          : {}),
        ...(obj.payloadSchema && typeof obj.payloadSchema === "object" && !Array.isArray(obj.payloadSchema)
          ? { payloadSchema: obj.payloadSchema as Record<string, unknown> }
          : {}),
        ...(obj.outputSchema && typeof obj.outputSchema === "object" && !Array.isArray(obj.outputSchema)
          ? { outputSchema: obj.outputSchema as Record<string, unknown> }
          : {}),
      });
    }
    return {
      events,
      ...(typeof result.nextCursor === "string" ? { nextCursor: result.nextCursor } : {}),
    };
  }

  async poll(
    params: McpEventsPollParams,
    options: { signal?: AbortSignal } = {},
  ): Promise<McpEventsPollResult> {
    const maxEvents = params.maxEvents ?? params.limit;
    const result = await this.call(
      "events/poll",
      {
        name: params.name,
        ...(params.arguments !== undefined ? { arguments: params.arguments } : {}),
        cursor: params.cursor,
        ...(maxEvents !== undefined ? { maxEvents } : {}),
        ...(params.maxAgeMs !== undefined ? { maxAgeMs: params.maxAgeMs } : {}),
      },
      options,
    );
    const events: WebhookEventOccurrence[] = [];
    if (Array.isArray(result.events)) {
      for (const item of result.events) {
        const occ = normalizeOccurrence(item);
        if (occ) events.push(occ);
      }
    }
    return {
      ...(typeof result.resultType === "string" ? { resultType: result.resultType } : {}),
      events,
      cursor: typeof result.cursor === "string" ? result.cursor : null,
      truncated: result.truncated === true,
      hasMore: result.hasMore === true,
      ...(typeof result.nextPollMs === "number" ? { nextPollMs: result.nextPollMs } : {}),
    };
  }

  /** Drains paginated `events/poll` pages while `hasMore` is true (bounded by `maxPages`, or unbounded when `Number.POSITIVE_INFINITY`). */
  async pollAll(
    params: McpEventsPollParams & { maxPages?: number },
    options: { signal?: AbortSignal } = {},
  ): Promise<{
    events: WebhookEventOccurrence[];
    cursor: string | null;
    truncated: boolean;
    hasMore: boolean;
    pages: number;
  }> {
    const maxPages =
      params.maxPages === Number.POSITIVE_INFINITY
        ? Number.POSITIVE_INFINITY
        : Math.max(1, Math.floor(params.maxPages ?? 50));
    const maxEvents = params.maxEvents ?? params.limit;
    const events: WebhookEventOccurrence[] = [];
    const seenCursors = new Set<string>();
    let cursor = params.cursor;
    let truncated = false;
    let hasMore = false;
    let pages = 0;

    while (pages < maxPages) {
      const page = await this.poll(
        {
          name: params.name,
          ...(params.arguments !== undefined ? { arguments: params.arguments } : {}),
          cursor,
          ...(maxEvents !== undefined ? { maxEvents } : {}),
          ...(params.maxAgeMs !== undefined ? { maxAgeMs: params.maxAgeMs } : {}),
        },
        options,
      );
      pages++;
      events.push(...page.events);
      if (page.truncated) truncated = true;
      hasMore = page.hasMore;
      const nextCursor = page.cursor;
      cursor = nextCursor;
      if (!hasMore || nextCursor === null || seenCursors.has(nextCursor)) {
        break;
      }
      seenCursors.add(nextCursor);
    }

    return { events, cursor, truncated, hasMore, pages };
  }

  async subscribeWebhook(
    params: McpEventsSubscribeWebhookParams,
    options: { signal?: AbortSignal } = {},
  ): Promise<McpEventsSubscribeResult> {
    const result = await this.call(
      "events/subscribe",
      {
        name: params.name,
        ...(params.arguments !== undefined ? { arguments: params.arguments } : {}),
        delivery: {
          mode: "webhook",
          url: params.url,
          secret: params.secret,
        },
        ...(params.cursor !== undefined ? { cursor: params.cursor } : {}),
        ...(params.ttlMs !== undefined ? { ttlMs: params.ttlMs } : {}),
        ...(params.maxAgeMs !== undefined ? { maxAgeMs: params.maxAgeMs } : {}),
      },
      options,
    );
    if (typeof result.id !== "string" || !result.id) {
      throw new McpJsonRpcError("events/subscribe response missing subscription id.", -32603);
    }
    const rawStatus =
      result.deliveryStatus &&
      typeof result.deliveryStatus === "object" &&
      !Array.isArray(result.deliveryStatus)
        ? (result.deliveryStatus as Record<string, unknown>)
        : undefined;
    const deliveryStatus: McpEventsDeliveryStatus | undefined = rawStatus
      ? {
          active: rawStatus.active === true,
          lastDeliveryAt: typeof rawStatus.lastDeliveryAt === "string" ? rawStatus.lastDeliveryAt : null,
          lastError: typeof rawStatus.lastError === "string" ? rawStatus.lastError : null,
          ...(typeof rawStatus.failedSince === "string" ? { failedSince: rawStatus.failedSince } : {}),
        }
      : undefined;
    return {
      ...(typeof result.resultType === "string" ? { resultType: result.resultType } : {}),
      id: result.id,
      ...(typeof result.refreshBefore === "string" ? { refreshBefore: result.refreshBefore } : {}),
      ...(typeof result.cursor === "string" || result.cursor === null ? { cursor: result.cursor } : {}),
      ...(typeof result.truncated === "boolean" ? { truncated: result.truncated } : {}),
      ...(deliveryStatus ? { deliveryStatus } : {}),
    };
  }

  async unsubscribe(
    params: McpEventsUnsubscribeParams,
    options: { signal?: AbortSignal } = {},
  ): Promise<McpEventsUnsubscribeResult> {
    const result = await this.call(
      "events/unsubscribe",
      {
        name: params.name,
        ...(params.arguments !== undefined ? { arguments: params.arguments } : {}),
        delivery: { mode: "webhook", url: params.url },
      },
      options,
    );
    return {
      ...(typeof result.resultType === "string" ? { resultType: result.resultType } : {}),
      ...(typeof result.unsubscribed === "boolean" ? { unsubscribed: result.unsubscribed } : {}),
    };
  }
}

export type RemoteMcpSubscriptionState = {
  /** Latest known durable SEP-3415 cursor. */
  cursor: string | null;
  /** Bounded list of already-handled eventIds in insertion order (oldest -> newest). */
  seenEventIds: string[];
  /** Snapshot of the Standard Webhooks replay guard state. */
  replay: ReplayGuardState;
};

export type SubscribeRemoteMcpWebhookOptions = {
  /** SEP-3415 event type name (e.g. `"room.message.addressed"`, `"room.task.changed"`). */
  name: string;
  /** Event-specific filter arguments. */
  arguments?: Record<string, unknown>;
  /** Initial resume cursor (default `null` for live events from now). */
  cursor?: string | null;
  /** Optional subscription TTL in milliseconds (`null` for non-expiring if server allows). */
  ttlMs?: number | null;
  /** Optional max age window in milliseconds when replaying from `cursor`. */
  maxAgeMs?: number;
  /** Existing receiver HTTP server to attach to; if omitted, one is created and owned by this handle. */
  receiver?: McpWebhookReceiverHandle;
  /** Bind host when creating an owned receiver (default `"127.0.0.1"`). */
  host?: string;
  /** Bind port when creating an owned receiver (default `0`). */
  port?: number;
  /** Optional custom hook path (defaults to random `/hooks/<token>`). */
  path?: string;
  /** Optional externally reachable base URL (e.g. tunnel/proxy origin) combined with the hook path. */
  publicBaseUrl?: string;
  /** Serve `/.well-known/mcp-webhook-receiver.json` when creating an owned receiver. */
  wellKnown?: boolean;
  /** Custom replay guard (defaults to a fresh in-memory `McpWebhookReplayGuard`). */
  replay?: McpWebhookReplayGuard;
  /** Pre-populated `eventId` entries for cross-restart deduplication across webhook + poll recovery. */
  initialSeenEventIds?: Iterable<string>;
  /**
   * Called to durably persist updated cursor, seen `eventId`s, and replay state after initial
   * subscribe, inside webhook `onAccepted` (before HTTP 200; throwing rolls back replay commit
   * and returns HTTP 503 for retry), after each `gap_poll` event, and when renewals advance cursor.
   */
  onStatePersist?: (getState: () => RemoteMcpSubscriptionState) => Promise<void> | void;
  /** Rotate to a fresh 32-byte `whsec_` signing secret on each renewal (default `true`). */
  rotateSecretOnRenew?: boolean;
  /** Lead time before `refreshBefore` to trigger automatic renewal (default `60_000` ms). */
  renewLeadMs?: number;
  /** How long to keep accepting the previous signing secret after rotation (default `300_000` ms). */
  rotationGraceMs?: number;
  /** Automatically call `events/poll` when a signed `{ type: "gap", cursor }` arrives (default `true`). */
  pollOnGap?: boolean;
  /** Deduplicate `eventId` across webhook + gap-poll recovery (default `true`). */
  dedupEventIds?: boolean;
  /** Maximum `eventId` entries retained in memory for cross-transport dedup (default `4_096`). */
  maxDedupEventIds?: number;
  /** Called for every verified event (from live webhook delivery or gap-poll catch-up). */
  onEvent: (
    event: WebhookEventOccurrence,
    meta: { source: "webhook" | "gap_poll"; subscriptionId?: string },
  ) => Promise<void> | void;
  /** Called after a signed `gap` envelope is handled (with count of events recovered via `pollOnGap`). */
  onGap?: (info: {
    cursor: string | null;
    recovered: number;
    truncated: boolean;
    subscriptionId?: string;
  }) => Promise<void> | void;
  /** Called after every successful renewal / secret rotation. */
  onRenewed?: (info: { id: string; refreshBefore?: string; rotatedSecret: boolean }) => void;
  /** Called when the server delivers a signed `{ type: "terminated" }` envelope. */
  onTerminated?: (error: WebhookTerminatedError | undefined, subscriptionId?: string) => Promise<void> | void;
  /** Called on recoverable background renewal errors. */
  onError?: (error: Error) => void;
  /** Optional AbortSignal to automatically unsubscribe and close this subscription. */
  signal?: AbortSignal;
};

export type RemoteMcpWebhookSubscription = {
  /** Current server-assigned subscription ID. */
  readonly id: string;
  /** Callback URL registered with the server. */
  readonly callbackUrl: string;
  /** Registered hook path on the local receiver. */
  readonly path: string;
  /** Current server-reported `refreshBefore` ISO timestamp, if any. */
  readonly refreshBefore: string | undefined;
  /** Latest known event cursor. */
  readonly cursor: string | null;
  /** Exports a defensive snapshot of cursor, seen eventIds, and replay guard state for persistence. */
  exportState: () => RemoteMcpSubscriptionState;
  /** Underlying webhook receiver handle. */
  readonly receiver: McpWebhookReceiverHandle;
  /** Manually renews the subscription (rotating the signing secret when `rotateSecretOnRenew` is true). */
  renew: (opts?: { rotateSecret?: boolean }) => Promise<McpEventsSubscribeResult>;
  /** Unsubscribes on the remote MCP server, removes the hook, and closes any owned receiver. */
  close: () => Promise<void>;
};

const DEFAULT_RENEW_LEAD_MS = 60_000;
const DEFAULT_ROTATION_GRACE_MS = 300_000;
const DEFAULT_MAX_DEDUP_IDS = 4_096;

function parseEv1Seq(cursor: string | null): number | null {
  if (typeof cursor !== "string") return null;
  const match = /^ev1:(\d+)$/.exec(cursor);
  if (!match) return null;
  const seq = Number(match[1]);
  return Number.isSafeInteger(seq) ? seq : null;
}

/**
 * Determines whether `candidate` should replace `current`.
 * For Uplink Room `ev1:<seq>` cursors, strictly prevents regressions across out-of-order deliveries.
 * For opaque third-party SEP-3415 cursors, advances only when `allowOpaque` is true.
 */
export function shouldAdvanceEventCursor(
  current: string | null,
  candidate: string,
  allowOpaque = true,
): boolean {
  if (current === null) return true;
  const curSeq = parseEv1Seq(current);
  const candSeq = parseEv1Seq(candidate);
  if (curSeq !== null && candSeq !== null) {
    return candSeq > curSeq;
  }
  return allowOpaque && candidate !== current;
}

/**
 * Starts (or attaches to) a Standard Webhooks HTTP receiver, registers a SEP-3415 webhook
 * subscription via `events/subscribe`, automatically renews + rotates secrets before
 * `refreshBefore`, and recovers signed `gap` envelopes via `events/poll`.
 */
export async function subscribeRemoteMcpWebhook(
  client: McpRemoteEventsClient,
  options: SubscribeRemoteMcpWebhookOptions,
): Promise<RemoteMcpWebhookSubscription> {
  if (options.signal?.aborted) {
    throw new Error("Subscription aborted before start.");
  }

  const ownedReceiver = options.receiver
    ? undefined
    : await startMcpWebhookReceiver({
        ...(options.host !== undefined ? { host: options.host } : {}),
        ...(options.port !== undefined ? { port: options.port } : {}),
        ...(options.wellKnown ? { wellKnown: true } : {}),
      });
  const receiver = options.receiver ?? ownedReceiver!;

  const replay = options.replay ?? new McpWebhookReplayGuard();
  const rotateSecretOnRenew = options.rotateSecretOnRenew ?? true;
  const renewLeadMs = Math.max(0, options.renewLeadMs ?? DEFAULT_RENEW_LEAD_MS);
  const rotationGraceMs = Math.max(0, options.rotationGraceMs ?? DEFAULT_ROTATION_GRACE_MS);
  const pollOnGap = options.pollOnGap ?? true;
  const dedupEventIds = options.dedupEventIds ?? true;
  const maxDedupIds = Math.max(16, Math.floor(options.maxDedupEventIds ?? DEFAULT_MAX_DEDUP_IDS));

  let currentSecret = generateWhsecSecret();
  let pendingSecret: string | undefined;
  const retiringSecrets = new Set<string>();
  const retireTimers = new Set<ReturnType<typeof setTimeout>>();
  const activeSecretsList = (): string[] => {
    const out: string[] = [];
    if (pendingSecret) out.push(pendingSecret);
    if (!out.includes(currentSecret)) out.push(currentSecret);
    for (const old of retiringSecrets) {
      if (!out.includes(old)) out.push(old);
    }
    return out;
  };
  let currentId = "";
  let currentRefreshBefore: string | undefined;
  let currentCursor: string | null = options.cursor ?? null;
  let cursorTouchedByEvent = false;
  let terminated = false;
  let closed = false;
  let renewTimer: ReturnType<typeof setTimeout> | undefined;
  let activeRenew: Promise<McpEventsSubscribeResult> | null = null;
  let gapChain = Promise.resolve();
  let renewRetryAttempt = 0;

  const advanceCursor = (candidate: string | null | undefined, allowOpaque: boolean): boolean => {
    if (typeof candidate !== "string") return false;
    if (!shouldAdvanceEventCursor(currentCursor, candidate, allowOpaque)) return false;
    currentCursor = candidate;
    return true;
  };

  const seenEventIds = new Set<string>();
  const inFlightEventIds = new Map<string, Promise<void>>();
  const recordSeenEventId = (eventId: string) => {
    if (!dedupEventIds) return;
    if (seenEventIds.has(eventId)) seenEventIds.delete(eventId);
    seenEventIds.add(eventId);
    while (seenEventIds.size > maxDedupIds) {
      const oldest = seenEventIds.values().next().value;
      if (oldest === undefined) break;
      seenEventIds.delete(oldest);
    }
  };
  if (options.initialSeenEventIds) {
    for (const id of options.initialSeenEventIds) {
      if (typeof id === "string" && id.length > 0) {
        recordSeenEventId(id);
      }
    }
  }

  const exportState = (): RemoteMcpSubscriptionState => ({
    cursor: currentCursor,
    seenEventIds: Array.from(seenEventIds),
    replay: {
      ...(replay.state.floorSec !== undefined ? { floorSec: replay.state.floorSec } : {}),
      recent: replay.state.recent.map(([id, ts]): [string, number] => [id, ts]),
    },
  });

  const clearTimers = () => {
    if (renewTimer !== undefined) {
      clearTimeout(renewTimer);
      renewTimer = undefined;
    }
    for (const t of retireTimers) clearTimeout(t);
    retireTimers.clear();
  };

  const dispatchEvent = async (
    event: WebhookEventOccurrence,
    source: "webhook" | "gap_poll",
    subscriptionId?: string,
  ) => {
    if (dedupEventIds) {
      // Coordinate concurrent webhook + gap_poll dispatches of the same eventId so onEvent runs
      // at most once when the first succeeds, while still letting a retry proceed if it fails.
      while (inFlightEventIds.has(event.eventId)) {
        await inFlightEventIds.get(event.eventId);
      }
      if (seenEventIds.has(event.eventId)) {
        // Still allow strictly monotonic watermark advancement (e.g., an event originally received
        // out of order with an earlier watermark replayed on restart with a newer cursor).
        if (advanceCursor(event.cursor, false)) {
          cursorTouchedByEvent = true;
        }
        return;
      }
    }
    let release!: () => void;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    if (dedupEventIds) inFlightEventIds.set(event.eventId, gate);
    try {
      await options.onEvent(event, { source, ...(subscriptionId ? { subscriptionId } : {}) });
      recordSeenEventId(event.eventId);
      if (advanceCursor(event.cursor, true)) {
        cursorTouchedByEvent = true;
      }
    } finally {
      if (dedupEventIds) inFlightEventIds.delete(event.eventId);
      release();
    }
  };

  const webhookContext = new AsyncLocalStorage<{ active: boolean }>();
  const runInWebhookContext = async <T>(fn: () => Promise<T>): Promise<T> => {
    const ctx = { active: true };
    return await webhookContext.run(ctx, async () => {
      try {
        return await fn();
      } finally {
        ctx.active = false;
      }
    });
  };

  const hook = receiver.add(
    {
      get secret() {
        return activeSecretsList();
      },
      replay,
      ...(options.onStatePersist
        ? {
            onAccepted: async () => {
              await options.onStatePersist?.(exportState);
            },
          }
        : {}),
      onEvent: async (event, subscriptionId) => {
        await runInWebhookContext(async () => {
          await dispatchEvent(event, "webhook", subscriptionId);
        });
      },
      onGap: async (cursor, subscriptionId) => {
        await runInWebhookContext(async () => {
          const effectiveCursor = cursor ?? currentCursor;
          const runGap = gapChain.then(async () => {
            let recovered = 0;
            let truncated = false;
            if (pollOnGap && !closed && !terminated) {
              // Drain gap pages one page at a time, advancing and checkpointing the durable cursor
              // after each completed page so multi-page gaps without per-event cursors never outrun
              // the bounded `seenEventIds` window if recovery stops mid-gap.
              const seenPageCursors = new Set<string>();
              let pageCursor: string | null = effectiveCursor;
              if (typeof pageCursor === "string") seenPageCursors.add(pageCursor);

              while (!closed && !terminated) {
                const page = await client.poll({
                  name: options.name,
                  ...(options.arguments !== undefined ? { arguments: options.arguments } : {}),
                  cursor: pageCursor,
                  ...(options.maxAgeMs !== undefined ? { maxAgeMs: options.maxAgeMs } : {}),
                });
                if (page.truncated) truncated = true;
                for (const ev of page.events) {
                  if (closed) return;
                  if (dedupEventIds && seenEventIds.has(ev.eventId)) {
                    if (advanceCursor(ev.cursor, false)) {
                      cursorTouchedByEvent = true;
                    }
                    continue;
                  }
                  await dispatchEvent(ev, "gap_poll", subscriptionId);
                  recovered++;
                  await options.onStatePersist?.(exportState);
                }
                if (closed) return;
                if (page.cursor !== null && advanceCursor(page.cursor, true)) {
                  cursorTouchedByEvent = true;
                  await options.onStatePersist?.(exportState);
                }
                if (!page.hasMore) break;
                if (page.cursor === null || seenPageCursors.has(page.cursor)) {
                  throw new Error(
                    "Incomplete gap recovery: server reported remaining events without advancing cursor.",
                  );
                }
                seenPageCursors.add(page.cursor);
                pageCursor = page.cursor;
              }
            }
            if (!closed) {
              await options.onGap?.({
                cursor: effectiveCursor,
                recovered,
                truncated,
                ...(subscriptionId ? { subscriptionId } : {}),
              });
            }
          });
          gapChain = runGap.catch(() => {});
          await runGap;
        });
      },
      onTerminated: async (error, subscriptionId) => {
        await runInWebhookContext(async () => {
          terminated = true;
          if (renewTimer !== undefined) {
            clearTimeout(renewTimer);
            renewTimer = undefined;
          }
          await options.onTerminated?.(error, subscriptionId);
        });
      },
    },
    options.path,
  );

  const callbackUrl = options.publicBaseUrl
    ? `${options.publicBaseUrl.replace(/\/+$/, "")}${hook.path}`
    : hook.url;

  const triggerBackgroundRenew = () => {
    if (closed || terminated) return;
    void renew().catch((err) => {
      if (closed || terminated) return;
      const error = err instanceof Error ? err : new Error(String(err));
      options.onError?.(error);
      // Do not keep retrying permanent auth/not-found failures.
      if (err instanceof McpJsonRpcError && (err.code === -32024 || err.code === -32023)) {
        return;
      }
      const backoffMs = Math.min(60_000, 1_000 * 2 ** renewRetryAttempt++);
      renewTimer = setTimeout(() => {
        renewTimer = undefined;
        triggerBackgroundRenew();
      }, backoffMs);
      renewTimer.unref?.();
    });
  };

  const scheduleRenewal = () => {
    if (closed || terminated || !currentRefreshBefore) return;
    if (renewTimer !== undefined) {
      clearTimeout(renewTimer);
      renewTimer = undefined;
    }
    const targetMs = Date.parse(currentRefreshBefore);
    if (!Number.isFinite(targetMs)) return;
    const remaining = targetMs - Date.now();
    // Clamp lead time so short TTLs still renew proactively without tight-looping.
    const delayMs = Math.max(250, remaining - Math.min(renewLeadMs, Math.floor(Math.max(remaining, 0) / 2)));
    renewTimer = setTimeout(() => {
      renewTimer = undefined;
      triggerBackgroundRenew();
    }, delayMs);
    renewTimer.unref?.();
  };

  const renew = async (opts: { rotateSecret?: boolean } = {}): Promise<McpEventsSubscribeResult> => {
    if (closed) throw new Error("Cannot renew a closed MCP webhook subscription.");
    if (terminated) throw new Error("Cannot renew a terminated MCP webhook subscription.");
    if (activeRenew) return await activeRenew;

    const shouldRotate = opts.rotateSecret ?? rotateSecretOnRenew;
    const run = (async () => {
      const prevSecret = currentSecret;
      const nextSecret = shouldRotate ? generateWhsecSecret() : prevSecret;
      if (shouldRotate) {
        // Accept nextSecret provisionally alongside currentSecret & any still-retiring secrets;
        // earlier grace timers only remove their own retired secret and can never clobber pendingSecret.
        pendingSecret = nextSecret;
      }
      try {
        const cursorBeforeRenew = currentCursor;
        const res = await client.subscribeWebhook({
          name: options.name,
          ...(options.arguments !== undefined ? { arguments: options.arguments } : {}),
          url: callbackUrl,
          secret: nextSecret,
          cursor: currentCursor,
          ...(options.ttlMs !== undefined ? { ttlMs: options.ttlMs } : {}),
          ...(options.maxAgeMs !== undefined ? { maxAgeMs: options.maxAgeMs } : {}),
        });
        currentId = res.id;
        currentRefreshBefore = res.refreshBefore;
        const cursorChanged =
          res.cursor !== undefined &&
          res.cursor !== null &&
          advanceCursor(res.cursor, currentCursor === cursorBeforeRenew);
        renewRetryAttempt = 0;

        if (shouldRotate) {
          currentSecret = nextSecret;
          pendingSecret = undefined;
          if (rotationGraceMs > 0) {
            retiringSecrets.add(prevSecret);
            const timer = setTimeout(() => {
              retireTimers.delete(timer);
              retiringSecrets.delete(prevSecret);
            }, rotationGraceMs);
            timer.unref?.();
            retireTimers.add(timer);
          }
        }
        if (cursorChanged && options.onStatePersist) {
          try {
            await options.onStatePersist(exportState);
          } catch (persistErr) {
            options.onError?.(
              persistErr instanceof Error ? persistErr : new Error(String(persistErr)),
            );
          }
        }
        if (!closed) {
          options.onRenewed?.({
            id: currentId,
            ...(currentRefreshBefore ? { refreshBefore: currentRefreshBefore } : {}),
            rotatedSecret: shouldRotate,
          });
          scheduleRenewal();
        }
        return res;
      } catch (err) {
        if (shouldRotate) {
          pendingSecret = undefined;
        }
        throw err;
      }
    })();

    activeRenew = run;
    try {
      return await run;
    } finally {
      activeRenew = null;
    }
  };

  // Perform initial subscription + live Standard Webhooks verification challenge; tear down on error!
  let subscribedOnServer = false;
  try {
    const initial = await client.subscribeWebhook(
      {
        name: options.name,
        ...(options.arguments !== undefined ? { arguments: options.arguments } : {}),
        url: callbackUrl,
        secret: currentSecret,
        cursor: currentCursor,
        ...(options.ttlMs !== undefined ? { ttlMs: options.ttlMs } : {}),
        ...(options.maxAgeMs !== undefined ? { maxAgeMs: options.maxAgeMs } : {}),
      },
      ...(options.signal ? [{ signal: options.signal }] : []),
    );
    subscribedOnServer = true;
    currentId = initial.id;
    currentRefreshBefore = initial.refreshBefore;
    if (typeof initial.cursor === "string") {
      if (!cursorTouchedByEvent) {
        currentCursor = initial.cursor;
      } else {
        advanceCursor(initial.cursor, false);
      }
    }
    await options.onStatePersist?.(exportState);
    scheduleRenewal();
  } catch (err) {
    clearTimers();
    if (subscribedOnServer) {
      await client
        .unsubscribe({
          name: options.name,
          ...(options.arguments !== undefined ? { arguments: options.arguments } : {}),
          url: callbackUrl,
        })
        .catch(() => {});
    }
    receiver.remove(hook.path);
    if (ownedReceiver) await ownedReceiver.close().catch(() => {});
    throw err;
  }

  let closeCorePromise: Promise<void> | null = null;
  let ownedReceiverClosePromise: Promise<void> | null = null;
  const close = async (): Promise<void> => {
    if (!closeCorePromise) {
      closed = true;
      clearTimers();
      options.signal?.removeEventListener("abort", onSignalAbort);
      closeCorePromise = (async () => {
        // Wait for any in-flight renewal so events/unsubscribe always runs after it (no ghost subscription).
        await activeRenew?.catch(() => {});
        if (!terminated) {
          try {
            await client.unsubscribe({
              name: options.name,
              ...(options.arguments !== undefined ? { arguments: options.arguments } : {}),
              url: callbackUrl,
            });
          } catch (err) {
            options.onError?.(err instanceof Error ? err : new Error(String(err)));
          }
        }
        receiver.remove(hook.path);
        if (ownedReceiver && !ownedReceiverClosePromise) {
          // Stop accepting new connections immediately; any in-flight webhook response finishes
          // with Connection: close and then the owned server closes cleanly.
          ownedReceiverClosePromise = ownedReceiver.close();
          ownedReceiverClosePromise.catch(() => {});
        }
      })();
    }
    await closeCorePromise;
    // Never await server.close() from inside an active webhook callback on the same owned
    // receiver, or the callback and HTTP response would deadlock waiting on each other.
    if (ownedReceiverClosePromise && webhookContext.getStore()?.active !== true) {
      await ownedReceiverClosePromise;
    }
  };

  const onSignalAbort = () => {
    void close();
  };
  if (options.signal) {
    if (options.signal.aborted) {
      await close();
    } else {
      options.signal.addEventListener("abort", onSignalAbort, { once: true });
    }
  }

  return {
    get id() {
      return currentId;
    },
    callbackUrl,
    path: hook.path,
    get refreshBefore() {
      return currentRefreshBefore;
    },
    get cursor() {
      return currentCursor;
    },
    exportState,
    receiver,
    renew,
    close,
  };
}
