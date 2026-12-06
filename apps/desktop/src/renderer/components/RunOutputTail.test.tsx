// @vitest-environment happy-dom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { ConvexProvider, type ConvexReactClient } from "convex/react";
import { expect, test, vi } from "vitest";
import { FakeConvex } from "../gym/fakeConvex";
import type { Id, MyTeam } from "../lib/api";
import { SessionProvider } from "../lib/session";
import { outputTail } from "../lib/work";
import { useTerminalTail } from "./RunOutput";
import { useNow } from "./useNow";

vi.mock("../lib/work", async (original) => {
  const work = await original<typeof import("../lib/work")>();
  return { ...work, outputTail: vi.fn(work.outputTail) };
});

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const me = { memberId: "m1", name: "Julio", kind: "person", role: "admin" };
const team = { teamId: "team1", memberId: me.memberId, role: "admin", name: "Test" } as unknown as MyTeam;
const terminalId = "terminal1" as Id<"terminals">;

function Preview({ lines }: { lines: number }) {
  const now = useNow();
  const { terminal, tail } = useTerminalTail(terminalId, lines);
  return (
    <div>
      <span className="clock">{now}</span>
      <span className="tail">{tail?.join(" | ")}</span>
      <span className="status">{terminal?.status}</span>
    </div>
  );
}

test("clock ticks skip steady-state terminal parsing without freezing a line or window change", () => {
  const listeners = new Set<() => void>();
  const members = [me];
  const windows: number[] = [];
  let terminal = { outputSeq: 7, status: "live" };
  const log = "Repeated example terminal progress message\n".repeat(725);
  let firstWindow = { chunks: [
    ...Array.from({ length: 6 }, (_, index) => ({ seq: index + 1, data: log })),
    { seq: 7, data: "\x1b[32mCompile complete\x1b[0m\nPacking output\rPackage ready\n" },
  ] };
  const secondWindow = {
    chunks: [{ seq: 5, data: "partial line from an earlier chunk\n\x1b[32mComplete line\x1b[0m\n" }],
  };
  const fake = new FakeConvex(
    (name, args) => {
      if (name === "teams:members") return members;
      if (name === "terminals:get") return terminal;
      if (name === "terminals:output") {
        windows.push(Number(args.afterSeq));
        return args.afterSeq === 4 ? secondWindow : firstWindow;
      }
      return undefined;
    },
    undefined,
    (listen) => {
      listeners.add(listen);
      return () => listeners.delete(listen);
    },
  );
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  const render = (lines: number) => act(() => root.render(
    <ConvexProvider client={fake as unknown as ConvexReactClient}>
      <SessionProvider team={team}>
        <Preview lines={lines} />
      </SessionProvider>
    </ConvexProvider>,
  ));
  const publish = () => {
    const subscribed = Array.from(listeners);
    act(() => { for (const listen of subscribed) listen(); });
  };
  const tail = () => host.querySelector(".tail")?.textContent;
  const parser = vi.mocked(outputTail);
  vi.useFakeTimers({ toFake: ["Date", "setInterval", "clearInterval"] });
  vi.setSystemTime(1_000);
  try {
    render(2);
    expect(tail()).toBe("Compile complete | Package ready");
    expect(windows).toContain(0);
    parser.mockClear();
    const parseCounts: number[] = [];
    for (let i = 0; i < 3; i++) {
      act(() => vi.advanceTimersByTime(1_000));
      parseCounts.push(parser.mock.calls.length);
    }
    expect(host.querySelector(".clock")?.textContent).toBe("4000");
    expect(parseCounts).toEqual([0, 0, 0]);

    render(1);
    expect(tail()).toBe("Package ready");
    expect(parser).toHaveBeenCalledTimes(1);

    firstWindow = { chunks: [
      ...firstWindow.chunks.slice(0, -1),
      { seq: 7, data: "Test result arrived\n" },
    ] };
    publish();
    expect(tail()).toBe("Test result arrived");
    expect(parser).toHaveBeenCalledTimes(2);

    // A terminal state change with the same bytes must not reparse its output.
    terminal = { ...terminal, status: "ended" };
    publish();
    expect(host.querySelector(".status")?.textContent).toBe("ended");
    expect(parser).toHaveBeenCalledTimes(2);

    terminal = { ...terminal, outputSeq: 8 };
    publish();
    expect(windows).toContain(4);
    render(2);
    expect(tail()).toBe("Complete line");
    expect(parser).toHaveBeenCalledTimes(4);
  } finally {
    act(() => root.unmount());
    host.remove();
    vi.useRealTimers();
  }
});
