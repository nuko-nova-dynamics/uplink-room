/**
 * Minimal SEP-3415 (`io.modelcontextprotocol/events`) push-stream client over stdio
 * (MCP protocol revision 2026-07-28) plus sequential wake-handler runner for `uplink listen`.
 *
 * Lets any local coding agent or script subscribe to `uplink-mcp`'s `events/stream` push
 * notifications over OS stdio pipes with zero polling and wake an agent turn immediately.
 */
import { spawn } from "node:child_process";
import type { JSONRPCMessage, Transport } from "@modelcontextprotocol/server";
import {
  MCP_EVENTS_EXTENSION,
  SUBSCRIPTION_ID_META_KEY,
  type EventOccurrence,
  type LocalMcpEventName,
} from "./mcpEvents.ts";

const MODERN_META = {
  "io.modelcontextprotocol/protocolVersion": "2026-07-28",
  "io.modelcontextprotocol/clientInfo": { name: "uplink-listen", version: "0.1.0" },
  "io.modelcontextprotocol/clientCapabilities": {},
} as const;

const DEFAULT_HEARTBEAT_MISSED_LIMIT = 3;
const DEFAULT_RETRY_BASE_MS = 250;
const DEFAULT_MAX_RETRY_MS = 15_000;
const MAX_SEEN_EVENT_IDS = 1_000;

/**
 * JSON-RPC & SEP-3415 error codes that represent permanent client/auth/protocol failures
 * and must never trigger automatic reconnection.
 */
const TERMINAL_JSONRPC_ERROR_CODES = new Set<number>([
  -32700, // Parse error
  -32600, // Invalid Request
  -32601, // Method not found
  -32602, // Invalid params
  -32023, // SEP-3415 Not found
  -32024, // SEP-3415 Forbidden
  -32026, // SEP-3415 Unsupported
]);

class StreamFailure extends Error {
  readonly retryable: boolean;
  readonly original: Error;

  constructor(message: string, retryable: boolean, original?: unknown) {
    super(message);
    this.name = "StreamFailure";
    this.retryable = retryable;
    this.original = original instanceof Error ? original : this;
  }
}

export type OpenMcpEventStreamOptions = {
  /** Existing single-use transport (e.g. `InMemoryTransport` in tests). Cannot be combined with `reconnect: true`. */
  transport?: Transport;
  /** Factory returning a fresh transport for each connection attempt (supports `reconnect: true`). */
  connect?: (ctx: { attempt: number; signal: AbortSignal }) => Transport | Promise<Transport>;
  command?: string;
  args?: string[];
  env?: Record<string, string | undefined>;
  name: LocalMcpEventName;
  arguments?: Record<string, unknown>;
  cursor?: string | null;
  heartbeatMs?: number;
  /**
   * Number of consecutive missed server heartbeats before treating the stream as stalled
   * (default `3`, matching SEP-3415 guidance). Set to `0` or `Infinity` to disable.
   */
  heartbeatMissedLimit?: number;
  /**
   * Reconnect automatically with exponential backoff after unexpected disconnects,
   * transport errors, or missed heartbeats, resuming from the last handled cursor.
   * Requires `connect` or `command` (cannot be used with a single-use `transport`).
   * Default: `false`.
   */
  reconnect?: boolean;
  /** Initial reconnect backoff in ms (default `250`). */
  retryBaseMs?: number;
  /** Maximum reconnect backoff in ms (default `15_000`). */
  maxRetryMs?: number;
  /** Maximum consecutive failed reconnect attempts before rejecting (default `Infinity`). */
  maxReconnectAttempts?: number;
  /** Called before sleeping to reconnect after a transient disconnect or heartbeat stall. */
  onReconnect?: (info: { attempt: number; delayMs: number; cursor: string | null; error: Error }) => void;
  signal: AbortSignal;
  onActive?: (info: { cursor: string | null; truncated: boolean; heartbeatMs?: number }) => void;
  onEvent: (event: EventOccurrence) => Promise<void> | void;
  onError?: (error: { code: number; message: string; data?: Record<string, unknown> }) => void;
};

