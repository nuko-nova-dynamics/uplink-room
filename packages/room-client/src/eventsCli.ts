/**
 * CLI subcommands (`uplink events discover|list|poll|subscribe|unsubscribe`) for interacting with
 * any remote SEP-3415 (`io.modelcontextprotocol/events`) Streamable HTTP MCP server,
 * including Uplink Room's `/mcp` endpoint.
 */
import { spawn } from "node:child_process";
import type { Command } from "commander";
import { requireSecureUrl } from "./client.ts";
import { CliError, readSavedConfig } from "./config.ts";
import { parseDurationMs } from "./mcpEvents.ts";
import {
  buildRemoteEventsScope,
  loadRemoteEventsState,
  normalizeSeenEventIds,
  RemoteEventsStateStore,
  type RemoteEventsPersistedState,
} from "./eventsState.ts";
import {
  McpRemoteEventsClient,
  shouldAdvanceEventCursor,
  subscribeRemoteMcpWebhook,
  type RemoteMcpWebhookSubscription,
} from "./mcpRemoteEvents.ts";
import {
  McpWebhookReplayGuard,
  startMcpWebhookReceiver,
  type McpWebhookReceiverHandle,
  type WebhookEventOccurrence,
  type WebhookTerminatedError,
} from "./mcpWebhookReceiver.ts";

export type EventsCliContext = {
  env: Record<string, string | undefined>;
  fetch?: typeof fetch;
  out: (text: string) => void;
  /** Writes to stdout and resolves only once the underlying stream accepts the chunk (or rejects on EPIPE). */
  writeOut?: (text: string) => Promise<void>;
  err: (text: string) => void;
  json: () => boolean;
  makeStopSignal: () => { signal: AbortSignal; cleanup: () => void };
};

type ExecEventResult = {
  exitCode: number;
  stdout: string;
  stderr: string;
  durationMs: number;
  cancelled?: boolean;
};

/**
 * Maximum UTF-8 bytes copied into `UPLINK_EVENT_JSON`. Larger payloads (up to the 256 KiB
 * webhook receiver cap) are delivered solely on stdin so `spawn` never fails with `E2BIG`
 * on Linux (128 KiB single-env-var limit) or Windows (32 KiB total environment block).
 */
const MAX_ENV_EVENT_JSON_BYTES = 32 * 1024;
const POSIX_SIGKILL_GRACE_MS = 200;

function isProcessGroupAlive(pid: number): boolean {
  try {
    process.kill(-pid, 0);
    return true;
  } catch (error) {
    const code = (error as NodeJS.ErrnoException | undefined)?.code;
    return code === "EPERM";
  }
}

function killPosixProcessGroup(pid: number | undefined, signal: NodeJS.Signals): void {
  if (!pid) return;
  try {
    process.kill(-pid, signal);
  } catch {
    try {
      process.kill(pid, signal);
    } catch {
      // Already exited.
    }
  }
}

async function waitForPosixGroupTermination(pid: number, deadlineMs: number): Promise<void> {
  while (isProcessGroupAlive(pid)) {
    const remaining = deadlineMs - Date.now();
    if (remaining <= 0) {
      killPosixProcessGroup(pid, "SIGKILL");
      const reapDeadline = Date.now() + POSIX_SIGKILL_GRACE_MS;
      while (isProcessGroupAlive(pid) && Date.now() < reapDeadline) {
        await new Promise((r) => setTimeout(r, 10));
      }
      return;
    }
    await new Promise((r) => setTimeout(r, Math.min(20, remaining)));
  }
}

