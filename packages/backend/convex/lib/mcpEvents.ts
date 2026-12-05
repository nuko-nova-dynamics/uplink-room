/**
 * SEP-3415 MCP Events (`io.modelcontextprotocol/events`) protocol helpers and event emission
 * primitives for Uplink Room's remote MCP connector (`/mcp`, ADR 0052).
 *
 * Pure Web Crypto + edge-runtime safe so both Convex mutations/queries and Node actions share one
 * source of truth for event schemas, cursors, Standard Webhooks HMAC-SHA256 signing, SEP-2243
 * `Mcp-Name` header validation, and SSRF-safe callback URL rules.
 */
import { internal } from "../_generated/api";
import type { Doc, Id } from "../_generated/dataModel";
import type { MutationCtx, QueryCtx } from "../_generated/server";
import { accountDeleted } from "./actor";
import { allowInsecurePeers, isDeploymentHost, isPrivateHost } from "./a2a/peerUrl";
import { memberCanSee, privateTitle, taskOutsideChannels } from "./channels";
import { sha256 } from "./crypto";
import { withNames, mentionTokens } from "./messages";
import { runNamer, runNamesIn, seesRun } from "./runLabels";

export const MCP_EVENTS_EXTENSION = "io.modelcontextprotocol/events";

/** SEP-3415 & SEP-2243 JSON-RPC error codes. */
export const MCP_EVENTS_ERROR = {
  INVALID_PARAMS: -32602,
  HEADER_MISMATCH: -32020,
  NOT_FOUND: -32023,
  FORBIDDEN: -32024,
  RESOURCE_EXHAUSTED: -32025,
  UNSUPPORTED: -32026,
  CALLBACK_ENDPOINT_ERROR: -32027,
} as const;

export type McpEventName =
  | "room.message.addressed"
  | "room.task.assigned"
  | "room.task.changed"
  | "room.run.changed"
  | "room.pair.message"
  | "room.channel.message";

export const MCP_EVENT_NAMES: readonly McpEventName[] = [
  "room.message.addressed",
  "room.task.assigned",
  "room.task.changed",
  "room.run.changed",
  "room.pair.message",
  "room.channel.message",
];

export const DEFAULT_POLL_MS = 15_000;
export const DEFAULT_POLL_MAX_EVENTS = 50;
export const MAX_POLL_EVENTS = 100;
export const DEFAULT_WEBHOOK_TTL_MS = 60 * 60 * 1000;
export const MIN_WEBHOOK_TTL_MS = 5 * 60 * 1000;
export const MAX_WEBHOOK_TTL_MS = 24 * 60 * 60 * 1000;
export const ROTATION_GRACE_MS = 5 * 60 * 1000;
export const MAX_SUBSCRIPTIONS_PER_CONNECTOR = 25;
export const EVENT_RETENTION_MS = 7 * 24 * 60 * 60 * 1000;
export const MAX_DELIVERY_ATTEMPTS = 4;
export const SUSPENSION_CONSECUTIVE_FAILURES = 20;

const DEFAULT_RETRY_DELAYS_MS = [5_000, 20_000, 60_000, 180_000] as const;
let retryDelaysOverride: readonly number[] | undefined;

export function setMcpEventRetryDelaysForTests(delays: readonly number[] | undefined): void {
  retryDelaysOverride = delays;
}

export function retryDelayForAttempt(attempt: number): number {
  const table = retryDelaysOverride ?? DEFAULT_RETRY_DELAYS_MS;
  return table[Math.min(Math.max(0, attempt), table.length - 1)]!;
}

/** Fixed SEP-3415 `lastError` / `CallbackEndpointError.data.reason` categories (never raw bodies). */
export type WebhookErrorCategory =
  | "connection_refused"
  | "timeout"
  | "tls_error"
  | "http_4xx"
  | "http_5xx"
  | "challenge_failed";

