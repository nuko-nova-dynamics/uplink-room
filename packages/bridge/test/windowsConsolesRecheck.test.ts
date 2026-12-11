// Split from windowsConsoles.test.ts so this recheck test runs in its own worker/shard on Windows.
import { execFile } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { promisify } from "node:util";
import { afterEach, expect, test } from "vitest";
import { quoteCommand, terminalShell } from "../src/platform.ts";
import { newConsoleCleanup, ptyHost } from "../src/terminal.ts";
import { CONSOLE_END_DELAY_MS } from "../src/windowsConsoles.ts";

const dirs: string[] = [];
afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});
function tempDir() {
  const dir = mkdtempSync(join(tmpdir(), "uplink-consoles-"));
  dirs.push(dir);
  return dir;
}

const windows = process.platform === "win32";
const term = join(import.meta.dirname, "tools/term.mjs");
const run = promisify(execFile);
/**
 * Terminals whose kept console host is looked at again 1 s later, then 2 s, 4 s and so on, instead
 * of after the bridge's 30 s (`CONSOLE_RECHECK_MS`). With 30 s the test could wait for only one
 * recheck: on a slow runner (PR #72), a recheck that couldn't settle (a holder request that timed
 * out, a scan that stayed uncertain) kept the console host until the next one, 60 s later.
 */
const RECHECK_MS = 1000;
/**
 * Later looks come at most 4 s apart instead of doubling to 64 s and beyond. With doubling, the looks
 * after the unlock came about 16, 32 and 64 s after the shell exited, and if those three couldn't
 * settle on a busy runner the next came at 128 s, after the 90 s wait below had ended (it failed so
 * on main and on PRs #119, #122 and #130).
 */
const RECHECK_MAX_MS = 4000;
const host = ptyHost(newConsoleCleanup({ recheckMs: RECHECK_MS, recheckMaxMs: RECHECK_MAX_MS }));

/** `conhost.exe --headless` processes whose parent is `parent` (this process by default), by pid (CIM). */
async function consoleHosts(parent = process.pid): Promise<number[]> {
  const script = `Get-CimInstance Win32_Process -Filter "ParentProcessId=${parent} AND Name='conhost.exe'" | Where-Object { $_.CommandLine -like '*--headless*' } | ForEach-Object { $_.ProcessId }`;
  const { stdout } = await run("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command", script], { windowsHide: true });
  return stdout.split(/\r?\n/).filter(Boolean).map(Number);
}
/** Whether a process with this pid exists (one that won't let this process query it counts too). */
function alive(pid: number) {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return (error as NodeJS.ErrnoException).code === "EPERM";
  }
}
function start(...words: string[]) {
  const shell = terminalShell(quoteCommand([process.execPath, term, ...words]));
  const terminal = host.spawn(shell.file, shell.args, { name: "xterm-256color", cols: 120, rows: 30, cwd: process.cwd(), env: process.env });
  const exited = new Promise<void>((resolve) => terminal.onExit(() => resolve()));
  return { terminal, exited };
}
async function pidIn(file: string) {
  await expect.poll(() => existsSync(file) && readFileSync(file, "utf8").trim().length > 0, { timeout: 30_000 }).toBe(true);
  return Number(readFileSync(file, "utf8").trim());
}

test.skipIf(!windows)(
  "on Windows, a console host stays while a program the scan can't read is attached, and goes once that program has (#82, Codex 1)",
  async ({ skip }) => {
    const pidFile = join(tempDir(), "locked.pid");
    const before = await consoleHosts();
    const locked = start("locked", pidFile);
    const program = await pidIn(pidFile);
    await locked.exited;
    const [conhost] = (await consoleHosts()).filter((pid) => !before.includes(pid));
    // Windows 11 24H2 (build 26100) ends a console's programs when its shell exits; 21H2 (22000) doesn't.
    skip(!alive(program), "this Windows build ended the program with its shell, so nothing stays attached");
    try {
      expect(conhost).toBeDefined();
      // Past the first look and the two rechecks after it: the console host and the program both stay.
      await new Promise((resolve) => setTimeout(resolve, CONSOLE_END_DELAY_MS + 3 * RECHECK_MS + 2000));
      expect(alive(conhost!)).toBe(true);
      expect(alive(program)).toBe(true);
    } finally {
      // Node's process.kill needs the right to query it, so it gets that back first.
      await run("powershell.exe", ["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File", join(import.meta.dirname, "tools/lock-process.ps1"), String(program), "-Unlock"], { windowsHide: true });
      if (alive(program)) process.kill(program);
    }
    // A later recheck finds nothing attached and ends it. Once unlocked, rechecks come every 4 s, so
    // 90 s leaves room for many that can't settle.
    await expect.poll(() => alive(conhost!), { timeout: 90_000 }).toBe(false);
  },
  150_000,
);
