/**
 * CLI runner for `uplink webhook-receiver`: runs a verified SEP-3415 Standard Webhooks HTTP
 * receiver backed by `mcpWebhookReceiver.ts`, with optional atomic replay-guard persistence
 * (`--state-file`), secret rotation (`--old-secret`), `/.well-known/mcp-webhook-receiver.json`,
 * and `--exec <command>` wake execution.
 */
import { spawn } from "node:child_process";
import { mkdir, readFile, rename, unlink, writeFile } from "node:fs/promises";
import { dirname } from "node:path";
import { CliError } from "./config.ts";
import {
  McpWebhookReplayGuard,
  generateWhsecSecret,
  signStandardWebhook,
  startMcpWebhookReceiver,
  type ReplayGuardState,
  type WebhookEventOccurrence,
  type WebhookTerminatedError,
} from "./mcpWebhookReceiver.ts";

export type WebhookReceiverCliOptions = {
  host?: string;
  port?: number;
  path?: string;
  secret?: string;
  secretFile?: string;
  oldSecrets?: readonly string[];
  stateFile?: string;
  wellKnown?: boolean;
  exec?: string;
  maxEvents?: number;
  json?: boolean;
  signal: AbortSignal;
  env?: Record<string, string | undefined>;
  stdout: (text: string) => void;
  stderr: (text: string) => void;
  /** Optional hook invoked once the receiver is bound and ready (useful for tests). */
  onReady?: (info: {
    url: string;
    path: string;
    port: number;
    wellKnownUrl?: string;
    generatedSecret?: string;
  }) => void;
};

function assertValidWhsecSecret(secret: string, flagName: string): void {
  try {
    signStandardWebhook(secret, "msg_check", 1, "{}");
  } catch {
    throw new CliError(
      "usage",
      `${flagName} must be a valid Standard Webhooks secret (whsec_ followed by base64 of 24..64 bytes).`,
    );
  }
}