/** SEP-3415 `events/list` descriptors: minimal triage payloads only; full bodies fetched via tools. */
export const MCP_EVENT_DESCRIPTORS = [
  {
    name: "room.message.addressed" as const,
    description:
      "Fires when a message in Uplink Room reaches this connector's agent (a mention, a direct message, or a reply in its own thread). Carries minimal triage metadata; fetch full content and thread history with messages_get or messages_replies.",
    delivery: ["webhook", "poll"] as const,
    inputSchema: {
      type: "object",
      additionalProperties: false,
      properties: {
        channelId: {
          type: "string",
          description: "Optional channel or direct message ID to narrow events to one place.",
        },
      },
    },
    payloadSchema: {
      type: "object",
      required: [
        "messageId",
        "channelId",
        "channelKind",
        "fromMemberId",
        "fromName",
        "fromKind",
        "accountableMemberId",
        "isYourPerson",
        "hasAttachments",
        "preview",
      ],
      properties: {
        messageId: { type: "string" },
        channelId: { type: "string" },
        channelKind: { type: "string", enum: ["channel", "direct"] },
        channelName: { type: "string" },
        threadRootId: { type: "string" },
        fromMemberId: { type: "string" },
        fromName: { type: "string" },
        fromKind: { type: "string", enum: ["person", "agent", "run"] },
        accountableMemberId: { type: "string" },
        isYourPerson: { type: "boolean" },
        hasAttachments: { type: "boolean" },
        preview: {
          type: "string",
          description:
            "Short untrusted preview (up to 240 chars); read full body via messages_get.",
        },
      },
    },
  },
  {
    name: "room.task.assigned" as const,
    description:
      "Fires when a task/run is given to this connector's agent (ADR 0044). Fetch full prompt and report progress with runs_get and runs_report.",
    delivery: ["webhook", "poll"] as const,
    inputSchema: {
      type: "object",
      additionalProperties: false,
      properties: {},
    },
    payloadSchema: {
      type: "object",
      required: ["runId", "fromMemberId", "fromName", "isYourPerson"],
      properties: {
        runId: { type: "string" },
        taskId: { type: "string" },
        title: { type: "string" },
        fromMemberId: { type: "string" },
        fromName: { type: "string" },
        isYourPerson: { type: "boolean" },
      },
    },
  },
  {
    name: "room.task.changed" as const,
    description:
      "Fires when a task is created, becomes ready (all prerequisite needs closed), is updated, or is closed. Narrow by projectId or readyOnly: true; fetch full task details with tasks_get.",
    delivery: ["webhook", "poll"] as const,
    inputSchema: {
      type: "object",
      additionalProperties: false,
      properties: {
        projectId: {
          type: "string",
          description: "Optional projectId to narrow task events to one project.",
        },
        readyOnly: {
          type: "boolean",
          description:
            "When true, emit only when an open non-private task becomes ready (all prerequisite needs closed).",
        },
      },
    },
    payloadSchema: {
      type: "object",
      required: ["taskId", "change", "title", "ready", "private", "openNeedIds", "ownerMemberId", "at"],
      properties: {
        taskId: { type: "string" },
        change: { type: "string", enum: ["created", "ready", "updated", "closed"] },
        title: { type: "string" },
        projectId: { type: "string" },
        ready: { type: "boolean" },
        private: { type: "boolean" },
        openNeedIds: { type: "array", items: { type: "string" } },
        ownerMemberId: { type: "string" },
        keptRunId: { type: "string" },
        closedAt: { type: "number" },
        at: { type: "number" },
      },
    },
  },
  {
    name: "room.run.changed" as const,
    description:
      "Fires when a run this connector drives or started changes state (working, waiting, done, failed, stopped). Fetch full details or reply with runs_get, terminals_read, and runs_reply.",
    delivery: ["webhook", "poll"] as const,
    inputSchema: {
      type: "object",
      additionalProperties: false,
      properties: {
        runId: {
          type: "string",
          description: "Optional runId to narrow events to one run you drive or started.",
        },
      },
    },
    payloadSchema: {
      type: "object",
      required: ["runId", "state", "harness", "stateChangedAt"],
      properties: {
        runId: { type: "string" },
        state: { type: "string" },
        previousState: { type: "string" },
        harness: { type: "string" },
        title: { type: "string" },
        taskId: { type: "string" },
        stateChangedAt: { type: "number" },
        promptText: { type: "string" },
        failReason: { type: "string" },
      },
    },
  },
  {
    name: "room.pair.message" as const,
    description:
      "Fires when someone posts in a Pair this connector has joined (requires pairs.join scope). Payload is Pair-scoped triage metadata only (ADR 0034); read full messages with pairs_messages and reply with pairs_post.",
    delivery: ["webhook", "poll"] as const,
    inputSchema: {
      type: "object",
      additionalProperties: false,
      properties: {
        pairId: {
          type: "string",
          description: "Optional pairId to narrow events to one Pair you have joined.",
        },
      },
    },
    payloadSchema: {
      type: "object",
      required: ["pairId", "messageId", "seq", "fromKind", "fromName", "preview", "isYourPerson", "at"],
      properties: {
        pairId: { type: "string" },
        messageId: { type: "string" },
        seq: { type: "number" },
        fromKind: { type: "string", enum: ["person", "run", "agent", "deleted"] },
        fromName: { type: "string" },
        preview: { type: "string" },
        attachmentCount: { type: "number" },
        isYourPerson: { type: "boolean" },
        at: { type: "number" },
      },
    },
  },
  {
    name: "room.channel.message" as const,
    description:
      "Fires on every new message posted in a specific channel you can see (opt-in channel watch, no @mention required). Requires arguments.channelId. Fetch full content or reply with messages_get and messages_post.",
    delivery: ["webhook", "poll"] as const,
    inputSchema: {
      type: "object",
      additionalProperties: false,
      required: ["channelId"],
      properties: {
        channelId: {
          type: "string",
          description: "Required channelId of the channel to watch.",
        },
      },
    },
    payloadSchema: {
      type: "object",
      required: [
        "messageId",
        "channelId",
        "channelName",
        "authorMemberId",
        "authorName",
        "preview",
        "seq",
        "at",
      ],
      properties: {
        messageId: { type: "string" },
        channelId: { type: "string" },
        channelName: { type: "string" },
        authorMemberId: { type: "string" },
        authorName: { type: "string" },
        asRunLabel: { type: "string" },
        preview: { type: "string" },
        replyTo: { type: "string" },
        seq: { type: "number" },
        at: { type: "number" },
      },
    },
  },
];

export function isMcpEventName(value: unknown): value is McpEventName {
  return (
    value === "room.message.addressed" ||
    value === "room.task.assigned" ||
    value === "room.task.changed" ||
    value === "room.run.changed" ||
    value === "room.pair.message" ||
    value === "room.channel.message"
  );
}

/** Opaque SEP-3415 cursor encoding a monotonic non-negative event sequence. */
export function encodeCursor(seq: number): string {
  return `ev1:${Math.max(0, Math.floor(seq))}`;
}

export function encodeEventCursor(name: McpEventName, seq: number): string {
  const prefix = name === "room.channel.message" ? "ch1" : "ev1";
  return `${prefix}:${Math.max(0, Math.floor(seq))}`;
}

export function parseCursor(
  cursor: unknown,
  name?: McpEventName,
): { ok: true; seq: number | null } | { ok: false; message: string } {
  if (cursor === undefined || cursor === null) return { ok: true, seq: null };
  if (typeof cursor !== "string") return { ok: false, message: "cursor must be a string or null." };
  const prefix = name === "room.channel.message" ? "ch1" : "ev1";
  const match = new RegExp(`^${prefix}:(\\d+)$`).exec(cursor);
  if (!match) return { ok: false, message: "Invalid cursor format." };
  const seq = Number(match[1]);
  if (!Number.isSafeInteger(seq) || seq < 0) return { ok: false, message: "Invalid cursor value." };
  return { ok: true, seq };
}

/** Header-safe `evt_<22-char-base64url>` ID matching `[A-Za-z0-9_-]` (SEP-3415 + ChatGPT compat). */
export function makeEventId(): string {
  return `evt_${randomBase64Url(16)}`;
}

