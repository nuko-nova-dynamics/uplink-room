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

export type OpenMcpEventStreamOptions = {
  /** Existing transport (e.g. `InMemoryTransport` in tests) OR spawn a stdio MCP server via `command`. */
  transport?: Transport;
  command?: string;
  args?: string[];
  env?: Record<string, string | undefined>;
  name: LocalMcpEventName;
  arguments?: Record<string, unknown>;
  cursor?: string | null;
  heartbeatMs?: number;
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
  let closed = false;

  const transport: Transport = {
    async start() {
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
      child.once("error", (err) => transport.onerror?.(err));
      child.once("close", () => {
        if (!closed) {
          closed = true;
          transport.onclose?.();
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

/**
 * Connects to a SEP-3415 stdio MCP server (such as `uplink-mcp`), verifies
 * `capabilities.extensions["io.modelcontextprotocol/events"]`, opens `events/stream`,
 * and dispatches pushed `notifications/events/event` notifications sequentially until `signal` aborts.
 */
export async function openMcpEventStream(
  options: OpenMcpEventStreamOptions,
): Promise<{ cursor: string | null }> {
  let handledCursor: string | null = options.cursor ?? null;
  if (options.signal.aborted) {
    return { cursor: handledCursor };
  }

  const spawned =
    options.transport === undefined
      ? spawnStdioTransport(options.command ?? process.execPath, options.args ?? [], options.env)
      : undefined;
  const transport = options.transport ?? spawned!.transport;

  let nextId = 1;
  let queuedEvents = 0;
  let streamId: number | undefined;
  let eventChain = Promise.resolve();
  const pending = new Map<
    number,
    { resolve: (msg: Record<string, unknown>) => void; reject: (err: Error) => void }
  >();

  let finishStream!: () => void;
  let failStream!: (err: Error) => void;
  const streamEnded = new Promise<void>((resolve, reject) => {
    finishStream = resolve;
    failStream = reject;
  });

  transport.onmessage = (raw: JSONRPCMessage) => {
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
          failStream(new Error(`events/stream error (${e.code ?? "unknown"}): ${e.message ?? "failed"}`));
        } else {
          finishStream();
        }
      }
      return;
    }

    if (typeof msg.method !== "string") return;
    const params = (msg.params ?? {}) as Record<string, unknown>;
    const meta = (params._meta ?? {}) as Record<string, unknown>;
    if (streamId === undefined || meta[SUBSCRIPTION_ID_META_KEY] !== streamId) return;

    if (msg.method === "notifications/events/active") {
      if (
        !options.signal.aborted &&
        (typeof params.cursor === "string" || params.cursor === null) &&
        queuedEvents === 0
      ) {
        handledCursor = params.cursor;
      }
      options.onActive?.({
        cursor: typeof params.cursor === "string" || params.cursor === null ? params.cursor : handledCursor,
        truncated: Boolean(params.truncated),
        ...(typeof params.heartbeatMs === "number" ? { heartbeatMs: params.heartbeatMs } : {}),
      });
    } else if (msg.method === "notifications/events/heartbeat") {
      if (!options.signal.aborted && typeof params.cursor === "string" && queuedEvents === 0) {
        handledCursor = params.cursor;
      }
    } else if (msg.method === "notifications/events/event") {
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
          if (options.signal.aborted) return;
          await options.onEvent(ev);
          if (ev.cursor) handledCursor = ev.cursor;
        })
        .catch((err) => {
          failStream(err instanceof Error ? err : new Error(String(err)));
        })
        .finally(() => {
          queuedEvents = Math.max(0, queuedEvents - 1);
        });
    } else if (msg.method === "notifications/events/error") {
      const err = (params.error ?? {}) as { code?: number; message?: string; data?: Record<string, unknown> };
      options.onError?.({
        code: err.code ?? -32603,
        message: err.message ?? "stream error",
        ...(err.data ? { data: err.data } : {}),
      });
    } else if (msg.method === "notifications/events/terminated") {
      const err = (params.error ?? {}) as { code?: number; message?: string };
      failStream(new Error(`Subscription terminated (${err.code ?? -32024}): ${err.message ?? "Forbidden"}`));
    }
  };

  transport.onerror = (err) => {
    if (!options.signal.aborted) failStream(err);
  };
  transport.onclose = () => {
    for (const waiter of pending.values()) waiter.reject(new Error("MCP transport closed"));
    pending.clear();
    finishStream();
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
    if (streamId !== undefined) {
      void transport
        .send({
          jsonrpc: "2.0",
          method: "notifications/cancelled",
          params: { requestId: streamId, reason: "client closed stream" },
        } as JSONRPCMessage)
        .catch(() => {});
    }
    finishStream();
  };

  options.signal.addEventListener("abort", onAbort, { once: true });

  try {
    await transport.start();
    if (options.signal.aborted) return { cursor: handledCursor };

    let disc: Record<string, unknown>;
    try {
      disc = await sendRequest("server/discover").response;
    } catch (err) {
      if (options.signal.aborted || err === abortedErr) return { cursor: handledCursor };
      throw err;
    }
    if (options.signal.aborted) return { cursor: handledCursor };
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

    const id = nextId++;
    streamId = id;
    await transport.send({
      jsonrpc: "2.0",
      id,
      method: "events/stream",
      params: {
        name: options.name,
        arguments: options.arguments ?? {},
        cursor: options.cursor ?? null,
        ...(options.heartbeatMs !== undefined ? { heartbeatMs: options.heartbeatMs } : {}),
        _meta: MODERN_META,
      },
    } as JSONRPCMessage);

    await streamEnded;
    await eventChain;
    return { cursor: handledCursor };
  } finally {
    options.signal.removeEventListener("abort", onAbort);
    await transport.close().catch(() => {});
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
