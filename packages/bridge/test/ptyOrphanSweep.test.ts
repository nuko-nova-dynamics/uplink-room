import { describe, expect, it, vi } from "vitest";
import { endOrphanedHelpers, helperPaths } from "../src/ptyOrphans.ts";

const root = "/Applications/Uplink Room.app/Contents/Resources/app.asar.unpacked/node_modules/node-pty";
const prebuilt = root + "/prebuilds/darwin-arm64/spawn-helper";
const compiled = root + "/build/Release/spawn-helper";
const date = "Thu Dec  3 21:20:12 2026";
const row = (pid: number, path = prebuilt, ppid = 1, uid = 501, name = "spawn-helper", start = date) =>
  `  ${pid}  ${ppid}  ${uid}  ${start}  ${name}   ${path}`;

function desktop(...snapshots: string[][]) {
  return {
    platform: "darwin",
    uid: () => 501,
    paths: vi.fn(() => [prebuilt, compiled]),
    listing: vi.fn(async () => snapshots.shift()!.join("\n")),
    wait: vi.fn(async () => {}),
    end: vi.fn((_pid: number) => {}),
  };
}

describe("sweeping stuck macOS PTY helpers", () => {
  it("uses the resolved installation and the physical Electron unpack directory", () => {
    expect(helperPaths(root.replace("app.asar.unpacked", "app.asar") + "/package.json", "arm64", (p) => p))
      .toEqual([compiled, prebuilt]);
    expect(helperPaths("/symlink/node-pty/package.json", "x64", (path) => {
      expect(path).toBe("/symlink/node-pty");
      return "/actual/node-pty";
    })).toEqual(["/actual/node-pty/build/Release/spawn-helper", "/actual/node-pty/prebuilds/darwin-x64/spawn-helper"]);
  });

  it("ends only orphan helpers from this install owned by the bridge user", async () => {
    const rows = [
      row(48), row(49, compiled), row(50, prebuilt, 781), row(51, prebuilt, 1, 502),
      row(52, prebuilt.replace("Uplink Room.app", "Other Uplink.app")),
      row(53, prebuilt + " copy"), row(54, "/bin/bash " + prebuilt), row(55, prebuilt, 1, 501, "zsh"),
      row(1), "unreadable row",
    ];
    const io = desktop(rows, rows);
    expect(await endOrphanedHelpers(io)).toEqual([48, 49]);
    expect(io.end.mock.calls).toEqual([[48], [49]]);
  });

  it("ignores vanished, reparented, exec'd, replaced and newly appeared processes", async () => {
    const io = desktop([row(101), row(102), row(103), row(104), row(105)],
      [row(102, prebuilt, 72), row(103, "/bin/zsh"), row(104, prebuilt, 1, 501, "spawn-helper", date.replace(":12", ":15")),
        row(105, compiled), row(106)]);
    expect(await endOrphanedHelpers(io)).toEqual([]);
    expect(io.wait).toHaveBeenCalledOnce();
    expect(io.end).not.toHaveBeenCalled();
  });

  it("does not report failed signals or prevent cleanup of the next candidate", async () => {
    const rows = [row(101), row(102)];
    const io = desktop(rows, rows);
    io.end.mockImplementationOnce(() => { throw new Error("ESRCH"); });
    expect(await endOrphanedHelpers(io)).toEqual([102]);
  });

  it("leaves every process alone if the recheck fails", async () => {
    const io = desktop([row(101)]);
    io.listing.mockResolvedValueOnce(row(101)).mockRejectedValueOnce(new Error("ps timed out"));
    await expect(endOrphanedHelpers(io)).rejects.toThrow("ps timed out");
    expect(io.end).not.toHaveBeenCalled();
  });

  it("does not wait or rescan when no helper qualifies", async () => {
    const io = desktop([row(70, prebuilt, 123)]);
    expect(await endOrphanedHelpers(io)).toEqual([]);
    expect(io.listing).toHaveBeenCalledTimes(1);
    expect(io.wait).not.toHaveBeenCalled();
  });

  it.each(["linux", "win32"])("never resolves binaries or inspects processes on %s", async (platform) => {
    const io = { ...desktop(), platform };
    expect(await endOrphanedHelpers(io)).toEqual([]);
    expect(io.paths).not.toHaveBeenCalled();
    expect(io.listing).not.toHaveBeenCalled();
    expect(io.end).not.toHaveBeenCalled();
  });
});