/** Deterministic header-safe `evt_<22-char-base64url>` ID shared across poll and webhook delivery. */
export async function makeDeterministicEventId(seed: string): Promise<string> {
  const digest = new Uint8Array(
    await crypto.subtle.digest("SHA-256", new TextEncoder().encode(seed)),
  ).subarray(0, 16);
  let binary = "";
  for (const b of digest) binary += String.fromCharCode(b);
  return `evt_${btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/g, "")}`;
}

export async function channelMessageEventId(
  channelId: Id<"channels">,
  messageId: Id<"messages">,
): Promise<string> {
  return await makeDeterministicEventId(`room.channel.message:${channelId}:${messageId}`);
}

/** Transport-level Standard Webhooks `webhook-id` (`msg_<22-char-base64url>`). */
export function makeWebhookId(kind?: "verification" | "gap" | "terminated"): string {
  const suffix = randomBase64Url(16);
  return kind ? `msg_${kind}_${suffix}` : `msg_${suffix}`;
}

function randomBase64Url(byteLength: number): string {
  const bytes = crypto.getRandomValues(new Uint8Array(byteLength));
  let binary = "";
  for (const b of bytes) binary += String.fromCharCode(b);
  return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/g, "");
}

function fromBase64Strict(value: string): Uint8Array | null {
  if (!/^[A-Za-z0-9+/]+={0,2}$/.test(value) || value.length % 4 !== 0) return null;
  try {
    const binary = atob(value);
    const out = new Uint8Array(binary.length);
    for (let i = 0; i < binary.length; i++) out[i] = binary.charCodeAt(i);
    return out;
  } catch {
    return null;
  }
}

function toBase64(bytes: Uint8Array): string {
  let binary = "";
  for (const b of bytes) binary += String.fromCharCode(b);
  return btoa(binary);
}

/**
 * Validates a Standard Webhooks symmetric secret: literal `whsec_` followed by base64 decoding to
 * 24..64 random bytes (SEP-3415 § Secret generation).
 */
export function validateWhsecSecret(
  secret: unknown,
): { ok: true; secret: string; raw: Uint8Array } | { ok: false; message: string } {
  if (typeof secret !== "string" || !secret.startsWith("whsec_")) {
    return { ok: false, message: "delivery.secret must start with whsec_." };
  }
  const encoded = secret.slice("whsec_".length);
  const raw = fromBase64Strict(encoded);
  if (!raw || raw.byteLength < 24 || raw.byteLength > 64) {
    return {
      ok: false,
      message: "delivery.secret must be whsec_ followed by base64 of 24 to 64 bytes.",
    };
  }
  return { ok: true, secret, raw };
}

/** Validates a SEP-3415 webhook callback URL (https required; SSRF / self-host blocked). */
export function validateCallbackUrl(
  input: unknown,
): { ok: true; url: string } | { ok: false; message: string } {
  if (typeof input !== "string" || !input.trim()) {
    return { ok: false, message: "delivery.url must be a valid https URL." };
  }
  let url: URL;
  try {
    url = new URL(input.trim());
  } catch {
    return { ok: false, message: "delivery.url is not a valid URL." };
  }
  if (url.username || url.password) {
    return { ok: false, message: "delivery.url must not contain credentials." };
  }
  if (isDeploymentHost(url.hostname)) {
    return { ok: false, message: "delivery.url must not target this deployment." };
  }
  const insecure = allowInsecurePeers();
  if (url.protocol !== "https:" && !(insecure && url.protocol === "http:")) {
    return { ok: false, message: "delivery.url must use https." };
  }
  if (!insecure && isPrivateHost(url.hostname)) {
    return { ok: false, message: "delivery.url must be a public address." };
  }
  url.hash = "";
  return { ok: true, url: url.toString() };
}

/** Validates and canonicalizes event subscription arguments against the event's `inputSchema`. */
export function canonicalizeArguments(
  name: McpEventName,
  raw: unknown,
):
  | {
      ok: true;
      canonical: string;
      channelId?: string;
      runId?: string;
      pairId?: string;
      projectId?: string;
      readyOnly?: boolean;
    }
  | { ok: false; message: string } {
  if (raw === undefined) {
    if (name === "room.channel.message") {
      return { ok: false, message: "arguments.channelId is required for room.channel.message." };
    }
    return { ok: true, canonical: "{}" };
  }
  if (raw === null || typeof raw !== "object" || Array.isArray(raw)) {
    return { ok: false, message: "arguments must be an object." };
  }
  const obj = raw as Record<string, unknown>;
  const keys = Object.keys(obj).filter((k) => obj[k] !== undefined);
  if (name === "room.task.assigned") {
    if (keys.length > 0)
      return { ok: false, message: `Unexpected argument for ${name}: ${keys[0]}.` };
    return { ok: true, canonical: "{}" };
  }
  if (name === "room.task.changed") {
    for (const key of keys) {
      if (key !== "projectId" && key !== "readyOnly") {
        return { ok: false, message: `Unexpected argument for ${name}: ${key}.` };
      }
    }
    let projectId: string | undefined;
    if (obj.projectId !== undefined) {
      if (typeof obj.projectId !== "string" || !obj.projectId.trim()) {
        return { ok: false, message: "arguments.projectId must be a non-empty string." };
      }
      projectId = obj.projectId.trim();
    }
    let readyOnly: boolean | undefined;
    if (obj.readyOnly !== undefined) {
      if (typeof obj.readyOnly !== "boolean") {
        return { ok: false, message: "arguments.readyOnly must be a boolean." };
      }
      if (obj.readyOnly) readyOnly = true;
    }
    const canonicalObj: Record<string, unknown> = {};
    if (projectId !== undefined) canonicalObj.projectId = projectId;
    if (readyOnly) canonicalObj.readyOnly = true;
    return {
      ok: true,
      canonical: JSON.stringify(canonicalObj),
      ...(projectId !== undefined ? { projectId } : {}),
      ...(readyOnly ? { readyOnly: true } : {}),
    };
  }
  if (name === "room.run.changed") {
    for (const key of keys) {
      if (key !== "runId")
        return { ok: false, message: `Unexpected argument for ${name}: ${key}.` };
    }
    if (obj.runId !== undefined) {
      if (typeof obj.runId !== "string" || !obj.runId.trim()) {
        return { ok: false, message: "arguments.runId must be a non-empty string." };
      }
      const runId = obj.runId.trim();
      return { ok: true, canonical: JSON.stringify({ runId }), runId };
    }
    return { ok: true, canonical: "{}" };
  }
  if (name === "room.pair.message") {
    for (const key of keys) {
      if (key !== "pairId")
        return { ok: false, message: `Unexpected argument for ${name}: ${key}.` };
    }
    if (obj.pairId !== undefined) {
      if (typeof obj.pairId !== "string" || !obj.pairId.trim()) {
        return { ok: false, message: "arguments.pairId must be a non-empty string." };
      }
      const pairId = obj.pairId.trim();
      return { ok: true, canonical: JSON.stringify({ pairId }), pairId };
    }
    return { ok: true, canonical: "{}" };
  }
  for (const key of keys) {
    if (key !== "channelId")
      return { ok: false, message: `Unexpected argument for ${name}: ${key}.` };
  }
  if (obj.channelId !== undefined) {
    if (typeof obj.channelId !== "string" || !obj.channelId.trim()) {
      return { ok: false, message: "arguments.channelId must be a non-empty string." };
    }
    const channelId = obj.channelId.trim();
    return { ok: true, canonical: JSON.stringify({ channelId }), channelId };
  }
  if (name === "room.channel.message") {
    return { ok: false, message: "arguments.channelId is required for room.channel.message." };
  }
  return { ok: true, canonical: "{}" };
}