async function runRemoteEventExec(
  command: string,
  event: WebhookEventOccurrence,
  meta: { source: "webhook" | "gap_poll"; subscriptionId?: string },
  baseEnv: Record<string, string | undefined>,
  signal?: AbortSignal,
): Promise<ExecEventResult> {
  const started = Date.now();
  if (signal?.aborted) {
    return { exitCode: 130, stdout: "", stderr: "", durationMs: 0, cancelled: true };
  }
  const payload = JSON.stringify(event);
  const payloadBytes = Buffer.byteLength(payload, "utf8");
  const env: Record<string, string | undefined> = {
    ...baseEnv,
    UPLINK_EVENT_BYTES: String(payloadBytes),
    UPLINK_EVENT_ID: event.eventId,
    UPLINK_EVENT_NAME: event.name,
    UPLINK_EVENT_SOURCE: meta.source,
    ...(typeof event.cursor === "string" ? { UPLINK_EVENT_CURSOR: event.cursor } : {}),
    ...(meta.subscriptionId ? { UPLINK_SUBSCRIPTION_ID: meta.subscriptionId } : {}),
  };
  if (payloadBytes <= MAX_ENV_EVENT_JSON_BYTES) {
    env.UPLINK_EVENT_JSON = payload;
    delete env.UPLINK_EVENT_JSON_OMITTED;
  } else {
    delete env.UPLINK_EVENT_JSON;
    env.UPLINK_EVENT_JSON_OMITTED = "1";
  }

  return await new Promise<ExecEventResult>((resolve, reject) => {
    const useProcessGroup = process.platform !== "win32";
    const child = spawn(command, {
      shell: true,
      detached: useProcessGroup,
      env,
      stdio: ["pipe", "pipe", "pipe"],
    });
    let stdout = "";
    let stderr = "";
    let settled = false;
    let cancelled = false;
    let abortDeadlineMs = 0;
    let forceKillTimer: ReturnType<typeof setTimeout> | undefined;

    const clearForceKill = () => {
      if (forceKillTimer !== undefined) {
        clearTimeout(forceKillTimer);
        forceKillTimer = undefined;
      }
    };

    const cleanupListeners = () => {
      signal?.removeEventListener("abort", onAbort);
    };

    const onAbort = () => {
      if (cancelled) return;
      cancelled = true;
      abortDeadlineMs = Date.now() + POSIX_SIGKILL_GRACE_MS;
      if (process.platform === "win32") {
        // Terminate the full Windows process tree via taskkill WITHOUT killing cmd.exe first,
        // otherwise cmd.exe disappears before taskkill starts and orphans grandchild processes.
        if (child.pid) {
          const killer = spawn("taskkill", ["/pid", String(child.pid), "/t", "/f"], { stdio: "ignore" });
          const fallbackKill = () => {
            if (child.exitCode === null) {
              try {
                child.kill();
              } catch {
                // Ignore.
              }
            }
          };
          killer.once("error", fallbackKill);
          killer.once("exit", (exitCode) => {
            if (exitCode) fallbackKill();
          });
        } else {
          try {
            child.kill();
          } catch {
            // Ignore.
          }
        }
        return;
      }
      killPosixProcessGroup(child.pid, "SIGTERM");
      forceKillTimer = setTimeout(() => {
        forceKillTimer = undefined;
        if (child.pid && isProcessGroupAlive(child.pid)) {
          killPosixProcessGroup(child.pid, "SIGKILL");
        }
      }, POSIX_SIGKILL_GRACE_MS);
    };

    if (signal) {
      if (signal.aborted) onAbort();
      else signal.addEventListener("abort", onAbort, { once: true });
    }

    child.stdout.setEncoding("utf8");
    child.stderr.setEncoding("utf8");
    child.stdout.on("data", (d: string) => {
      stdout += d;
    });
    child.stderr.on("data", (d: string) => {
      stderr += d;
    });
    child.once("error", (error) => {
      if (settled) return;
      settled = true;
      clearForceKill();
      cleanupListeners();
      reject(error);
    });
    child.once("close", (code) => {
      if (settled) return;
      settled = true;
      clearForceKill();
      cleanupListeners();
      const finish = () => {
        resolve({
          exitCode: cancelled ? 130 : (code ?? 1),
          stdout,
          stderr,
          durationMs: Date.now() - started,
          ...(cancelled ? { cancelled: true } : {}),
        });
      };
      // If a POSIX SIGTERM-ignoring grandchild with redirected stdio survived shell exit,
      // await the SIGKILL escalation deadline before resolving so teardown never orphans it.
      if (cancelled && useProcessGroup && child.pid && isProcessGroupAlive(child.pid)) {
        void waitForPosixGroupTermination(child.pid, abortDeadlineMs).finally(finish);
        return;
      }
      finish();
    });
    child.stdin.on("error", () => {});
    child.stdin.end(`${payload}\n`);
  });
}

function parseJsonObjectArg(raw: string | undefined, flag: string): Record<string, unknown> | undefined {
  if (raw === undefined) return undefined;
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    throw new CliError("usage", `${flag} must be a JSON object.`);
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    throw new CliError("usage", `${flag} must be a JSON object.`);
  }
  return parsed as Record<string, unknown>;
}

function parsePositiveDuration(raw: string | undefined, flag: string): number | undefined {
  if (raw === undefined) return undefined;
  const ms = parseDurationMs(raw);
  if (ms === null || ms <= 0) {
    throw new CliError("usage", `${flag} must be a positive duration like "30s", "5m", or "1h".`);
  }
  return ms;
}

function parsePositiveInt(raw: string | undefined, flag: string): number | undefined {
  if (raw === undefined) return undefined;
  const n = Number(raw);
  if (!Number.isInteger(n) || n < 1) {
    throw new CliError("usage", `${flag} must be a positive integer.`);
  }
  return n;
}

function parseHttpUrl(raw: string, flag: string): string {
  let parsed: URL;
  try {
    parsed = new URL(raw);
  } catch {
    throw new CliError("usage", `${flag} must be a valid HTTP(S) URL, got "${raw}".`);
  }
  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
    throw new CliError("usage", `${flag} must start with http:// or https://.`);
  }
  return raw;
}

function collectOptionValue(value: string, previous: string[] = []): string[] {
  return [...previous, value];
}

function parsePerEventArgs(
  rawArgs: string | undefined,
  rawPerEvent: string[] | undefined,
  eventNames: readonly string[],
): Map<string, Record<string, unknown>> {
  const result = new Map<string, Record<string, unknown>>();
  if (rawArgs !== undefined && rawPerEvent && rawPerEvent.length > 0) {
    throw new CliError("usage", "Pass either --args or --arg, not both.");
  }
  if (rawArgs !== undefined) {
    if (eventNames.length > 1) {
      throw new CliError(
        "usage",
        "Use repeatable --arg <eventName>=<json> instead of --args when subscribing to multiple events.",
      );
    }
    const parsed = parseJsonObjectArg(rawArgs, "--args");
    if (parsed) result.set(eventNames[0]!, parsed);
    return result;
  }
  if (!rawPerEvent || rawPerEvent.length === 0) return result;
  const eventSet = new Set(eventNames);
  for (const entry of rawPerEvent) {
    const eq = entry.indexOf("=");
    if (eq <= 0) {
      throw new CliError("usage", `--arg must use <eventName>=<json> format (got "${entry}").`);
    }
    const name = entry.slice(0, eq).trim();
    const rawJson = entry.slice(eq + 1);
    if (!eventSet.has(name)) {
      throw new CliError(
        "usage",
        `--arg targets "${name}", which is not in the subscribed events (${eventNames.join(", ")}).`,
      );
    }
    if (result.has(name)) {
      throw new CliError("usage", `Duplicate --arg entry for event "${name}".`);
    }
    const parsed = parseJsonObjectArg(rawJson, `--arg ${name}`);
    if (parsed) result.set(name, parsed);
  }
  return result;
}