/** Wraps a spawned stdio MCP server process as a newline-delimited JSON-RPC `Transport`. */
function spawnStdioTransport(
  command: string,
  args: string[],
  env?: Record<string, string | undefined>,
): { transport: Transport; kill: () => void } {
  const child = spawn(command, args, {
    stdio: ["pipe", "pipe", "pipe"],
    env: env ? { ...process.env, ...env } : process.env,
  });
  child.stdin.on("error", () => {});
  let buffer = "";
  let started = false;
  let closed = false;
  let earlyError: Error | undefined;
  let earlyClosed = false;

  const notifyClose = () => {
    if (closed) return;
    closed = true;
    transport.onclose?.();
  };

  child.once("error", (err) => {
    if (started) transport.onerror?.(err);
    else earlyError = err;
  });
  child.once("close", () => {
    if (started) notifyClose();
    else earlyClosed = true;
  });

  const transport: Transport = {
    async start() {
      started = true;
      if (earlyError) {
        const err = earlyError;
        earlyError = undefined;
        transport.onerror?.(err);
      }
      if (earlyClosed) {
        notifyClose();
        return;
      }
      child.stdout.setEncoding("utf8");
      child.stdout.on("data", (chunk: string) => {
        buffer += chunk;
        let idx = buffer.indexOf("\n");
        while (idx !== -1) {
          const line = buffer.slice(0, idx).replace(/\r$/, "").trim();
          buffer = buffer.slice(idx + 1);
          if (line) {
            try {
              transport.onmessage?.(JSON.parse(line) as JSONRPCMessage);
            } catch (err) {
              transport.onerror?.(err instanceof Error ? err : new Error(String(err)));
            }
          }
          idx = buffer.indexOf("\n");
        }
      });
    },
    async send(message: JSONRPCMessage) {
      if (closed || !child.stdin.writable) throw new Error("stdio MCP transport is closed");
      await new Promise<void>((resolve, reject) => {
        child.stdin.write(`${JSON.stringify(message)}\n`, (err) => (err ? reject(err) : resolve()));
      });
    },
    async close() {
      if (closed) return;
      closed = true;
      child.stdin.end();
      child.kill();
      transport.onclose?.();
    },
  };

  return { transport, kill: () => child.kill() };
}

function sleepWithSignal(ms: number, signal: AbortSignal): Promise<boolean> {
  if (signal.aborted) return Promise.resolve(false);
  if (ms <= 0) return Promise.resolve(true);
  return new Promise<boolean>((resolve) => {
    const onAbort = () => {
      clearTimeout(timer);
      resolve(false);
    };
    const timer = setTimeout(() => {
      signal.removeEventListener("abort", onAbort);
      resolve(true);
    }, ms);
    signal.addEventListener("abort", onAbort, { once: true });
  });
}

function isRetryableJsonRpcCode(code: unknown): boolean {
  return typeof code !== "number" || !TERMINAL_JSONRPC_ERROR_CODES.has(code);
}

/**
 * Connects to a SEP-3415 stdio MCP server (such as `uplink-mcp`), verifies
 * `capabilities.extensions["io.modelcontextprotocol/events"]`, opens `events/stream`,
 * monitors server heartbeats, and dispatches pushed `notifications/events/event`
 * notifications sequentially until `signal` aborts.
 *
 * When `reconnect: true` (with `connect` or `command`), automatically reconnects with
 * exponential backoff after unexpected disconnects, transport errors, or missed heartbeats,
 * resuming from the last handled cursor and deduplicating overlapping `eventId`s while
 * failing immediately on terminal protocol/auth/handler errors.
 */