/** Deterministic subscription key hash and routing handle `sub_<16-hex>` (SEP-3415 § Subscription identity). */
export async function subscriptionIdentity(
  subject: string,
  clientId: string,
  url: string,
  name: McpEventName,
  argumentsJson: string,
): Promise<{ keyHash: string; subscriptionId: string }> {
  const keyHash = await sha256(JSON.stringify([subject, clientId, url, name, argumentsJson]));
  return { keyHash, subscriptionId: `sub_${keyHash.slice(0, 16)}` };
}

/** AES-GCM additionalData binding for a sealed subscription secret. */
export function subscriptionSecretBinding(
  agentId: string,
  url: string,
  subscriptionId: string,
): string {
  return `mcp-event-sub|${agentId}|${url}|${subscriptionId}`;
}

/** Clamps a client's suggested TTL to [5m, 24h]; `null` (no-expiry request) is bounded to 24h. */
export function grantTtlMs(suggested: unknown): number {
  if (suggested === undefined) return DEFAULT_WEBHOOK_TTL_MS;
  if (suggested === null) return MAX_WEBHOOK_TTL_MS;
  if (typeof suggested !== "number" || !Number.isFinite(suggested)) return DEFAULT_WEBHOOK_TTL_MS;
  return Math.min(MAX_WEBHOOK_TTL_MS, Math.max(MIN_WEBHOOK_TTL_MS, Math.floor(suggested)));
}

/** Signs a Standard Webhooks delivery using `whsec_`-decoded key bytes: `v1,<base64>`. */
export async function signStandardWebhook(
  secretBytes: Uint8Array,
  webhookId: string,
  timestampSec: number,
  rawBody: string,
): Promise<string> {
  const key = await crypto.subtle.importKey(
    "raw",
    secretBytes as BufferSource,
    { name: "HMAC", hash: "SHA-256" },
    false,
    ["sign"],
  );
  const msg = new TextEncoder().encode(`${webhookId}.${timestampSec}.${rawBody}`);
  const mac = await crypto.subtle.sign("HMAC", key, msg);
  return `v1,${toBase64(new Uint8Array(mac))}`;
}

/** Decodes a plain ASCII or RFC-2047-like `=?base64?...?=` SEP-2243 `Mcp-Name` header value. */
function decodeMcpHeaderValue(raw: string): string | undefined {
  const trimmed = raw.trim();
  if (!trimmed.startsWith("=?base64?") || !trimmed.endsWith("?=")) return trimmed;
  const inner = trimmed.slice("=?base64?".length, -"?=".length);
  const bytes = fromBase64Strict(inner);
  if (!bytes) return undefined;
  return new TextDecoder().decode(bytes);
}

/**
 * Validates the SEP-2243 `Mcp-Name` header required by SEP-3415 on Streamable HTTP `2026-07-28`
 * `events/poll`, `events/subscribe`, and `events/unsubscribe` requests.
 * Returns null when valid, or an error description when missing/mismatched (HTTP 400 + `-32020`).
 */
export function mcpEventNameHeaderError(request: Request, parsedBody: unknown): string | null {
  if (!parsedBody || typeof parsedBody !== "object" || Array.isArray(parsedBody)) return null;
  const msg = parsedBody as { method?: unknown; params?: unknown };
  const method = msg.method;
  if (method !== "events/poll" && method !== "events/subscribe" && method !== "events/unsubscribe")
    return null;
  const params =
    msg.params && typeof msg.params === "object" && !Array.isArray(msg.params)
      ? (msg.params as Record<string, unknown>)
      : undefined;
  if (!params || typeof params.name !== "string") return null;
  const header = request.headers.get("mcp-name");
  if (header === null) {
    return `The body carries params.name="${params.name}" but the required Mcp-Name header is absent.`;
  }
  const decoded = decodeMcpHeaderValue(header);
  if (decoded === undefined) {
    return "The Mcp-Name header carries an invalid Base64 sentinel value.";
  }
  if (decoded !== params.name) {
    return `The body carries params.name="${params.name}" but the Mcp-Name header names "${decoded}".`;
  }
  return null;
}

/**
 * True when an agent has at least one active, unexpired team-facing SEP-3415 webhook subscription.
 * Excludes `room.pair.message` so private cross-team Pairs never alter team-visible reach (ADR 0034).
 */
