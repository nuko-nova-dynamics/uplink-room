#!/usr/bin/env node
/**
 * The Room API as a command-line tool (ADR 0003).
 *
 *   uplink login --url <site url>                    (a person, in the browser: ADR 0030)
 *   uplink login --url <site url> --key <agent key>  (an agent)
 *   uplink whoami | uplink logout
 *   uplink functions
 *   uplink call <fn> [--args '<json>'] [key=value ...]
 *   uplink tasks create --title "Fix login"     (one subcommand per function)
 *
 * The per-function subcommands are built at run time from
 * `GET /api/v1/functions`, so a new Room API function needs no change here.
 * UPLINK_URL and UPLINK_AGENT_KEY override the saved config in
 * `$UPLINK_HOME/cli.json` (default `~/.uplink-room/cli.json`; src/config.ts).
 */
import { spawn } from "node:child_process";
import { realpathSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { hostname } from "node:os";
import { basename } from "node:path";
import { fileURLToPath } from "node:url";
import { Command, CommanderError, InvalidArgumentError, Option } from "commander";
import { onClosedOutput } from "@uplink-room/protocol/closedOutput";
import {
  isCliSignInToken,
  requireSecureUrl,
  RoomApiError,
  RoomClient,
  runInTerminal,
  waitForRuns,
  waitForNamedRuns,
  waitForTerminal,
  type JsonSchema,
  type RoomFunction,
  type RunInTerminalResult,
} from "./client.ts";
import {
  BUILT_IN_URL,
  CliError,
  configPath,
  readSavedConfig,
  roomCredentials,
  saveConfig,
  type SavedConfig,
  type UnrevokedSignIn,
} from "./config.ts";
import {
  installMcp,
  installSkill,
  MCP_HARNESS_NAMES,
  MCP_HARNESSES,
  SKILL_TARGET_NAMES,
  SKILL_TARGETS,
  type McpHarness,
  type Runner,
  type SkillTarget,
} from "./agentSetup.ts";
import { CLI_GUIDE } from "./guide.ts";
import { mcpProgram, shQuote, skillsSource } from "./self.ts";
import { addInboxCommand, addJoinCommands, HookExit, type JoinIo } from "./joinCommands.ts";
import {
  ALERT_REASONS,
  formatEventLine,
  matchesEventFilter,
  parseDurationMs,
  pollRoomEvents,
  resolveAfterMessageAnchor,
  resolveThreadFilter,
  tailRoomEvents,
  validateEventFilterForStream,
  waitForRoomEvents,
  type AlertReason,
  type EventFilter,
  type EventOccurrence,
  type LocalMcpEventName,
  type RoomWatchFn,
} from "./mcpEvents.ts";
import { hasEventFilter, isAlertReason } from "./eventFilters.ts";
import {
  buildLocalEventsScope,
  buildMultiStreamEventsScope,
  durableReplayCursorForEvent,
  loadLocalEventsState,
  loadMultiStreamEventsState,
  LocalEventsStateStore,
  MultiStreamEventsStateStore,
  normalizeLocalSeenEventIds,
  preflightLocalEventsStateFile,
  preflightMultiStreamEventsStateFile,
  recordLocalSeenEventId,
  shouldAdvanceLocalCursor,
  type LocalEventsPersistedState,
  type MultiStreamEventsPersistedState,
  type PersistentLocalEventName,
} from "./localEventsState.ts";
import { openMcpEventStream, openMcpEventStreams, runWakeExec, type McpStreamSpec } from "./mcpEventClient.ts";
import {
  parseEventStreamName,
  parseMultiStreamAfter,
  tailAnyRoomEvents,
  waitForAnyRoomEvent,
  type EventStreamSpec,
} from "./multiStreamEvents.ts";
import { bridgeBoardAndRoom } from "./boardSync.ts";
import { addEventsCommands } from "./eventsCli.ts";
import { signInFromCli } from "./signIn.ts";
import { runWebhookReceiverCli } from "./webhookReceiverCli.ts";

export { configPath } from "./config.ts";

export type CliIo = JoinIo & {
  /** Replaces the global `fetch`, for tests. */
  fetch?: typeof fetch;
  stdout?: (text: string) => void;
  stderr?: (text: string) => void;
  /** Defaults to `process.env`. */
  env?: Record<string, string | undefined>;
  /** Reads all of standard input, for `--stdin`. Defaults to `process.stdin`. */
  stdin?: () => Promise<string>;
  /** Opens a URL in the person's browser, for `uplink login`. Defaults to the system's opener. */
  openBrowser?: (url: string) => Promise<void> | void;
  /** Waits between polls of `uplink login --device`. */
  sleep?: (ms: number) => Promise<void>;
  /** Runs a harness's own command, for `uplink mcp install`. Defaults to spawning it. */
  run?: Runner;
  /** Replaces `RoomClient.watch` for `uplink wait` and `uplink tail`, for tests. */
  watchEvents?: RoomWatchFn;
  /** Cancels `uplink wait` or `uplink tail`, for tests (defaults to SIGINT/SIGTERM). */
  signal?: AbortSignal;
};

/**
 * Opens `url` in the default browser without a shell: `open` on macOS, the URL handler through
 * rundll32 on Windows, `xdg-open` elsewhere. If it can't, the link printed beside it still works.
 */
function openInBrowser(url: string): Promise<void> {
  const [command, args] =
    process.platform === "darwin"
      ? ["open", [url]]
      : process.platform === "win32"
        ? ["rundll32", ["url.dll,FileProtocolHandler", url]]
        : ["xdg-open", [url]];
  return new Promise((resolve) => {
    const child = spawn(command, args as string[], { stdio: "ignore", detached: true });
    child.once("error", () => resolve());
    child.once("spawn", () => {
      child.unref();
      resolve();
    });
  });
}

function day(ms: number): string {
  return new Date(ms).toISOString().slice(0, 10);
}

async function readProcessStdin(): Promise<string> {
  const chunks: Buffer[] = [];
  for await (const chunk of process.stdin) chunks.push(Buffer.from(chunk));
  return Buffer.concat(chunks).toString("utf8");
}


/** The list term of each generated function command, set when it's made. */
const SUBCOMMAND_TERMS = new WeakMap<Command, string>();

/** Commander's own term for a command in a list: its name, then [options] and its arguments. */
function defaultTerm(cmd: Command): string {
  const args = cmd.registeredArguments.map((a) => (a.required ? `<${a.name()}${a.variadic ? "..." : ""}>` : `[${a.name()}${a.variadic ? "..." : ""}]`)).join(" ");
  return `${cmd.name()}${cmd.options.length ? " [options]" : ""}${args ? ` ${args}` : ""}`;
}

/** Command names that Room API functions can't take over. They stay reachable through `call`. */
const BUILTIN_COMMANDS = new Set([
  "login",
  "logout",
  "whoami",
  "functions",
  "call",
  "upload",
  "run-in-terminal",
  "wait-for-terminal",
  "wait-for-runs",
  "wait",
  "tail",
  "listen",
  "events",
  "bridge-board",
  "webhook-receiver",
  "wait-for-named-runs",
  "guide",
  "help",
  // A session that joins the room by itself (ADR 0032; joinCommands.ts).
  "join",
  "pair",
  "leave",
  "open",
  "close",
  "say",
  "reply",
  "download",
  "hook",
  "joined-keeper",
  // Setting up agent harnesses on this computer (ADR 0042; agentSetup.ts).
  "skills",
  "mcp",
]);
/** Flags every generated subcommand already has. */
const RESERVED_FLAGS = new Set(["json", "help", "args", "stdin"]);

/** --team-id for the built-in commands, worded as the team functions' teamId. */
const TEAM_ID_HELP = "the team: optional with an agent key, and with a sign-in when you're in one team (uplink whoami lists yours)";
const TERMINAL_TEAM_ID_HELP = `${TEAM_ID_HELP}; in several teams it's found from the terminal`;

function teamOption(teamId: string | undefined): { teamId?: string } {
  return teamId ? { teamId } : {};
}

// --- Values ---------------------------------------------------------------

/** Turns text from the command line into the value a function's schema expects. */
function coerceValue(schema: JsonSchema, raw: string): unknown {
  const type = schema.type;
  if (type === "string") return raw;
  if (type === "number" || type === "integer") {
    const n = Number(raw);
    if (raw.trim() === "" || !Number.isFinite(n))
      throw new Error(`expected a number, got "${raw}"`);
    return n;
  }
  if (type === "boolean") {
    if (raw === "true") return true;
    if (raw === "false") return false;
    throw new Error(`expected true or false, got "${raw}"`);
  }
  if (Array.isArray(schema.enum) && schema.enum.every((v) => typeof v === "string")) return raw;
  return guessValue(raw, type === "array" || type === "object");
}

/** JSON when the text parses as JSON, else the text itself (unless JSON is required). */
function guessValue(raw: string, jsonRequired = false): unknown {
  try {
    return JSON.parse(raw);
  } catch {
    if (jsonRequired) throw new Error(`expected JSON, got "${raw}"`);
    return raw;
  }
}

function parseArgsJson(raw: unknown): Record<string, unknown> {
  if (raw === undefined) return {};
  let parsed: unknown;
  try {
    parsed = JSON.parse(String(raw));
  } catch {
    throw new CliError("usage", "--args must be a JSON object.");
  }
  if (parsed === null || typeof parsed !== "object" || Array.isArray(parsed)) {
    throw new CliError("usage", "--args must be a JSON object.");
  }
  return parsed as Record<string, unknown>;
}

/** Reads `key=value` pairs into `args`, converting each value with the function's schema. */
function applyPairs(args: Record<string, unknown>, pairs: string[], properties: Record<string, JsonSchema>): void {
  for (const pair of pairs) {
    const at = pair.indexOf("=");
    if (at <= 0) {
      throw new CliError("usage", `Expected key=value or a --flag, got "${pair}". Run the command with --help for its flags.`);
    }
    const key = pair.slice(0, at);
    const raw = pair.slice(at + 1);
    const schema = properties[key];
    try {
      args[key] = schema ? coerceValue(schema, raw) : guessValue(raw);
    } catch (error) {
      throw new CliError("usage", `${key}: ${(error as Error).message}`);
    }
  }
}

/**
 * How a function's command reads in its module's list: its required arguments as key=... pairs,
 * the optional ones that take one of a few values with those values, and how many more optional
 * ones there are. `uplink inbox --help` shows `get [view=mine|person|team]`.
 */
function argumentsHint(fn: RoomFunction): string {
  const required = requiredProperties(fn);
  const parts: string[] = [];
  let more = 0;
  for (const [name, schema] of Object.entries(inputProperties(fn))) {
    if (name === "teamId") continue;
    const values = Array.isArray(schema.enum) ? schema.enum.map(String) : undefined;
    const value = values && values.length <= 6 ? values.join("|") : schema.description?.toString().startsWith("A") && name.endsWith("Id") ? "ID" : "…";
    if (required.includes(name)) parts.push(`${name}=${value}`);
    else if (values && values.length <= 6) parts.push(`[${name}=${value}]`);
    else more++;
  }
  if (more) parts.push(`[+${more} more]`);
  return parts.join(" ");
}

/**
 * The command line run-in-terminal types. One argument is the command line as given, for the
 * machine's own shell to read (globs, pipes, $VAR). Several are each quoted for a POSIX shell (sh,
 * bash, zsh, fish), every word, so the shell reads none of them: not a glob, a ~, or zsh's =word.
 * `node -e "console.log('hello world')"` stays three arguments. Windows shells read that quoting
 * differently, so on a Windows machine pass the whole command as one argument.
 */
export function commandLine(words: string[]): string {
  if (words.length === 1) return words[0]!;
  return words.map((w) => `'${w.replaceAll("'", "'\\''")}'`).join(" ");
}

/** The first sentence of a description, at most 140 characters, for command lists. */
function firstSentence(text: string): string {
  const match = /^.+?[.!?](?=\s|$)/s.exec(text);
  const sentence = (match ? match[0] : text).replace(/\s+/g, " ").trim();
  if (sentence.length <= 140) return sentence;
  return `${sentence.slice(0, 139).replace(/\s+\S*$/, "")}…`;
}

function kebab(name: string): string {
  return name.replace(/([a-z0-9])([A-Z])/g, "$1-$2").toLowerCase();
}

function inputProperties(fn: RoomFunction): Record<string, JsonSchema> {
  return (fn.inputSchema.properties ?? {}) as Record<string, JsonSchema>;
}

function requiredProperties(fn: RoomFunction): string[] {
  const required = fn.inputSchema.required;
  return Array.isArray(required) ? (required as string[]).filter((p) => p !== "teamId") : [];
}

// --- Output ---------------------------------------------------------------

function renderResult(result: unknown, json: boolean): string {
  if (json) return `${JSON.stringify(result)}\n`;
  if (typeof result === "string") return `${result}\n`;
  if (result === null || result === undefined) return "ok\n";
  return `${JSON.stringify(result, null, 2)}\n`;
}

function renderFunctions(functions: RoomFunction[]): string {
  const rows = functions.map((f) => [f.name, f.kind, f.scope, f.description]);
  const widths = [0, 1, 2].map((i) => Math.max(...rows.map((r) => r[i]!.length)));
  return rows
    .map(
      (r) =>
        `${r[0]!.padEnd(widths[0]!)}  ${r[1]!.padEnd(widths[1]!)}  ${r[2]!.padEnd(widths[2]!)}  ${r[3]}\n`,
    )
    .join("");
}

/** run-in-terminal and wait-for-terminal print the text, then how the wait ended. */
function renderTerminalResult(result: RunInTerminalResult, terminalId: string): string {
  const how =
    result.stopped === "ended"
      ? `The terminal ended${result.exitCode !== undefined ? ` with exit code ${result.exitCode}` : ""} (run ${result.runState ?? result.status}).`
      : result.stopped === "prompt"
        ? "The command finished: the shell's prompt is back."
        : `${result.hint ?? "The command may still be running."} On the command line: uplink terminals read terminalId=${terminalId} afterSeq=${result.cursor}${result.cursorOffset ? ` afterOffset=${result.cursorOffset}` : ""}`;
  return `${result.text}${result.text.endsWith("\n") || !result.text ? "" : "\n"}--\n${how}\n`;
}

// --- The tool -------------------------------------------------------------

/**
 * Runs the tool with `argv` (without the node and script paths) and returns
 * the exit code. Output goes through `io`, so tests can capture it.
 */
export async function main(argv: string[], io: CliIo = {}): Promise<number> {
  const env = io.env ?? process.env;
  const out = io.stdout ?? ((text: string) => void process.stdout.write(text));
  const err = io.stderr ?? ((text: string) => void process.stderr.write(text));

  const program = new Command("uplink")
    .description("Do anything in Uplink Room from a shell, through the Room API.")
    .option("--json", "print raw JSON")
    .exitOverride()
    // Subcommands inherit this: `uplink tasks list` prints the tasks commands after its error.
    .showHelpAfterError()
    .configureOutput({ writeOut: out, writeErr: err })
    .addHelpText("after", `\n${CLI_GUIDE}\n`)
    // A function's line in its module's list shows its arguments (argumentsHint).
    .configureHelp({ subcommandTerm: (cmd) => SUBCOMMAND_TERMS.get(cmd) ?? defaultTerm(cmd) });
  const json = () => program.opts<{ json?: boolean }>().json === true;

  async function makeClient(): Promise<RoomClient> {
    const { url, key } = await roomCredentials(env);
    if (!url || !key) {
      throw new CliError(
        "not_configured",
        BUILT_IN_URL
          ? "Not signed in. Run `uplink login` to sign in as yourself, or `uplink login --key <agent key>` for an agent, or set UPLINK_AGENT_KEY."
          : "Not signed in. Run `uplink login --url <site url>` to sign in as yourself, or `uplink login --url <site url> --key <agent key>` for an agent, or set UPLINK_URL and UPLINK_AGENT_KEY.",
      );
    }
    return new RoomClient({ url, key, fetch: io.fetch });
  }

  async function callFunction(fn: string, args: Record<string, unknown>): Promise<void> {
    const result = await (await makeClient()).call(fn, args);
    out(renderResult(result, json()));
  }

  /** The site URL to log in to: --url, else UPLINK_URL, else the saved one. */
  function siteUrl(given: string | undefined, saved: string | undefined): string {
    const raw = given ?? env.UPLINK_URL ?? saved ?? BUILT_IN_URL;
    if (!raw) throw new CliError("usage", "Pass --url <site url>, the Convex deployment's site URL, such as https://<deployment>.convex.site.");
    let url: URL;
    try {
      url = new URL(raw);
    } catch {
      throw new CliError("usage", `--url must be a URL such as http://127.0.0.1:3211, got "${raw}".`);
    }
    if (url.protocol !== "http:" && url.protocol !== "https:") {
      throw new CliError("usage", "--url must start with http:// or https://.");
    }
    // A sign-in or key is about to go there (and be saved for it), so only over HTTPS or loopback.
    requireSecureUrl(raw);
    return raw.replace(/\/+$/, "");
  }

  /** Revokes a CLI sign-in this computer no longer keeps. Returns false when the room couldn't be told. */
  async function revokeSignIn(url: string, token: string): Promise<boolean> {
    try {
      await new RoomClient({ url, key: token, fetch: io.fetch }).call("people.revokeSignIn");
      return true;
    } catch (error) {
      // Already revoked or expired: nothing left to end.
      return error instanceof RoomApiError && error.code === "unauthenticated";
    }
  }

  /** Revokes each sign-in and returns the ones the room couldn't be told about. */
  async function revokeAll(signIns: UnrevokedSignIn[]): Promise<UnrevokedSignIn[]> {
    const left: UnrevokedSignIn[] = [];
    for (const entry of signIns) if (!(await revokeSignIn(entry.url, entry.signIn))) left.push(entry);
    return left;
  }

  function plural(n: number, what: string): string {
    return `${n} ${what}${n === 1 ? "" : "s"}`;
  }

  /**
   * Saves `next` over `saved` and revokes the sign-in it replaces. That sign-in stays in the file
   * (`unrevoked`) until the room confirms it's revoked, so a failure never loses it: the person is
   * told, and `uplink logout --pending` retries.
   */
  async function saveReplacing(saved: SavedConfig, next: SavedConfig): Promise<string> {
    const earlier = saved.unrevoked ?? [];
    const replaced = saved.signIn ? { url: saved.url ?? next.url!, signIn: saved.signIn } : undefined;
    const path = await saveConfig(env, { ...next, unrevoked: replaced ? [...earlier, replaced] : earlier });
    if (replaced) {
      if (await revokeSignIn(replaced.url, replaced.signIn)) {
        await saveConfig(env, { ...next, unrevoked: earlier });
      } else {
        err(
          `Warning: couldn't revoke the sign-in this one replaces, because ${replaced.url} didn't answer. It still works until it expires (at most 30 days). Run \`uplink logout --pending\` to revoke it.\n`,
        );
      }
    }
    return path;
  }

  program
    .command("webhook-receiver")
    .description(
      "Run a verified SEP-3415 Standard Webhooks HTTP receiver for Uplink Room remote /mcp subscriptions (with replay protection, rotation, /.well-known discovery, and optional --exec wake).",
    )
    .option("--host <host>", "bind host (default 127.0.0.1)", "127.0.0.1")
    .option("--port <port>", "bind port (default 0 for ephemeral)", "0")
    .option("--path <path>", "webhook path (default random /hooks/<token>)")
    .option("--secret <whsec>", "primary whsec_ signing secret (or UPLINK_WEBHOOK_SECRET; auto-generated if omitted)")
    .option("--secret-file <path>", "read primary whsec_ signing secret from a file")
    .option("--old-secret <whsec...>", "additional prior whsec_ signing secret(s) accepted during key rotation")
    .option("--state-file <path>", "persist replay-guard deduplication state atomically across restarts")
    .option("--well-known", "serve GET /.well-known/mcp-webhook-receiver.json")
    .option("--exec <command>", "shell command to wake sequentially on each verified event (non-zero exit returns HTTP 503 for retry)")
    .option("--once", "exit cleanly after handling one verified event")
    .option("--max-events <n>", "exit cleanly after handling this many verified events")
    .action(
      async (options: {
        host: string;
        port: string;
        path?: string;
        secret?: string;
        secretFile?: string;
        oldSecret?: string[];
        stateFile?: string;
        wellKnown?: boolean;
        exec?: string;
        once?: boolean;
        maxEvents?: string;
      }) => {
        const portNum = Number(options.port);
        const maxEvents =
          options.maxEvents !== undefined ? Number(options.maxEvents) : options.once ? 1 : undefined;
        const { signal, cleanup } = makeStopSignal();
        try {
          await runWebhookReceiverCli({
            host: options.host,
            port: portNum,
            ...(options.path ? { path: options.path } : {}),
            ...(options.secret ? { secret: options.secret } : {}),
            ...(options.secretFile ? { secretFile: options.secretFile } : {}),
            ...(options.oldSecret?.length ? { oldSecrets: options.oldSecret } : {}),
            ...(options.stateFile ? { stateFile: options.stateFile } : {}),
            ...(options.wellKnown ? { wellKnown: true } : {}),
            ...(options.exec ? { exec: options.exec } : {}),
            ...(maxEvents !== undefined ? { maxEvents } : {}),
            json: json(),
            signal,
            env,
            stdout: out,
            stderr: err,
          });
        } finally {
          cleanup();
        }
      },
    );

  program
    .command("guide")
    .description("Where an agent starts: the functions most work needs, and how they fit together")
    .action(() => out(`${CLI_GUIDE}\n`));

  program
    .command("login")
    .description(
      "Sign in as yourself in the browser (Clerk), and save this computer's sign-in for later commands and uplink-mcp. With --key, save an agent key instead",
    )
    .option("--url <site url>", `the Convex deployment's site URL (default: UPLINK_URL, or the one saved${BUILT_IN_URL ? `, else ${BUILT_IN_URL}` : ""})`)
    .option("--key <agent key>", "save an agent key instead of signing in as yourself")
    .option("--device", "sign in on another device with a code, for a computer with no browser")
    .option("--no-browser", "print the sign-in link instead of opening the browser")
    .option("--name <name>", "what to call this computer's sign-in (default: its host name)")
    .action(async (options: { url?: string; key?: string; device?: boolean; browser: boolean; name?: string }) => {
      const saved = await readSavedConfig(env);
      const url = siteUrl(options.url, saved.url);

      // A sign-in this computer is about to forget is revoked, so it can't outlive the file.
      if (options.key !== undefined) {
        const path = await saveReplacing(saved, { url, key: options.key });
        out(`Saved to ${path}\n`);
        return;
      }

      const result = await signInFromCli({
        url,
        fetch: io.fetch ?? ((input, init) => globalThis.fetch(input, init)),
        name: options.name?.trim() || hostname(),
        method: options.device ? "device" : "browser",
        ...(options.browser && !options.device ? { openBrowser: io.openBrowser ?? openInBrowser } : {}),
        say: err,
        ...(io.sleep ? { sleep: io.sleep } : {}),
      });
      const path = await saveReplacing(saved, { url, signIn: result.token });
      const { person, signInId, expiresAt } = result;
      out(
        json()
          ? `${JSON.stringify({ signInId, expiresAt, person })}\n`
          : `Signed in as ${person.name}${person.email ? ` (${person.email})` : ""}. This computer's sign-in lasts until ${day(expiresAt)}; \`uplink logout\` ends it.\nSaved to ${path}\n`,
      );
    });

  program
    .command("logout")
    .description(
      "Sign this computer out: revoke its sign-in in the room and forget it (or forget a saved agent key). Also revokes sign-ins it replaced but couldn't revoke then",
    )
    .option("--pending", "only revoke the sign-ins this computer replaced but couldn't revoke then, and stay signed in")
    .action(async (options: { pending?: boolean }) => {
      const saved = await readSavedConfig(env);
      const note = env.UPLINK_AGENT_KEY ? "\nUPLINK_AGENT_KEY is still set in this shell, and commands still use it." : "";
      const earlier = saved.unrevoked ?? [];
      const stillWork = (n: number) =>
        `${plural(n, "sign-in")} couldn't be revoked because the room didn't answer, and still work until they expire (at most 30 days). Run \`uplink logout --pending\` to try again.`;

      if (options.pending) {
        if (!earlier.length) return out("No replaced sign-ins are waiting to be revoked.\n");
        const left = await revokeAll(earlier);
        await saveConfig(env, { ...saved, unrevoked: left });
        if (left.length) throw new CliError("revoke_failed", `${left.length} of ${plural(earlier.length, "replaced sign-in")}: ${stillWork(left.length)}`);
        return out(`Revoked ${plural(earlier.length, "replaced sign-in")}.\n`);
      }

      if (!saved.signIn && !saved.key && !earlier.length) return out(`Not signed in on this computer.${note}\n`);
      let left = await revokeAll(earlier);
      const said: string[] = [];
      if (saved.signIn) {
        const told = saved.url ? await revokeSignIn(saved.url, saved.signIn) : false;
        if (!told && saved.url) left = [...left, { url: saved.url, signIn: saved.signIn }];
        said.push(told ? "Signed out: this computer's sign-in is revoked." : "Forgot this computer's sign-in.");
      } else if (saved.key) {
        said.push(`Removed the agent key from ${configPath(env)}. It still works wherever else it's used, until it's revoked in the app.`);
      }
      const revokedEarlier = earlier.length - left.filter((entry) => earlier.includes(entry)).length;
      if (revokedEarlier) said.push(`Revoked ${plural(revokedEarlier, "replaced sign-in")}.`);
      await saveConfig(env, { url: saved.url, unrevoked: left });
      if (left.length) throw new CliError("revoke_failed", `${said.join(" ")} But ${stillWork(left.length)}${note}`);
      out(`${said.join(" ")}${note}\n`);
    });

  program
    .command("whoami")
    .description("Who the saved sign-in or agent key acts as, and in which teams")
    .action(async () => {
      const client = await makeClient();
      if (isCliSignInToken(client.key)) {
        const me = (await client.call("people.me")) as {
          name: string;
          email?: string;
          teams: { teamId: string; name: string; role: string }[];
          signIn?: { name: string; expiresAt: number };
        };
        if (json()) return out(`${JSON.stringify(me)}\n`);
        const where = me.signIn ? `, signed in on this computer as "${me.signIn.name}" until ${day(me.signIn.expiresAt)}` : "";
        const teams = me.teams.length
          ? `Teams:\n${me.teams.map((t) => `  ${t.name} (${t.role}), teamId ${t.teamId}`).join("\n")}`
          : "No team yet. Account functions (uplink people ...) work; team functions need an invite to a team.";
        return out(`${me.name}${me.email ? ` (${me.email})` : ""}${where}.\n${teams}\n`);
      }
      const me = (await client.call("members.me")) as {
        name: string;
        kind: string;
        team: { name: string };
        addedBy?: { name: string };
        key?: { name: string };
        scopes?: { scope: string }[];
      };
      if (json()) return out(`${JSON.stringify(me)}\n`);
      const scopes = me.scopes ? ` Its scopes: ${me.scopes.map((s) => s.scope).join(", ")}.` : "";
      out(`${me.name}, ${me.kind === "agent" ? "an agent" : "a member"} in ${me.team.name}${me.addedBy ? `, added by ${me.addedBy.name}` : ""}.${me.key ? ` Agent key "${me.key.name}".` : ""}${scopes}\n`);
    });

  program
    .command("functions")
    .description("List the Room API functions: name, kind, scope and description")
    .action(async () => {
      const { functions } = await (await makeClient()).functions();
      out(json() ? `${JSON.stringify(functions)}\n` : renderFunctions(functions));
    });

  program
    .command("call <fn> [pairs...]")
    .description("Call any Room API function: uplink call tasks.create title='Fix login'")
    .option("--args <json>", "arguments as a JSON object; key=value pairs override it")
    .action(async (fn: string, pairs: string[], options: { args?: string }) => {
      const args = parseArgsJson(options.args);
      if (pairs.length > 0) {
        // The catalog tells us which values are strings and which are numbers.
        const properties = await (
          await makeClient()
        )
          .functions()
          .then((c) => c.functions.find((f) => f.name === fn))
          .then((f) => (f ? inputProperties(f) : {}))
          .catch(() => ({}) as Record<string, JsonSchema>);
        applyPairs(args, pairs, properties);
      }
      await callFunction(fn, args);
    });

  program
    .command("upload <file>")
    .description(
      "Upload a file to attach to a message. Prints { uploadId, storageId, name }: pass it in messages.post --attachments '[...]'",
    )
    .option("--name <name>", "the name to show (default: the file's own name)")
    .option("--type <content type>", "the content type (default: from the extension)")
    .option("--team-id <teamId>", TEAM_ID_HELP)
    .action(async (file: string, options: { name?: string; type?: string; teamId?: string }) => {
      let bytes: Uint8Array;
      try {
        bytes = new Uint8Array(await readFile(file));
      } catch (error) {
        throw new CliError("usage", `Could not read ${file}: ${(error as Error).message}`);
      }
      const name = options.name ?? basename(file);
      const uploaded = await (await makeClient()).upload(bytes, name, options.type, teamOption(options.teamId));
      out(renderResult(uploaded, json()));
    });

  program
    .command("run-in-terminal <terminalId> <command...>")
    .description(
      "Run one command in a terminal you drive (from `uplink runs start --harness shell`) and print what it printed, as plain text. Waits until the terminal ends, the shell's prompt is back, the output is quiet for --idle-ms, or --wait-ms passes. The command's own flags pass through (uplink run-in-terminal ID node --version); put -- before a command that itself uses --json, --wait-ms, --idle-ms or --team-id. Several arguments are quoted for a POSIX shell (macOS, Linux), so each reaches the command as one: uplink run-in-terminal ID node -e \"console.log('hello world')\". To use the machine's shell features (globs, pipes, $VAR), or on a Windows machine, pass the whole command as one quoted argument: uplink run-in-terminal ID 'ls *.js | wc -l'. `exit 0` ends the shell and prints the run's state.",
    )
    .option("--wait-ms <ms>", "the longest to wait (default 30000, at most 600000)")
    .option("--idle-ms <ms>", "stop once the output has been quiet this long (default 2000)")
    .option("--team-id <teamId>", TERMINAL_TEAM_ID_HELP)
    // The command's own flags (node --version, ls -la) are part of it, not this tool's options.
    // Put -- before a command that itself uses --json, --wait-ms, --idle-ms or --team-id.
    .allowUnknownOption()
    .action(async (terminalId: string, words: string[], options: { waitMs?: string; idleMs?: string; teamId?: string }) => {
      const number = (raw: string | undefined, flag: string) => {
        if (raw === undefined) return undefined;
        const n = Number(raw);
        if (!Number.isFinite(n)) throw new CliError("usage", `${flag} must be a number of milliseconds.`);
        return n;
      };
      const waitMs = number(options.waitMs, "--wait-ms");
      const idleMs = number(options.idleMs, "--idle-ms");
      const result = await runInTerminal(await makeClient(), {
        terminalId,
        command: commandLine(words),
        ...teamOption(options.teamId),
        ...(waitMs !== undefined ? { waitMs } : {}),
        ...(idleMs !== undefined ? { idleMs } : {}),
      });
      out(json() ? `${JSON.stringify(result)}\n` : renderTerminalResult(result, terminalId));
    });

  program
    .command("wait-for-terminal <terminalId>")
    .description(
      "Wait for a terminal to end, such as one `uplink runs start ... command=...` opened, and print everything it printed, as plain text, then its exit code.",
    )
    .option("--wait-ms <ms>", "the longest to wait (default 60000, at most 600000)")
    .option("--after-seq <seq>", "print only what came after this cursor")
    .option("--after-offset <offset>", "with --after-seq, the cursorOffset an earlier result returned")
    .option("--team-id <teamId>", TERMINAL_TEAM_ID_HELP)
    .action(async (terminalId: string, options: { waitMs?: string; afterSeq?: string; afterOffset?: string; teamId?: string }) => {
      const waitMs = options.waitMs === undefined ? undefined : Number(options.waitMs);
      const afterSeq = options.afterSeq === undefined ? undefined : Number(options.afterSeq);
      const afterOffset = options.afterOffset === undefined ? undefined : Number(options.afterOffset);
      if ([waitMs, afterSeq, afterOffset].some((n) => n !== undefined && !Number.isFinite(n))) {
        throw new CliError("usage", "--wait-ms, --after-seq and --after-offset take numbers.");
      }
      const result = await waitForTerminal(await makeClient(), {
        terminalId,
        ...teamOption(options.teamId),
        ...(waitMs !== undefined ? { waitMs } : {}),
        ...(afterSeq !== undefined ? { afterSeq } : {}),
        ...(afterOffset !== undefined ? { afterOffset } : {}),
      });
      out(json() ? `${JSON.stringify(result)}\n` : renderTerminalResult(result, terminalId));
    });

  program
    .command("wait-for-runs [runIds...]")
    .description(
      "Wait until a run you follow changes state: the runs you drive or started, or the runIds you name. Prints changed run snapshots and the timestamp cursor to resume with --after. Changes at that timestamp may be missed; use runs get to confirm the current state.",
    )
    .option("--after <cursor>", "the cursor an earlier wait printed (default: wait from now)")
    .option("--wait-ms <ms>", "the longest to wait (default 50000, at most 600000)")
    .option("--team-id <teamId>", "the team, when you're in several")
    .action(async (runIds: string[], options: { after?: string; waitMs?: string; teamId?: string }) => {
      const after = options.after === undefined ? undefined : Number(options.after);
      const waitMs = options.waitMs === undefined ? undefined : Number(options.waitMs);
      if ([after, waitMs].some((n) => n !== undefined && !Number.isFinite(n))) throw new CliError("usage", "--after and --wait-ms take numbers.");
      const result = await waitForRuns(await makeClient(), {
        ...(runIds.length ? { runIds } : {}),
        ...(after !== undefined ? { after } : {}),
        ...(waitMs !== undefined ? { waitMs } : {}),
        ...(options.teamId ? { teamId: options.teamId } : {}),
      });
      out(`${JSON.stringify(result, null, json() ? undefined : 2)}\n`);
    });

  const makeStopSignal = (): { signal: AbortSignal; cleanup: () => void } => {
    if (io.signal) return { signal: io.signal, cleanup: () => {} };
    const ac = new AbortController();
    const onStop = () => ac.abort();
    process.once("SIGINT", onStop);
    process.once("SIGTERM", onStop);
    return {
      signal: ac.signal,
      cleanup: () => {
        process.off("SIGINT", onStop);
        process.off("SIGTERM", onStop);
      },
    };
  };

  // Output a joined run or durable event stream acknowledges once written (ADR 0032): it settles when the stream has it.
  const written = (stream: NodeJS.WriteStream, own: ((text: string) => void) | undefined) => async (text: string) => {
    if (own) return own(text);
    await new Promise<void>((resolve, reject) => stream.write(text, (error) => (error ? reject(error) : resolve())));
  };
  const writeOut = written(process.stdout, io.stdout);

  type LocalEventStreamSetup = {
    savedState?: LocalEventsPersistedState;
    stateStore?: LocalEventsStateStore;
    channelId?: string;
    after?: string;
    afterMessageId?: string;
    skipMessageIds?: Set<string>;
    filter?: EventFilter;
    threadResolved: boolean;
    explicitAfter: boolean;
    reuseSavedSeen: boolean;
  };

  async function resolveLocalEventsCaller(
    client: RoomClient,
    name: PersistentLocalEventName,
    params: { teamId?: string; pairId?: string; signal?: AbortSignal },
  ): Promise<{ memberId: string; teamId?: string }> {
    const callOpts = params.signal ? { signal: params.signal } : {};
    if (name === "room.pair.message") {
      const pair = (await client.call("pairs.get", { pairId: params.pairId }, callOpts)) as {
        people?: Array<{ id?: string; you?: boolean }>;
        agents?: Array<{ id?: string; you?: boolean }>;
        runs?: Array<{ id?: string; you?: boolean }>;
      } | null;
      const agent = pair?.agents?.find((entry) => entry.you && typeof entry.id === "string" && entry.id);
      if (agent?.id) return { memberId: `pair-agent:${agent.id}` };
      const person = pair?.people?.find((entry) => entry.you && typeof entry.id === "string" && entry.id);
      if (person?.id) return { memberId: `pair-person:${person.id}` };
      const run = pair?.runs?.find((entry) => entry.you && typeof entry.id === "string" && entry.id);
      if (run?.id) return { memberId: `pair-run:${run.id}` };
      throw new RoomApiError(
        "unauthorized",
        "Could not determine authenticated Pair participant identity for --state-file.",
        401,
      );
    }
    const me = (await client.call("members.me", teamOption(params.teamId), callOpts)) as {
      memberId?: string;
      team?: { teamId?: string };
    } | null;
    if (typeof me?.memberId !== "string" || !me.memberId.trim()) {
      throw new RoomApiError(
        "unauthorized",
        "Could not determine authenticated member identity for --state-file.",
        401,
      );
    }
    const resolvedTeamId =
      typeof me.team?.teamId === "string" && me.team.teamId.trim()
        ? me.team.teamId.trim()
        : params.teamId;
    return {
      memberId: me.memberId.trim(),
      ...(resolvedTeamId ? { teamId: resolvedTeamId } : {}),
    };
  }

  async function prepareLocalEventStream(
    client: RoomClient,
    params: {
      name: LocalMcpEventName;
      stateFile?: string;
      teamId?: string;
      channel?: string;
      pair?: string;
      runIds?: readonly string[];
      after?: string;
      afterMessage?: string;
      filter?: EventFilter;
      resolveAnchors?: boolean;
      signal?: AbortSignal;
    },
  ): Promise<LocalEventStreamSetup> {
    let trimmedStateFile: string | undefined;
    if (params.stateFile !== undefined) {
      trimmedStateFile = params.stateFile.trim();
      if (!trimmedStateFile) {
        throw new CliError("usage", "--state-file must be a non-empty file path.");
      }
      if (params.name === "room.task.changed") {
        throw new CliError(
          "usage",
          "--state-file is not supported with --tasks (room.task.changed is a live push-only stream without cursor replay).",
        );
      }
      try {
        await preflightLocalEventsStateFile(trimmedStateFile, {
          url: client.url,
          name: params.name,
        });
      } catch (error) {
        throw new CliError("usage", error instanceof Error ? error.message : String(error));
      }
    }

    let resolvedChannelId = params.channel;
    let resolvedAfter = params.after;
    let skipMessageIds: Set<string> | undefined;
    let effectiveFilter = params.filter;
    let threadResolved = false;
    let channelSource: "--channel" | "--after-message" = "--channel";
    const shouldResolveAnchors = Boolean(trimmedStateFile || params.resolveAnchors);

    if (shouldResolveAnchors) {
      if (params.afterMessage !== undefined) {
        const resolved = await resolveAfterMessageAnchor(client, {
          messageId: params.afterMessage,
          ...(resolvedChannelId ? { channelId: resolvedChannelId } : {}),
          ...teamOption(params.teamId),
          ...(params.signal ? { signal: params.signal } : {}),
        });
        resolvedChannelId = resolved.channelId;
        if (!params.channel) channelSource = "--after-message";
        resolvedAfter = resolved.cursor;
        skipMessageIds = new Set([params.afterMessage.trim(), resolved.anchorMessageId]);
      }
      if (params.filter?.threadId !== undefined) {
        const resolvedThread = await resolveThreadFilter(client, {
          threadId: params.filter.threadId,
          ...(resolvedChannelId ? { channelId: resolvedChannelId, channelSource } : {}),
          ...teamOption(params.teamId),
          ...(params.signal ? { signal: params.signal } : {}),
        });
        resolvedChannelId = resolvedThread.channelId;
        effectiveFilter = { ...params.filter, threadId: resolvedThread.rootMessageId };
        threadResolved = true;
      }
    }

    let savedState: LocalEventsPersistedState | undefined;
    let stateStore: LocalEventsStateStore | undefined;
    if (trimmedStateFile !== undefined) {
      const persistentName = params.name as PersistentLocalEventName;
      const caller = await resolveLocalEventsCaller(client, persistentName, {
        ...(params.teamId ? { teamId: params.teamId } : {}),
        ...(params.pair ? { pairId: params.pair } : {}),
        ...(params.signal ? { signal: params.signal } : {}),
      });
      const scope = buildLocalEventsScope({
        url: client.url,
        name: persistentName,
        memberId: caller.memberId,
        ...(caller.teamId ? { teamId: caller.teamId } : {}),
        ...(resolvedChannelId ? { channelId: resolvedChannelId } : {}),
        ...(params.pair ? { pairId: params.pair } : {}),
        ...(params.runIds?.length ? { runIds: params.runIds } : {}),
        ...(effectiveFilter ? { filter: effectiveFilter } : {}),
      });
      try {
        savedState = await loadLocalEventsState(trimmedStateFile, scope);
      } catch (error) {
        throw new CliError("usage", error instanceof Error ? error.message : String(error));
      }
      stateStore = new LocalEventsStateStore(trimmedStateFile, scope);
    }

    const explicitAfter = params.after !== undefined || params.afterMessage !== undefined;
    const effectiveAfter = explicitAfter ? resolvedAfter : (savedState?.cursor ?? undefined);
    const reuseSavedSeen = Boolean(
      savedState &&
        (!explicitAfter || (resolvedAfter !== undefined && resolvedAfter === savedState.cursor)),
    );

    return {
      ...(savedState ? { savedState } : {}),
      ...(stateStore ? { stateStore } : {}),
      ...(resolvedChannelId ? { channelId: resolvedChannelId } : {}),
      ...(effectiveAfter !== undefined ? { after: effectiveAfter } : {}),
      ...(!shouldResolveAnchors && params.afterMessage !== undefined ? { afterMessageId: params.afterMessage } : {}),
      ...(skipMessageIds ? { skipMessageIds } : {}),
      ...(effectiveFilter ? { filter: effectiveFilter } : {}),
      threadResolved,
      explicitAfter,
      reuseSavedSeen,
    };
  }

  type MultiLocalEventStreamsSetup = {
    savedState?: MultiStreamEventsPersistedState;
    stateStore?: MultiStreamEventsStateStore;
    channelId?: string;
    afterByStream: Partial<Record<LocalMcpEventName, string>>;
    afterMessageId?: string;
    skipMessageIds?: Set<string>;
    filtersByStream: Map<LocalMcpEventName, EventFilter>;
    threadResolved: boolean;
    explicitAfterStreams: Set<LocalMcpEventName>;
    reuseSavedSeenByStream: Map<LocalMcpEventName, boolean>;
  };

  async function prepareMultiLocalEventStreams(
    client: RoomClient,
    params: {
      names: readonly LocalMcpEventName[];
      stateFile?: string;
      teamId?: string;
      channel?: string;
      pair?: string;
      runIds?: readonly string[];
      afterByStream: Partial<Record<LocalMcpEventName, string>>;
      afterMessage?: string;
      filtersByStream: ReadonlyMap<LocalMcpEventName, EventFilter>;
      resolveAnchors?: boolean;
      signal?: AbortSignal;
    },
  ): Promise<MultiLocalEventStreamsSetup> {
    let trimmedStateFile: string | undefined;
    if (params.stateFile !== undefined) {
      trimmedStateFile = params.stateFile.trim();
      if (!trimmedStateFile) {
        throw new CliError("usage", "--state-file must be a non-empty file path.");
      }
      if (params.names.includes("room.task.changed")) {
        throw new CliError(
          "usage",
          "--state-file is not supported with room.task.changed (live push-only stream without cursor replay).",
        );
      }
      try {
        await preflightMultiStreamEventsStateFile(trimmedStateFile, {
          url: client.url,
          names: params.names as PersistentLocalEventName[],
        });
      } catch (error) {
        throw new CliError("usage", error instanceof Error ? error.message : String(error));
      }
    }

    let resolvedChannelId = params.channel;
    const resolvedAfterByStream: Partial<Record<LocalMcpEventName, string>> = { ...params.afterByStream };
    let skipMessageIds: Set<string> | undefined;
    const effectiveFilters = new Map<LocalMcpEventName, EventFilter>(params.filtersByStream);
    let threadResolved = false;
    let channelSource: "--channel" | "--after-message" = "--channel";
    const shouldResolveAnchors = Boolean(trimmedStateFile || params.resolveAnchors);

    if (shouldResolveAnchors && params.names.includes("room.message.addressed")) {
      if (params.afterMessage !== undefined) {
        const resolved = await resolveAfterMessageAnchor(client, {
          messageId: params.afterMessage,
          ...(resolvedChannelId ? { channelId: resolvedChannelId } : {}),
          ...teamOption(params.teamId),
          ...(params.signal ? { signal: params.signal } : {}),
        });
        resolvedChannelId = resolved.channelId;
        if (!params.channel) channelSource = "--after-message";
        resolvedAfterByStream["room.message.addressed"] = resolved.cursor;
        skipMessageIds = new Set([params.afterMessage.trim(), resolved.anchorMessageId]);
      }
      const msgFilter = effectiveFilters.get("room.message.addressed");
      if (msgFilter?.threadId !== undefined) {
        const resolvedThread = await resolveThreadFilter(client, {
          threadId: msgFilter.threadId,
          ...(resolvedChannelId ? { channelId: resolvedChannelId, channelSource } : {}),
          ...teamOption(params.teamId),
          ...(params.signal ? { signal: params.signal } : {}),
        });
        resolvedChannelId = resolvedThread.channelId;
        effectiveFilters.set("room.message.addressed", { ...msgFilter, threadId: resolvedThread.rootMessageId });
        threadResolved = true;
      }
    }

    let savedState: MultiStreamEventsPersistedState | undefined;
    let stateStore: MultiStreamEventsStateStore | undefined;
    if (trimmedStateFile !== undefined) {
      const persistentNames = params.names as PersistentLocalEventName[];
      const teamCaller = await resolveLocalEventsCaller(client, "room.message.addressed", {
        ...(params.teamId ? { teamId: params.teamId } : {}),
        ...(params.signal ? { signal: params.signal } : {}),
      });
      let pairMemberId: string | undefined;
      if (persistentNames.includes("room.pair.message")) {
        const pairCaller = await resolveLocalEventsCaller(client, "room.pair.message", {
          ...(params.pair ? { pairId: params.pair } : {}),
          ...(params.signal ? { signal: params.signal } : {}),
        });
        pairMemberId = pairCaller.memberId;
      }
      const persistentFilters = new Map<PersistentLocalEventName, EventFilter>();
      for (const streamName of persistentNames) {
        const f = effectiveFilters.get(streamName);
        if (f) persistentFilters.set(streamName, f);
      }
      const scope = buildMultiStreamEventsScope({
        url: client.url,
        names: persistentNames,
        memberId: teamCaller.memberId,
        ...(pairMemberId ? { pairMemberId } : {}),
        ...(teamCaller.teamId ? { teamId: teamCaller.teamId } : {}),
        ...(resolvedChannelId ? { channelId: resolvedChannelId } : {}),
        ...(params.pair ? { pairId: params.pair } : {}),
        ...(params.runIds?.length ? { runIds: params.runIds } : {}),
        filtersByStream: persistentFilters,
      });
      try {
        savedState = await loadMultiStreamEventsState(trimmedStateFile, scope);
      } catch (error) {
        throw new CliError("usage", error instanceof Error ? error.message : String(error));
      }
      stateStore = new MultiStreamEventsStateStore(trimmedStateFile, scope);
    }

    const explicitAfterStreams = new Set<LocalMcpEventName>();
    const effectiveAfterByStream: Partial<Record<LocalMcpEventName, string>> = {};
    const reuseSavedSeenByStream = new Map<LocalMcpEventName, boolean>();
    const unanchoredStreams: PersistentLocalEventName[] = [];
    for (const streamName of params.names) {
      const isExplicit =
        params.afterByStream[streamName] !== undefined ||
        (streamName === "room.message.addressed" && params.afterMessage !== undefined);
      if (isExplicit) explicitAfterStreams.add(streamName);
      const savedCursor =
        savedState && streamName !== "room.task.changed"
          ? (savedState.cursors[streamName] ?? null)
          : null;
      const effective = isExplicit ? resolvedAfterByStream[streamName] : (savedCursor ?? undefined);
      if (effective !== undefined) {
        effectiveAfterByStream[streamName] = effective;
      } else if (trimmedStateFile !== undefined && streamName !== "room.task.changed") {
        unanchoredStreams.push(streamName);
      }
      const reuseSaved = Boolean(
        savedState &&
          (!isExplicit ||
            (resolvedAfterByStream[streamName] !== undefined &&
              resolvedAfterByStream[streamName] === savedCursor)),
      );
      reuseSavedSeenByStream.set(streamName, reuseSaved);
    }

    if (unanchoredStreams.length > 0) {
      // Establish a durable baseline for every unanchored stream before starting live delivery so a
      // fast winning stream can never abort a sibling baseline and persist `null` into `--state-file`.
      const baselines = await Promise.all(
        unanchoredStreams.map(async (streamName) => {
          const streamArgs: Record<string, unknown> =
            streamName === "room.pair.message"
              ? params.pair
                ? { pairId: params.pair }
                : {}
              : streamName === "room.run.changed"
                ? {
                    ...teamOption(params.teamId),
                    ...(params.runIds?.length ? { runIds: params.runIds } : {}),
                  }
                : {
                    ...teamOption(params.teamId),
                    ...(resolvedChannelId ? { channelId: resolvedChannelId } : {}),
                  };
          const res = await pollRoomEvents(client, {
            name: streamName,
            arguments: streamArgs,
            cursor: null,
            ...(params.signal ? { signal: params.signal } : {}),
          });
          return [streamName, res.cursor] as const;
        }),
      );
      for (const [streamName, cursor] of baselines) {
        effectiveAfterByStream[streamName] = cursor;
      }
    }

    return {
      ...(savedState ? { savedState } : {}),
      ...(stateStore ? { stateStore } : {}),
      ...(resolvedChannelId ? { channelId: resolvedChannelId } : {}),
      afterByStream: effectiveAfterByStream,
      ...(!shouldResolveAnchors && params.afterMessage !== undefined ? { afterMessageId: params.afterMessage } : {}),
      ...(skipMessageIds ? { skipMessageIds } : {}),
      filtersByStream: effectiveFilters,
      threadResolved,
      explicitAfterStreams,
      reuseSavedSeenByStream,
    };
  }

  function resolveEventTarget(options: {
    channel?: string;
    runs?: boolean;
    runId?: string[];
    pair?: string;
    tasks?: boolean;
    project?: string;
    ready?: boolean;
    after?: string;
    afterMessage?: string;
  }): LocalMcpEventName {
    const wantsRuns = Boolean(options.runs || options.runId?.length);
    const wantsTasks = Boolean(options.tasks);
    if ((options.project !== undefined || options.ready) && !wantsTasks) {
      throw new CliError("usage", "--project and --ready require --tasks.");
    }
    if (options.project !== undefined && !options.project.trim()) {
      throw new CliError("usage", "--project must be a non-empty projectId.");
    }
    if (wantsTasks) {
      if (options.pair || wantsRuns || options.channel) {
        throw new CliError("usage", "--tasks cannot be combined with --channel, --pair, --runs, or --run-id.");
      }
      if (options.after !== undefined) {
        throw new CliError(
          "usage",
          "--after is not supported with --tasks (room.task.changed is a live push-only stream without historical replay).",
        );
      }
      if (options.afterMessage !== undefined) {
        throw new CliError("usage", "--after-message cannot be combined with --tasks.");
      }
      return "room.task.changed";
    }
    if (options.pair && (wantsRuns || options.channel)) {
      throw new CliError("usage", "--pair cannot be combined with --channel, --runs, or --run-id.");
    }
    if (options.channel && wantsRuns) {
      throw new CliError("usage", "--channel cannot be combined with --runs or --run-id.");
    }
    if (options.afterMessage !== undefined) {
      if (options.after !== undefined) {
        throw new CliError("usage", "--after-message cannot be combined with --after.");
      }
      if (options.pair) {
        throw new CliError("usage", "--after-message cannot be combined with --pair.");
      }
      if (wantsRuns) {
        throw new CliError("usage", "--after-message cannot be combined with --runs or --run-id.");
      }
      if (!options.afterMessage.trim()) {
        throw new CliError("usage", "--after-message must be a non-empty messageId.");
      }
    }
    if (options.pair) return "room.pair.message";
    if (wantsRuns) return "room.run.changed";
    return "room.message.addressed";
  }

  function collectCsvValues(value: string, previous: string[] = []): string[] {
    return [...previous, ...value.split(",").map((part) => part.trim()).filter(Boolean)];
  }

  function resolveEventStreams(options: {
    event?: string[];
    channel?: string;
    runs?: boolean;
    runId?: string[];
    pair?: string;
    tasks?: boolean;
    project?: string;
    ready?: boolean;
    after?: string[];
    afterMessage?: string;
    stateFile?: string;
  }): { names: LocalMcpEventName[]; afterByStream: Partial<Record<LocalMcpEventName, string>> } {
    let names: LocalMcpEventName[];
    const hasAfter = Boolean(options.after && options.after.length > 0);
    if (options.event && options.event.length > 0) {
      if (options.runs || options.tasks) {
        throw new CliError(
          "usage",
          "Specify stream names with --event (e.g. --event messages,runs,tasks) without --runs or --tasks.",
        );
      }
      const parsed: LocalMcpEventName[] = [];
      for (const raw of options.event) {
        const mapped = parseEventStreamName(raw);
        if (!mapped) {
          throw new CliError(
            "usage",
            `Unknown --event "${raw}". Expected one of: messages, runs, tasks, pair (or full room.* event names).`,
          );
        }
        if (!parsed.includes(mapped)) parsed.push(mapped);
      }
      if (parsed.length === 0) {
        throw new CliError("usage", "--event requires at least one stream name.");
      }
      const hasMessages = parsed.includes("room.message.addressed");
      const hasRuns = parsed.includes("room.run.changed");
      const hasTasks = parsed.includes("room.task.changed");
      const hasPair = parsed.includes("room.pair.message");
      if ((options.project !== undefined || options.ready) && !hasTasks) {
        throw new CliError("usage", "--project and --ready require tasks in --event.");
      }
      if (options.project !== undefined && !options.project.trim()) {
        throw new CliError("usage", "--project must be a non-empty projectId.");
      }
      if (hasPair && !options.pair) {
        throw new CliError("usage", "--event pair requires --pair <pairId>.");
      }
      if (options.pair && !hasPair) {
        throw new CliError("usage", "--pair requires pair in --event.");
      }
      if (options.runId?.length && !hasRuns) {
        throw new CliError("usage", "--run-id requires runs in --event.");
      }
      if (options.channel && !hasMessages) {
        throw new CliError("usage", "--channel requires messages in --event.");
      }
      if (options.afterMessage !== undefined) {
        if (!hasMessages) {
          throw new CliError("usage", "--after-message requires messages in --event.");
        }
        if (!options.afterMessage.trim()) {
          throw new CliError("usage", "--after-message must be a non-empty messageId.");
        }
      }
      names = parsed;
    } else {
      const single = resolveEventTarget({
        ...(options.channel !== undefined ? { channel: options.channel } : {}),
        ...(options.runs !== undefined ? { runs: options.runs } : {}),
        ...(options.runId !== undefined ? { runId: options.runId } : {}),
        ...(options.pair !== undefined ? { pair: options.pair } : {}),
        ...(options.tasks !== undefined ? { tasks: options.tasks } : {}),
        ...(options.project !== undefined ? { project: options.project } : {}),
        ...(options.ready !== undefined ? { ready: options.ready } : {}),
        ...(hasAfter ? { after: options.after![0] } : {}),
        ...(options.afterMessage !== undefined ? { afterMessage: options.afterMessage } : {}),
      });
      names = [single];
    }

    let afterByStream: Partial<Record<LocalMcpEventName, string>> = {};
    if (hasAfter) {
      try {
        afterByStream = parseMultiStreamAfter(options.after!, names);
      } catch (error) {
        if (error instanceof RoomApiError && error.code === "invalid") {
          throw new CliError("usage", error.message);
        }
        throw error;
      }
    }
    if (options.afterMessage !== undefined && afterByStream["room.message.addressed"] !== undefined) {
      throw new CliError("usage", "--after-message cannot be combined with --after for room.message.addressed.");
    }
    if (names.length > 1 && options.stateFile !== undefined) {
      if (!options.stateFile.trim()) {
        throw new CliError("usage", "--state-file must be a non-empty file path.");
      }
      if (names.includes("room.task.changed")) {
        throw new CliError(
          "usage",
          "--state-file is not supported with room.task.changed (live push-only stream without cursor replay).",
        );
      }
    }
    return { names, afterByStream };
  }

  function resolveEventFiltersForStreams(
    names: readonly LocalMcpEventName[],
    options: {
      thread?: string;
      re?: string;
      from?: string;
      by?: string;
      text?: string;
      reason?: string[];
    },
  ): Map<LocalMcpEventName, EventFilter> {
    if (names.length === 1) {
      const single = resolveEventFilter(names[0]!, options);
      const map = new Map<LocalMcpEventName, EventFilter>();
      if (single) map.set(names[0]!, single);
      return map;
    }
    if (options.thread !== undefined && options.re !== undefined) {
      throw new CliError("usage", "Pass either --thread or --re, not both.");
    }
    if (options.from !== undefined && options.by !== undefined) {
      throw new CliError("usage", "Pass either --from or --by, not both.");
    }
    const threadId = options.thread ?? options.re;
    const from = options.from ?? options.by;
    const text = options.text;
    let reasons: AlertReason[] | undefined;
    if (options.reason !== undefined) {
      const normalized: AlertReason[] = [];
      for (const raw of options.reason) {
        const lower = raw.toLowerCase();
        if (!isAlertReason(lower)) {
          throw new CliError(
            "usage",
            `Unknown --reason "${raw}". Expected one of: ${ALERT_REASONS.join(", ")}.`,
          );
        }
        if (!normalized.includes(lower)) normalized.push(lower);
      }
      reasons = normalized;
    }
    const hasMessages = names.includes("room.message.addressed");
    if (threadId !== undefined && !hasMessages) {
      throw new CliError("usage", "threadId (--thread / --re) requires messages in --event.");
    }
    if (reasons?.length && !hasMessages) {
      throw new CliError("usage", "reasons (--reason) requires messages in --event.");
    }
    const map = new Map<LocalMcpEventName, EventFilter>();
    for (const streamName of names) {
      const f: EventFilter =
        streamName === "room.message.addressed"
          ? {
              ...(threadId !== undefined ? { threadId } : {}),
              ...(from !== undefined ? { from } : {}),
              ...(text !== undefined ? { text } : {}),
              ...(reasons?.length ? { reasons } : {}),
            }
          : {
              ...(from !== undefined ? { from } : {}),
              ...(text !== undefined ? { text } : {}),
            };
      if (!hasEventFilter(f)) continue;
      try {
        validateEventFilterForStream(streamName, f);
      } catch (error) {
        if (error instanceof RoomApiError && error.code === "invalid") {
          throw new CliError("usage", error.message);
        }
        throw error;
      }
      map.set(streamName, f);
    }
    return map;
  }

  function buildEventStreamSpecs(
    names: readonly LocalMcpEventName[],
    afterByStream: Partial<Record<LocalMcpEventName, string>>,
    filtersByStream: ReadonlyMap<LocalMcpEventName, EventFilter>,
    options: {
      channel?: string;
      pair?: string;
      runId?: string[];
      project?: string;
      ready?: boolean;
      afterMessage?: string;
      skipMessageIds?: ReadonlySet<string>;
      threadResolved?: boolean;
      seenEventIdsByStream?: ReadonlyMap<LocalMcpEventName, ReadonlySet<string>>;
      teamId?: string;
    },
  ): EventStreamSpec[] {
    return names.map((streamName) => {
      const streamFilter = filtersByStream.get(streamName);
      const streamAfter = afterByStream[streamName];
      const streamSeen = options.seenEventIdsByStream?.get(streamName);
      return {
        name: streamName,
        ...(streamName === "room.message.addressed" && options.channel ? { channelId: options.channel } : {}),
        ...(streamName === "room.pair.message" && options.pair ? { pairId: options.pair } : {}),
        ...(streamName === "room.run.changed" && options.runId?.length ? { runIds: options.runId } : {}),
        ...(streamName === "room.task.changed" && options.project ? { projectId: options.project.trim() } : {}),
        ...(streamName === "room.task.changed" && options.ready ? { readyOnly: true } : {}),
        ...(streamAfter !== undefined ? { after: streamAfter } : {}),
        ...(streamName === "room.message.addressed" && options.afterMessage !== undefined
          ? { afterMessageId: options.afterMessage }
          : {}),
        ...(streamName === "room.message.addressed" && options.skipMessageIds
          ? { skipMessageIds: options.skipMessageIds }
          : {}),
        ...(streamName === "room.message.addressed" && options.threadResolved ? { threadResolved: true } : {}),
        ...(streamSeen ? { seenEventIds: streamSeen } : {}),
        ...(streamFilter ? { filter: streamFilter } : {}),
        ...teamOption(options.teamId),
      };
    });
  }

  function collectCsvReasons(value: string, previous: string[] = []): string[] {
    return [...previous, ...value.split(",").map((part) => part.trim())];
  }

  function resolveEventFilter(
    name: LocalMcpEventName,
    options: {
      thread?: string;
      re?: string;
      from?: string;
      by?: string;
      text?: string;
      reason?: string[];
    },
  ): EventFilter | undefined {
    if (options.thread !== undefined && options.re !== undefined) {
      throw new CliError("usage", "Pass either --thread or --re, not both.");
    }
    if (options.from !== undefined && options.by !== undefined) {
      throw new CliError("usage", "Pass either --from or --by, not both.");
    }
    const threadId = options.thread ?? options.re;
    const from = options.from ?? options.by;
    const text = options.text;
    let reasons: AlertReason[] | undefined;
    if (options.reason !== undefined) {
      const normalized: AlertReason[] = [];
      for (const raw of options.reason) {
        const lower = raw.toLowerCase();
        if (!isAlertReason(lower)) {
          throw new CliError(
            "usage",
            `Unknown --reason "${raw}". Expected one of: ${ALERT_REASONS.join(", ")}.`,
          );
        }
        if (!normalized.includes(lower)) normalized.push(lower);
      }
      reasons = normalized;
    }
    const filter: EventFilter = {
      ...(threadId !== undefined ? { threadId } : {}),
      ...(from !== undefined ? { from } : {}),
      ...(text !== undefined ? { text } : {}),
      ...(reasons?.length ? { reasons } : {}),
    };
    if (!hasEventFilter(filter)) return undefined;
    try {
      validateEventFilterForStream(name, filter);
    } catch (error) {
      if (error instanceof RoomApiError && error.code === "invalid") {
        throw new CliError("usage", error.message);
      }
      throw error;
    }
    return filter;
  }

  program
    .command("wait")
    .description(
      "Wait live (over Convex WebSocket, zero polling) for the next addressed message, Pair message (--pair), run state change (--runs), or task board change (--tasks). Pass the returned cursor as --after next time (or --after-message <messageId> right after messages.post) so events between turns are never missed.",
    )
    .option(
      "--event <streams>",
      "multiplex one or more event streams simultaneously (messages, runs, tasks, pair or room.* names; repeatable or comma-separated)",
      collectCsvValues,
    )
    .option("--channel <channelId>", "only wake on addressed messages in this channel")
    .option("--thread <messageId>", "only wake on addressed messages in this thread (root or reply messageId)")
    .option("--re <messageId>", "alias for --thread")
    .option("--from <author>", "only wake on events from this exact author name, memberId, or run label (leading @ ignored)")
    .option("--by <author>", "alias for --from")
    .option("--text <substring>", "only wake on events whose text, preview, title, or state contains this substring (case-insensitive)")
    .option(
      "--reason <reason>",
      `only wake on addressed messages with this reason (${ALERT_REASONS.join(", ")}); repeatable or comma-separated`,
      collectCsvReasons,
    )
    .option("--pair <pairId>", "wait for messages in this Pair (room.pair.message) instead of team messages")
    .option("--runs", "wait for run state changes (room.run.changed) instead of addressed messages")
    .option("--run-id <runId...>", "with --runs, follow only these runIds")
    .option("--tasks", "wait for task board changes (room.task.changed) instead of addressed messages")
    .option("--project <projectId>", "with --tasks, follow only tasks in this project")
    .option("--ready", "with --tasks, wake only when an open task becomes ready (zero open prerequisite needs)")
    .option(
      "--after <cursor>",
      "cursor from an earlier wait (e.g. addr:42, pair:7, or run:1700000000000); repeatable or comma-separated with --event",
      collectCsvValues,
    )
    .option("--after-message <messageId>", "start after this messageId (from messages.post); scopes to its channel and catches replies posted before waiting")
    .option("--state-file <path>", "JSON file for persisting cursor and seen eventIds across turns (auto-resumes without --after)")
    .option("--timeout <duration>", "how long to wait, e.g. 30s, 2m, 5000ms (default 50s, max 10m)")
    .option("--team-id <teamId>", TEAM_ID_HELP)
    .action(
      async (options: {
        event?: string[];
        channel?: string;
        thread?: string;
        re?: string;
        from?: string;
        by?: string;
        text?: string;
        reason?: string[];
        pair?: string;
        runs?: boolean;
        runId?: string[];
        tasks?: boolean;
        project?: string;
        ready?: boolean;
        after?: string[];
        afterMessage?: string;
        stateFile?: string;
        timeout?: string;
        teamId?: string;
      }) => {
        let timeoutMs: number | undefined;
        if (options.timeout !== undefined) {
          const parsed = parseDurationMs(options.timeout);
          if (parsed === null || parsed <= 0) {
            throw new CliError("usage", '--timeout must be a positive duration like "30s", "2m", or "5000ms".');
          }
          timeoutMs = parsed;
        }
        const { names, afterByStream } = resolveEventStreams(options);
        const filtersByStream = resolveEventFiltersForStreams(names, options);
        const client = await makeClient();
        const { signal, cleanup } = makeStopSignal();
        try {
          if (names.length > 1) {
            const effectiveWaitMs = Math.max(10, Math.min(timeoutMs ?? 50_000, 600_000));
            const waitDeadline = Date.now() + effectiveWaitMs;
            let setup: MultiLocalEventStreamsSetup;
            let streamTimeoutMs = timeoutMs;
            if (options.stateFile !== undefined) {
              const setupAc = new AbortController();
              let setupTimedOut = false;
              const onOuterAbort = () => setupAc.abort();
              if (signal.aborted) setupAc.abort();
              else signal.addEventListener("abort", onOuterAbort, { once: true });
              const setupTimer = setTimeout(() => {
                if (!setupAc.signal.aborted) {
                  setupTimedOut = true;
                  setupAc.abort();
                }
              }, effectiveWaitMs);
              setupTimer.unref?.();
              try {
                setup = await prepareMultiLocalEventStreams(client, {
                  names,
                  stateFile: options.stateFile,
                  ...(options.teamId ? { teamId: options.teamId } : {}),
                  ...(options.channel ? { channel: options.channel } : {}),
                  ...(options.pair ? { pair: options.pair } : {}),
                  ...(options.runId?.length ? { runIds: options.runId } : {}),
                  afterByStream,
                  ...(options.afterMessage !== undefined ? { afterMessage: options.afterMessage } : {}),
                  filtersByStream,
                  signal: setupAc.signal,
                });
              } catch (error) {
                if (setupTimedOut) {
                  throw new RoomApiError(
                    "timeout",
                    `Timed out after ${effectiveWaitMs}ms while preparing wait --state-file.`,
                    408,
                  );
                }
                if (signal.aborted) {
                  throw new RoomApiError("cancelled", "Cancelled while preparing wait --state-file.", 499);
                }
                throw error;
              } finally {
                clearTimeout(setupTimer);
                signal.removeEventListener("abort", onOuterAbort);
              }
              const remainingMs = waitDeadline - Date.now();
              if (remainingMs <= 0) {
                throw new RoomApiError(
                  "timeout",
                  `Timed out after ${effectiveWaitMs}ms while preparing wait --state-file.`,
                  408,
                );
              }
              streamTimeoutMs = remainingMs;
            } else {
              setup = await prepareMultiLocalEventStreams(client, {
                names,
                ...(options.teamId ? { teamId: options.teamId } : {}),
                ...(options.channel ? { channel: options.channel } : {}),
                ...(options.pair ? { pair: options.pair } : {}),
                ...(options.runId?.length ? { runIds: options.runId } : {}),
                afterByStream,
                ...(options.afterMessage !== undefined ? { afterMessage: options.afterMessage } : {}),
                filtersByStream,
                signal,
              });
            }
            const seenEventIdsByStream = new Map<LocalMcpEventName, ReadonlySet<string>>();
            if (setup.savedState) {
              for (const streamName of names) {
                if (streamName !== "room.task.changed" && setup.reuseSavedSeenByStream.get(streamName)) {
                  seenEventIdsByStream.set(streamName, new Set(setup.savedState.seenEventIds[streamName] ?? []));
                }
              }
            }
            const specs = buildEventStreamSpecs(names, setup.afterByStream, setup.filtersByStream, {
              ...(setup.channelId ? { channel: setup.channelId } : {}),
              ...(options.pair ? { pair: options.pair } : {}),
              ...(options.runId?.length ? { runId: options.runId } : {}),
              ...(options.project ? { project: options.project } : {}),
              ...(options.ready ? { ready: true } : {}),
              ...(setup.afterMessageId !== undefined ? { afterMessage: setup.afterMessageId } : {}),
              ...(setup.skipMessageIds ? { skipMessageIds: setup.skipMessageIds } : {}),
              ...(setup.threadResolved ? { threadResolved: true } : {}),
              ...(seenEventIdsByStream.size > 0 ? { seenEventIdsByStream } : {}),
              ...(options.teamId ? { teamId: options.teamId } : {}),
            });
            const result = await waitForAnyRoomEvent(client, specs, {
              ...(streamTimeoutMs !== undefined ? { timeoutMs: streamTimeoutMs } : {}),
              ...(io.watchEvents ? { watch: io.watchEvents } : {}),
              signal,
            });
            const cursorList = Object.values(result.cursors).join(", ") || result.cursor;
            const output = json()
              ? `${JSON.stringify(result)}\n`
              : result.events.length > 0
                ? `${result.events.map(formatEventLine).join("\n")}\n`
                : `(${result.stopped} after ${result.waitedMs}ms; cursors ${cursorList})\n`;
            // Deliver and flush stdout BEFORE committing resume state so EPIPE never skips events.
            await writeOut(output);
            if (setup.stateStore && (result.stopped === "events" || result.stopped === "timeout")) {
              const nextCursors: Partial<Record<PersistentLocalEventName, string | null>> = {};
              for (const streamName of setup.stateStore.scope.names) {
                const baseCursor =
                  setup.savedState?.cursors[streamName] ?? setup.afterByStream[streamName] ?? null;
                const isExplicit = setup.explicitAfterStreams.has(streamName);
                const streamEvents = result.events.filter((ev) => ev.name === streamName);
                if (streamEvents.length > 0) {
                  let highestEventCursor = streamEvents[0]!.cursor;
                  for (const ev of streamEvents.slice(1)) {
                    if (shouldAdvanceLocalCursor(highestEventCursor, ev.cursor)) {
                      highestEventCursor = ev.cursor;
                    }
                  }
                  const replayCursor = durableReplayCursorForEvent(streamName, highestEventCursor);
                  nextCursors[streamName] =
                    isExplicit || shouldAdvanceLocalCursor(baseCursor, replayCursor)
                      ? replayCursor
                      : baseCursor;
                } else {
                  const candidate = result.cursors[streamName] ?? null;
                  if (result.stopped === "timeout") {
                    if (candidate !== null) {
                      nextCursors[streamName] =
                        isExplicit || shouldAdvanceLocalCursor(baseCursor, candidate)
                          ? candidate
                          : baseCursor;
                    } else {
                      nextCursors[streamName] = baseCursor;
                    }
                  } else if (isExplicit) {
                    nextCursors[streamName] = setup.afterByStream[streamName] ?? baseCursor;
                  } else {
                    // Never advance a sibling stream's anchor when another stream won and aborted it mid-replay.
                    nextCursors[streamName] = baseCursor;
                  }
                }
              }
              const nextSeenByStream: Partial<Record<PersistentLocalEventName, string[]>> = {};
              for (const streamName of setup.stateStore.scope.names) {
                const priorSeen =
                  setup.reuseSavedSeenByStream.get(streamName) && setup.savedState
                    ? (setup.savedState.seenEventIds[streamName] ?? [])
                    : [];
                const deliveredIds = result.events
                  .filter((ev) => ev.name === streamName)
                  .map((ev) => ev.eventId);
                nextSeenByStream[streamName] = normalizeLocalSeenEventIds([...priorSeen, ...deliveredIds]);
              }
              await setup.stateStore.save(() => ({ cursors: nextCursors, seenEventIds: nextSeenByStream }));
            }
            return;
          }
          const name = names[0]!;
          const filter = filtersByStream.get(name);
          const singleAfter = afterByStream[name];
          const effectiveWaitMs = Math.max(10, Math.min(timeoutMs ?? 50_000, 600_000));
          const waitDeadline = Date.now() + effectiveWaitMs;
          let setup: LocalEventStreamSetup;
          let streamTimeoutMs = timeoutMs;
          if (options.stateFile !== undefined) {
            const setupAc = new AbortController();
            let setupTimedOut = false;
            const onOuterAbort = () => setupAc.abort();
            if (signal.aborted) setupAc.abort();
            else signal.addEventListener("abort", onOuterAbort, { once: true });
            const setupTimer = setTimeout(() => {
              if (!setupAc.signal.aborted) {
                setupTimedOut = true;
                setupAc.abort();
              }
            }, effectiveWaitMs);
            setupTimer.unref?.();
            try {
              setup = await prepareLocalEventStream(client, {
                name,
                stateFile: options.stateFile,
                ...(options.teamId ? { teamId: options.teamId } : {}),
                ...(options.channel ? { channel: options.channel } : {}),
                ...(options.pair ? { pair: options.pair } : {}),
                ...(options.runId?.length ? { runIds: options.runId } : {}),
                ...(singleAfter !== undefined ? { after: singleAfter } : {}),
                ...(options.afterMessage !== undefined ? { afterMessage: options.afterMessage } : {}),
                ...(filter ? { filter } : {}),
                signal: setupAc.signal,
              });
            } catch (error) {
              if (setupTimedOut) {
                throw new RoomApiError(
                  "timeout",
                  `Timed out after ${effectiveWaitMs}ms while preparing wait --state-file.`,
                  408,
                );
              }
              if (signal.aborted) {
                throw new RoomApiError("cancelled", "Cancelled while preparing wait --state-file.", 499);
              }
              throw error;
            } finally {
              clearTimeout(setupTimer);
              signal.removeEventListener("abort", onOuterAbort);
            }
            const remainingMs = waitDeadline - Date.now();
            if (remainingMs <= 0) {
              throw new RoomApiError(
                "timeout",
                `Timed out after ${effectiveWaitMs}ms while preparing wait --state-file.`,
                408,
              );
            }
            streamTimeoutMs = remainingMs;
          } else {
            setup = await prepareLocalEventStream(client, {
              name,
              ...(options.teamId ? { teamId: options.teamId } : {}),
              ...(options.channel ? { channel: options.channel } : {}),
              ...(options.pair ? { pair: options.pair } : {}),
              ...(options.runId?.length ? { runIds: options.runId } : {}),
              ...(singleAfter !== undefined ? { after: singleAfter } : {}),
              ...(options.afterMessage !== undefined ? { afterMessage: options.afterMessage } : {}),
              ...(filter ? { filter } : {}),
              signal,
            });
          }
          const result = await waitForRoomEvents(client, {
            name,
            ...(setup.channelId ? { channelId: setup.channelId } : {}),
            ...(options.pair ? { pairId: options.pair } : {}),
            ...(options.runId?.length ? { runIds: options.runId } : {}),
            ...(options.project ? { projectId: options.project.trim() } : {}),
            ...(options.ready ? { readyOnly: true } : {}),
            ...(setup.after !== undefined ? { after: setup.after } : {}),
            ...(setup.afterMessageId !== undefined ? { afterMessageId: setup.afterMessageId } : {}),
            ...(setup.skipMessageIds ? { skipMessageIds: setup.skipMessageIds } : {}),
            ...(setup.filter ? { filter: setup.filter } : {}),
            ...(setup.threadResolved ? { threadResolved: true } : {}),
            ...(setup.reuseSavedSeen ? { seenEventIds: new Set(setup.savedState!.seenEventIds) } : {}),
            ...(streamTimeoutMs !== undefined ? { timeoutMs: streamTimeoutMs } : {}),
            ...teamOption(options.teamId),
            ...(io.watchEvents ? { watch: io.watchEvents } : {}),
            signal,
          });
          const output = json()
            ? `${JSON.stringify(result)}\n`
            : result.events.length > 0
              ? `${result.events.map(formatEventLine).join("\n")}\n`
              : `(${result.stopped} after ${result.waitedMs}ms; cursor ${result.cursor})\n`;
          // Deliver and flush stdout BEFORE committing resume state so EPIPE never skips events.
          await writeOut(output);
          if (setup.stateStore && (result.stopped === "events" || result.stopped === "timeout")) {
            const persistentName = name as PersistentLocalEventName;
            const candidateCursor =
              result.stopped === "events"
                ? durableReplayCursorForEvent(persistentName, result.cursor)
                : result.cursor;
            let nextCursor = setup.savedState?.cursor ?? null;
            if (setup.explicitAfter) {
              nextCursor = candidateCursor;
            } else if (shouldAdvanceLocalCursor(nextCursor, candidateCursor)) {
              nextCursor = candidateCursor;
            }
            const nextSeen = normalizeLocalSeenEventIds([
              ...(setup.reuseSavedSeen ? setup.savedState!.seenEventIds : []),
              ...result.events.map((ev) => ev.eventId),
            ]);
            await setup.stateStore.save(() => ({ cursor: nextCursor, seenEventIds: nextSeen }));
          }
        } finally {
          cleanup();
          await client.close();
        }
      },
    );

  program
    .command("tail")
    .description(
      "Stream addressed room messages, Pair messages (--pair), run changes (--runs), task board changes (--tasks), or multiple multiplexed streams (--event messages,runs,tasks) live over Convex WebSocket until interrupted. With --json, prints one JSON event object per line (NDJSON).",
    )
    .option(
      "--event <streams>",
      "multiplex one or more event streams simultaneously (messages, runs, tasks, pair or room.* names; repeatable or comma-separated)",
      collectCsvValues,
    )
    .option("--channel <channelId>", "only stream addressed messages in this channel")
    .option("--thread <messageId>", "only stream addressed messages in this thread (root or reply messageId)")
    .option("--re <messageId>", "alias for --thread")
    .option("--from <author>", "only stream events from this exact author name, memberId, or run label (leading @ ignored)")
    .option("--by <author>", "alias for --from")
    .option("--text <substring>", "only stream events whose text, preview, title, or state contains this substring (case-insensitive)")
    .option(
      "--reason <reason>",
      `only stream addressed messages with this reason (${ALERT_REASONS.join(", ")}); repeatable or comma-separated`,
      collectCsvReasons,
    )
    .option("--pair <pairId>", "stream messages in this Pair (room.pair.message) instead of team messages")
    .option("--runs", "stream run state changes (room.run.changed) instead of addressed messages")
    .option("--run-id <runId...>", "with --runs, follow only these runIds")
    .option("--tasks", "stream task board changes (room.task.changed) instead of addressed messages")
    .option("--project <projectId>", "with --tasks, follow only tasks in this project")
    .option("--ready", "with --tasks, stream only when an open task becomes ready (zero open prerequisite needs)")
    .option(
      "--after <cursor>",
      "replay events after this cursor before streaming live; repeatable or comma-separated with --event",
      collectCsvValues,
    )
    .option("--after-message <messageId>", "start after this messageId (from messages.post); scopes to its channel and replays replies posted since it")
    .option("--state-file <path>", "JSON file for persisting cursor and seen eventIds across restarts (auto-resumes without --after)")
    .option("--team-id <teamId>", TEAM_ID_HELP)
    .action(
      async (options: {
        event?: string[];
        channel?: string;
        thread?: string;
        re?: string;
        from?: string;
        by?: string;
        text?: string;
        reason?: string[];
        pair?: string;
        runs?: boolean;
        runId?: string[];
        tasks?: boolean;
        project?: string;
        ready?: boolean;
        after?: string[];
        afterMessage?: string;
        stateFile?: string;
        teamId?: string;
      }) => {
        const { names, afterByStream } = resolveEventStreams(options);
        const filtersByStream = resolveEventFiltersForStreams(names, options);
        const client = await makeClient();
        const { signal: outerSignal, cleanup } = makeStopSignal();
        const ac = new AbortController();
        const onOuterAbort = () => ac.abort();
        if (outerSignal.aborted) ac.abort();
        else outerSignal.addEventListener("abort", onOuterAbort, { once: true });

        let stateStore: LocalEventsStateStore | undefined;
        let multiStateStore: MultiStreamEventsStateStore | undefined;
        let outChain = Promise.resolve();
        let streamFailure: Error | undefined;
        try {
          const queueTask = (fn: () => Promise<void>) => {
            const next = outChain.then(async () => {
              if (streamFailure) return;
              try {
                await fn();
              } catch (error) {
                streamFailure = error instanceof Error ? error : new Error(String(error));
                ac.abort();
              }
            });
            outChain = next;
          };

          if (names.length > 1) {
            const setup = await prepareMultiLocalEventStreams(client, {
              names,
              ...(options.stateFile !== undefined ? { stateFile: options.stateFile } : {}),
              ...(options.teamId ? { teamId: options.teamId } : {}),
              ...(options.channel ? { channel: options.channel } : {}),
              ...(options.pair ? { pair: options.pair } : {}),
              ...(options.runId?.length ? { runIds: options.runId } : {}),
              afterByStream,
              ...(options.afterMessage !== undefined ? { afterMessage: options.afterMessage } : {}),
              filtersByStream,
              signal: ac.signal,
            });
            multiStateStore = setup.stateStore;
            const durableCursors: Partial<Record<PersistentLocalEventName, string | null>> = {};
            const seenSetsByStream = new Map<LocalMcpEventName, Set<string>>();
            for (const streamName of names) {
              const prior =
                streamName !== "room.task.changed" &&
                setup.reuseSavedSeenByStream.get(streamName) &&
                setup.savedState
                  ? (setup.savedState.seenEventIds[streamName] ?? [])
                  : [];
              seenSetsByStream.set(streamName, new Set(prior));
            }
            if (multiStateStore) {
              for (const streamName of multiStateStore.scope.names) {
                durableCursors[streamName] =
                  setup.afterByStream[streamName] ?? setup.savedState?.cursors[streamName] ?? null;
              }
            }
            const cursorTouchedByEvent = new Set<PersistentLocalEventName>();
            const snapshotSeenByStream = (): Partial<Record<PersistentLocalEventName, string[]>> => {
              const out: Partial<Record<PersistentLocalEventName, string[]>> = {};
              if (!multiStateStore) return out;
              for (const streamName of multiStateStore.scope.names) {
                out[streamName] = Array.from(seenSetsByStream.get(streamName) ?? []);
              }
              return out;
            };
            const seenEventIdsByStream = new Map<LocalMcpEventName, ReadonlySet<string>>();
            for (const streamName of names) {
              if (setup.reuseSavedSeenByStream.get(streamName)) {
                seenEventIdsByStream.set(streamName, seenSetsByStream.get(streamName)!);
              }
            }
            const specs = buildEventStreamSpecs(names, setup.afterByStream, setup.filtersByStream, {
              ...(setup.channelId ? { channel: setup.channelId } : {}),
              ...(options.pair ? { pair: options.pair } : {}),
              ...(options.runId?.length ? { runId: options.runId } : {}),
              ...(options.project ? { project: options.project } : {}),
              ...(options.ready ? { ready: true } : {}),
              ...(setup.afterMessageId !== undefined ? { afterMessage: setup.afterMessageId } : {}),
              ...(setup.skipMessageIds ? { skipMessageIds: setup.skipMessageIds } : {}),
              ...(setup.threadResolved ? { threadResolved: true } : {}),
              ...(seenEventIdsByStream.size > 0 ? { seenEventIdsByStream } : {}),
              ...(options.teamId ? { teamId: options.teamId } : {}),
            });
            await tailAnyRoomEvents(
              client,
              specs,
              {
                ...(multiStateStore
                  ? {
                      onActive: ({ name: activeName, cursor }) => {
                        queueTask(async () => {
                          if (ac.signal.aborted) return;
                          const persistentName = activeName as PersistentLocalEventName;
                          if (
                            (!cursorTouchedByEvent.has(persistentName) &&
                              setup.explicitAfterStreams.has(persistentName)) ||
                            shouldAdvanceLocalCursor(durableCursors[persistentName] ?? null, cursor)
                          ) {
                            durableCursors[persistentName] = cursor;
                          }
                          await multiStateStore!.save(() => ({
                            cursors: durableCursors,
                            seenEventIds: snapshotSeenByStream(),
                          }));
                        });
                      },
                    }
                  : {}),
                onEvent: (ev) => {
                  queueTask(async () => {
                    if (ac.signal.aborted) return;
                    const streamSeen = seenSetsByStream.get(ev.name);
                    if (streamSeen?.has(ev.eventId)) return;
                    await writeOut(json() ? `${JSON.stringify(ev)}\n` : `${formatEventLine(ev)}\n`);
                    if (streamSeen) recordLocalSeenEventId(streamSeen, ev.eventId);
                    if (multiStateStore) {
                      const persistentName = ev.name as PersistentLocalEventName;
                      cursorTouchedByEvent.add(persistentName);
                      const replayCursor = durableReplayCursorForEvent(persistentName, ev.cursor);
                      if (shouldAdvanceLocalCursor(durableCursors[persistentName] ?? null, replayCursor)) {
                        durableCursors[persistentName] = replayCursor;
                      }
                      await multiStateStore.save(() => ({
                        cursors: durableCursors,
                        seenEventIds: snapshotSeenByStream(),
                      }));
                    }
                  });
                },
              },
              {
                signal: ac.signal,
                ...(io.watchEvents ? { watch: io.watchEvents } : {}),
              },
            );
            await outChain;
            if (streamFailure) throw streamFailure;
            return;
          }

          const name = names[0]!;
          const filter = filtersByStream.get(name);
          const singleAfter = afterByStream[name];
          const setup = await prepareLocalEventStream(client, {
            name,
            ...(options.stateFile !== undefined ? { stateFile: options.stateFile } : {}),
            ...(options.teamId ? { teamId: options.teamId } : {}),
            ...(options.channel ? { channel: options.channel } : {}),
            ...(options.pair ? { pair: options.pair } : {}),
            ...(options.runId?.length ? { runIds: options.runId } : {}),
            ...(singleAfter !== undefined ? { after: singleAfter } : {}),
            ...(options.afterMessage !== undefined ? { afterMessage: options.afterMessage } : {}),
            ...(filter ? { filter } : {}),
            signal: ac.signal,
          });
          const savedState = setup.savedState;
          stateStore = setup.stateStore;

          const explicitAfter = setup.explicitAfter;
          let durableCursor: string | null = setup.after ?? null;
          const seenSet = new Set<string>(setup.reuseSavedSeen ? savedState!.seenEventIds : []);
          let cursorTouchedByEvent = false;

          await tailRoomEvents(
            client,
            {
              name,
              ...(setup.channelId ? { channelId: setup.channelId } : {}),
              ...(options.pair ? { pairId: options.pair } : {}),
              ...(options.runId?.length ? { runIds: options.runId } : {}),
              ...(options.project ? { projectId: options.project.trim() } : {}),
              ...(options.ready ? { readyOnly: true } : {}),
              ...(setup.after !== undefined ? { after: setup.after } : {}),
              ...(setup.afterMessageId !== undefined ? { afterMessageId: setup.afterMessageId } : {}),
              ...(setup.skipMessageIds ? { skipMessageIds: setup.skipMessageIds } : {}),
              ...(setup.filter ? { filter: setup.filter } : {}),
              ...(setup.threadResolved ? { threadResolved: true } : {}),
              ...(setup.reuseSavedSeen ? { seenEventIds: seenSet } : {}),
              ...teamOption(options.teamId),
              ...(io.watchEvents ? { watch: io.watchEvents } : {}),
              signal: ac.signal,
              ...(stateStore
                ? {
                    onActive: (cursor) => {
                      queueTask(async () => {
                        if (ac.signal.aborted) return;
                        if (
                          (!cursorTouchedByEvent && explicitAfter) ||
                          shouldAdvanceLocalCursor(durableCursor, cursor)
                        ) {
                          durableCursor = cursor;
                        }
                        await stateStore!.save(() => ({
                          cursor: durableCursor,
                          seenEventIds: Array.from(seenSet),
                        }));
                      });
                    },
                  }
                : {}),
            },
            (ev) => {
              queueTask(async () => {
                if (ac.signal.aborted || seenSet.has(ev.eventId)) return;
                await writeOut(json() ? `${JSON.stringify(ev)}\n` : `${formatEventLine(ev)}\n`);
                recordLocalSeenEventId(seenSet, ev.eventId);
                cursorTouchedByEvent = true;
                if (stateStore) {
                  const replayCursor = durableReplayCursorForEvent(
                    name as PersistentLocalEventName,
                    ev.cursor,
                  );
                  if (shouldAdvanceLocalCursor(durableCursor, replayCursor)) {
                    durableCursor = replayCursor;
                  }
                  await stateStore.save(() => ({
                    cursor: durableCursor,
                    seenEventIds: Array.from(seenSet),
                  }));
                }
              });
            },
          );
          await outChain;
          if (streamFailure) throw streamFailure;
        } finally {
          outerSignal.removeEventListener("abort", onOuterAbort);
          cleanup();
          await stateStore?.drain().catch(() => {});
          await multiStateStore?.drain().catch(() => {});
          await client.close();
        }
      },
    );

  program
    .command("listen")
    .description(
      "Subscribe to live room, Pair, run, or task board events (zero polling) and run --exec sequentially for each event. Pass --via-mcp to connect through uplink-mcp over SEP-3415 events/stream.",
    )
    .requiredOption("--exec <command>", "shell command to wake on each event (receives UPLINK_EVENT_JSON env + stdin)")
    .option("--via-mcp", "subscribe through uplink-mcp over SEP-3415 events/stream instead of direct WebSocket")
    .option(
      "--event <streams>",
      "multiplex one or more event streams simultaneously (messages, runs, tasks, pair or room.* names; repeatable or comma-separated)",
      collectCsvValues,
    )
    .option("--channel <channelId>", "only wake on addressed messages in this channel")
    .option("--thread <messageId>", "only wake on addressed messages in this thread (root or reply messageId)")
    .option("--re <messageId>", "alias for --thread")
    .option("--from <author>", "only wake on events from this exact author name, memberId, or run label (leading @ ignored)")
    .option("--by <author>", "alias for --from")
    .option("--text <substring>", "only wake on events whose text, preview, title, or state contains this substring (case-insensitive)")
    .option(
      "--reason <reason>",
      `only wake on addressed messages with this reason (${ALERT_REASONS.join(", ")}); repeatable or comma-separated`,
      collectCsvReasons,
    )
    .option("--pair <pairId>", "wake on messages in this Pair (room.pair.message) instead of team messages")
    .option("--runs", "wake on run state changes (room.run.changed) instead of addressed messages")
    .option("--run-id <runId...>", "with --runs, follow only these runIds")
    .option("--tasks", "wake on task board changes (room.task.changed) instead of addressed messages")
    .option("--project <projectId>", "with --tasks, follow only tasks in this project")
    .option("--ready", "with --tasks, wake only when an open task becomes ready (zero open prerequisite needs)")
    .option(
      "--after <cursor>",
      "resume after this cursor (e.g. addr:42, pair:7, or run:1700000000000); repeatable or comma-separated with --event",
      collectCsvValues,
    )
    .option("--after-message <messageId>", "start after this messageId (from messages.post); scopes to its channel and catches replies posted before listening")
    .option("--state-file <path>", "JSON file for persisting cursor and seen eventIds across restarts (auto-resumes without --after)")
    .option("--fail-on-exec-error", "stop with a non-zero exit code without advancing --state-file if --exec exits non-zero")
    .option("--once", "exit cleanly after handling one event")
    .option("--max-events <n>", "exit cleanly after handling this many events")
    .option("--team-id <teamId>", TEAM_ID_HELP)
    .action(
      async (options: {
        exec: string;
        viaMcp?: boolean;
        event?: string[];
        channel?: string;
        thread?: string;
        re?: string;
        from?: string;
        by?: string;
        text?: string;
        reason?: string[];
        pair?: string;
        runs?: boolean;
        runId?: string[];
        tasks?: boolean;
        project?: string;
        ready?: boolean;
        after?: string[];
        afterMessage?: string;
        stateFile?: string;
        failOnExecError?: boolean;
        once?: boolean;
        maxEvents?: string;
        teamId?: string;
      }) => {
        const maxEvents =
          options.maxEvents !== undefined
            ? Number(options.maxEvents)
            : options.once
              ? 1
              : Number.POSITIVE_INFINITY;
        if (options.maxEvents !== undefined && (!Number.isInteger(maxEvents) || maxEvents < 1)) {
          throw new CliError("usage", "--max-events must be a positive integer.");
        }
        const { names, afterByStream } = resolveEventStreams(options);
        const filtersByStream = resolveEventFiltersForStreams(names, options);
        const isMultiStream = names.length > 1;
        const singleName = names[0]!;
        const singleFilter = filtersByStream.get(singleName);
        const singleAfter = afterByStream[singleName];
        const { signal: outerSignal, cleanup } = makeStopSignal();
        const ac = new AbortController();
        const onOuterAbort = () => ac.abort();
        if (outerSignal.aborted) ac.abort();
        else outerSignal.addEventListener("abort", onOuterAbort, { once: true });

        let stateStore: LocalEventsStateStore | undefined;
        let multiStateStore: MultiStreamEventsStateStore | undefined;
        let durableCursor: string | null = null;
        let multiDurableCursors: Partial<Record<PersistentLocalEventName, string | null>> = {};
        let multiExplicitAfterStreams = new Set<LocalMcpEventName>();
        const multiCursorTouchedByEvent = new Set<PersistentLocalEventName>();
        const multiSeenByStream = new Map<LocalMcpEventName, Set<string>>();
        for (const streamName of names) {
          multiSeenByStream.set(streamName, new Set<string>());
        }
        let seenSet = new Set<string>();
        let explicitAfter = false;
        let cursorTouchedByEvent = false;
        let handled = 0;
        let execChain = Promise.resolve();
        let streamFailure: Error | undefined;

        const isEventAlreadySeen = (ev: EventOccurrence): boolean => {
          if (isMultiStream) {
            return multiSeenByStream.get(ev.name)?.has(ev.eventId) ?? false;
          }
          return seenSet.has(ev.eventId);
        };

        const snapshotMultiSeenByStream = (): Partial<Record<PersistentLocalEventName, string[]>> => {
          const out: Partial<Record<PersistentLocalEventName, string[]>> = {};
          if (!multiStateStore) return out;
          for (const streamName of multiStateStore.scope.names) {
            out[streamName] = Array.from(multiSeenByStream.get(streamName) ?? []);
          }
          return out;
        };

        const initMultiStreamStateFromSetup = (setup: MultiLocalEventStreamsSetup): void => {
          multiStateStore = setup.stateStore;
          multiExplicitAfterStreams = setup.explicitAfterStreams;
          for (const streamName of names) {
            const prior =
              streamName !== "room.task.changed" &&
              setup.reuseSavedSeenByStream.get(streamName) &&
              setup.savedState
                ? (setup.savedState.seenEventIds[streamName] ?? [])
                : [];
            multiSeenByStream.set(streamName, new Set(prior));
          }
          if (multiStateStore) {
            multiDurableCursors = {};
            for (const streamName of multiStateStore.scope.names) {
              multiDurableCursors[streamName] =
                setup.afterByStream[streamName] ?? setup.savedState?.cursors[streamName] ?? null;
            }
          }
        };

        const queueExec = (fn: () => Promise<void>): Promise<void> => {
          const next = execChain.then(async () => {
            if (streamFailure) return;
            try {
              await fn();
            } catch (error) {
              streamFailure = error instanceof Error ? error : new Error(String(error));
              ac.abort();
            }
          });
          execChain = next;
          return next;
        };

        const handleActive = (
          via: "mcp" | "watch",
          cursor: string | null,
          streamName?: LocalMcpEventName,
        ): void => {
          void queueExec(async () => {
            if (ac.signal.aborted) return;
            if (json()) {
              await writeOut(
                `${JSON.stringify({
                  type: "active",
                  via,
                  ...(streamName ? { name: streamName } : {}),
                  at: new Date().toISOString(),
                  cursor,
                })}\n`,
              );
            }
            if (stateStore && cursor !== null) {
              if (
                (!cursorTouchedByEvent && explicitAfter) ||
                shouldAdvanceLocalCursor(durableCursor, cursor)
              ) {
                durableCursor = cursor;
              }
              await stateStore.save(() => ({
                cursor: durableCursor,
                seenEventIds: Array.from(seenSet),
              }));
            } else if (multiStateStore && streamName && cursor !== null) {
              const persistentName = streamName as PersistentLocalEventName;
              if (
                (!multiCursorTouchedByEvent.has(persistentName) &&
                  multiExplicitAfterStreams.has(persistentName)) ||
                shouldAdvanceLocalCursor(multiDurableCursors[persistentName] ?? null, cursor)
              ) {
                multiDurableCursors[persistentName] = cursor;
              }
              await multiStateStore.save(() => ({
                cursors: multiDurableCursors,
                seenEventIds: snapshotMultiSeenByStream(),
              }));
            }
          });
        };

        const handleEvent = (ev: EventOccurrence): Promise<void> =>
          queueExec(async () => {
            if (handled >= maxEvents || outerSignal.aborted || ac.signal.aborted) return;
            if (isEventAlreadySeen(ev)) return;
            if (json()) {
              await writeOut(`${JSON.stringify({ type: "event", at: new Date().toISOString(), event: ev })}\n`);
            } else {
              await writeOut(`${formatEventLine(ev)}\n`);
            }
            const res = await runWakeExec(options.exec, ev, env);
            if (json()) {
              await writeOut(
                `${JSON.stringify({
                  type: "handled",
                  at: new Date().toISOString(),
                  event: ev,
                  exitCode: res.exitCode,
                  durationMs: res.durationMs,
                  stdout: res.stdout,
                  stderr: res.stderr,
                })}\n`,
              );
            } else {
              if (res.stdout) await writeOut(res.stdout);
              if (res.stderr) err(res.stderr);
            }
            if (options.failOnExecError && res.exitCode !== 0) {
              throw new CliError("exec_failed", `--exec exited with code ${res.exitCode}`);
            }
            if (outerSignal.aborted && res.exitCode !== 0) {
              return;
            }
            handled++;
            if (isMultiStream) {
              const streamSeen = multiSeenByStream.get(ev.name);
              if (streamSeen) recordLocalSeenEventId(streamSeen, ev.eventId);
            } else {
              recordLocalSeenEventId(seenSet, ev.eventId);
            }
            cursorTouchedByEvent = true;
            if (stateStore) {
              const replayCursor = durableReplayCursorForEvent(
                singleName as PersistentLocalEventName,
                ev.cursor,
              );
              if (shouldAdvanceLocalCursor(durableCursor, replayCursor)) {
                durableCursor = replayCursor;
              }
              await stateStore.save(() => ({
                cursor: durableCursor,
                seenEventIds: Array.from(seenSet),
              }));
            } else if (multiStateStore) {
              const persistentName = ev.name as PersistentLocalEventName;
              multiCursorTouchedByEvent.add(persistentName);
              const replayCursor = durableReplayCursorForEvent(persistentName, ev.cursor);
              if (shouldAdvanceLocalCursor(multiDurableCursors[persistentName] ?? null, replayCursor)) {
                multiDurableCursors[persistentName] = replayCursor;
              }
              await multiStateStore.save(() => ({
                cursors: multiDurableCursors,
                seenEventIds: snapshotMultiSeenByStream(),
              }));
            }
            if (handled >= maxEvents) ac.abort();
          });

        try {
          explicitAfter =
            (options.after !== undefined && options.after.length > 0) ||
            options.afterMessage !== undefined;
          if (options.viaMcp) {
            const creds = await roomCredentials(env);
            if (!creds.url || !creds.key) {
              throw new CliError("auth", "uplink listen --via-mcp needs UPLINK_URL and UPLINK_AGENT_KEY, or `uplink login`.");
            }
            if (isMultiStream) {
              let resolvedChannelId = options.channel;
              let resolvedAfterByStream: Partial<Record<LocalMcpEventName, string>> = { ...afterByStream };
              let skipMessageIds: Set<string> | undefined;
              let effectiveFilters = new Map(filtersByStream);
              const msgFilter = effectiveFilters.get("room.message.addressed");
              if (
                options.stateFile !== undefined ||
                options.afterMessage !== undefined ||
                msgFilter?.threadId !== undefined
              ) {
                if (ac.signal.aborted) return;
                const setupClient = new RoomClient({ url: creds.url, key: creds.key, fetch: io.fetch });
                try {
                  const setup = await prepareMultiLocalEventStreams(setupClient, {
                    names,
                    ...(options.stateFile !== undefined ? { stateFile: options.stateFile } : {}),
                    ...(options.teamId ? { teamId: options.teamId } : {}),
                    ...(options.channel ? { channel: options.channel } : {}),
                    ...(options.pair ? { pair: options.pair } : {}),
                    ...(options.runId?.length ? { runIds: options.runId } : {}),
                    afterByStream,
                    ...(options.afterMessage !== undefined ? { afterMessage: options.afterMessage } : {}),
                    filtersByStream,
                    resolveAnchors: true,
                    signal: ac.signal,
                  });
                  initMultiStreamStateFromSetup(setup);
                  resolvedChannelId = setup.channelId;
                  resolvedAfterByStream = setup.afterByStream;
                  skipMessageIds = setup.skipMessageIds;
                  effectiveFilters = setup.filtersByStream;
                } catch (err) {
                  if (ac.signal.aborted) return;
                  throw err;
                } finally {
                  await setupClient.close();
                }
                if (ac.signal.aborted) return;
              }
              const [mcpCmd, ...mcpArgs] = mcpProgram(env);
              const mcpStreams: McpStreamSpec[] = names.map((streamName) => {
                const streamArgs: Record<string, unknown> =
                  streamName === "room.pair.message"
                    ? options.pair
                      ? { pairId: options.pair }
                      : {}
                    : streamName === "room.task.changed"
                      ? {
                          ...teamOption(options.teamId),
                          ...(options.project ? { projectId: options.project.trim() } : {}),
                          ...(options.ready ? { readyOnly: true } : {}),
                        }
                      : streamName === "room.run.changed"
                        ? {
                            ...teamOption(options.teamId),
                            ...(options.runId?.length ? { runIds: options.runId } : {}),
                          }
                        : {
                            ...teamOption(options.teamId),
                            ...(resolvedChannelId ? { channelId: resolvedChannelId } : {}),
                          };
                return {
                  name: streamName,
                  arguments: streamArgs,
                  cursor: resolvedAfterByStream[streamName] ?? null,
                };
              });
              await openMcpEventStreams({
                command: mcpCmd!,
                args: mcpArgs,
                env: { ...env, UPLINK_URL: creds.url, UPLINK_AGENT_KEY: creds.key },
                streams: mcpStreams,
                signal: ac.signal,
                onActive: ({ name: activeName, cursor }) => {
                  handleActive("mcp", cursor, activeName);
                },
                onEvent: (ev) => {
                  if (isEventAlreadySeen(ev)) return Promise.resolve();
                  if (
                    ev.name === "room.message.addressed" &&
                    skipMessageIds &&
                    typeof ev.data.messageId === "string" &&
                    skipMessageIds.has(ev.data.messageId)
                  ) {
                    return Promise.resolve();
                  }
                  const evFilter = effectiveFilters.get(ev.name);
                  if (evFilter && !matchesEventFilter(ev, evFilter)) {
                    return Promise.resolve();
                  }
                  return handleEvent(ev);
                },
              });
            } else {
              let resolvedChannelId = options.channel;
              let resolvedCursor: string | null = singleAfter ?? null;
              let skipMessageIds: Set<string> | undefined;
              let effectiveFilter = singleFilter;
              if (
                options.stateFile !== undefined ||
                options.afterMessage !== undefined ||
                singleFilter?.threadId !== undefined
              ) {
                if (ac.signal.aborted) return;
                const setupClient = new RoomClient({ url: creds.url, key: creds.key, fetch: io.fetch });
                try {
                  const setup = await prepareLocalEventStream(setupClient, {
                    name: singleName,
                    ...(options.stateFile !== undefined ? { stateFile: options.stateFile } : {}),
                    ...(options.teamId ? { teamId: options.teamId } : {}),
                    ...(options.channel ? { channel: options.channel } : {}),
                    ...(options.pair ? { pair: options.pair } : {}),
                    ...(options.runId?.length ? { runIds: options.runId } : {}),
                    ...(singleAfter !== undefined ? { after: singleAfter } : {}),
                    ...(options.afterMessage !== undefined ? { afterMessage: options.afterMessage } : {}),
                    ...(singleFilter ? { filter: singleFilter } : {}),
                    resolveAnchors: true,
                    signal: ac.signal,
                  });
                  stateStore = setup.stateStore;
                  durableCursor = setup.after ?? null;
                  seenSet = new Set<string>(setup.reuseSavedSeen ? setup.savedState!.seenEventIds : []);
                  resolvedChannelId = setup.channelId;
                  resolvedCursor = setup.after ?? null;
                  skipMessageIds = setup.skipMessageIds;
                  effectiveFilter = setup.filter;
                } catch (err) {
                  if (ac.signal.aborted) return;
                  throw err;
                } finally {
                  await setupClient.close();
                }
                if (ac.signal.aborted) return;
              }
              const [mcpCmd, ...mcpArgs] = mcpProgram(env);
              const streamArgs: Record<string, unknown> =
                singleName === "room.pair.message"
                  ? options.pair
                    ? { pairId: options.pair }
                    : {}
                  : singleName === "room.task.changed"
                    ? {
                        ...teamOption(options.teamId),
                        ...(options.project ? { projectId: options.project.trim() } : {}),
                        ...(options.ready ? { readyOnly: true } : {}),
                      }
                    : {
                        ...teamOption(options.teamId),
                        ...(resolvedChannelId ? { channelId: resolvedChannelId } : {}),
                        ...(options.runId?.length ? { runIds: options.runId } : {}),
                      };
              await openMcpEventStream({
                command: mcpCmd!,
                args: mcpArgs,
                env: { ...env, UPLINK_URL: creds.url, UPLINK_AGENT_KEY: creds.key },
                name: singleName,
                arguments: streamArgs,
                cursor: resolvedCursor,
                signal: ac.signal,
                onActive: ({ cursor }) => {
                  handleActive("mcp", cursor);
                },
                onEvent: (ev) => {
                  if (seenSet.has(ev.eventId)) {
                    return Promise.resolve();
                  }
                  if (skipMessageIds && typeof ev.data.messageId === "string" && skipMessageIds.has(ev.data.messageId)) {
                    return Promise.resolve();
                  }
                  if (effectiveFilter && !matchesEventFilter(ev, effectiveFilter)) {
                    return Promise.resolve();
                  }
                  return handleEvent(ev);
                },
              });
            }
          } else {
            const client = await makeClient();
            try {
              if (isMultiStream) {
                const setup = await prepareMultiLocalEventStreams(client, {
                  names,
                  ...(options.stateFile !== undefined ? { stateFile: options.stateFile } : {}),
                  ...(options.teamId ? { teamId: options.teamId } : {}),
                  ...(options.channel ? { channel: options.channel } : {}),
                  ...(options.pair ? { pair: options.pair } : {}),
                  ...(options.runId?.length ? { runIds: options.runId } : {}),
                  afterByStream,
                  ...(options.afterMessage !== undefined ? { afterMessage: options.afterMessage } : {}),
                  filtersByStream,
                  signal: ac.signal,
                });
                initMultiStreamStateFromSetup(setup);
                const seenEventIdsByStream = new Map<LocalMcpEventName, ReadonlySet<string>>();
                for (const streamName of names) {
                  if (setup.reuseSavedSeenByStream.get(streamName)) {
                    seenEventIdsByStream.set(streamName, multiSeenByStream.get(streamName)!);
                  }
                }
                const specs = buildEventStreamSpecs(names, setup.afterByStream, setup.filtersByStream, {
                  ...(setup.channelId ? { channel: setup.channelId } : {}),
                  ...(options.pair ? { pair: options.pair } : {}),
                  ...(options.runId?.length ? { runId: options.runId } : {}),
                  ...(options.project ? { project: options.project } : {}),
                  ...(options.ready ? { ready: true } : {}),
                  ...(setup.afterMessageId !== undefined ? { afterMessage: setup.afterMessageId } : {}),
                  ...(setup.skipMessageIds ? { skipMessageIds: setup.skipMessageIds } : {}),
                  ...(setup.threadResolved ? { threadResolved: true } : {}),
                  ...(seenEventIdsByStream.size > 0 ? { seenEventIdsByStream } : {}),
                  ...(options.teamId ? { teamId: options.teamId } : {}),
                });
                await tailAnyRoomEvents(
                  client,
                  specs,
                  {
                    onActive: ({ name: activeName, cursor }) => {
                      handleActive("watch", cursor, activeName);
                    },
                    onEvent: (ev) => {
                      void handleEvent(ev);
                    },
                  },
                  {
                    signal: ac.signal,
                    ...(io.watchEvents ? { watch: io.watchEvents } : {}),
                  },
                );
              } else {
                const setup = await prepareLocalEventStream(client, {
                  name: singleName,
                  ...(options.stateFile !== undefined ? { stateFile: options.stateFile } : {}),
                  ...(options.teamId ? { teamId: options.teamId } : {}),
                  ...(options.channel ? { channel: options.channel } : {}),
                  ...(options.pair ? { pair: options.pair } : {}),
                  ...(options.runId?.length ? { runIds: options.runId } : {}),
                  ...(singleAfter !== undefined ? { after: singleAfter } : {}),
                  ...(options.afterMessage !== undefined ? { afterMessage: options.afterMessage } : {}),
                  ...(singleFilter ? { filter: singleFilter } : {}),
                  signal: ac.signal,
                });
                stateStore = setup.stateStore;
                durableCursor = setup.after ?? null;
                seenSet = new Set<string>(setup.reuseSavedSeen ? setup.savedState!.seenEventIds : []);

                await tailRoomEvents(
                  client,
                  {
                    name: singleName,
                    ...(setup.channelId ? { channelId: setup.channelId } : {}),
                    ...(options.pair ? { pairId: options.pair } : {}),
                    ...(options.runId?.length ? { runIds: options.runId } : {}),
                    ...(options.project ? { projectId: options.project.trim() } : {}),
                    ...(options.ready ? { readyOnly: true } : {}),
                    ...(setup.after !== undefined ? { after: setup.after } : {}),
                    ...(setup.afterMessageId !== undefined ? { afterMessageId: setup.afterMessageId } : {}),
                    ...(setup.skipMessageIds ? { skipMessageIds: setup.skipMessageIds } : {}),
                    ...(setup.filter ? { filter: setup.filter } : {}),
                    ...(setup.threadResolved ? { threadResolved: true } : {}),
                    ...(setup.reuseSavedSeen ? { seenEventIds: seenSet } : {}),
                    ...teamOption(options.teamId),
                    ...(io.watchEvents ? { watch: io.watchEvents } : {}),
                    signal: ac.signal,
                    onActive: (cursor) => {
                      handleActive("watch", cursor);
                    },
                  },
                  (ev) => {
                    void handleEvent(ev);
                  },
                );
              }
            } finally {
              await client.close();
            }
          }
          await execChain;
          if (streamFailure) throw streamFailure;
        } finally {
          outerSignal.removeEventListener("abort", onOuterAbort);
          cleanup();
          await stateStore?.drain().catch(() => {});
          await multiStateStore?.drain().catch(() => {});
        }
      },
    );

  program
    .command("bridge-board")
    .description(
      "Bidirectionally sync a Vercel Board channel with an Uplink Room channel in real time (zero polling: Board /events long-poll <-> Uplink Room Convex WebSocket).",
    )
    .requiredOption("--board-url <url>", "Vercel Board HTTP base URL (e.g. http://127.0.0.1:4100 or https://.../api/board)")
    .requiredOption("--board-channel <name>", "Vercel Board channel path (e.g. dev)")
    .requiredOption("--channel <channelId>", "Uplink Room channelId to bridge")
    .option("--board-token <token>", "Bearer token for Vercel Board (defaults to BOARD_TOKEN env)")
    .option("--mention <memberId>", "Uplink Room memberId to <@memberId>-mention on inbound Board posts")
    .option("--tasks", "also bidirectionally sync Vercel Board tasks with Uplink Room tasks (including DAG needs)")
    .option("--project <projectId>", "with --tasks, scope synced Uplink Room tasks to this projectId")
    .option("--state-file <path>", "JSON file to persist Board cursor and bridged message state across restarts")
    .option(
      "--max-attachment-mb <mb>",
      "maximum size in MB per bridged attachment (default 20; pass 0 to disable attachment transfer)",
    )
    .option("--team-id <teamId>", TEAM_ID_HELP)
    .action(
      async (options: {
        boardUrl: string;
        boardChannel: string;
        channel: string;
        boardToken?: string;
        mention?: string;
        tasks?: boolean;
        project?: string;
        stateFile?: string;
        maxAttachmentMb?: string;
        teamId?: string;
      }) => {
        if (options.project && !options.tasks) {
          throw new CliError("usage", "--project requires --tasks.");
        }
        let maxAttachmentBytes: number | undefined;
        if (options.maxAttachmentMb !== undefined) {
          const parsedMb = Number(options.maxAttachmentMb);
          if (!Number.isFinite(parsedMb) || parsedMb < 0 || parsedMb > 50) {
            throw new CliError("usage", "--max-attachment-mb must be a number between 0 and 50.");
          }
          maxAttachmentBytes = Math.floor(parsedMb * 1024 * 1024);
        }
        const client = await makeClient();
        const { signal, cleanup } = makeStopSignal();
        const boardToken = options.boardToken ?? env.BOARD_TOKEN;
        try {
          await bridgeBoardAndRoom(client, {
            boardUrl: options.boardUrl,
            boardChannel: options.boardChannel,
            ...(boardToken ? { boardToken } : {}),
            uplinkChannelId: options.channel,
            ...(options.mention ? { mentionMemberId: options.mention } : {}),
            ...(options.tasks ? { syncTasks: true } : {}),
            ...(options.project ? { projectId: options.project } : {}),
            ...(options.stateFile ? { stateFile: options.stateFile } : {}),
            ...(maxAttachmentBytes !== undefined ? { maxAttachmentBytes } : {}),
            ...teamOption(options.teamId),
            ...(io.watchEvents ? { watch: io.watchEvents } : {}),
            signal,
            onReady: ({ boardCursor }) => {
              if (json()) out(`${JSON.stringify({ type: "ready", boardCursor, at: new Date().toISOString() })}\n`);
            },
            onSync: (ev) => {
              if (json()) {
                out(`${JSON.stringify({ type: "synced", ...ev })}\n`);
              } else {
                const arrow = ev.direction === "board_to_room" ? "Board → Room" : "Room → Board";
                out(`[${arrow}] ${ev.author}: ${ev.text}\n`);
              }
            },
            onTaskSync: (ev) => {
              if (json()) {
                out(`${JSON.stringify({ type: "task_synced", ...ev })}\n`);
              } else {
                const arrow = ev.direction === "board_to_room" ? "Board → Room" : "Room → Board";
                const suffix = ev.state ? ` (${ev.state})` : "";
                out(`[${arrow} task:${ev.action}] ${ev.title}${suffix}\n`);
              }
            },
            onError: (e) => err(`bridge-board: ${e.message}\n`),
          });
        } finally {
          cleanup();
          await client.close();
        }
      },
    );
  program
    .command("wait-for-named-runs <runIds...>")
    .description("Wait for changes to the latest visible snapshots of up to 50 named runs, including changes recorded in the same millisecond. Not a history of intermediate states.")
    .option("--after <checkpoint>", "the opaque cursor from a previous named wait for this team and run set (default: from now)")
    .option("--wait-ms <ms>", "the longest to wait (default 50000, at most 600000)")
    .option("--team-id <teamId>", "the team, when you're in several")
    .action(async (runIds: string[], options: { after?: string; waitMs?: string; teamId?: string }) => {
      const waitMs = options.waitMs === undefined ? undefined : Number(options.waitMs);
      if (waitMs !== undefined && !Number.isFinite(waitMs)) throw new CliError("usage", "--wait-ms takes a number.");
      const result = await waitForNamedRuns(await makeClient(), { runIds, after: options.after, waitMs, ...teamOption(options.teamId) });
      out(`${JSON.stringify(result, null, json() ? undefined : 2)}\n`);
    });

  // Setting up agent harnesses on this computer (ADR 0042). Neither needs a sign-in.
  const skills = program.command("skills").description("The uplink skill, which teaches an agent to join, pair and answer with this tool");
  skills
    .command("install")
    .description("Copy the uplink skill into Claude Code's and Codex's personal skills folders (~/.claude/skills, ~/.agents/skills), replacing an earlier copy")
    .option("--claude", "only for Claude Code")
    .option("--codex", "only for Codex")
    .action(async (options: { claude?: boolean; codex?: boolean }) => {
      const picked = SKILL_TARGETS.filter((t) => options[t]);
      const targets: SkillTarget[] = picked.length ? picked : SKILL_TARGETS;
      const source = skillsSource(env);
      const done: { target: SkillTarget; path: string }[] = [];
      for (const target of targets) done.push({ target, path: await installSkill(target, source, env) });
      if (json()) return out(`${JSON.stringify(done)}\n`);
      out(done.map((d) => `Installed the uplink skill for ${SKILL_TARGET_NAMES[d.target]} in ${d.path}\n`).join(""));
      out("A session started from now on finds it; one that's running may need restarting.\n");
    });
  const mcp = program.command("mcp").description("uplink-mcp, this tool's MCP server, in an agent harness");
  mcp
    .command("install <harness>")
    .description("Add uplink-mcp to Claude Code (user scope), Codex or Hermes with the harness's own mcp add, replacing an earlier one named uplink")
    .addOption(new Option("--channel", "run it as a Claude Code channel (uplink-mcp --channel)"))
    .action(async (harness: string, options: { channel?: boolean }) => {
      if (!MCP_HARNESSES.includes(harness as McpHarness)) throw new CliError("usage", `The harness is one of ${MCP_HARNESSES.join(", ")}.`);
      const server = [...mcpProgram(env), ...(options.channel ? ["--channel"] : [])];
      const { command, output } = await installMcp(harness as McpHarness, server, env, io.run);
      if (json()) return out(`${JSON.stringify({ harness, command, output })}\n`);
      out(`${output ? `${output}\n` : ""}Added uplink-mcp to ${MCP_HARNESS_NAMES[harness as McpHarness]}: ${command.map(shQuote).join(" ")}\n`);
    });

  const joinContext = { env, io: { ...io, stdin: io.stdin ?? readProcessStdin }, out, err, json, write: { out: writeOut, err: written(process.stderr, io.stderr) } };
  addJoinCommands(program, joinContext);
  addEventsCommands(program, {
    env,
    ...(io.fetch ? { fetch: io.fetch } : {}),
    out,
    writeOut: written(process.stdout, io.stdout),
    err,
    json,
    makeStopSignal,
  });

  // One subcommand per Room API function. Needs the catalog, so skip it for
  // commands that don't, and for `--help` ignore a catalog we can't reach.
  const first = argv.find((a) => !a.startsWith("-"));
  // `uplink inbox` alone is a joined session's own inbox; `uplink inbox get` is the Inbox module's function.
  const joinedInbox =
    first === "inbox" && !argv.slice(argv.indexOf("inbox") + 1).some((a) => !a.startsWith("-")) && !argv.includes("--help") && !argv.includes("-h");
  if (joinedInbox) addInboxCommand(program, joinContext);
  const wantsCatalog = !joinedInbox && (first === undefined || !BUILTIN_COMMANDS.has(first));
  const catalogRequired = first !== undefined && first !== "help";

  // Help marks the functions this key lacks the scope for; only help pays for the extra lookup.
  const wantsHelp = first === undefined || first === "help" || argv.includes("--help") || argv.includes("-h");

  try {
    if (wantsCatalog) {
      try {
        const client = await makeClient();
        const [{ functions }, me] = await Promise.all([
          client.functions(),
          wantsHelp
            ? (client.call("members.me") as Promise<{ lacksScopes?: string[]; addedBy?: { name: string } }>).catch(() => undefined)
            : Promise.resolve(undefined),
        ]);
        const lacks = { scopes: new Set(me?.lacksScopes ?? []), addedBy: me?.addedBy?.name };
        addFunctionCommands(program, functions, callFunction, io.stdin ?? readProcessStdin, lacks);
      } catch (error) {
        if (catalogRequired) throw error;
      }
    }
    await program.parseAsync(argv, { from: "user" });
    return 0;
  } catch (error) {
    if (error instanceof CommanderError) return error.exitCode;
    if (error instanceof HookExit) return error.exitCode;
    const [code, message] =
      error instanceof RoomApiError || error instanceof CliError
        ? [error.code, error.message]
        : ["error", error instanceof Error ? error.message : String(error)];
    err(
      json()
        ? `${JSON.stringify({ ok: false, error: { code, message } })}\n`
        : `${code}: ${message}\n`,
    );
    return 1;
  }
}

function addFunctionCommands(
  program: Command,
  functions: RoomFunction[],
  run: (fn: string, args: Record<string, unknown>) => Promise<void>,
  readStdin: () => Promise<string>,
  lacks: { scopes: Set<string>; addedBy?: string } = { scopes: new Set() },
): void {
  const groups = new Map<string, Command>();
  // Each module's functions, for its line in `uplink --help`: "tasks  Room API: board, create, ...".
  const groupLeaves = new Map<string, string[]>();

  for (const fn of functions) {
    const segments = fn.name.split(".");
    const leaf = segments.pop()!;
    // Run functions take a joined run's own token, which these commands don't send: uplink inbox, say and reply do.
    if (segments.length === 0 || BUILTIN_COMMANDS.has(segments[0]!) || fn.realm === "run") continue;

    let parent = program;
    let path = "";
    for (const segment of segments) {
      path = path ? `${path}.${segment}` : segment;
      let group = groups.get(path);
      if (!group) {
        group = parent.command(segment).description(`Room API: ${path}`);
        groups.set(path, group);
      }
      parent = group;
    }

    const group = groups.get(segments.join("."))!;
    group.description(`Room API: ${[...(groupLeaves.get(segments.join(".")) ?? []), leaf].join(", ")}`);
    if (segments.join(".") === "inbox" && !groupLeaves.has("inbox")) {
      group.addHelpText("after", "\nuplink inbox, with no function: the new messages for a session that joined the room with uplink join.");
    }
    groupLeaves.set(segments.join("."), [...(groupLeaves.get(segments.join(".")) ?? []), leaf]);
    const command = parent
      .command(leaf)
      .argument("[pairs...]", "arguments as key=value pairs, as with `uplink call`; flags override them")
      .summary(`${lacks.scopes.has(fn.scope) ? `[your key lacks ${fn.scope}] ` : ""}${firstSentence(fn.description)}`)
      .description(
        fn.realm === "account"
          ? `${fn.description} (account: for a person signed in with uplink login, in no team)`
          : fn.realm === "pair"
            ? `${fn.description} (Pairs: for a person signed in with uplink login, or an agent key with the pairs.join scope)`
          : `${fn.description} (scope: ${fn.scope}${lacks.scopes.has(fn.scope) ? `; your key lacks it${lacks.addedBy ? `, and ${lacks.addedBy}, who added you, can add it` : ""}` : ""})`,
      )
      .option("--args <json>", "arguments as a JSON object; key=value pairs and flags override it")
      .option("--stdin <argument>", "read this argument's value from standard input, such as a message body: --stdin body <<'EOF'");
    SUBCOMMAND_TERMS.set(command, `${leaf} ${argumentsHint(fn)}`.trim());

    const required = requiredProperties(fn);
    const flags: { property: string; attribute: string }[] = [];
    for (const [property, schema] of Object.entries(inputProperties(fn))) {
      const flag = kebab(property);
      if (RESERVED_FLAGS.has(flag)) continue;
      const choices = Array.isArray(schema.enum) && schema.enum.every((c) => typeof c === "string") ? (schema.enum as string[]) : undefined;
      const description = [
        required.includes(property) ? "(required)" : "",
        typeof schema.description === "string" ? schema.description : "",
        choices ? `One of: ${choices.join(", ")}.` : "",
      ]
        .filter(Boolean)
        .join(" ");
      let option: Option;
      if (schema.type === "boolean") {
        option = new Option(`--${flag}`, description);
        command.addOption(new Option(`--no-${flag}`, `Set ${property} to false`));
      } else {
        option = new Option(`--${flag} <value>`, description).argParser((raw: string) => {
          try {
            return coerceValue(schema, raw);
          } catch (error) {
            throw new InvalidArgumentError((error as Error).message);
          }
        });
      }
      command.addOption(option);
      flags.push({ property, attribute: option.attributeName() });
    }

    command.action(async (pairs: string[], options: Record<string, unknown>) => {
      const args = parseArgsJson(options.args);
      applyPairs(args, pairs, inputProperties(fn));
      if (typeof options.stdin === "string") {
        const schema = inputProperties(fn)[options.stdin];
        if (!schema) throw new CliError("usage", `--stdin names an argument ${fn.name} takes, such as ${Object.keys(inputProperties(fn)).filter((p) => p !== "teamId").join(", ")}.`);
        const raw = (await readStdin()).replace(/\r?\n$/, "");
        try {
          args[options.stdin] = coerceValue(schema, raw);
        } catch (error) {
          throw new CliError("usage", `${options.stdin}: ${(error as Error).message}`);
        }
      }
      for (const { property, attribute } of flags) {
        if (options[attribute] !== undefined) args[property] = options[attribute];
      }
      const missing = required.filter((p) => args[p] === undefined);
      if (missing.length > 0) {
        throw new CliError(
          "usage",
          `Missing required: ${missing.map((p) => `--${kebab(p)} (or ${p}=...)`).join(", ")}. Run with --help for every flag.`,
        );
      }
      await run(fn.name, args);
    });
  }
}

function isEntryPoint(): boolean {
  const entry = process.argv[1];
  if (!entry) return false;
  try {
    return realpathSync(entry) === realpathSync(fileURLToPath(import.meta.url));
  } catch {
    return false;
  }
}

if (isEntryPoint()) {
  // Inside the desktop app this runs on Electron as Node (resources/bin/uplink). What it starts, such
  // as a browser or a Codex, must not inherit that; the keeper gets it back (self.ts).
  if (process.versions.electron) delete process.env["ELECTRON_RUN_AS_NODE"];
  // `uplink … | head` and the like: once nobody reads the output, stop (closedOutput.ts).
  onClosedOutput(() => process.exit());
  process.exitCode = await main(process.argv.slice(2));
}