export async function openMcpEventStream(
  options: OpenMcpEventStreamOptions,
): Promise<{ cursor: string | null }> {
  if (options.transport !== undefined && options.connect !== undefined) {
    throw new Error("openMcpEventStream: pass either transport or connect, not both.");
  }
  const reconnect = Boolean(options.reconnect);
  if (reconnect && options.transport !== undefined) {
    throw new Error("openMcpEventStream: reconnect requires connect or command, not a single-use transport.");
  }

  const heartbeatMissedLimit = options.heartbeatMissedLimit ?? DEFAULT_HEARTBEAT_MISSED_LIMIT;
  if (
    heartbeatMissedLimit !== Number.POSITIVE_INFINITY &&
    (!Number.isFinite(heartbeatMissedLimit) || heartbeatMissedLimit < 0)
  ) {
    throw new Error("openMcpEventStream: heartbeatMissedLimit must be a non-negative number or Infinity.");
  }
  const retryBaseMs = options.retryBaseMs ?? DEFAULT_RETRY_BASE_MS;
  const maxRetryMs = options.maxRetryMs ?? DEFAULT_MAX_RETRY_MS;
  const maxReconnectAttempts = options.maxReconnectAttempts ?? Number.POSITIVE_INFINITY;
  if (!Number.isFinite(retryBaseMs) || retryBaseMs < 0) {
    throw new Error("openMcpEventStream: retryBaseMs must be a non-negative finite number.");
  }
  if (!Number.isFinite(maxRetryMs) || maxRetryMs < retryBaseMs) {
    throw new Error("openMcpEventStream: maxRetryMs must be a finite number >= retryBaseMs.");
  }
  if (
    maxReconnectAttempts !== Number.POSITIVE_INFINITY &&
    (!Number.isInteger(maxReconnectAttempts) || maxReconnectAttempts < 0)
  ) {
    throw new Error("openMcpEventStream: maxReconnectAttempts must be a non-negative integer or Infinity.");
  }

  let handledCursor: string | null = options.cursor ?? null;
  if (options.signal.aborted) {
    return { cursor: handledCursor };
  }

  const seenEventIds = new Set<string>();
  const rememberEventId = (eventId: string) => {
    if (!eventId || seenEventIds.has(eventId)) return;
    if (seenEventIds.size >= MAX_SEEN_EVENT_IDS) {
      const oldest = seenEventIds.values().next().value;
      if (oldest !== undefined) seenEventIds.delete(oldest);
    }
    seenEventIds.add(eventId);
  };

  let consecutiveFailures = 0;
  let totalAttempts = 0;

  while (!options.signal.aborted) {
    totalAttempts++;
    const attemptResult = await runSingleStreamAttempt({
      options,
      attempt: totalAttempts,
      reconnect,
      heartbeatMissedLimit,
      getCursor: () => handledCursor,
      setCursor: (c) => {
        handledCursor = c;
      },
      hasSeenEventId: (id) => Boolean(id) && seenEventIds.has(id),
      rememberEventId,
    });

    if (options.signal.aborted || attemptResult.kind === "done") {
      return { cursor: handledCursor };
    }

    const { failure, healthySession } = attemptResult;
    if (!reconnect || !failure.retryable) {
      throw failure.original;
    }

    if (healthySession) {
      consecutiveFailures = 0;
    }
    consecutiveFailures++;
    if (consecutiveFailures > maxReconnectAttempts) {
      throw failure.original;
    }

    const delayMs = Math.min(maxRetryMs, retryBaseMs * 2 ** (consecutiveFailures - 1));
    options.onReconnect?.({
      attempt: consecutiveFailures,
      delayMs,
      cursor: handledCursor,
      error: failure.original,
    });

    const continued = await sleepWithSignal(delayMs, options.signal);
    if (!continued) {
      return { cursor: handledCursor };
    }
  }

  return { cursor: handledCursor };
}

type AttemptOutcome =
  | { kind: "done" }
  | { kind: "failed"; failure: StreamFailure; healthySession: boolean };