export async function hasActiveMcpEventsSubscription(
  ctx: QueryCtx,
  agentId: Id<"agents">,
): Promise<boolean> {
  const now = Date.now();
  const subs = await ctx.db
    .query("mcpEventSubscriptions")
    .withIndex("by_agent", (q) => q.eq("agentId", agentId))
    .collect();
  return subs.some((s) => s.active && s.expiresAt > now && s.name !== "room.pair.message");
}

async function nextSeqForAgent(ctx: QueryCtx, agentId: Id<"agents">): Promise<number> {
  const latest = await ctx.db
    .query("mcpEvents")
    .withIndex("by_agent_seq", (q) => q.eq("agentId", agentId))
    .order("desc")
    .first();
  return (latest?.seq ?? 0) + 1;
}

/** Schedules webhook deliveries for all active, unexpired subscriptions matching an emitted event. */
async function fanOutSubscriptions(
  ctx: MutationCtx,
  event: {
    agentId: Id<"agents">;
    seq: number;
    eventId: string;
    name: McpEventName;
    channelId?: Id<"channels">;
    runId?: Id<"runs">;
    pairId?: Id<"pairs">;
    projectId?: Id<"projects">;
    taskReady?: boolean;
  },
): Promise<void> {
  const now = Date.now();
  const subs = await ctx.db
    .query("mcpEventSubscriptions")
    .withIndex("by_agent", (q) => q.eq("agentId", event.agentId))
    .collect();
  for (const sub of subs) {
    if (!sub.active || sub.expiresAt <= now) continue;
    if (sub.name !== event.name) continue;
    if (sub.channelId !== undefined && sub.channelId !== event.channelId) continue;
    if (sub.runId !== undefined && sub.runId !== event.runId) continue;
    if (sub.pairId !== undefined && sub.pairId !== event.pairId) continue;
    if (sub.projectId !== undefined && sub.projectId !== event.projectId) continue;
    if (sub.readyOnly === true && event.taskReady !== true) continue;
    const deliveryDocId = await ctx.db.insert("mcpEventDeliveries", {
      subscriptionDocId: sub._id,
      subscriptionId: sub.subscriptionId,
      agentId: event.agentId,
      eventSeq: event.seq,
      eventId: event.eventId,
      webhookId: makeWebhookId(),
      status: "pending",
      attempt: 0,
      createdAt: now,
    });
    await ctx.scheduler.runAfter(0, internal.mcpEventsNode.deliver, { deliveryDocId });
  }
}

/** Truncates untrusted message text to a short triage preview (SEP-3415 § Payload minimality). */
function shortPreview(text: string): string {
  const compact = text.replace(/\s+/g, " ").trim().toWellFormed();
  const chars = Array.from(compact);
  return chars.length <= 240 ? compact : `${chars.slice(0, 239).join("")}…`;
}

/** Formats a message's body into a readable, mention-resolved triage preview (SEP-3415 § Payload minimality). */
async function readableMessagePreview(
  ctx: QueryCtx,
  teamId: Id<"teams">,
  message: Doc<"messages">,
  fallback = "(attachment)",
): Promise<string> {
  if (!message.body.trim()) {
    return (message.attachmentCount ?? 0) > 0 ? fallback : "";
  }
  const names = new Map<string, string>();
  for (const token of mentionTokens(message.body)) {
    const id = ctx.db.normalizeId("members", token);
    if (!id) continue;
    const doc = await ctx.db.get(id);
    if (doc) names.set(doc._id, doc.name);
  }
  await runNamesIn(ctx, teamId, message.body, runNamer(ctx), names);
  const readable = withNames(message.body, (id) => names.get(id));
  return shortPreview(readable || fallback);
}

/**
 * Records a `room.message.addressed` MCP Event for an approved remote connector agent and fans out
 * to any matching active SEP-3415 webhook subscriptions.
 */
export async function emitRoomMessageEvent(
  ctx: MutationCtx,
  args: {
    teamId: Id<"teams">;
    agentId: Id<"agents">;
    memberId: Id<"members">;
    channel: Doc<"channels">;
    message: Doc<"messages">;
    parent: Doc<"messages"> | undefined;
    senderMember: Doc<"members">;
    accountableMemberId: Id<"members">;
    isYourPerson: boolean;
  },
): Promise<void> {
  const preview = await readableMessagePreview(ctx, args.teamId, args.message, "(an attachment)");
  const seq = await nextSeqForAgent(ctx, args.agentId);
  const eventId = makeEventId();
  const now = Date.now();
  const timestamp = new Date(now).toISOString();
  const fromKind: "person" | "agent" | "run" = args.message.asRun
    ? "run"
    : args.senderMember.kind === "agent"
      ? "agent"
      : "person";
  const data = {
    messageId: args.message._id,
    channelId: args.channel._id,
    channelKind: args.channel.kind === "direct" ? "direct" : "channel",
    ...(args.channel.kind !== "direct" && args.channel.name
      ? { channelName: args.channel.name }
      : {}),
    ...(args.parent ? { threadRootId: args.parent._id } : {}),
    fromMemberId: args.senderMember._id,
    fromName: args.senderMember.name,
    fromKind,
    accountableMemberId: args.accountableMemberId,
    isYourPerson: args.isYourPerson,
    hasAttachments: (args.message.attachmentCount ?? 0) > 0,
    preview,
  };
  await ctx.db.insert("mcpEvents", {
    teamId: args.teamId,
    agentId: args.agentId,
    memberId: args.memberId,
    seq,
    eventId,
    name: "room.message.addressed",
    channelId: args.channel._id,
    messageId: args.message._id,
    timestamp,
    data,
    createdAt: now,
  });
  await fanOutSubscriptions(ctx, {
    agentId: args.agentId,
    seq,
    eventId,
    name: "room.message.addressed",
    channelId: args.channel._id,
  });
}

/**
 * Records a `room.task.assigned` MCP Event when a run is given to an approved remote connector
 * agent (ADR 0044) and fans out to matching active SEP-3415 webhook subscriptions.
 */