function parsePerEventCursors(
  rawCursors: string[] | undefined,
  eventNames: readonly string[],
): Map<string, string> {
  const result = new Map<string, string>();
  if (!rawCursors || rawCursors.length === 0) return result;
  if (eventNames.length === 1) {
    if (rawCursors.length > 1) {
      throw new CliError("usage", "Pass at most one --cursor when subscribing to a single event.");
    }
    const raw = rawCursors[0]!;
    const only = eventNames[0]!;
    const prefix = `${only}=`;
    result.set(only, raw.startsWith(prefix) ? raw.slice(prefix.length) : raw);
    return result;
  }
  const eventSet = new Set(eventNames);
  for (const entry of rawCursors) {
    const eq = entry.indexOf("=");
    if (eq <= 0) {
      throw new CliError(
        "usage",
        `With multiple events, prefix each --cursor with <eventName>=<cursor> (got "${entry}").`,
      );
    }
    const name = entry.slice(0, eq).trim();
    const cursor = entry.slice(eq + 1);
    if (!eventSet.has(name)) {
      throw new CliError(
        "usage",
        `--cursor targets "${name}", which is not in the subscribed events (${eventNames.join(", ")}).`,
      );
    }
    if (!cursor) {
      throw new CliError("usage", `--cursor for "${name}" must be non-empty.`);
    }
    if (result.has(name)) {
      throw new CliError("usage", `Duplicate --cursor for event "${name}".`);
    }
    result.set(name, cursor);
  }
  return result;
}

function parsePort(raw: string | undefined): number {
  if (raw === undefined) return 0;
  const n = Number(raw);
  if (!Number.isInteger(n) || n < 0 || n > 65535) {
    throw new CliError("usage", "--port must be an integer between 0 and 65535.");
  }
  return n;
}

async function resolveRemoteMcpClient(
  ctx: EventsCliContext,
  options: { url?: string; token?: string },
): Promise<{ client: McpRemoteEventsClient; url: string }> {
  let rawUrl = options.url ?? ctx.env.UPLINK_MCP_URL;
  if (!rawUrl) {
    const base = ctx.env.UPLINK_URL ?? (await readSavedConfig(ctx.env)).url;
    if (base) {
      rawUrl = `${base.replace(/\/+$/, "")}/mcp`;
    }
  }
  if (!rawUrl) {
    throw new CliError(
      "usage",
      "Pass --url <mcpUrl> (e.g. https://<deployment>.convex.site/mcp), set UPLINK_MCP_URL, or sign in with `uplink login`.",
    );
  }
  let parsed: URL;
  try {
    parsed = new URL(rawUrl);
  } catch {
    throw new CliError("usage", `--url must be a valid HTTP(S) URL, got "${rawUrl}".`);
  }
  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
    throw new CliError("usage", "--url must start with http:// or https://.");
  }
  requireSecureUrl(rawUrl);

  // Never automatically forward a saved Room API agent key to an arbitrary --url;
  // callers explicitly supply --token or UPLINK_MCP_TOKEN for remote /mcp OAuth/bearer auth.
  const token = options.token ?? ctx.env.UPLINK_MCP_TOKEN;
  const client = new McpRemoteEventsClient({
    url: rawUrl,
    ...(token ? { token } : {}),
    ...(ctx.fetch ? { fetch: ctx.fetch } : {}),
  });
  return { client, url: rawUrl };
}

function formatRemoteEventLine(ev: WebhookEventOccurrence, source?: "webhook" | "gap_poll"): string {
  const cursorPart = typeof ev.cursor === "string" && ev.cursor ? ` [${ev.cursor}]` : "";
  const sourcePart = source === "gap_poll" ? " (gap)" : "";
  const summary =
    typeof ev.data.preview === "string"
      ? ev.data.preview
      : typeof ev.data.body === "string"
        ? ev.data.body
        : typeof ev.data.title === "string"
          ? ev.data.title
          : typeof ev.data.state === "string"
            ? ev.data.state
            : JSON.stringify(ev.data);
  return `${ev.timestamp}${cursorPart} ${ev.name}${sourcePart} (${ev.eventId}): ${summary.replace(/\s+/g, " ").trim()}`;
}

