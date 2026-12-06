// @vitest-environment happy-dom
/**
 * A thread's message box with files (ADR 0043), against a stand-in Convex client: a file picked,
 * pasted or dropped uploads at once with the channel composer's flow, Send waits for it, and the
 * message carries the upload. A teammate's suggestion box takes no files. Opening either box
 * while a question waits also moves focus into it.
 */
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { ConvexProvider, type ConvexReactClient } from "convex/react";
import { afterEach, expect, test, vi } from "vitest";
import type { MyTeam } from "../lib/api";
import { SessionProvider, ToastProvider } from "../lib/session";
import { FakeConvex } from "../gym/fakeConvex";
import { ThreadFoot } from "./ThreadView";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const roots: Root[] = [];
afterEach(() => {
  for (const root of roots.splice(0)) act(() => root.unmount());
  document.body.innerHTML = "";
  vi.unstubAllGlobals();
});

const team = { teamId: "team1", memberId: "m1", role: "member", name: "Harbor Labs" } as unknown as MyTeam;
const members = [{ memberId: "m1", name: "Julio", kind: "person" as const, role: "member" }];
const run = { runId: "run-1", state: "done", stateChangedAt: 0, harness: "codex", machine: { machineId: "mac", name: "julio-mbp" } };
const thread = (takesFiles = true) => ({ open: true, takesMessages: true, takesFiles, access: "watch", driver: { memberId: "m1", name: "Julio" } });

function mount(
  { isDriver = true, takesFiles = true, waiting = false } = {},
  onPost?: (path: string) => Promise<unknown>,
) {
  const sent: Record<string, unknown>[] = [];
  let uploaded!: () => void;
  const upload = new Promise<void>((resolve) => (uploaded = resolve));
  vi.stubGlobal(
    "fetch",
    vi.fn(async () => {
      await upload;
      return new Response(JSON.stringify({ storageId: "storage-1" }), { status: 200 });
    }),
  );
  const convex = new FakeConvex(
    (udfPath) => (udfPath === "teams:members" ? members : undefined),
    async (udfPath, args) => {
      if (udfPath === "messages:attachUrl") return { uploadUrl: "https://room.example/upload", uploadId: "upload-1" };
      if (udfPath === "threads:send" || udfPath === "threads:suggest") {
        sent.push(args);
        return onPost ? onPost(udfPath) : { messageId: "tm-1" };
      }
      return null;
    },
  );
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  roots.push(root);
  const currentRun = waiting
    ? { ...run, state: "waiting", prompt: { kind: "question", text: "Which label should we use?" } }
    : run;
  const currentThread = { ...thread(takesFiles), access: isDriver ? "watch" : "suggest" };
  const paint = (machineOffline = false) => act(() =>
    root.render(
      <ConvexProvider client={convex as unknown as ConvexReactClient}>
        <ToastProvider>
          <SessionProvider team={team}>
            <ThreadFoot
              run={currentRun as never}
              thread={currentThread as never}
              harness="Codex"
              isDriver={isDriver}
              canAnswer={isDriver}
              machineOffline={machineOffline}
              now={0}
            />
          </SessionProvider>
        </ToastProvider>
      </ConvexProvider>,
    ),
  );
  paint();
  return { host, sent, uploaded, paint };
}

const sendButton = (host: HTMLElement) => host.querySelector<HTMLButtonElement>("button[type=submit]")!;

test.each([true, false])(
  "confirming an IME candidate leaves the draft alone; plain Enter submits it once (driver: %s)",
  async (isDriver) => {
    const { host, sent } = mount({ isDriver });
    const box = host.querySelector("textarea")!;
    const draft = "明日";
    act(() => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(box, draft);
      box.dispatchEvent(new Event("input", { bubbles: true }));
    });
    expect(sendButton(host).disabled).toBe(false);
    const enter = (init: KeyboardEventInit = {}) =>
      new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true, ...init });
    const legacy = enter();
    Object.defineProperty(legacy, "keyCode", { value: 229 });
    for (const event of [enter({ shiftKey: true }), enter({ isComposing: true }), legacy]) {
      await act(async () => {
        box.dispatchEvent(event);
      });
      expect(event.defaultPrevented).toBe(false);
      expect(sent).toEqual([]);
      expect(box.value).toBe(draft);
    }
    const plain = enter();
    await act(async () => {
      box.dispatchEvent(plain);
    });
    expect(plain.defaultPrevented).toBe(true);
    expect(sent).toEqual([{ teamId: "team1", runId: "run-1", text: draft }]);
    expect(box.value).toBe("");
  },
);