async function runSingleStreamAttempt(ctx: {
  options: OpenMcpEventStreamOptions;
  attempt: number;
  reconnect: boolean;
  heartbeatMissedLimit: number;
  getCursor: () => string | null;
  setCursor: (cursor: string | null) => void;
  hasSeenEventId: (eventId: string) => boolean;
  rememberEventId: (eventId: string) => void;
}): Promise<AttemptOutcome> {
  const { options, reconnect, heartbeatMissedLimit } = ctx;
  const abortedErr = new Error("Aborted");

  let spawned: { transport: Transport; kill: () => void } | undefined;
  let transport: Transport | undefined;
  let attemptActive = true;
  let activeAt: number | undefined;
  let handledEventInAttempt = false;
  let streamCompleted = false;
  let streamFailure: StreamFailure | undefined;
  let handlerFailure: StreamFailure | undefined;
  let heartbeatTimer: ReturnType<typeof setTimeout> | undefined;
  let watchdogTimeoutMs: number | undefined;

  const clearHeartbeatWatchdog = () => {
    if (heartbeatTimer !== undefined) {
      clearTimeout(heartbeatTimer);
      heartbeatTimer = undefined;
    }
  };

  let nextId = 1;
  let queuedEvents = 0;
  let streamId: number | undefined;
  let eventChain = Promise.resolve();
  const pending = new Map<
    number,
    { resolve: (msg: Record<string, unknown>) => void; reject: (err: Error) => void }
  >();

  let settled = false;
  let resolveStreamEnded!: () => void;
  const streamEnded = new Promise<void>((resolve) => {
    resolveStreamEnded = resolve;
  });

  const endAttempt = (failure?: StreamFailure) => {
    if (failure && !streamFailure) {
      streamFailure = failure;
    }
    clearHeartbeatWatchdog();
    if (!settled) {
      settled = true;
      const pendingErr =
        failure?.original ??
        (options.signal.aborted ? abortedErr : new Error("MCP event stream attempt ended"));
      for (const waiter of pending.values()) waiter.reject(pendingErr);
      pending.clear();
      resolveStreamEnded();
    }
  };

  const armHeartbeatWatchdog = () => {
    clearHeartbeatWatchdog();
    if (
      !attemptActive ||
      settled ||
      options.signal.aborted ||
      watchdogTimeoutMs === undefined ||
      watchdogTimeoutMs <= 0
    ) {
      return;
    }
    const timeoutMs = watchdogTimeoutMs;
    heartbeatTimer = setTimeout(() => {
      if (!attemptActive || settled || options.signal.aborted) return;
      if (streamId !== undefined && transport) {
        void transport
          .send({
            jsonrpc: "2.0",
            method: "notifications/cancelled",
            params: { requestId: streamId, reason: "heartbeat timeout" },
          } as JSONRPCMessage)
          .catch(() => {});
      }
      endAttempt(
        new StreamFailure(
          `MCP event stream stalled: missed ${heartbeatMissedLimit} heartbeats (${timeoutMs}ms)`,
          true,
        ),
      );
    }, timeoutMs);
  };

  const onAbort = () => {
    clearHeartbeatWatchdog();
    for (const waiter of pending.values()) waiter.reject(abortedErr);
    pending.clear();
    if (streamId !== undefined && transport) {
      void transport
        .send({
          jsonrpc: "2.0",
          method: "notifications/cancelled",
          params: { requestId: streamId, reason: "client closed stream" },
        } as JSONRPCMessage)
        .catch(() => {});
    }
    endAttempt();
  };

  options.signal.addEventListener("abort", onAbort, { once: true });

  const healthySession = (): boolean => {
    if (handledEventInAttempt) return true;
    if (activeAt === undefined) return false;
    const minStableMs = Math.max(options.retryBaseMs ?? DEFAULT_RETRY_BASE_MS, 1_000);
    return Date.now() - activeAt >= minStableMs;
  };

  try {
    if (options.connect) {
      let connectAborted = false;
      let onConnectAbort: (() => void) | undefined;
      const connectAbortPromise = new Promise<never>((_, reject) => {
        if (options.signal.aborted) {
          connectAborted = true;
          reject(abortedErr);
          return;
        }
        onConnectAbort = () => {
          connectAborted = true;
          reject(abortedErr);
        };
        options.signal.addEventListener("abort", onConnectAbort, { once: true });
      });
      const connectPromise = Promise.resolve().then(() =>
        options.connect!({ attempt: ctx.attempt, signal: options.signal }),
      );
      void connectPromise
        .then((t) => {
          if (connectAborted) {
            void t.close().catch(() => {});
          }
        })
        .catch(() => {});
      try {
        transport = await Promise.race([connectPromise, connectAbortPromise]);
      } catch (err) {
        if (options.signal.aborted || err === abortedErr) return { kind: "done" };
        return {
          kind: "failed",
          failure: new StreamFailure(err instanceof Error ? err.message : String(err), true, err),
          healthySession: false,
        };
      } finally {
        if (onConnectAbort) options.signal.removeEventListener("abort", onConnectAbort);
      }
    } else if (options.transport !== undefined) {
      transport = options.transport;
    } else {
      spawned = spawnStdioTransport(options.command ?? process.execPath, options.args ?? [], options.env);
      transport = spawned.transport;
    }

    if (options.signal.aborted) return { kind: "done" };

    transport.onmessage = (raw: JSONRPCMessage) => {
      if (!attemptActive || settled) return;
      const msg = raw as Record<string, unknown>;
      if ("id" in msg && typeof msg.id === "number" && ("result" in msg || "error" in msg)) {
        const waiter = pending.get(msg.id);
        if (waiter) {
          pending.delete(msg.id);
          waiter.resolve(msg);
        }
        if (msg.id === streamId) {
          if (msg.error && !options.signal.aborted) {
            const e = msg.error as { code?: number; message?: string };
            endAttempt(
              new StreamFailure(
                `events/stream error (${e.code ?? "unknown"}): ${e.message ?? "failed"}`,
                isRetryableJsonRpcCode(e.code),
              ),
            );
          } else {
            streamCompleted = true;
            endAttempt();
          }
        }
        return;
      }

      if (typeof msg.method !== "string") return;
      const params = (msg.params ?? {}) as Record<string, unknown>;
      const meta = (params._meta ?? {}) as Record<string, unknown>;
      if (streamId === undefined || meta[SUBSCRIPTION_ID_META_KEY] !== streamId) return;

      if (msg.method === "notifications/events/active") {
        activeAt = Date.now();
        // Only adopt the server's active cursor as the initial baseline when we have no
        // prior cursor yet (starting from "now"). When resuming from an existing cursor,
        // `active.cursor` may already reflect the end of an outstanding backlog replay, so
        // keep `handledCursor` unchanged until each replayed event is actually handled.
        if (
          !options.signal.aborted &&
          !settled &&
          !handlerFailure &&
          queuedEvents === 0 &&
          ctx.getCursor() === null &&
          typeof params.cursor === "string" &&
          params.cursor.length > 0
        ) {
          ctx.setCursor(params.cursor);
        }
        if (
          typeof params.heartbeatMs === "number" &&
          Number.isFinite(params.heartbeatMs) &&
          params.heartbeatMs > 0 &&
          heartbeatMissedLimit > 0 &&
          heartbeatMissedLimit !== Number.POSITIVE_INFINITY
        ) {
          watchdogTimeoutMs = Math.ceil(params.heartbeatMs * heartbeatMissedLimit);
          armHeartbeatWatchdog();
        }
        try {
          options.onActive?.({
            cursor: typeof params.cursor === "string" || params.cursor === null ? params.cursor : ctx.getCursor(),
            truncated: Boolean(params.truncated),
            ...(typeof params.heartbeatMs === "number" ? { heartbeatMs: params.heartbeatMs } : {}),
          });
        } catch (err) {
          endAttempt(new StreamFailure(err instanceof Error ? err.message : String(err), false, err));
        }
      } else if (msg.method === "notifications/events/heartbeat") {
        armHeartbeatWatchdog();
        if (
          !options.signal.aborted &&
          !settled &&
          !handlerFailure &&
          typeof params.cursor === "string" &&
          params.cursor.length > 0 &&
          queuedEvents === 0
        ) {
          ctx.setCursor(params.cursor);
        }
      } else if (msg.method === "notifications/events/event") {
        armHeartbeatWatchdog();
        const ev: EventOccurrence = {
          eventId: String(params.eventId ?? ""),
          name: params.name as LocalMcpEventName,
          timestamp: String(params.timestamp ?? new Date().toISOString()),
          data: (params.data ?? {}) as Record<string, unknown>,
          cursor: String(params.cursor ?? ""),
        };
        queuedEvents++;
        eventChain = eventChain
          .then(async () => {
            if (options.signal.aborted || handlerFailure !== undefined) return;
            if (ctx.hasSeenEventId(ev.eventId)) return;
            await options.onEvent(ev);
            ctx.rememberEventId(ev.eventId);
            if (ev.cursor) ctx.setCursor(ev.cursor);
            handledEventInAttempt = true;
          })
          .catch((err) => {
            const failure = new StreamFailure(err instanceof Error ? err.message : String(err), false, err);
            if (!handlerFailure) handlerFailure = failure;
            endAttempt(failure);
          })
          .finally(() => {
            queuedEvents = Math.max(0, queuedEvents - 1);
          });
      } else if (msg.method === "notifications/events/error") {
        armHeartbeatWatchdog();
        const err = (params.error ?? {}) as { code?: number; message?: string; data?: Record<string, unknown> };
        try {
          options.onError?.({
            code: err.code ?? -32603,
            message: err.message ?? "stream error",
            ...(err.data ? { data: err.data } : {}),
          });
        } catch (cbErr) {
          endAttempt(new StreamFailure(cbErr instanceof Error ? cbErr.message : String(cbErr), false, cbErr));
        }
      } else if (msg.method === "notifications/events/terminated") {
        const err = (params.error ?? {}) as { code?: number; message?: string };
        endAttempt(
          new StreamFailure(
            `Subscription terminated (${err.code ?? -32024}): ${err.message ?? "Forbidden"}`,
            false,
          ),
        );
      }
    };

    transport.onerror = (err) => {
      if (!attemptActive || settled) return;
      if (!options.signal.aborted) {
        endAttempt(new StreamFailure(err instanceof Error ? err.message : String(err), true, err));
      }
    };
    transport.onclose = () => {
      if (!attemptActive || settled) return;
      for (const waiter of pending.values()) waiter.reject(new Error("MCP transport closed"));
      pending.clear();
      if (!options.signal.aborted && !streamCompleted && reconnect) {
        endAttempt(new StreamFailure("MCP transport closed unexpectedly", true));
      } else {
        endAttempt();
      }
    };

    const sendRequest = (method: string, params: Record<string, unknown> = {}) => {
      const id = nextId++;
      const response = new Promise<Record<string, unknown>>((resolve, reject) => {
        pending.set(id, { resolve, reject });
      });
      void transport!
        .send({
          jsonrpc: "2.0",
          id,
          method,
          params: { ...params, _meta: MODERN_META },
        } as JSONRPCMessage)
        .catch((err) => {
          const waiter = pending.get(id);
          pending.delete(id);
          waiter?.reject(err instanceof Error ? err : new Error(String(err)));
        });
      return { id, response };
    };

    try {
      await transport.start();
    } catch (err) {
      if (options.signal.aborted) return { kind: "done" };
      return {
        kind: "failed",
        failure: streamFailure ?? new StreamFailure(err instanceof Error ? err.message : String(err), true, err),
        healthySession: false,
      };
    }
    if (options.signal.aborted) return { kind: "done" };
    if (streamFailure) {
      return { kind: "failed", failure: streamFailure, healthySession: false };
    }

    let disc: Record<string, unknown>;
    try {
      disc = await sendRequest("server/discover").response;
    } catch (err) {
      if (options.signal.aborted || err === abortedErr) return { kind: "done" };
      return {
        kind: "failed",
        failure: streamFailure ?? new StreamFailure(err instanceof Error ? err.message : String(err), true, err),
        healthySession: false,
      };
    }
    if (options.signal.aborted) return { kind: "done" };
    if (disc.error) {
      const e = disc.error as { code?: number; message?: string };
      return {
        kind: "failed",
        failure: new StreamFailure(
          `server/discover failed (${e.code}): ${e.message}`,
          isRetryableJsonRpcCode(e.code),
        ),
        healthySession: false,
      };
    }
    const caps = ((disc.result as Record<string, unknown> | undefined)?.capabilities ?? {}) as {
      extensions?: Record<string, unknown>;
    };
    if (!caps.extensions || !(MCP_EVENTS_EXTENSION in caps.extensions)) {
      return {
        kind: "failed",
        failure: new StreamFailure(`MCP server did not advertise ${MCP_EVENTS_EXTENSION}`, false),
        healthySession: false,
      };
    }

    const id = nextId++;
    streamId = id;
    try {
      await transport.send({
        jsonrpc: "2.0",
        id,
        method: "events/stream",
        params: {
          name: options.name,
          arguments: options.arguments ?? {},
          cursor: ctx.getCursor(),
          ...(options.heartbeatMs !== undefined ? { heartbeatMs: options.heartbeatMs } : {}),
          _meta: MODERN_META,
        },
      } as JSONRPCMessage);
    } catch (err) {
      if (options.signal.aborted) return { kind: "done" };
      await eventChain;
      if (handlerFailure) {
        return { kind: "failed", failure: handlerFailure, healthySession: healthySession() };
      }
      return {
        kind: "failed",
        failure: streamFailure ?? new StreamFailure(err instanceof Error ? err.message : String(err), true, err),
        healthySession: healthySession(),
      };
    }

    await streamEnded;
    await eventChain;

    if (handlerFailure) {
      return { kind: "failed", failure: handlerFailure, healthySession: healthySession() };
    }
    if (options.signal.aborted) {
      return { kind: "done" };
    }
    if (streamFailure) {
      return { kind: "failed", failure: streamFailure, healthySession: healthySession() };
    }
    return { kind: "done" };
  } finally {
    attemptActive = false;
    clearHeartbeatWatchdog();
    options.signal.removeEventListener("abort", onAbort);
    if (transport) {
      transport.onmessage = undefined;
      transport.onerror = undefined;
      transport.onclose = undefined;
      await transport.close().catch(() => {});
    }
    spawned?.kill();
  }
}