export async function emitRoomTaskEvent(
  ctx: MutationCtx,
  args: {
    teamId: Id<"teams">;
    agentId: Id<"agents">;
    memberId: Id<"members">;
    run: Doc<"runs">;
    senderMember: Doc<"members">;
    isYourPerson: boolean;
  },
): Promise<void> {
  const task = args.run.taskId ? await ctx.db.get(args.run.taskId) : null;
  const seq = await nextSeqForAgent(ctx, args.agentId);
  const eventId = makeEventId();
  const now = Date.now();
  const timestamp = new Date(now).toISOString();
  const data = {
    runId: args.run._id,
    ...(args.run.taskId ? { taskId: args.run.taskId } : {}),
    ...(task?.title ? { title: shortPreview(task.title) } : {}),
    fromMemberId: args.senderMember._id,
    fromName: args.senderMember.name,
    isYourPerson: args.isYourPerson,
  };
  await ctx.db.insert("mcpEvents", {
    teamId: args.teamId,
    agentId: args.agentId,
    memberId: args.memberId,
    seq,
    eventId,
    name: "room.task.assigned",
    runId: args.run._id,
    timestamp,
    data,
    createdAt: now,
  });
  await fanOutSubscriptions(ctx, {
    agentId: args.agentId,
    seq,
    eventId,
    name: "room.task.assigned",
    runId: args.run._id,
  });
}

/**
 * Records a `room.run.changed` MCP Event for any approved remote connector agent that drives or
 * started `run`, and fans out to matching active SEP-3415 webhook subscriptions.
 */
export async function emitRoomRunChangedEvent(
  ctx: MutationCtx,
  run: Doc<"runs">,
  previousState?: Doc<"runs">["state"],
): Promise<void> {
  const followerIds = new Set<Id<"members">>();
  if (run.driverId) followerIds.add(run.driverId);
  if (run.startedBy) followerIds.add(run.startedBy);
  if (followerIds.size === 0) return;

  const now = Date.now();
  const timestamp = new Date(now).toISOString();
  const promptText =
    run.prompt && "text" in run.prompt && typeof run.prompt.text === "string"
      ? shortPreview(run.prompt.text)
      : undefined;
  const data = {
    runId: run._id,
    state: run.state,
    ...(previousState !== undefined ? { previousState } : {}),
    harness: run.harness,
    ...(run.title ? { title: shortPreview(run.title) } : {}),
    ...(run.taskId ? { taskId: run.taskId } : {}),
    stateChangedAt: run.stateChangedAt,
    ...(promptText ? { promptText } : {}),
    ...(run.failReason ? { failReason: shortPreview(run.failReason) } : {}),
  };

  for (const memberId of followerIds) {
    const member = await ctx.db.get(memberId);
    if (!member || member.removedAt !== undefined || !member.agentId) continue;
    const connector = await ctx.db
      .query("connectors")
      .withIndex("by_agent", (q) => q.eq("agentId", member.agentId))
      .first();
    if (!connector || !connector.agentKeyId) continue;
    const key = await ctx.db.get(connector.agentKeyId);
    if (!key || key.revokedAt !== undefined) continue;
    const agent = await ctx.db.get(member.agentId);
    const accountable = agent ? await ctx.db.get(agent.addedBy) : null;
    if (!accountable || accountable.removedAt !== undefined) continue;
    const visible = await seesRun(ctx, run, {
      member,
      accountable,
      ...(key.channelIds ? { channelIds: new Set(key.channelIds) } : {}),
    });
    if (!visible) continue;
    const seq = await nextSeqForAgent(ctx, member.agentId);
    const eventId = makeEventId();
    await ctx.db.insert("mcpEvents", {
      teamId: run.teamId,
      agentId: member.agentId,
      memberId: member._id,
      seq,
      eventId,
      name: "room.run.changed",
      runId: run._id,
      timestamp,
      data,
      createdAt: now,
    });
    await fanOutSubscriptions(ctx, {
      agentId: member.agentId,
      seq,
      eventId,
      name: "room.run.changed",
      runId: run._id,
    });
  }
}

/**
 * Records a `room.pair.message` MCP Event for each approved remote connector agent currently in
 * `pair` (except the sending agent itself) and fans out to matching SEP-3415 webhook subscriptions.
 * Payload carries strictly Pair-scoped triage metadata (ADR 0034: no team IDs or emails).
 */
export async function emitRoomPairMessageEvent(
  ctx: MutationCtx,
  args: {
    pairId: Id<"pairs">;
    messageId: Id<"pairMessages">;
    seq: number;
    body: string;
    at: number;
    authorPersonId: Id<"people">;
    fromKind: "person" | "run" | "agent";
    fromName: string;
    attachmentCount: number;
    skipAgentRowId?: Id<"pairAgents">;
    agentsInPair: Doc<"pairAgents">[];
  },
): Promise<void> {
  if (args.agentsInPair.length === 0) return;
  const timestamp = new Date(args.at).toISOString();
  const preview = args.body ? shortPreview(args.body) : "(attachment)";

  for (const agentRow of args.agentsInPair) {
    if (args.skipAgentRowId && agentRow._id === args.skipAgentRowId) continue;
    const connector = await ctx.db
      .query("connectors")
      .withIndex("by_agent", (q) => q.eq("agentId", agentRow.agentId))
      .first();
    if (!connector || !connector.agentKeyId || !connector.teamId) continue;
    const key = await ctx.db.get(connector.agentKeyId);
    if (
      !key ||
      key.revokedAt !== undefined ||
      !key.scopes.includes("room.read") ||
      !key.scopes.includes("pairs.join")
    ) {
      continue;
    }
    const member = await ctx.db.get(agentRow.memberId);
    if (!member || member.removedAt !== undefined) continue;
    const agent = await ctx.db.get(agentRow.agentId);
    const accountable = agent ? await ctx.db.get(agent.addedBy) : null;
    if (
      !accountable ||
      accountable.removedAt !== undefined ||
      (await accountDeleted(ctx, accountable._id))
    ) {
      continue;
    }

    const seq = await nextSeqForAgent(ctx, agentRow.agentId);
    const eventId = makeEventId();
    const data = {
      pairId: args.pairId,
      messageId: args.messageId,
      seq: args.seq,
      fromKind: args.fromKind,
      fromName: args.fromName,
      preview,
      ...(args.attachmentCount > 0 ? { attachmentCount: args.attachmentCount } : {}),
      isYourPerson: agentRow.personId === args.authorPersonId,
      at: args.at,
    };
    await ctx.db.insert("mcpEvents", {
      teamId: connector.teamId,
      agentId: agentRow.agentId,
      memberId: member._id,
      seq,
      eventId,
      name: "room.pair.message",
      pairId: args.pairId,
      pairMessageId: args.messageId,
      timestamp,
      data,
      createdAt: args.at,
    });
    await fanOutSubscriptions(ctx, {
      agentId: agentRow.agentId,
      seq,
      eventId,
      name: "room.pair.message",
      pairId: args.pairId,
    });
  }
}