test("a picked image uploads at once, Send waits for it, and the message carries it with or without text", async () => {
  const { host, sent, uploaded } = mount();
  const input = host.querySelector<HTMLInputElement>("input[type=file]")!;
  expect(host.querySelector("button[aria-label='Attach images or files']")).not.toBeNull();
  const file = new File([new Uint8Array([137, 80, 78, 71])], "screen.png", { type: "image/png" });
  Object.defineProperty(input, "files", { value: [file], configurable: true });
  await act(async () => input.dispatchEvent(new Event("change", { bubbles: true })));
  expect(host.querySelector(".pending-file")?.textContent).toContain("Uploading");
  expect(sendButton(host).disabled).toBe(true);
  await act(async () => uploaded());
  await act(async () => {});
  expect(host.querySelector(".pending-file")?.textContent).toContain("screen.png");
  expect(sendButton(host).disabled).toBe(false);
  await act(async () => host.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
  expect(sent).toEqual([
    expect.objectContaining({ runId: "run-1", text: "", attachments: [{ uploadId: "upload-1", storageId: "storage-1", name: "screen.png" }] }),
  ]);
  // What went leaves the box.
  expect(host.querySelector(".pending-file")).toBeNull();
});

test("a pasted file is attached, and one the room would refuse is named with why before anything uploads", async () => {
  const { host } = mount();
  const box = host.querySelector("textarea")!;
  const paste = (files: File[]) => {
    const event = new Event("paste", { bubbles: true, cancelable: true }) as Event & { clipboardData: unknown };
    event.clipboardData = { files };
    return event;
  };
  await act(async () => box.dispatchEvent(paste([new File(["<svg/>"], "logo.svg", { type: "image/svg+xml" })])));
  expect(host.querySelector(".pending-error")?.textContent).toMatch(/SVG/);
  expect(vi.mocked(fetch)).not.toHaveBeenCalled();
  await act(async () => box.dispatchEvent(paste([new File(["log"], "build.log", { type: "text/plain" })])));
  expect(host.querySelector(".pending-file")?.textContent).toContain("build.log");
});

test("a teammate's suggestion box, and a bridge too old to send files, take none", () => {
  for (const props of [{ isDriver: false }, { takesFiles: false }]) {
    const { host } = mount(props);
    expect(host.querySelector("input[type=file]")).toBeNull();
    expect(host.querySelector("button[aria-label='Attach images or files']")).toBeNull();
  }
});

test.each([true, false])(
  "opening the message box while a question waits moves focus into it (driver: %s)",
  (isDriver) => {
    const { host, paint, sent } = mount({ isDriver, waiting: true });
    const label = isDriver ? "Message Codex" : "Suggest a message to Julio";
    const composer = () => host.querySelector<HTMLTextAreaElement>(`textarea[aria-label="${label}"]`);
    expect(composer()).toBeNull();
    const reveal = host.querySelector<HTMLButtonElement>(".thread-write-anyway")!;
    reveal.focus();
    expect(document.activeElement).toBe(reveal);
    act(() => reveal.click()); // Native button activation works the same with pointer and keyboard.
    expect(host.contains(reveal)).toBe(false);
    expect(document.activeElement).toBe(composer());
    expect(sent).toEqual([]);

    // When the box returns after the machine reconnects, it must not steal focus again.
    const elsewhere = document.createElement("button");
    host.before(elsewhere);
    elsewhere.focus();
    paint(true);
    expect(composer()).toBeNull();
    paint();
    expect(composer()).not.toBeNull();
    expect(document.activeElement).toBe(elsewhere);
  },
);

test("an ordinary thread composer does not move focus on mount", () => {
  const elsewhere = document.createElement("button");
  document.body.append(elsewhere);
  elsewhere.focus();
  const { host } = mount();
  expect(host.querySelector('textarea[aria-label="Message Codex"]')).not.toBeNull();
  expect(document.activeElement).toBe(elsewhere);
});

function compose(box: HTMLTextAreaElement, value: string) {
  act(() => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(box, value);
    box.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

function submit(host: HTMLElement) {
  host.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
}

test.each([true, false])(
  "Enter and submit before repaint dispatch once, and a failure can retry (driver: %s)",
  async (isDriver) => {
    const gates: ReturnType<typeof Promise.withResolvers<unknown>>[] = [];
    const paths: string[] = [];
    const { host, sent } = mount({ isDriver }, (path) => {
      paths.push(path);
      const gate = Promise.withResolvers<unknown>();
      gates.push(gate);
      return gate.promise;
    });
    const box = host.querySelector("textarea")!;
    compose(box, "  Check this  ");
    await act(async () => {
      box.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
      submit(host);
    });
    expect(paths).toEqual([isDriver ? "threads:send" : "threads:suggest"]);
    expect(sent).toEqual([{ teamId: "team1", runId: "run-1", text: "Check this" }]);
    expect(sendButton(host).disabled).toBe(true);
    await act(async () => gates[0]!.reject(new Error("temporary failure")));
    expect(box.value).toBe("  Check this  ");
    expect(sendButton(host).disabled).toBe(false);
    await act(async () => submit(host));
    await act(async () => gates[1]!.resolve({}));
    expect(paths).toEqual(Array(2).fill(isDriver ? "threads:send" : "threads:suggest"));
    expect(box.value).toBe("");
  },
);

test.each([
  { isDriver: true, edits: ["replacement", "original"] },
  { isDriver: false, edits: [" original  "] },
])("old success preserves a newer draft even when its trimmed text matches (driver: $isDriver)",
  async ({ isDriver, edits }) => {
    const gate = Promise.withResolvers<unknown>();
    const { host, sent } = mount({ isDriver }, () => gate.promise);
    const box = host.querySelector("textarea")!;
    compose(box, "original");
    await act(async () => submit(host));
    for (const value of edits) compose(box, value);
    await act(async () => gate.resolve({}));
    expect(sent).toHaveLength(1);
    expect(box.value).toBe(edits.at(-1));
    expect(sendButton(host).disabled).toBe(false);
  },
);

test("an old send removes only its own files and errors, not a new file error", async () => {
  const gate = Promise.withResolvers<unknown>();
  const { host, sent, uploaded } = mount({}, () => gate.promise);
  const input = host.querySelector<HTMLInputElement>("input[type=file]")!;
  const pick = (files: File[]) => {
    Object.defineProperty(input, "files", { value: files, configurable: true });
    return act(async () => { input.dispatchEvent(new Event("change", { bubbles: true })); });
  };
  await pick([new File(["x"], "first.txt", { type: "text/plain" }), new File(["bad"], "old.svg", { type: "image/svg+xml" })]);
  await act(async () => uploaded());
  expect(host.querySelector(".pending-error")?.textContent).toContain("old.svg");
  await act(async () => submit(host));
  await pick([new File(["new"], "second.txt", { type: "text/plain" }), new File(["bad"], "new.svg", { type: "image/svg+xml" })]);
  await act(async () => gate.resolve({}));
  expect(sent).toEqual([expect.objectContaining({ attachments: [expect.objectContaining({ name: "first.txt" })] })]);
  expect(host.querySelector(".pending-files")?.textContent).toContain("second.txt");
  expect(host.querySelector(".pending-files")?.textContent).not.toContain("first.txt");
  expect(host.querySelector(".pending-error")?.textContent).toContain("new.svg");
});