export function addEventsCommands(program: Command, ctx: EventsCliContext): void {
  const events = program
    .command("events")
    .description(
      "Discover, list, poll, and subscribe to remote SEP-3415 (io.modelcontextprotocol/events) MCP servers over Streamable HTTP and Standard Webhooks",
    );

  events
    .command("discover")
    .description("Run SEP-3415 server/discover against a remote /mcp endpoint and report event capabilities")
    .option("--url <mcpUrl>", "remote MCP endpoint URL (defaults to UPLINK_MCP_URL or <UPLINK_URL>/mcp)")
    .option("--token <token>", "Bearer token for the remote MCP endpoint (defaults to UPLINK_MCP_TOKEN)")
    .action(async (options: { url?: string; token?: string }) => {
      const { client, url } = await resolveRemoteMcpClient(ctx, options);
      const disc = await client.discover();
      if (ctx.json()) {
        ctx.out(`${JSON.stringify({ url, ...disc })}\n`);
        return;
      }
      const name = disc.serverInfo
        ? `${disc.serverInfo.name ?? url}${disc.serverInfo.version ? ` ${disc.serverInfo.version}` : ""}`
        : url;
      const ext = disc.eventsExtension;
      const modes = Array.isArray(ext?.delivery) ? (ext.delivery as unknown[]).map(String).join(", ") : "none";
      ctx.out(
        `${name} (protocol ${disc.protocolVersion ?? "unknown"})\n` +
          `MCP Events (${disc.eventsSupported ? "supported" : "not advertised"}): delivery=${modes}\n`,
      );
    });

  events
    .command("list")
    .description("Run SEP-3415 events/list against a remote /mcp endpoint (supports --cursor and --all pagination)")
    .option("--url <mcpUrl>", "remote MCP endpoint URL (defaults to UPLINK_MCP_URL or <UPLINK_URL>/mcp)")
    .option("--token <token>", "Bearer token for the remote MCP endpoint (defaults to UPLINK_MCP_TOKEN)")
    .option("--cursor <cursor>", "continuation cursor from an earlier events/list page")
    .option("--all", "follow nextCursor until all event catalog pages are retrieved")
    .action(async (options: { url?: string; token?: string; cursor?: string; all?: boolean }) => {
      const { client } = await resolveRemoteMcpClient(ctx, options);
      let res = await client.listEvents(
        options.cursor !== undefined ? { cursor: options.cursor } : {},
      );
      if (options.all && res.nextCursor) {
        const allEvents = [...res.events];
        const seenCursors = new Set<string>();
        if (options.cursor !== undefined) seenCursors.add(options.cursor);
        let next: string | undefined = res.nextCursor;
        while (next && !seenCursors.has(next)) {
          seenCursors.add(next);
          const page = await client.listEvents({ cursor: next });
          allEvents.push(...page.events);
          next = page.nextCursor;
        }
        res = { events: allEvents };
      }
      if (ctx.json()) {
        ctx.out(`${JSON.stringify(res)}\n`);
        return;
      }
      if (res.events.length === 0) {
        ctx.out("(no events advertised)\n");
        if (res.nextCursor) {
          ctx.out(`(more events available; pass --cursor ${res.nextCursor} or --all)\n`);
        }
        return;
      }
      const nameWidth = Math.max(...res.events.map((e) => e.name.length));
      const deliveryWidth = Math.max(...res.events.map((e) => (e.delivery?.join(",") ?? "").length));
      for (const ev of res.events) {
        const delivery = ev.delivery?.join(",") ?? "";
        const desc = ev.description ? `  ${ev.description}` : "";
        ctx.out(`${ev.name.padEnd(nameWidth)}  ${delivery.padEnd(deliveryWidth)}${desc}\n`);
      }
      if (res.nextCursor) {
        ctx.out(`(more events available; pass --cursor ${res.nextCursor} or --all)\n`);
      }
    });

  events
    .command("poll <eventName>")
    .description("Run SEP-3415 events/poll against a remote /mcp endpoint (or drain all pages with --all)")
    .option("--url <mcpUrl>", "remote MCP endpoint URL (defaults to UPLINK_MCP_URL or <UPLINK_URL>/mcp)")
    .option("--token <token>", "Bearer token for the remote MCP endpoint (defaults to UPLINK_MCP_TOKEN)")
    .option("--args <json>", "event arguments as a JSON object")
    .option("--cursor <cursor>", "resume cursor from a previous poll (overrides saved cursor when combined with --state-file)")
    .option(
      "--state-file <path>",
      "JSON file for persisting cursor and deduplication state across polls (and sharing with events subscribe)",
    )
    .option("--max-age <duration>", "replay lookback window when starting without a cursor (e.g. 5m, 1h)")
    .option("--max-events <n>", "maximum events per poll page")
    .option("--all", "drain paginated pages while hasMore is true")
    .option("--max-pages <n>", "with --all, cap the number of poll pages fetched (default 50)")
    .action(
      async (
        eventName: string,
        options: {
          url?: string;
          token?: string;
          args?: string;
          cursor?: string;
          stateFile?: string;
          maxAge?: string;
          maxEvents?: string;
          all?: boolean;
          maxPages?: string;
        },
      ) => {
        const args = parseJsonObjectArg(options.args, "--args");
        const maxAgeMs = parsePositiveDuration(options.maxAge, "--max-age");
        const maxEvents = parsePositiveInt(options.maxEvents, "--max-events");
        const maxPages = parsePositiveInt(options.maxPages, "--max-pages");
        if (options.maxPages !== undefined && !options.all) {
          throw new CliError("usage", "--max-pages requires --all.");
        }
        const stateFile = options.stateFile !== undefined ? options.stateFile.trim() : undefined;
        if (options.stateFile !== undefined && !stateFile) {
          throw new CliError("usage", "--state-file must be a non-empty file path.");
        }
        const { client, url } = await resolveRemoteMcpClient(ctx, options);

        let savedState: RemoteEventsPersistedState | undefined;
        let stateStore: RemoteEventsStateStore | undefined;
        if (stateFile) {
          const scope = buildRemoteEventsScope(url, eventName, args);
          try {
            savedState = await loadRemoteEventsState(stateFile, scope);
          } catch (err) {
            throw new CliError("usage", err instanceof Error ? err.message : String(err));
          }
          stateStore = new RemoteEventsStateStore(stateFile, scope);
        }

        const explicitCursor = options.cursor !== undefined;
        const startCursor = explicitCursor ? options.cursor! : (savedState?.cursor ?? null);
        const reuseSavedSeen = Boolean(
          savedState && (!explicitCursor || options.cursor === savedState.cursor),
        );

        const rawRes = options.all
          ? await client.pollAll({
              name: eventName,
              ...(args ? { arguments: args } : {}),
              cursor: startCursor,
              ...(maxAgeMs !== undefined ? { maxAgeMs } : {}),
              ...(maxEvents !== undefined ? { maxEvents } : {}),
              ...(maxPages !== undefined ? { maxPages } : {}),
            })
          : await client.poll({
              name: eventName,
              ...(args ? { arguments: args } : {}),
              cursor: startCursor,
              ...(maxAgeMs !== undefined ? { maxAgeMs } : {}),
              ...(maxEvents !== undefined ? { maxEvents } : {}),
            });

        const savedSeenSet = reuseSavedSeen ? new Set(savedState!.seenEventIds) : undefined;
        const events = savedSeenSet
          ? rawRes.events.filter((ev) => !savedSeenSet.has(ev.eventId))
          : rawRes.events;
        const res = { ...rawRes, events };

        const output = ctx.json()
          ? `${JSON.stringify(res)}\n`
          : `${res.events.map((ev) => `${formatRemoteEventLine(ev)}\n`).join("")}` +
            `(${res.events.length} event${res.events.length === 1 ? "" : "s"}; cursor ${res.cursor ?? "null"}; hasMore=${res.hasMore}; truncated=${res.truncated})\n`;

        // Deliver and flush poll output BEFORE advancing persisted resume state so a broken pipe
        // (EPIPE) or early exit never skips undelivered events on the next invocation.
        if (ctx.writeOut) {
          await ctx.writeOut(output);
        } else {
          ctx.out(output);
        }

        if (stateStore) {
          let persistedCursor = startCursor;
          if (rawRes.cursor !== null) {
            if (explicitCursor && rawRes.cursor !== savedState?.cursor) {
              persistedCursor = rawRes.cursor;
            } else if (shouldAdvanceEventCursor(persistedCursor, rawRes.cursor, true)) {
              persistedCursor = rawRes.cursor;
            }
          }
          const nextSeen = normalizeSeenEventIds([
            ...(reuseSavedSeen ? savedState!.seenEventIds : []),
            ...rawRes.events.map((ev) => ev.eventId),
          ]);
          const preservedReplay = savedState?.replay ?? { recent: [] };
          await stateStore.save(() => ({
            cursor: persistedCursor,
            seenEventIds: nextSeen,
            replay: preservedReplay,
          }));
        }
      },
    );

  events
    .command("subscribe <eventNames...>")
    .description(
      "Start a local SEP-3415 Standard Webhooks receiver (sharing one HTTP server across 1..N event names), subscribe to a remote /mcp endpoint with live HMAC challenge, auto-renew/rotate secrets, auto-recover gaps via events/poll, and cleanly unsubscribe on exit",
    )
    .option("--url <mcpUrl>", "remote MCP endpoint URL (defaults to UPLINK_MCP_URL or <UPLINK_URL>/mcp)")
    .option("--token <token>", "Bearer token for the remote MCP endpoint (defaults to UPLINK_MCP_TOKEN)")
    .option("--args <json>", "event arguments as a JSON object (single event)")
    .option(
      "--arg <eventName=json>",
      "per-event JSON arguments object (repeatable, e.g. --arg room.message.addressed='{\"channelId\":\"c1\"}')",
      collectOptionValue,
    )
    .option(
      "--cursor <cursor>",
      "initial cursor to resume from (for multiple events, repeatable <eventName>=<cursor>)",
      collectOptionValue,
    )
    .option(
      "--state-file <path>",
      "JSON file for persisting cursor, seen eventIds, and Standard Webhooks replay protection across restarts (single event)",
    )
    .option("--ttl <duration>", "requested subscription TTL (e.g. 1h, 30m)")
    .option("--max-age <duration>", "replay lookback window (e.g. 5m)")
    .option("--host <host>", "local HTTP bind host (default 127.0.0.1)", "127.0.0.1")
    .option("--port <port>", "local HTTP bind port (default 0 for ephemeral)")
    .option("--path <path>", "custom webhook callback path (or path prefix when subscribing to multiple events; must start with /)")
    .option("--public-url <baseUrl>", "externally reachable base URL (for tunnels or reverse proxies)")
    .option("--well-known", "serve GET /.well-known/mcp-webhook-receiver.json")
    .option("--no-poll-on-gap", "do not automatically run events/poll on signed gap envelopes")
    .option("--no-rotate-secret", "keep the same Standard Webhooks signing secret across renewals")
    .option(
      "--exec <command>",
      "shell command to run sequentially per event (full JSON on stdin; UPLINK_EVENT_JSON env set for payloads <= 32 KiB)",
    )
    .option("--fail-on-exec-error", "return HTTP 503 to trigger remote retry when --exec exits non-zero")
    .option("--once", "exit cleanly after handling one event")
    .option("--max-events <n>", "exit cleanly after handling this many events")
    .action(
      async (
        rawEventNames: string[],
        options: {
          url?: string;
          token?: string;
          args?: string;
          arg?: string[];
          cursor?: string[];
          stateFile?: string;
          ttl?: string;
          maxAge?: string;
          host: string;
          port?: string;
          path?: string;
          publicUrl?: string;
          wellKnown?: boolean;
          pollOnGap: boolean;
          rotateSecret: boolean;
          exec?: string;
          failOnExecError?: boolean;
          once?: boolean;
          maxEvents?: string;
        },
      ) => {
        const eventNames: string[] = [];
        for (const raw of rawEventNames) {
          const trimmed = raw.trim();
          if (!trimmed) {
            throw new CliError("usage", "Event names in events subscribe must be non-empty.");
          }
          if (eventNames.includes(trimmed)) {
            throw new CliError("usage", `Duplicate event name "${trimmed}" in events subscribe.`);
          }
          eventNames.push(trimmed);
        }
        if (eventNames.length === 0) {
          throw new CliError("usage", "Specify at least one event name to subscribe to.");
        }

        const isMulti = eventNames.length > 1;
        const argsByEvent = parsePerEventArgs(options.args, options.arg, eventNames);
        const cursorsByEvent = parsePerEventCursors(options.cursor, eventNames);
        const ttlMs = parsePositiveDuration(options.ttl, "--ttl");
        const maxAgeMs = parsePositiveDuration(options.maxAge, "--max-age");
        const port = parsePort(options.port);
        if (options.path !== undefined && !options.path.startsWith("/")) {
          throw new CliError("usage", "--path must start with '/'.");
        }
        if (options.publicUrl !== undefined) {
          parseHttpUrl(options.publicUrl, "--public-url");
        }
        if (options.failOnExecError && !options.exec) {
          throw new CliError("usage", "--fail-on-exec-error requires --exec.");
        }
        const maxEvents =
          options.maxEvents !== undefined
            ? parsePositiveInt(options.maxEvents, "--max-events")!
            : options.once
              ? 1
              : Number.POSITIVE_INFINITY;
        const stateFile = options.stateFile !== undefined ? options.stateFile.trim() : undefined;
        if (options.stateFile !== undefined && !stateFile) {
          throw new CliError("usage", "--state-file must be a non-empty file path.");
        }
        if (isMulti && stateFile) {
          throw new CliError(
            "usage",
            "--state-file currently supports a single event in events subscribe; pass repeatable --cursor <eventName>=<cursor> when subscribing to multiple events.",
          );
        }

        const { client, url } = await resolveRemoteMcpClient(ctx, options);

        const singleEventName = eventNames[0]!;
        const singleArgs = argsByEvent.get(singleEventName);
        const singleCursor = cursorsByEvent.get(singleEventName);

        let savedState: RemoteEventsPersistedState | undefined;
        let stateStore: RemoteEventsStateStore | undefined;
        if (stateFile) {
          const scope = buildRemoteEventsScope(url, singleEventName, singleArgs);
          try {
            savedState = await loadRemoteEventsState(stateFile, scope);
          } catch (err) {
            throw new CliError("usage", err instanceof Error ? err.message : String(err));
          }
          stateStore = new RemoteEventsStateStore(stateFile, scope);
        }

        const explicitCursor = singleCursor !== undefined;
        const startCursor = explicitCursor ? singleCursor : (savedState?.cursor ?? null);
        const reuseSavedSeen = Boolean(
          savedState && (!explicitCursor || singleCursor === savedState.cursor),
        );
        const replay = savedState ? new McpWebhookReplayGuard(savedState.replay) : undefined;

        const { signal: outerSignal, cleanup } = ctx.makeStopSignal();
        const stopAc = new AbortController();
        const onOuterAbort = () => stopAc.abort();
        if (outerSignal.aborted) stopAc.abort();
        else outerSignal.addEventListener("abort", onOuterAbort, { once: true });

        let doneResolve!: () => void;
        const donePromise = new Promise<void>((resolve) => {
          doneResolve = resolve;
        });
        let stopping = false;
        let handled = 0;
        let terminationError: { name?: string; error?: WebhookTerminatedError; subscriptionId?: string } | undefined;
        let execChain = Promise.resolve();

        const triggerStop = () => {
          if (stopping) return;
          stopping = true;
          doneResolve();
        };

        const onStopAbort = () => triggerStop();
        if (stopAc.signal.aborted) triggerStop();
        else stopAc.signal.addEventListener("abort", onStopAbort, { once: true });

        const writeStdout = async (text: string): Promise<void> => {
          if (ctx.writeOut) {
            await ctx.writeOut(text);
          } else {
            ctx.out(text);
          }
        };

        const handleIncomingEvent = async (
          ev: WebhookEventOccurrence,
          meta: { source: "webhook" | "gap_poll"; subscriptionId?: string },
        ) => {
          const run = execChain.then(async () => {
            if (stopping || handled >= maxEvents || stopAc.signal.aborted) {
              throw new Error("Subscription is stopping; refusing late delivery so it is not falsely acknowledged.");
            }
            if (ctx.json()) {
              await writeStdout(
                `${JSON.stringify({
                  type: "event",
                  at: new Date().toISOString(),
                  source: meta.source,
                  ...(meta.subscriptionId ? { subscriptionId: meta.subscriptionId } : {}),
                  event: ev,
                })}\n`,
              );
            } else {
              await writeStdout(`${formatRemoteEventLine(ev, meta.source)}\n`);
            }
            if (options.exec) {
              const res = await runRemoteEventExec(options.exec, ev, meta, ctx.env, stopAc.signal);
              if (ctx.json()) {
                await writeStdout(
                  `${JSON.stringify({
                    type: "handled",
                    at: new Date().toISOString(),
                    source: meta.source,
                    event: ev,
                    exitCode: res.exitCode,
                    durationMs: res.durationMs,
                    stdout: res.stdout,
                    stderr: res.stderr,
                    ...(res.cancelled ? { cancelled: true } : {}),
                  })}\n`,
                );
              } else {
                if (res.stdout) await writeStdout(res.stdout);
                if (res.stderr) ctx.err(res.stderr);
              }
              if (res.cancelled) {
                throw new Error("Handler cancelled during shutdown.");
              }
              if (options.failOnExecError && res.exitCode !== 0) {
                throw new Error(`--exec exited with code ${res.exitCode}`);
              }
            }
            handled++;
            if (handled >= maxEvents) {
              triggerStop();
            }
          });
          execChain = run.catch(() => {});
          await run;
        };

        const subs: RemoteMcpWebhookSubscription[] = [];
        let sharedReceiver: McpWebhookReceiverHandle | undefined;
        let lastPersistError: Error | undefined;
        try {
          if (stopAc.signal.aborted) return;
          if (!isMulti) {
            const sub = await subscribeRemoteMcpWebhook(client, {
              name: singleEventName,
              ...(singleArgs ? { arguments: singleArgs } : {}),
              ...(startCursor !== null ? { cursor: startCursor } : {}),
              ...(ttlMs !== undefined ? { ttlMs } : {}),
              ...(maxAgeMs !== undefined ? { maxAgeMs } : {}),
              host: options.host,
              port,
              ...(options.path ? { path: options.path } : {}),
              ...(options.publicUrl ? { publicBaseUrl: options.publicUrl } : {}),
              ...(options.wellKnown ? { wellKnown: true } : {}),
              ...(replay ? { replay } : {}),
              ...(reuseSavedSeen ? { initialSeenEventIds: savedState!.seenEventIds } : {}),
              ...(stateStore
                ? {
                    onStatePersist: async (getState) => {
                      try {
                        await stateStore.save(getState);
                        lastPersistError = undefined;
                      } catch (err) {
                        lastPersistError = err instanceof Error ? err : new Error(String(err));
                        throw err;
                      }
                    },
                  }
                : {}),
              pollOnGap: options.pollOnGap,
              rotateSecretOnRenew: options.rotateSecret,
              onEvent: handleIncomingEvent,
              onGap: (info) => {
                if (ctx.json()) {
                  ctx.out(`${JSON.stringify({ type: "gap", at: new Date().toISOString(), ...info })}\n`);
                } else {
                  ctx.err(
                    `events subscribe: gap from cursor ${info.cursor ?? "null"} (recovered ${info.recovered}, truncated=${info.truncated})\n`,
                  );
                }
              },
              onRenewed: (info) => {
                if (ctx.json()) {
                  ctx.out(`${JSON.stringify({ type: "renewed", at: new Date().toISOString(), ...info })}\n`);
                }
              },
              onTerminated: (error, subscriptionId) => {
                terminationError = {
                  name: singleEventName,
                  ...(error ? { error } : {}),
                  ...(subscriptionId ? { subscriptionId } : {}),
                };
                if (ctx.json()) {
                  ctx.out(
                    `${JSON.stringify({
                      type: "terminated",
                      at: new Date().toISOString(),
                      ...(subscriptionId ? { subscriptionId } : {}),
                      ...(error ? { error } : {}),
                    })}\n`,
                  );
                } else {
                  ctx.err(
                    `events subscribe: terminated by server${error?.message ? ` (${error.code ?? ""}: ${error.message})` : ""}\n`,
                  );
                }
                triggerStop();
              },
              onError: (error) => {
                if (ctx.json()) {
                  ctx.out(`${JSON.stringify({ type: "error", at: new Date().toISOString(), message: error.message })}\n`);
                } else {
                  ctx.err(`events subscribe: ${error.message}\n`);
                }
              },
              signal: stopAc.signal,
            });
            subs.push(sub);

            if (ctx.json()) {
              ctx.out(
                `${JSON.stringify({
                  type: "subscribed",
                  at: new Date().toISOString(),
                  url,
                  id: sub.id,
                  callbackUrl: sub.callbackUrl,
                  path: sub.path,
                  cursor: sub.cursor,
                  ...(sub.refreshBefore ? { refreshBefore: sub.refreshBefore } : {}),
                })}\n`,
              );
            } else {
              ctx.out(`Subscribed to ${singleEventName} (id ${sub.id}) at ${sub.callbackUrl}\n`);
            }
          } else {
            sharedReceiver = await startMcpWebhookReceiver({
              host: options.host,
              port,
              ...(options.wellKnown ? { wellKnown: true } : {}),
            });
            const pathPrefix = options.path ? options.path.replace(/\/+$/, "") : undefined;
            for (let idx = 0; idx < eventNames.length; idx++) {
              if (stopping || stopAc.signal.aborted) break;
              const eventName = eventNames[idx]!;
              const evArgs = argsByEvent.get(eventName);
              const evCursor = cursorsByEvent.get(eventName);
              const evPath = pathPrefix !== undefined ? `${pathPrefix}/${idx + 1}` : undefined;
              const sub = await subscribeRemoteMcpWebhook(client, {
                name: eventName,
                ...(evArgs ? { arguments: evArgs } : {}),
                ...(evCursor !== undefined ? { cursor: evCursor } : {}),
                ...(ttlMs !== undefined ? { ttlMs } : {}),
                ...(maxAgeMs !== undefined ? { maxAgeMs } : {}),
                receiver: sharedReceiver,
                ...(evPath ? { path: evPath } : {}),
                ...(options.publicUrl ? { publicBaseUrl: options.publicUrl } : {}),
                pollOnGap: options.pollOnGap,
                rotateSecretOnRenew: options.rotateSecret,
                onEvent: handleIncomingEvent,
                onGap: (info) => {
                  if (ctx.json()) {
                    ctx.out(
                      `${JSON.stringify({ type: "gap", name: eventName, at: new Date().toISOString(), ...info })}\n`,
                    );
                  } else {
                    ctx.err(
                      `events subscribe (${eventName}): gap from cursor ${info.cursor ?? "null"} (recovered ${info.recovered}, truncated=${info.truncated})\n`,
                    );
                  }
                },
                onRenewed: (info) => {
                  if (ctx.json()) {
                    ctx.out(
                      `${JSON.stringify({ type: "renewed", name: eventName, at: new Date().toISOString(), ...info })}\n`,
                    );
                  }
                },
                onTerminated: (error, subscriptionId) => {
                  terminationError = {
                    name: eventName,
                    ...(error ? { error } : {}),
                    ...(subscriptionId ? { subscriptionId } : {}),
                  };
                  if (ctx.json()) {
                    ctx.out(
                      `${JSON.stringify({
                        type: "terminated",
                        name: eventName,
                        at: new Date().toISOString(),
                        ...(subscriptionId ? { subscriptionId } : {}),
                        ...(error ? { error } : {}),
                      })}\n`,
                    );
                  } else {
                    ctx.err(
                      `events subscribe (${eventName}): terminated by server${error?.message ? ` (${error.code ?? ""}: ${error.message})` : ""}\n`,
                    );
                  }
                  triggerStop();
                },
                onError: (error) => {
                  if (ctx.json()) {
                    ctx.out(
                      `${JSON.stringify({ type: "error", name: eventName, at: new Date().toISOString(), message: error.message })}\n`,
                    );
                  } else {
                    ctx.err(`events subscribe (${eventName}): ${error.message}\n`);
                  }
                },
                signal: stopAc.signal,
              });
              subs.push(sub);

              if (ctx.json()) {
                ctx.out(
                  `${JSON.stringify({
                    type: "subscribed",
                    name: eventName,
                    at: new Date().toISOString(),
                    url,
                    id: sub.id,
                    callbackUrl: sub.callbackUrl,
                    path: sub.path,
                    cursor: sub.cursor,
                    ...(sub.refreshBefore ? { refreshBefore: sub.refreshBefore } : {}),
                  })}\n`,
                );
              } else {
                ctx.out(`Subscribed to ${eventName} (id ${sub.id}) at ${sub.callbackUrl}\n`);
              }
            }
          }

          await donePromise;
          await execChain;
        } catch (error) {
          if (stopAc.signal.aborted) return;
          throw error;
        } finally {
          triggerStop();
          stopAc.signal.removeEventListener("abort", onStopAbort);
          outerSignal.removeEventListener("abort", onOuterAbort);
          cleanup();
          if (subs.length > 0) {
            await Promise.allSettled(subs.map((s) => s.close()));
          }
          await execChain;
          if (sharedReceiver) {
            await sharedReceiver.close().catch(() => {});
          }
          if (stateStore) {
            await stateStore.drain().catch(() => {});
            const onlySub = subs[0];
            if (lastPersistError && onlySub) {
              try {
                await stateStore.save(() => onlySub.exportState());
                lastPersistError = undefined;
              } catch (err) {
                lastPersistError = err instanceof Error ? err : new Error(String(err));
              }
            }
          }
        }

        if (lastPersistError) {
          throw lastPersistError;
        }

        if (terminationError) {
          const msg = terminationError.error?.message ?? "Subscription terminated by remote MCP server.";
          throw new CliError("terminated", msg);
        }
      },
    );

  events
    .command("unsubscribe <eventName>")
    .description("Run SEP-3415 events/unsubscribe against a remote /mcp endpoint to remove a webhook subscription")
    .requiredOption("--callback-url <url>", "exact webhook callback URL registered with events/subscribe")
    .option("--url <mcpUrl>", "remote MCP endpoint URL (defaults to UPLINK_MCP_URL or <UPLINK_URL>/mcp)")
    .option("--token <token>", "Bearer token for the remote MCP endpoint (defaults to UPLINK_MCP_TOKEN)")
    .option("--args <json>", "event arguments JSON object matching the subscription")
    .action(
      async (
        eventName: string,
        options: {
          callbackUrl: string;
          url?: string;
          token?: string;
          args?: string;
        },
      ) => {
        const trimmedName = eventName.trim();
        if (!trimmedName) {
          throw new CliError("usage", "Event name for events unsubscribe must be non-empty.");
        }
        const callbackUrl = parseHttpUrl(options.callbackUrl.trim(), "--callback-url");
        const args = parseJsonObjectArg(options.args, "--args");
        const { client, url } = await resolveRemoteMcpClient(ctx, options);
        const res = await client.unsubscribe({
          name: trimmedName,
          ...(args ? { arguments: args } : {}),
          url: callbackUrl,
        });
        if (ctx.json()) {
          ctx.out(`${JSON.stringify({ url, name: trimmedName, callbackUrl, ...res })}\n`);
          return;
        }
        if (res.unsubscribed === false) {
          ctx.out(`No active subscription found for ${trimmedName} (${callbackUrl})\n`);
        } else {
          ctx.out(`Unsubscribed from ${trimmedName} (${callbackUrl})\n`);
        }
      },
    );
}