async function loadReplayState(filePath: string): Promise<ReplayGuardState | undefined> {
  let raw: string;
  try {
    raw = await readFile(filePath, "utf8");
  } catch (err) {
    if ((err as NodeJS.ErrnoException)?.code === "ENOENT") return undefined;
    throw err;
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch (err) {
    throw new CliError(
      "usage",
      `Invalid webhook replay state file ${filePath}: not valid JSON (${err instanceof Error ? err.message : String(err)}).`,
    );
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    throw new CliError("usage", `Invalid webhook replay state file ${filePath}: expected a JSON object.`);
  }
  const obj = parsed as Record<string, unknown>;
  if (!Array.isArray(obj.recent)) {
    throw new CliError("usage", `Invalid webhook replay state file ${filePath}: missing recent array.`);
  }
  const recent: Array<[string, number]> = [];
  for (const entry of obj.recent) {
    if (!Array.isArray(entry) || typeof entry[0] !== "string" || typeof entry[1] !== "number") {
      throw new CliError("usage", `Invalid webhook replay state file ${filePath}: malformed recent entry.`);
    }
    recent.push([entry[0], entry[1]]);
  }
  if (obj.floorSec !== undefined && (typeof obj.floorSec !== "number" || !Number.isFinite(obj.floorSec))) {
    throw new CliError("usage", `Invalid webhook replay state file ${filePath}: floorSec must be a number.`);
  }
  return {
    ...(typeof obj.floorSec === "number" ? { floorSec: obj.floorSec } : {}),
    recent,
  };
}

async function saveReplayStateAtomic(filePath: string, state: ReplayGuardState): Promise<void> {
  await mkdir(dirname(filePath), { recursive: true });
  const tmpPath = `${filePath}.${process.pid}.${Date.now()}.${Math.random().toString(36).slice(2, 8)}.tmp`;
  const text = `${JSON.stringify(state, null, 2)}\n`;
  try {
    await writeFile(tmpPath, text, { encoding: "utf8", mode: 0o600 });
    await rename(tmpPath, filePath);
  } catch (err) {
    await unlink(tmpPath).catch(() => {});
    throw err;
  }
}

async function runWebhookExec(
  command: string,
  event: WebhookEventOccurrence,
  subscriptionId: string | undefined,
  baseEnv: Record<string, string | undefined>,
  signal: AbortSignal,
): Promise<{ exitCode: number; stdout: string; stderr: string; durationMs: number }> {
  if (signal.aborted) {
    throw new Error("--exec aborted by shutdown signal");
  }
  const started = Date.now();
  const payload = JSON.stringify(event);
  const env: Record<string, string | undefined> = {
    ...baseEnv,
    UPLINK_EVENT_JSON: payload,
    UPLINK_EVENT_NAME: event.name,
    UPLINK_EVENT_ID: event.eventId,
    ...(typeof event.cursor === "string" ? { UPLINK_EVENT_CURSOR: event.cursor } : {}),
    ...(subscriptionId ? { UPLINK_SUBSCRIPTION_ID: subscriptionId } : {}),
    ...(typeof event.data.messageId === "string" ? { UPLINK_MESSAGE_ID: event.data.messageId } : {}),
    ...(typeof event.data.channelId === "string" ? { UPLINK_CHANNEL_ID: event.data.channelId } : {}),
    ...(typeof event.data.runId === "string" ? { UPLINK_RUN_ID: event.data.runId } : {}),
    ...(typeof event.data.taskId === "string" ? { UPLINK_TASK_ID: event.data.taskId } : {}),
    ...(typeof event.data.pairId === "string" ? { UPLINK_PAIR_ID: event.data.pairId } : {}),
  };

  return await new Promise((resolve, reject) => {
    const useProcessGroup = process.platform !== "win32";
    const child = spawn(command, {
      shell: true,
      env,
      stdio: ["pipe", "pipe", "pipe"],
      detached: useProcessGroup,
    });
    let stdout = "";
    let stderr = "";
    let aborted = false;
    let settled = false;
    let forceKillTimer: ReturnType<typeof setTimeout> | undefined;
    let settleTimer: ReturnType<typeof setTimeout> | undefined;
    let groupPollTimer: ReturnType<typeof setInterval> | undefined;

    const isProcessGroupAlive = (): boolean => {
      if (!useProcessGroup || child.pid === undefined) return false;
      try {
        process.kill(-child.pid, 0);
        return true;
      } catch (err) {
        return (err as NodeJS.ErrnoException)?.code === "EPERM";
      }
    };

    const killChild = (sig: NodeJS.Signals) => {
      if (child.pid !== undefined) {
        if (useProcessGroup) {
          try {
            process.kill(-child.pid, sig);
            return;
          } catch {
            // Process group may already have exited; fall through to direct child.kill.
          }
        } else {
          // On Windows, kill the entire cmd.exe + grandchild tree immediately before cmd.exe exits
          // (killing cmd.exe alone first would orphan grandchildren before taskkill /t can walk them).
          try {
            const killer = spawn("taskkill", ["/pid", String(child.pid), "/t", "/f"], { stdio: "ignore" });
            killer.on("error", () => {
              try {
                child.kill(sig);
              } catch {
                // Ignore already-exited child.
              }
            });
            return;
          } catch {
            // Ignore taskkill errors and fall through to child.kill.
          }
        }
      }
      try {
        child.kill(sig);
      } catch {
        // Ignore already-exited child.
      }
    };

    const finish = (cb: () => void) => {
      if (settled) return;
      settled = true;
      if (forceKillTimer !== undefined) clearTimeout(forceKillTimer);
      if (settleTimer !== undefined) clearTimeout(settleTimer);
      if (groupPollTimer !== undefined) clearInterval(groupPollTimer);
      signal.removeEventListener("abort", onAbort);
      cb();
    };

    const onAbort = () => {
      if (aborted) return;
      aborted = true;
      killChild("SIGTERM");
      forceKillTimer = setTimeout(() => {
        killChild("SIGKILL");
        child.stdin.destroy();
        child.stdout.destroy();
        child.stderr.destroy();
      }, 200);
      settleTimer = setTimeout(() => {
        if (useProcessGroup) killChild("SIGKILL");
        finish(() => reject(new Error("--exec aborted by shutdown signal")));
      }, 1000);
    };

    signal.addEventListener("abort", onAbort, { once: true });

    child.stdout.setEncoding("utf8");
    child.stderr.setEncoding("utf8");
    child.stdout.on("data", (d: string) => {
      stdout += d;
    });
    child.stderr.on("data", (d: string) => {
      stderr += d;
    });
    child.once("error", (err) => {
      finish(() => reject(err));
    });
    child.once("close", (code) => {
      if (aborted) {
        // Keep process-group SIGKILL escalation active when the shell closes before redirected-stdio
        // descendants have exited (e.g. a grandchild ignoring SIGTERM).
        if (isProcessGroupAlive()) {
          if (groupPollTimer === undefined) {
            groupPollTimer = setInterval(() => {
              if (!isProcessGroupAlive()) {
                finish(() => reject(new Error("--exec aborted by shutdown signal")));
              }
            }, 25);
          }
          return;
        }
        finish(() => reject(new Error("--exec aborted by shutdown signal")));
        return;
      }
      finish(() => resolve({ exitCode: code ?? 1, stdout, stderr, durationMs: Date.now() - started }));
    });
    child.stdin.on("error", () => {});
    child.stdin.end(`${payload}\n`);
  });
}

/** Runs the `uplink webhook-receiver` server until `signal` aborts or `maxEvents` are handled. */
export async function runWebhookReceiverCli(
  options: WebhookReceiverCliOptions,
): Promise<{ handledEvents: number; url: string; path: string }> {
  const env = options.env ?? process.env;
  const host = options.host ?? "127.0.0.1";
  const port = options.port ?? 0;
  if (!Number.isInteger(port) || port < 0 || port > 65535) {
    throw new CliError("usage", "--port must be an integer between 0 and 65535.");
  }
  const maxEvents = options.maxEvents ?? Number.POSITIVE_INFINITY;
  if (options.maxEvents !== undefined && (!Number.isInteger(maxEvents) || maxEvents < 1)) {
    throw new CliError("usage", "--max-events must be a positive integer.");
  }
  if (options.secret && options.secretFile) {
    throw new CliError("usage", "Pass either --secret or --secret-file, not both.");
  }

  let primarySecret: string;
  let generatedSecret: string | undefined;
  if (options.secretFile) {
    try {
      primarySecret = (await readFile(options.secretFile, "utf8")).trim();
    } catch (err) {
      throw new CliError(
        "usage",
        `Could not read --secret-file ${options.secretFile}: ${err instanceof Error ? err.message : String(err)}`,
      );
    }
    assertValidWhsecSecret(primarySecret, "--secret-file");
  } else if (options.secret) {
    primarySecret = options.secret.trim();
    assertValidWhsecSecret(primarySecret, "--secret");
  } else if (env.UPLINK_WEBHOOK_SECRET?.trim()) {
    primarySecret = env.UPLINK_WEBHOOK_SECRET.trim();
    assertValidWhsecSecret(primarySecret, "UPLINK_WEBHOOK_SECRET");
  } else {
    primarySecret = generateWhsecSecret();
    generatedSecret = primarySecret;
  }

  const secrets: string[] = [primarySecret];
  for (const old of options.oldSecrets ?? []) {
    const trimmed = old.trim();
    assertValidWhsecSecret(trimmed, "--old-secret");
    secrets.push(trimmed);
  }

  const normalizedCustomPath = options.path
    ? options.path.startsWith("/")
      ? options.path
      : `/${options.path}`
    : undefined;
  if (options.wellKnown && normalizedCustomPath === "/.well-known/mcp-webhook-receiver.json") {
    throw new CliError("usage", "--path cannot be /.well-known/mcp-webhook-receiver.json when --well-known is enabled.");
  }

  const initialReplayState = options.stateFile ? await loadReplayState(options.stateFile) : undefined;
  const replay = new McpWebhookReplayGuard(initialReplayState);

  const receiver = await startMcpWebhookReceiver({
    host,
    port,
    ...(options.wellKnown ? { wellKnown: true } : {}),
  });

  const ac = new AbortController();
  let handledEvents = 0;
  let reservedSlots = 0;
  let execChain = Promise.resolve();
  let shuttingDown = false;
  const onOuterAbort = () => {
    shuttingDown = true;
    ac.abort();
  };
  if (options.signal.aborted) {
    shuttingDown = true;
    ac.abort();
  } else {
    options.signal.addEventListener("abort", onOuterAbort, { once: true });
  }

  const { path, url } = receiver.add(
    {
      secret: secrets,
      replay,
      onEvent: async (event: WebhookEventOccurrence, subscriptionId: string | undefined) => {
        if (shuttingDown || reservedSlots >= maxEvents) {
          throw new Error("Receiver is shutting down after reaching --max-events.");
        }
        reservedSlots++;
        try {
          if (options.exec) {
            let execResult!: { exitCode: number; stdout: string; stderr: string; durationMs: number };
            const runTask = execChain.then(async () => {
              if (shuttingDown || options.signal.aborted) {
                throw new Error("--exec aborted by shutdown signal");
              }
              execResult = await runWebhookExec(options.exec!, event, subscriptionId, env, options.signal);
            });
            execChain = runTask.catch(() => {});
            await runTask;
            if (execResult.exitCode !== 0) {
              if (execResult.stderr) options.stderr(execResult.stderr);
              throw new Error(`--exec exited with status ${execResult.exitCode}`);
            }
            if (options.json) {
              options.stdout(
                `${JSON.stringify({
                  type: "event",
                  event,
                  ...(subscriptionId ? { subscriptionId } : {}),
                  exec: { exitCode: execResult.exitCode, durationMs: execResult.durationMs },
                })}\n`,
              );
            } else {
              options.stdout(`[${event.name}] ${event.eventId} (exec ok in ${execResult.durationMs}ms)\n`);
              if (execResult.stdout) options.stdout(execResult.stdout);
            }
          } else if (options.json) {
            options.stdout(
              `${JSON.stringify({
                type: "event",
                event,
                ...(subscriptionId ? { subscriptionId } : {}),
              })}\n`,
            );
          } else {
            options.stdout(
              `[${event.name}] ${event.eventId}${subscriptionId ? ` (${subscriptionId})` : ""}: ${JSON.stringify(event.data)}\n`,
            );
          }
        } catch (err) {
          reservedSlots = Math.max(0, reservedSlots - 1);
          throw err;
        }
      },
      onGap: (cursor: string | null, subscriptionId: string | undefined) => {
        if (options.json) {
          options.stdout(
            `${JSON.stringify({
              type: "gap",
              cursor,
              ...(subscriptionId ? { subscriptionId } : {}),
            })}\n`,
          );
        } else {
          options.stderr(
            `[gap] events skipped${subscriptionId ? ` (${subscriptionId})` : ""}; catch-up cursor: ${cursor ?? "none"}\n`,
          );
        }
      },
      onTerminated: (error: WebhookTerminatedError | undefined, subscriptionId: string | undefined) => {
        if (options.json) {
          options.stdout(
            `${JSON.stringify({
              type: "terminated",
              ...(error ? { error } : {}),
              ...(subscriptionId ? { subscriptionId } : {}),
            })}\n`,
          );
        } else {
          options.stderr(
            `[terminated]${subscriptionId ? ` (${subscriptionId})` : ""} ${error?.message ?? "Subscription ended"}\n`,
          );
        }
      },
      onAccepted: async (kind) => {
        try {
          if (options.stateFile) {
            await saveReplayStateAtomic(options.stateFile, replay.state);
          }
        } catch (err) {
          if (kind === "event") reservedSlots = Math.max(0, reservedSlots - 1);
          throw err;
        }
        if (kind === "event") {
          handledEvents++;
          if (handledEvents >= maxEvents && !shuttingDown) {
            shuttingDown = true;
            // Let handleMcpWebhookDelivery flush the HTTP 200 response before closing the server.
            setImmediate(() => ac.abort());
          }
        }
      },
    },
    normalizedCustomPath,
  );

  const wellKnownUrl = options.wellKnown ? `${receiver.baseUrl}/.well-known/mcp-webhook-receiver.json` : undefined;
  const readyPayload = {
    type: "ready",
    url,
    path,
    port: receiver.port,
    ...(wellKnownUrl ? { wellKnownUrl } : {}),
    ...(generatedSecret ? { generatedSecret } : {}),
  };
  if (options.json) {
    options.stdout(`${JSON.stringify(readyPayload)}\n`);
  } else {
    options.stdout(`Webhook receiver listening on ${url}\n`);
    if (wellKnownUrl) options.stdout(`Well-known discovery: ${wellKnownUrl}\n`);
    if (generatedSecret) options.stdout(`Generated signing secret: ${generatedSecret}\n`);
  }
  options.onReady?.({
    url,
    path,
    port: receiver.port,
    ...(wellKnownUrl ? { wellKnownUrl } : {}),
    ...(generatedSecret ? { generatedSecret } : {}),
  });

  try {
    if (!ac.signal.aborted) {
      await new Promise<void>((resolve) => {
        ac.signal.addEventListener("abort", () => resolve(), { once: true });
      });
    }
  } finally {
    options.signal.removeEventListener("abort", onOuterAbort);
    await receiver.close();
  }

  return { handledEvents, url, path };
}
