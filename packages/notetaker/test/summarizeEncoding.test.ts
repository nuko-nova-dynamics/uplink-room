import { spawn, type ChildProcess } from "node:child_process";
import { EventEmitter } from "node:events";
import { PassThrough } from "node:stream";
import { expect, test, vi } from "vitest";
import { commandSummarizer } from "../src/summarize.ts";

vi.mock("node:child_process", () => ({ spawn: vi.fn() }));

const fixture = {
  channel: "test",
  people: ["María"],
  lines: [{ speaker: "María", text: "El resumen está listo. ✅", at: 0 }],
  language: "es",
};

function pipeChild() {
  const child = Object.assign(new EventEmitter(), {
    stdin: new PassThrough(),
    stdout: new PassThrough(),
    stderr: new PassThrough(),
  });
  vi.mocked(spawn).mockReturnValueOnce(child as unknown as ChildProcess);
  return child;
}

function writeSplit(pipe: PassThrough, value: string, ...boundaries: number[]) {
  const bytes = Buffer.from(value);
  let at = 0;
  for (const boundary of boundaries) {
    pipe.write(bytes.subarray(at, boundary));
    at = boundary;
  }
  pipe.end(bytes.subarray(at));
}

test("command summaries preserve split UTF-8 accents and emoji from stdout", async () => {
  const child = pipeChild();
  const summary = commandSummarizer("fixture")(fixture);
  const response = JSON.stringify({
    outcome: { text: fixture.lines[0]!.text, lines: [1] },
    tasks: [{ title: "Enviar el resumen", owner: "María", lines: [1] }],
  });
  const bytes = Buffer.from(response);
  writeSplit(
    child.stdout,
    response,
    bytes.indexOf(Buffer.from("á")) + 1,
    bytes.indexOf(Buffer.from("✅")) + 2,
    bytes.indexOf(Buffer.from("í")) + 1,
  );
  child.stderr.end();
  child.emit("close", 0);
  await expect(summary).resolves.toEqual({
    notes: "El resumen está listo. ✅",
    tasks: [{ title: "Enviar el resumen", owner: "María" }],
  });
});

test("nonzero exit still fails with complete UTF-8 stderr diagnostics", async () => {
  const child = pipeChild();
  const summary = commandSummarizer("fixture")(fixture);
  const stderr = "Faltó la configuración 🔧";
  const bytes = Buffer.from(stderr);
  child.stdout.end();
  writeSplit(
    child.stderr,
    stderr,
    bytes.indexOf(Buffer.from("ó")) + 1,
    bytes.indexOf(Buffer.from("🔧")) + 2,
  );
  child.emit("close", 7);
  await expect(summary).rejects.toThrow("fixture exited with 7: Faltó la configuración 🔧");
});