export type McpStreamSpec = {
  name: LocalMcpEventName;
  arguments?: Record<string, unknown>;
  cursor?: string | null;
  heartbeatMs?: number;
};

export type OpenMcpEventStreamsOptions = {
  /** Existing transport (e.g. `InMemoryTransport` in tests) OR spawn a stdio MCP server via `command`. */
  transport?: Transport;
  command?: string;
  args?: string[];
  env?: Record<string, string | undefined>;
  streams: readonly McpStreamSpec[];
  signal: AbortSignal;
  onActive?: (info: {
    name: LocalMcpEventName;
    cursor: string | null;
    truncated: boolean;
    heartbeatMs?: number;
  }) => void;
  onEvent: (event: EventOccurrence) => Promise<void> | void;
  onError?: (error: {
    name: LocalMcpEventName;
    code: number;
    message: string;
    data?: Record<string, unknown>;
  }) => void;
};

/**
 * Connects to a single SEP-3415 stdio MCP server (such as `uplink-mcp`), opens 1..N concurrent
 * `events/stream` subscriptions multiplexed over the shared JSON-RPC transport (correlated by
 * `_meta["io.modelcontextprotocol/subscriptionId"]`), and dispatches all pushed events sequentially.
 */
export async function openMcpEventStreams(
  options: OpenMcpEventStreamsOptions,
): Promise<{ cursors: Partial<Record<LocalMcpEventName, string | null>> }> {
  const cursors: Partial<Record<LocalMcpEventName, string | null>> = {};
  for (const s of options.streams) {
    cursors[s.name] = s.cursor ?? null;
  }
  if (options.signal.aborted || options.streams.length === 0) {
    return { cursors };
  }

  const spawned =
    options.transport === undefined
      ? spawnStdioTransport(options.command ?? process.execPath, options.args ?? [], options.env)
      : undefined;
  const transport = options.transport ?? spawned!.transport;

  let nextId = 1;
  let eventChain = Promise.resolve();
  const pending = new Map<
    number,
    { resolve: (msg: Record<string, unknown>) => void; reject: (err: Error) => void }
  >();
  const activeStreams = new Map<
    number,
    { name: LocalMcpEventName; queuedEvents: number; closed: boolean }
  >();

  let settled = false;
  let finishAll!: () => void;
  let failAll!: (err: Error) => void;
  const allEnded = new Promise<void>((resolve, reject) => {
    finishAll = () => {
      if (settled) return;
      settled = true;
      resolve();
    };
    failAll = (err) => {
      if (settled) return;
      settled = true;
      reject(err);
    };
  });

  const cancelAllActive = () => {
    for (const [id, entry] of activeStreams.entries()) {
      if (entry.closed) continue;
      entry.closed = true;
      void transport
        .send({
          jsonrpc: "2.0",
          method: "notifications/cancelled",
          params: { requestId: id, reason: "client closed stream" },
        } as JSONRPCMessage)
        .catch(() => {});
    }
  };

  transport.onmessage = (raw: JSONRPCMessage) => {
    const msg = raw as Record<string, unknown>;
    if ("id" in msg && typeof msg.id === "number" && ("result" in msg || "error" in msg)) {
      const waiter = pending.get(msg.id);
      if (waiter) {
        pending.delete(msg.id);
        waiter.resolve(msg);
      }
      const streamEntry = activeStreams.get(msg.id);
      if (streamEntry) {
        streamEntry.closed = true;
        if (msg.error && !options.signal.aborted) {
          const e = msg.error as { code?: number; message?: string };
          cancelAllActive();
          failAll(
            new Error(
              `events/stream (${streamEntry.name}) error (${e.code ?? "unknown"}): ${e.message ?? "failed"}`,
            ),
          );
        } else if (Array.from(activeStreams.values()).every((s) => s.closed)) {
          finishAll();
        }
      }
      return;
    }

    if (typeof msg.method !== "string") return;
    const params = (msg.params ?? {}) as Record<string, unknown>;
    const meta = (params._meta ?? {}) as Record<string, unknown>;
    const subId = meta[SUBSCRIPTION_ID_META_KEY];
    if (typeof subId !== "number") return;
    const streamEntry = activeStreams.get(subId);
    if (!streamEntry) return;

    if (msg.method === "notifications/events/active") {
      const nextCursor =
        typeof params.cursor === "string" || params.cursor === null
          ? params.cursor
          : (cursors[streamEntry.name] ?? null);
      if (!options.signal.aborted && streamEntry.queuedEvents === 0) {
        cursors[streamEntry.name] = nextCursor;
      }
      options.onActive?.({
        name: streamEntry.name,
        cursor: nextCursor,
        truncated: Boolean(params.truncated),
        ...(typeof params.heartbeatMs === "number" ? { heartbeatMs: params.heartbeatMs } : {}),
      });
    } else if (msg.method === "notifications/events/heartbeat") {
      if (!options.signal.aborted && typeof params.cursor === "string" && streamEntry.queuedEvents === 0) {
        cursors[streamEntry.name] = params.cursor;
      }
    } else if (msg.method === "notifications/events/event") {
      const ev: EventOccurrence = {
        eventId: String(params.eventId ?? ""),
        name: (params.name as LocalMcpEventName | undefined) ?? streamEntry.name,
        timestamp: String(params.timestamp ?? new Date().toISOString()),
        data: (params.data ?? {}) as Record<string, unknown>,
        cursor: String(params.cursor ?? ""),
      };
      streamEntry.queuedEvents++;
      eventChain = eventChain
        .then(async () => {
          if (options.signal.aborted) return;
          await options.onEvent(ev);
          if (ev.cursor) cursors[streamEntry.name] = ev.cursor;
        })
        .catch((err) => {
          cancelAllActive();
          failAll(err instanceof Error ? err : new Error(String(err)));
        })
        .finally(() => {
          streamEntry.queuedEvents = Math.max(0, streamEntry.queuedEvents - 1);
        });
    } else if (msg.method === "notifications/events/error") {
      const err = (params.error ?? {}) as { code?: number; message?: string; data?: Record<string, unknown> };
      options.onError?.({
        name: streamEntry.name,
        code: err.code ?? -32603,
        message: err.message ?? "stream error",
        ...(err.data ? { data: err.data } : {}),
      });
    } else if (msg.method === "notifications/events/terminated") {
      const err = (params.error ?? {}) as { code?: number; message?: string };
      cancelAllActive();
      failAll(
        new Error(
          `Subscription (${streamEntry.name}) terminated (${err.code ?? -32024}): ${err.message ?? "Forbidden"}`,
        ),
      );
    }
  };

  transport.onerror = (err) => {
    if (!options.signal.aborted) failAll(err);
  };
  transport.onclose = () => {
    for (const waiter of pending.values()) waiter.reject(new Error("MCP transport closed"));
    pending.clear();
    finishAll();
  };

  const sendRequest = (method: string, params: Record<string, unknown> = {}) => {
    const id = nextId++;
    const response = new Promise<Record<string, unknown>>((resolve, reject) => {
      pending.set(id, { resolve, reject });
    });
    void transport
      .send({
        jsonrpc: "2.0",
        id,
        method,
        params: { ...params, _meta: MODERN_META },
      } as JSONRPCMessage)
      .catch((err) => {
        const waiter = pending.get(id);
        pending.delete(id);
        waiter?.reject(err instanceof Error ? err : new Error(String(err)));
      });
    return { id, response };
  };

  const abortedErr = new Error("Aborted");
  const onAbort = () => {
    for (const waiter of pending.values()) waiter.reject(abortedErr);
    pending.clear();
    cancelAllActive();
    finishAll();
  };
  options.signal.addEventListener("abort", onAbort, { once: true });

  try {
    await transport.start();
    if (options.signal.aborted) return { cursors };

    let disc: Record<string, unknown>;
    try {
      disc = await sendRequest("server/discover").response;
    } catch (err) {
      if (options.signal.aborted || err === abortedErr) return { cursors };
      throw err;
    }
    if (options.signal.aborted) return { cursors };
    if (disc.error) {
      const e = disc.error as { code?: number; message?: string };
      throw new Error(`server/discover failed (${e.code}): ${e.message}`);
    }
    const caps = ((disc.result as Record<string, unknown> | undefined)?.capabilities ?? {}) as {
      extensions?: Record<string, unknown>;
    };
    if (!caps.extensions || !(MCP_EVENTS_EXTENSION in caps.extensions)) {
      throw new Error(`MCP server did not advertise ${MCP_EVENTS_EXTENSION}`);
    }

    for (const spec of options.streams) {
      if (options.signal.aborted) break;
      const id = nextId++;
      activeStreams.set(id, { name: spec.name, queuedEvents: 0, closed: false });
      await transport.send({
        jsonrpc: "2.0",
        id,
        method: "events/stream",
        params: {
          name: spec.name,
          arguments: spec.arguments ?? {},
          cursor: spec.cursor ?? null,
          ...(spec.heartbeatMs !== undefined ? { heartbeatMs: spec.heartbeatMs } : {}),
          _meta: MODERN_META,
        },
      } as JSONRPCMessage);
    }

    await allEnded;
    await eventChain;
    return { cursors };
  } finally {
    options.signal.removeEventListener("abort", onAbort);
    await transport.close().catch(() => {});
    spawned?.kill();
  }
}

