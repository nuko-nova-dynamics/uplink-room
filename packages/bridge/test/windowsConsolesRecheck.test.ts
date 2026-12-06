// Split from windowsConsoles.test.ts so this 30 s recheck test runs in its own worker/shard on Windows.
import { execFile } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { promisify } from "node:util";
import { afterEach, expect, test } from "vitest";
import { quoteCommand, terminalShell } from "../src/platform.ts";
import { nodePtyHost } from "../src/terminal.ts";
import { CONSOLE_END_DELAY_MS, CONSOLE_RECHECK_MS } from "../src/windowsConsoles.ts";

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
  const terminal = nodePtyHost.spawn(shell.file, shell.args, { name: "xterm-256color", cols: 120, rows: 30, cwd: process.cwd(), env: process.env });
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
    const [host] = (await consoleHosts()).filter((pid) => !before.includes(pid));
    // Windows 11 24H2 (build 26100) ends a console's programs when its shell exits; 21H2 (22000) doesn't.
    skip(!alive(program), "this Windows build ended the program with its shell, so nothing stays attached");
    try {
      expect(host).toBeDefined();
      // Past the first scans: the console host and the program both stay.
      await new Promise((resolve) => setTimeout(resolve, CONSOLE_END_DELAY_MS + 4000));
      expect(alive(host!)).toBe(true);
      expect(alive(program)).toBe(true);
    } finally {
      // Node's process.kill needs the right to query it, so it gets that back first.
      await run("powershell.exe", ["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File", join(import.meta.dirname, "tools/lock-process.ps1"), String(program), "-Unlock"], { windowsHide: true });
      if (alive(program)) process.kill(program);
    }
    // The next look, at most CONSOLE_RECHECK_MS after the first ones, finds nothing attached.
    await expect.poll(() => alive(host!), { timeout: CONSOLE_RECHECK_MS + 30_000 }).toBe(false);
  },
  120_000,
);