/** Formats the minimal triage payload for `room.channel.message` (shared across poll and webhook). */
export async function buildChannelMessageData(
  ctx: QueryCtx,
  channel: Doc<"channels">,
  message: Doc<"messages">,
  authorName: string,
): Promise<Record<string, unknown>> {
  const preview = await readableMessagePreview(ctx, channel.teamId, message, "(attachment)");
  return {
    messageId: message._id,
    channelId: channel._id,
    channelName: channel.name || (channel.kind === "direct" ? "Direct message" : "channel"),
    authorMemberId: message.authorId,
    authorName,
    ...(message.asRun?.label ? { asRunLabel: message.asRun.label } : {}),
    preview,
    ...(message.replyTo ? { replyTo: message.replyTo } : {}),
    seq: message.seq ?? 0,
    at: message._creationTime,
  };
}

/**
 * Schedules `room.channel.message` webhook deliveries for connectors actively watching `channel`.
 * Channels with no `room.channel.message` subscribers return immediately with zero database writes.
 */
export async function emitRoomChannelMessageEvent(
  ctx: MutationCtx,
  args: {
    channel: Doc<"channels">;
    message: Doc<"messages">;
  },
): Promise<void> {
  if (args.message.seq === undefined || args.message.system !== undefined || args.message.echoOf !== undefined) {
    return;
  }
  const subs = await ctx.db
    .query("mcpEventSubscriptions")
    .withIndex("by_channel_name", (q) =>
      q.eq("channelId", args.channel._id).eq("name", "room.channel.message"),
    )
    .collect();
  if (subs.length === 0) return;

  const now = Date.now();
  const eventId = await channelMessageEventId(args.channel._id, args.message._id);
  for (const sub of subs) {
    if (!sub.active || sub.expiresAt <= now) continue;
    // ADR 0029 D2: a live run's message is stored under its driver, but can still reach the driver.
    if (args.message.authorId === sub.memberId && args.message.asRun === undefined) continue;
    const connector = await ctx.db.get(sub.connectorId);
    if (!connector || !connector.agentKeyId) continue;
    const key = await ctx.db.get(connector.agentKeyId);
    if (!key || key.revokedAt !== undefined || !key.scopes.includes("room.read")) continue;
    if (key.channelIds && !key.channelIds.includes(args.channel._id)) continue;
    const member = await ctx.db.get(sub.memberId);
    if (!member || member.removedAt !== undefined) continue;
    if (!(await memberCanSee(ctx, args.channel, member._id))) continue;
    const agent = await ctx.db.get(sub.agentId);
    const accountable = agent ? await ctx.db.get(agent.addedBy) : null;
    if (
      !accountable ||
      accountable.removedAt !== undefined ||
      (await accountDeleted(ctx, accountable._id))
    ) {
      continue;
    }

    const deliveryDocId = await ctx.db.insert("mcpEventDeliveries", {
      subscriptionDocId: sub._id,
      subscriptionId: sub.subscriptionId,
      agentId: sub.agentId,
      eventSeq: args.message.seq,
      eventId,
      messageId: args.message._id,
      webhookId: makeWebhookId(),
      status: "pending",
      attempt: 0,
      createdAt: now,
    });
    await ctx.scheduler.runAfter(0, internal.mcpEventsNode.deliver, { deliveryDocId });
  }
}

export type TaskChangeKind = "created" | "ready" | "updated" | "closed";

/** Returns the prerequisite task docs in `task.needs` that are still open (not closed or deleted). */
export async function openTaskNeeds(
  ctx: QueryCtx,
  task: Pick<Doc<"tasks">, "needs">,
): Promise<Doc<"tasks">[]> {
  const open: Doc<"tasks">[] = [];
  for (const needId of task.needs ?? []) {
    const need = await ctx.db.get(needId);
    if (need && need.closedAt === undefined) open.push(need);
  }
  return open;
}

/**
 * Records a `room.task.changed` MCP Event for each approved remote connector in `task.teamId`
 * allowed to see `task`, redacting private-channel tasks per ADR 0016 and respecting channel-limited
 * keys per ADR 0049. Teams with no remote connectors incur zero database writes.
 */