export type ExecWakeResult = {
  exitCode: number;
  stdout: string;
  stderr: string;
  durationMs: number;
};

/** Runs one `--exec` wake command with event metadata in env + event JSON on stdin. */
export async function runWakeExec(
  command: string,
  event: EventOccurrence,
  baseEnv: Record<string, string | undefined> = process.env,
): Promise<ExecWakeResult> {
  const started = Date.now();
  const payload = JSON.stringify(event);
  const env: Record<string, string | undefined> = {
    ...baseEnv,
    UPLINK_EVENT_JSON: payload,
    UPLINK_EVENT_NAME: event.name,
    UPLINK_EVENT_ID: event.eventId,
    UPLINK_EVENT_CURSOR: event.cursor,
    ...(typeof event.data.messageId === "string" ? { UPLINK_MESSAGE_ID: event.data.messageId } : {}),
    ...(typeof event.data.channelId === "string" ? { UPLINK_CHANNEL_ID: event.data.channelId } : {}),
    ...(typeof event.data.runId === "string" ? { UPLINK_RUN_ID: event.data.runId } : {}),
    ...(typeof event.data.pairId === "string" ? { UPLINK_PAIR_ID: event.data.pairId } : {}),
    ...(typeof event.data.taskId === "string" ? { UPLINK_TASK_ID: event.data.taskId } : {}),
  };

  return await new Promise<ExecWakeResult>((resolve, reject) => {
    const child = spawn(command, {
      shell: true,
      env,
      stdio: ["pipe", "pipe", "pipe"],
    });
    let stdout = "";
    let stderr = "";
    child.stdout.setEncoding("utf8");
    child.stderr.setEncoding("utf8");
    child.stdout.on("data", (d: string) => {
      stdout += d;
    });
    child.stderr.on("data", (d: string) => {
      stderr += d;
    });
    child.once("error", reject);
    child.once("close", (code) => {
      resolve({ exitCode: code ?? 1, stdout, stderr, durationMs: Date.now() - started });
    });
    // Tolerate fast-exiting commands that close stdin before reading the payload (EPIPE).
    child.stdin.on("error", () => {});
    child.stdin.end(`${payload}\n`);
  });
}
