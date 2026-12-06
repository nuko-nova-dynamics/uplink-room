// Workaround for microsoft/node-pty#1014. If the parent dies while starting a terminal,
// the macOS helper can remain in open() forever before it execs the requested program.
import { execFile } from "node:child_process";
import { realpathSync } from "node:fs";
import { createRequire } from "node:module";
// POSIX paths on every OS: they are macOS paths, and Windows runs this module's tests too.
import { dirname, join } from "node:path/posix";
import { setTimeout as delay } from "node:timers/promises";
import { promisify } from "node:util";

const run = promisify(execFile);

export function helperPaths(packageFile: string, arch: string, realpath: (path: string) => string = realpathSync): string[] {
  // node-pty launches its native binary outside the Electron archive.
  const unpacked = dirname(packageFile).replace(/(^|\/)(app|node_modules)\.asar(?=\/)/g, "$1$2.asar.unpacked");
  const root = realpath(unpacked);
  return [join(root, "build", "Release", "spawn-helper"), join(root, "prebuilds", `darwin-${arch}`, "spawn-helper")];
}

interface Sweep {
  platform: string;
  uid: () => number | undefined;
  paths: () => string[];
  listing: (uid: number) => Promise<string>;
  wait: () => Promise<unknown>;
  end: (pid: number) => void;
}

const local: Sweep = {
  platform: process.platform,
  uid: () => process.getuid?.(),
  paths: () => helperPaths(createRequire(import.meta.url).resolve("node-pty/package.json"), process.arch),
  // No command arguments/environment: comm is argv[0], ucomm is the kernel's short process name.
  listing: async (uid) => (await run("/bin/ps", ["-xww", "-U", String(uid), "-o", "pid=,ppid=,uid=,lstart=,ucomm=,comm="], {
    encoding: "utf8", timeout: 2_000, maxBuffer: 4 * 1024 * 1024, env: { LC_ALL: "C", TZ: "UTC" },
  })).stdout,
  wait: () => delay(250),
  end: (pid) => { process.kill(pid, "SIGKILL"); },
};

function candidates(list: string, uid: number, paths: Set<string>) {
  const found = new Map<number, string>();
  for (const line of list.split("\n")) {
    // lstart is the five words of asctime(3) in the C locale. Keep the complete executable path,
    // including spaces. Unknown/shortened output is not evidence that a process is ours.
    const row = /^\s*(\d+)\s+1\s+(\d+)\s+(\w{3}\s+\w{3}\s+\d{1,2}\s+\d\d:\d\d:\d\d\s+\d{4})\s+spawn-helper\s+(\/.*)$/.exec(line);
    if (!row) continue;
    const pid = Number(row[1]), path = row[4]!;
    if (pid > 1 && Number(row[2]) === uid && paths.has(path)) found.set(pid, row[3] + ":" + path);
  }
  return found;
}

async function snapshot(io: Sweep) {
  if (io.platform !== "darwin") return;
  const uid = io.uid();
  if (uid === undefined) return;
  const paths = new Set(io.paths());
  return { uid, paths, pids: candidates(await io.listing(uid), uid, paths) };
}

export async function orphanedHelpers(io = local): Promise<number[]> {
  const found = await snapshot(io);
  return found ? [...found.pids.keys()] : [];
}

export async function endOrphanedHelpers(io = local): Promise<number[]> {
  const first = await snapshot(io);
  if (!first?.pids.size) return [];
  // Let transient helpers exec, then recheck parent, executable, owner and start time. Never
  // signal candidates from just the first listing or other installations sharing the same host.
  await io.wait();
  const current = candidates(await io.listing(first.uid), first.uid, first.paths);
  const ended: number[] = [];
  for (const [pid, identity] of first.pids) {
    if (current.get(pid) !== identity) continue;
    try {
      io.end(pid);
      ended.push(pid);
    } catch {
      // Already gone or no longer ours to signal.
    }
  }
  return ended;
}