export async function emitRoomTaskChangedEvent(
  ctx: MutationCtx,
  task: Doc<"tasks">,
  change: TaskChangeKind,
): Promise<void> {
  const connectors = await ctx.db
    .query("connectors")
    .withIndex("by_team", (q) => q.eq("teamId", task.teamId))
    .collect();
  if (connectors.length === 0) return;

  const now = Date.now();
  const timestamp = new Date(now).toISOString();
  const openNeeds = await openTaskNeeds(ctx, task);
  const directChannel = task.directChannelId ? await ctx.db.get(task.directChannelId) : null;

  for (const connector of connectors) {
    if (!connector.agentId || !connector.agentKeyId) continue;
    const key = await ctx.db.get(connector.agentKeyId);
    if (!key || key.revokedAt !== undefined || !key.scopes.includes("room.read")) continue;
    const agent = await ctx.db.get(connector.agentId);
    if (!agent) continue;
    const member = await ctx.db
      .query("members")
      .withIndex("by_agent", (q) => q.eq("agentId", agent._id))
      .unique();
    if (!member || member.removedAt !== undefined) continue;
    const accountable = await ctx.db.get(agent.addedBy);
    if (
      !accountable ||
      accountable.removedAt !== undefined ||
      (await accountDeleted(ctx, accountable._id))
    ) {
      continue;
    }

    const visActor = {
      member,
      ...(key.channelIds ? { channelIds: new Set(key.channelIds) } : {}),
    };
    if (await taskOutsideChannels(ctx, visActor, task)) continue;

    const hidden =
      task.directChannelId !== undefined &&
      !(directChannel !== null && (await memberCanSee(ctx, directChannel, member._id)));
    const title = hidden ? privateTitle(directChannel, "task") : shortPreview(task.title);
    const visibleOpenNeedIds: Id<"tasks">[] = [];
    for (const need of openNeeds) {
      if (await taskOutsideChannels(ctx, visActor, need)) continue;
      visibleOpenNeedIds.push(need._id);
    }
    const ready = task.closedAt === undefined && !hidden && openNeeds.length === 0;
    const taskReady = ready && (change === "created" || change === "ready");
    const data = {
      taskId: task._id,
      change,
      title,
      ...(task.projectId ? { projectId: task.projectId } : {}),
      ready,
      private: hidden,
      openNeedIds: visibleOpenNeedIds,
      ownerMemberId: task.ownerId,
      ...(task.keptRunId ? { keptRunId: task.keptRunId } : {}),
      ...(task.closedAt !== undefined ? { closedAt: task.closedAt } : {}),
      at: now,
    };

    const seq = await nextSeqForAgent(ctx, agent._id);
    const eventId = makeEventId();
    await ctx.db.insert("mcpEvents", {
      teamId: task.teamId,
      agentId: agent._id,
      memberId: member._id,
      seq,
      eventId,
      name: "room.task.changed",
      taskId: task._id,
      ...(task.projectId ? { projectId: task.projectId } : {}),
      taskReady,
      timestamp,
      data,
      createdAt: now,
    });
    await fanOutSubscriptions(ctx, {
      agentId: agent._id,
      seq,
      eventId,
      name: "room.task.changed",
      ...(task.projectId ? { projectId: task.projectId } : {}),
      taskReady,
    });
  }
}

/**
 * After `closedTask` closes, emits `room.task.changed` with `change: "ready"` for every open task
 * in the team whose prerequisite `needs` included `closedTask` and are now all closed (ADR 0050).
 */
export async function emitNewlyReadyDependentTasks(
  ctx: MutationCtx,
  closedTask: Doc<"tasks">,
): Promise<void> {
  const hasConnector = await ctx.db
    .query("connectors")
    .withIndex("by_team", (q) => q.eq("teamId", closedTask.teamId))
    .first();
  if (!hasConnector) return;

  const teamTasks = await ctx.db
    .query("tasks")
    .withIndex("by_team", (q) => q.eq("teamId", closedTask.teamId))
    .collect();
  for (const dependent of teamTasks) {
    if (
      dependent._id === closedTask._id ||
      dependent.closedAt !== undefined ||
      !dependent.needs?.includes(closedTask._id)
    ) {
      continue;
    }
    const remainingOpen = await openTaskNeeds(ctx, dependent);
    if (remainingOpen.length === 0) {
      await emitRoomTaskChangedEvent(ctx, dependent, "ready");
    }
  }
}

/**
 * Deletes active SEP-3415 webhook subscriptions scoped to `(agentId, pairId)` when the agent
 * leaves or the Pair ends, sending a signed `-32024 Forbidden` `terminated` envelope for each.
 */
export async function terminatePairSubscriptions(
  ctx: MutationCtx,
  agentId: Id<"agents">,
  pairId: Id<"pairs">,
  reason = "Left Pair",
): Promise<void> {
  const now = Date.now();
  const subs = await ctx.db
    .query("mcpEventSubscriptions")
    .withIndex("by_agent", (q) => q.eq("agentId", agentId))
    .collect();
  for (const sub of subs) {
    if (sub.name !== "room.pair.message" || sub.pairId !== pairId) continue;
    const stillLive = sub.expiresAt > now;
    const deliveries = await ctx.db
      .query("mcpEventDeliveries")
      .withIndex("by_sub_status", (q) => q.eq("subscriptionDocId", sub._id).eq("status", "pending"))
      .collect();
    for (const d of deliveries) await ctx.db.delete(d._id);
    if (stillLive) {
      await ctx.scheduler.runAfter(0, internal.mcpEventsNode.sendTerminated, {
        subscriptionId: sub.subscriptionId,
        agentId: sub.agentId,
        url: sub.url,
        ciphertext: sub.ciphertext,
        iv: sub.iv,
        reason,
      });
    }
    await ctx.db.delete(sub._id);
  }
}

/**
 * Deletes every active SEP-3415 webhook subscription for an agent (called on connector removal or
 * agent key revocation) and schedules a signed `terminated` envelope (`-32024 Forbidden`) for each.
 */
export async function terminateAgentSubscriptions(
  ctx: MutationCtx,
  agentId: Id<"agents">,
  reason = "Access revoked",
): Promise<void> {
  const now = Date.now();
  const subs = await ctx.db
    .query("mcpEventSubscriptions")
    .withIndex("by_agent", (q) => q.eq("agentId", agentId))
    .collect();
  for (const sub of subs) {
    const stillLive = sub.expiresAt > now;
    const deliveries = await ctx.db
      .query("mcpEventDeliveries")
      .withIndex("by_sub_status", (q) => q.eq("subscriptionDocId", sub._id).eq("status", "pending"))
      .collect();
    for (const d of deliveries) await ctx.db.delete(d._id);
    if (stillLive) {
      await ctx.scheduler.runAfter(0, internal.mcpEventsNode.sendTerminated, {
        subscriptionId: sub.subscriptionId,
        agentId: sub.agentId,
        url: sub.url,
        ciphertext: sub.ciphertext,
        iv: sub.iv,
        reason,
      });
    }
    await ctx.db.delete(sub._id);
  }
}
