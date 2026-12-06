/**
 * Connecting to Codex's app server over its control socket (codexAppServer.ts in the protocol package).
 */
import { connect, createServer, Socket } from "node:net";
import { join } from "node:path";
import { setImmediate } from "node:timers/promises";
import { expect, test, vi } from "vitest";
import { CodexAppServer } from "@uplink-room/protocol/codexAppServer";
import { tempDir } from "./support.ts";

vi.mock("node:net", async (importOriginal) => {
  const net = await importOriginal<typeof import("node:net")>();
  return { ...net, connect: vi.fn(net.connect) };
});

test("a close after partial upgrade headers rejects the handshake", async () => {
  // open resolves its path first. Only connect is replaced; the handshake and its listeners are real.
  const path = await tempDir("uplink-codex-");
  const socket = new Socket();
  vi.spyOn(socket, "setTimeout").mockReturnThis();
  const write = vi.spyOn(socket, "write").mockReturnValue(true);
  vi.mocked(connect).mockReturnValueOnce(socket);

  const opened = CodexAppServer.open(path);
  socket.emit("connect");
  expect(write).toHaveBeenCalledWith(expect.stringContaining("Upgrade: websocket\r\n"));
  socket.emit("data", Buffer.from("HTTP/1.1 101 Switching Protocols\r\n"));
  socket.emit("close", false);
  // A closed transport cannot time out later; settle before the next event-loop turn.
  await expect(Promise.race([opened, setImmediate("still waiting")])).rejects.toThrow(/closed the connection before it answered/);
});

test.skipIf(process.platform === "win32")("a Unix socket peer that closes before answering fails the open", async ({ skip, onTestFinished }) => {
  const path = join(await tempDir("uplink-codex-"), "control.sock");
  const server = createServer((socket) => socket.once("data", () => socket.end()));
  try {
    await new Promise<void>((resolve, reject) => {
      server.once("error", reject);
      server.listen(path, () => {
        server.off("error", reject);
        resolve();
      });
    });
  } catch (error) {
    const bindError = error as NodeJS.ErrnoException;
    if (bindError?.code === "EPERM" && bindError.syscall === "listen") {
      skip("This runner denies binding a Unix socket in the test's temporary directory.");
      return;
    }
    throw error;
  }
  onTestFinished(() => {
    server.close();
  });
  await expect(CodexAppServer.open(path, 1000)).rejects.toThrow(/closed the connection before it answered/);
});

test("an explicitly refused upgrade closes the client socket immediately", async () => {
  const path = await tempDir("uplink-codex-");
  const socket = new Socket();
  vi.spyOn(socket, "setTimeout").mockReturnThis();
  vi.spyOn(socket, "write").mockReturnValue(true);
  vi.mocked(connect).mockReturnValueOnce(socket);

  const opened = CodexAppServer.open(path);
  socket.emit("connect");
  socket.emit("data", Buffer.from("HTTP/1.1 409 Conflict\r\n\r\n"));
  await expect(opened).rejects.toThrow(/refused the connection: HTTP\/1\.1 409 Conflict/);
  expect(socket.destroyed).toBe(true);
});
