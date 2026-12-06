// @vitest-environment happy-dom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { ConvexProvider, type ConvexReactClient } from "convex/react";
import { getFunctionName, type FunctionReference } from "convex/server";
import { settle } from "@ui-sdk/core/testing";
import { expect, test, vi } from "vitest";
import { FakeConvex } from "../../gym/fakeConvex";
import type { Id, MyTeam } from "../../lib/api";
import { SessionProvider, ToastProvider } from "../../lib/session";
import { FilesView } from "./FilesView";

vi.mock("../MessageBody", () => ({
  HtmlFrame: () => <div>Sample HTML preview</div>,
  Markdown: ({ source }: { source: string }) => <span>{source}</span>,
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

test("shares open comments between the list and count, and watches resolved only when selected", async () => {
  const me = { memberId: "m1", name: "Ana", kind: "person", role: "admin" };
  const team = { teamId: "t1", memberId: "m1", name: "Sample", role: "admin" } as unknown as MyTeam;
  const projectId = "p1" as Id<"projects">;
  const file = { fileId: "f1", name: "sample.html", format: "html", content: "", version: 1, updatedAt: Date.now(), updatedBy: me };
  const first = { commentId: "c1", author: me, body: "First open comment", pin: { kind: "file" }, createdAt: Date.now(), replies: [] };
  const second = { ...first, commentId: "c2", body: "Previous resolved comment", resolvedBy: me };
  let opened = [first];
  let resolved = [second];

  const watches = new Map<() => void, Record<string, unknown>>();
  class ObservedConvex extends FakeConvex {
    override watchQuery(query: FunctionReference<"query">, args: Record<string, unknown> = {}) {
      const watch = super.watchQuery(query, args);
      if (getFunctionName(query) !== "comments:list") return watch;
      return {
        ...watch,
        onUpdate(listener: () => void) {
          watches.set(listener, args);
          return () => { watches.delete(listener); };
        },
      };
    }
  }
  const mutation = vi.fn(async (path: string, args: Record<string, unknown>) => {
    if (path === "comments:reopen") {
      const thread = resolved.find((comment) => comment.commentId === args["commentId"]);
      if (thread) {
        resolved = resolved.filter((comment) => comment !== thread);
        const { resolvedBy: _resolvedBy, ...reopened } = thread;
        opened = [...opened, reopened];
      }
    }
    return null;
  });
  const convex = new ObservedConvex((path, args) => {
    if (path === "teams:members") return [me];
    if (path === "files:list") return [file];
    if (path === "files:get") return file;
    if (path === "comments:list") return args["status"] === "resolved" ? resolved : opened;
    return undefined;
  }, mutation);
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  const states = () => [...watches.values()].map((args) => args["status"] ?? "open").sort();
  const buttons = () => [...host.querySelectorAll("button")];
  const click = (label: string) => act(() => buttons().find((button) => button.textContent?.trim() === label)!.click());
  const refresh = () => act(() => { for (const listen of watches.keys()) listen(); });

  try {
    act(() => root.render(
      <ConvexProvider client={convex as unknown as ConvexReactClient}>
        <ToastProvider>
          <SessionProvider team={team}>
            <FilesView projectId={projectId} />
          </SessionProvider>
        </ToastProvider>
      </ConvexProvider>,
    ));
    expect(states()).toEqual(["open"]);
    expect(host.textContent).toContain("Open 1");
    expect(host.textContent).toContain("First open comment");
    expect(host.textContent).not.toContain("Previous resolved comment");

    click("Resolved");
    expect(states()).toEqual(["open", "resolved"]);
    expect(host.textContent).toContain("Open 1");
    expect(host.textContent).toContain("Previous resolved comment");
    expect(host.textContent).not.toContain("First open comment");

    act(() => host.querySelector<HTMLElement>(".rail-list article")!.click());
    await act(async () => buttons().find((button) => button.textContent?.trim() === "Reopen")!.click());
    expect(mutation).toHaveBeenCalledExactlyOnceWith("comments:reopen", { teamId: "t1", commentId: "c2" });
    refresh();
    expect(host.textContent).toContain("Open 2");
    expect(host.textContent).toContain("Nothing resolved yet.");

    click("Open 2");
    expect(states()).toEqual(["open"]);
    expect(host.textContent).toContain("First open comment");
    expect(host.textContent).toContain("Previous resolved comment");

    click("New");
    await act(() => settle());
    const dialog = document.querySelector('[role="dialog"]');
    expect(dialog?.textContent).toContain("New file");
    expect(states()).toEqual(["open"]);
    act(() => [...dialog!.querySelectorAll("button")].find((button) => button.textContent === "Cancel")!.click());
    await act(() => settle());
    expect(document.querySelector('[role="dialog"]')).toBeNull();
    expect(states()).toEqual(["open"]);
    expect(mutation).toHaveBeenCalledTimes(1);
  } finally {
    act(() => root.unmount());
    host.remove();
  }
  expect(watches.size).toBe(0);
});

test("both upload entry points share one pending operation and a failed upload can be retried", async () => {
  const me = { memberId: "m1", name: "Ana", kind: "person", role: "admin" };
  const team = { teamId: "t1", memberId: "m1", name: "Sample", role: "admin" } as unknown as MyTeam;
  const projectId = "p1" as Id<"projects">;
  const existing = { fileId: "existing", name: "Team notes.html", format: "html", content: "", version: 1, updatedAt: Date.now(), updatedBy: me };
  let files: typeof existing[] = [];
  const listeners = new Set<() => void>();
  const server = { uploadUrl: "https://example.invalid/fake-upload", uploadId: "u1" };
  let rejectFirst!: (reason: Error) => void;
  const first = new Promise<typeof server>((_resolve, reject) => { rejectFirst = reject; });
  let requested = 0;
  const mutation = vi.fn(async (path: string) => {
    if (path === "files:uploadUrl") return ++requested === 1 ? first : server;
    if (path === "files:addUpload") return "uploaded";
    throw new Error("Unexpected fake mutation");
  });
  const fetch = vi.fn(async () => ({ ok: true, json: async () => ({ storageId: "s1" }) }));
  vi.stubGlobal("fetch", fetch);
  const convex = new FakeConvex(
    (path) => ({
      "teams:members": [me], "files:list": files, "files:get": existing, "comments:list": [],
    })[path],
    mutation,
    (listener) => { listeners.add(listener); return () => { listeners.delete(listener); }; },
  );
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  try {
    act(() => root.render(
      <ConvexProvider client={convex as unknown as ConvexReactClient}>
        <ToastProvider>
          <SessionProvider team={team}>
            <FilesView projectId={projectId} />
          </SessionProvider>
        </ToastProvider>
      </ConvexProvider>,
    ));
    const input = host.querySelector<HTMLInputElement>('input[type="file"]')!;
    const openPicker = vi.spyOn(input, "click");
    const emptyUpload = host.querySelector<HTMLButtonElement>(".files-empty button:last-child")!;
    const sidebarUpload = host.querySelector<HTMLButtonElement>(".file-list-actions button:last-of-type")!;
    const choose = (file: File) => {
      Object.defineProperty(input, "files", { configurable: true, value: [file] });
      input.dispatchEvent(new Event("change", { bubbles: true }));
    };

    act(() => emptyUpload.click());
    expect(openPicker).toHaveBeenCalledTimes(1);
    const report = new File(["first"], "report.pdf", { type: "application/pdf" });
    const second = new File(["second"], "second.pdf", { type: "application/pdf" });
    act(() => { choose(report); choose(second); });
    expect.soft(requested).toBe(1);
    expect.soft(emptyUpload.disabled).toBe(true);
    expect(sidebarUpload.disabled).toBe(true);
    act(() => emptyUpload.click());
    expect.soft(openPicker).toHaveBeenCalledTimes(1);

    // Someone else adds a visible file before storage answers; the disappearing empty-state
    // button must not reset the still-mounted sidebar's upload lock.
    files = [existing];
    act(() => { for (const notify of Array.from(listeners)) notify(); });
    expect(host.contains(emptyUpload)).toBe(false);
    expect.soft(sidebarUpload.disabled).toBe(true);
    await act(async () => rejectFirst(new Error("Could not start upload")));
    expect(sidebarUpload.disabled).toBe(false);
    expect(document.body.textContent).toContain("Could not start upload");

    act(() => sidebarUpload.click());
    expect.soft(openPicker).toHaveBeenCalledTimes(2);
    await act(async () => choose(second));
    expect(requested).toBe(2);
    expect(fetch).toHaveBeenCalledExactlyOnceWith(server.uploadUrl, {
      method: "POST", headers: { "Content-Type": "application/pdf" }, body: second,
    });
    expect(mutation).toHaveBeenLastCalledWith("files:addUpload", {
      teamId: "t1", projectId, name: "second.pdf", uploadId: "u1", storageId: "s1",
    });
    expect(sidebarUpload.disabled).toBe(false);
  } finally {
    act(() => root.unmount());
    host.remove();
    vi.unstubAllGlobals();
  }
});

test.each([
  ["clicks another file", "Second.html"],
  ["returns to the starting file", "First.html"],
  ["creates another file", "notes.md"],
  ["does not choose another file", "Upload.pdf"],
] as const)("an upload finishing after the person %s leaves the right file open", async (intent, expected) => {
  const me = { memberId: "m1", name: "Ana", kind: "person", role: "admin" };
  const team = { teamId: "t1", memberId: "m1", name: "Sample", role: "admin" } as unknown as MyTeam;
  const projectId = "p1" as Id<"projects">;
  const file = (fileId: string, name: string) => ({
    fileId, name, format: "html", content: "", version: 1, updatedAt: 1, updatedBy: me,
  });
  const first = file("first", "First.html");
  const second = file("second", "Second.html");
  const created = file("created", "notes.md");
  const uploaded = file("uploaded", "Upload.pdf");
  let files = [first, second];
  let finishUpload!: (fileId: string) => void;
  const result = new Promise<string>((resolve) => { finishUpload = resolve; });
  const listeners = new Set<() => void>();
  const mutations = vi.fn(async (path: string) => {
    if (path === "files:uploadUrl") return { uploadUrl: "https://example.invalid/fake-upload", uploadId: "u1" };
    if (path === "files:addUpload") return result;
    if (path === "files:save") {
      files = [...files, created];
      for (const listener of Array.from(listeners)) listener();
      return created.fileId;
    }
    throw new Error("Unexpected fake mutation");
  });
  vi.stubGlobal("fetch", vi.fn(async () => ({ ok: true, json: async () => ({ storageId: "s1" }) })));
  const convex = new FakeConvex(
    (path, args) => {
      if (path === "teams:members") return [me];
      if (path === "files:list") return files;
      if (path === "files:get") return files.find((row) => row.fileId === args["fileId"]);
      if (path === "comments:list") return [];
      return undefined;
    },
    mutations,
    (listener) => { listeners.add(listener); return () => { listeners.delete(listener); }; },
  );
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  const current = () => host.querySelector('button[aria-current="page"]')?.textContent;
  const button = (label: string, area: ParentNode = host) =>
    [...area.querySelectorAll("button")].find((b) => b.textContent?.trim() === label)!;
  const commentDraft = () => host.querySelector<HTMLTextAreaElement>('[aria-label="Write a comment"]');
  try {
    act(() => root.render(
      <ConvexProvider client={convex as unknown as ConvexReactClient}>
        <ToastProvider><SessionProvider team={team}><FilesView projectId={projectId} /></SessionProvider></ToastProvider>
      </ConvexProvider>,
    ));
    expect(current()).toBe(first.name);
    const picker = host.querySelector<HTMLInputElement>('input[type="file"]')!;
    Object.defineProperty(picker, "files", { value: [new File(["sample"], "Upload.pdf", { type: "application/pdf" })] });
    await act(async () => picker.dispatchEvent(new Event("change", { bubbles: true })));
    expect(mutations.mock.calls.map(([path]) => path)).toEqual(["files:uploadUrl", "files:addUpload"]);

    let draft: HTMLTextAreaElement | null = null;
    if (intent === "clicks another file" || intent === "returns to the starting file") {
      act(() => button(second.name).click());
      expect(current()).toBe(second.name);
      if (intent === "returns to the starting file") act(() => button(first.name).click());
      act(() => button("On the whole file").click());
      draft = commentDraft()!;
      act(() => {
        Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(draft, "Keep this unsent comment");
        draft!.dispatchEvent(new Event("input", { bubbles: true }));
      });
      expect(draft.value).toBe("Keep this unsent comment");
    } else if (intent === "creates another file") {
      act(() => button("New").click());
      await act(() => settle());
      await act(async () => button("Create doc", document.querySelector('[role="dialog"]')!).click());
      expect(current()).toBe(created.name);
    }

    await act(async () => {
      files = [...files, uploaded];
      for (const listener of Array.from(listeners)) listener();
      finishUpload(uploaded.fileId);
    });
    expect(host.textContent).toContain(uploaded.name);
    expect(document.body.textContent).toContain("Uploaded Upload.pdf");
    expect(current()).toBe(expected);
    if (draft) {
      expect(commentDraft()).toBe(draft);
      expect(draft.value).toBe("Keep this unsent comment");
    }
  } finally {
    act(() => root.unmount());
    host.remove();
    vi.unstubAllGlobals();
  }
});
