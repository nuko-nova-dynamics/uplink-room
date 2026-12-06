// @vitest-environment happy-dom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { ConvexProvider, type ConvexReactClient } from "convex/react";
import { afterEach, expect, test, vi } from "vitest";
import { FakeConvex } from "../gym/fakeConvex";
import type { Id, MyTeam } from "../lib/api";
import { SessionProvider, ToastProvider } from "../lib/session";
import type { Nav } from "../Shell";
import { TerminalView } from "./TerminalView";

// No terminal screen or input producer: these tests only exercise the teammate's proposal form.
vi.mock("@xterm/xterm", () => {
  const subscription = () => ({ dispose() {} });
  return {
    Terminal: class {
      parser = { registerCsiHandler: subscription };
      onResize = subscription;
      onKey = subscription;
      onData = subscription;
      loadAddon() {}
      open() {}
      dispose() {}
    },
  };
});
vi.mock("@xterm/addon-fit", () => ({ FitAddon: class { fit() {} } }));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const roots: Root[] = [];
afterEach(() => {
  for (const root of roots.splice(0)) act(() => root.unmount());
  document.body.replaceChildren();
  vi.unstubAllGlobals();
});

async function mount() {
  if (!globalThis.ResizeObserver) {
    vi.stubGlobal("ResizeObserver", class {
      observe() {}
      disconnect() {}
    });
  }
  const viewer = { memberId: "m_viewer", name: "Rosa", kind: "person" };
  const driver = { memberId: "m_driver", name: "Ana", kind: "person" };
  const team = { teamId: "team1", memberId: viewer.memberId, role: "member", name: "Harbor" } as unknown as MyTeam;
  const terminalId = "t_viewed" as Id<"terminals">;
  const requests: { resolve: (value: string) => void; reject: (error: Error) => void }[] = [];
  const writes: { path: string; args: unknown }[] = [];
  const fake = new FakeConvex(
    (path) => {
      switch (path) {
        case "teams:members": return [viewer, driver];
        case "terminals:get": return { tool: "codex", title: "Shared terminal", status: "live", access: "suggest", driver, startedBy: driver, watching: [] };
        case "terminals:output": return { chunks: [], outputSeq: 0 };
        case "terminals:inputLog": return { page: [], isDone: true, continueCursor: "" };
        default: return [];
      }
    },
    async (path, args) => {
      if (path === "terminals:watch") return null;
      writes.push({ path, args });
      if (path !== "terminals:suggest") throw new Error("Unexpected mutation in the suggestion UI");
      return new Promise<string>((resolve, reject) => requests.push({ resolve, reject }));
    },
  );

  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  roots.push(root);
  await act(() => root.render(
    <ConvexProvider client={fake as unknown as ConvexReactClient}>
      <ToastProvider>
        <SessionProvider team={team}><TerminalView terminalId={terminalId} nav={{} as Nav} /></SessionProvider>
      </ToastProvider>
    </ConvexProvider>,
  ));
  act(() => host.querySelector<HTMLButtonElement>(".rail-toggle")!.click());
  const field = host.querySelector<HTMLInputElement>('input[aria-label="Suggest a command"]')!;
  const form = field.closest("form")!;
  const button = form.querySelector<HTMLButtonElement>('button[type="submit"]')!;
  return {
    field, button, requests, writes, terminalId,
    edit(text: string) {
      act(() => {
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(field, text);
        field.dispatchEvent(new Event("input", { bubbles: true }));
      });
    },
    submit(times = 1) {
      act(() => {
        for (let i = 0; i < times; i++) form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
      });
    },
    async succeed(index: number) {
      await act(() => requests[index]!.resolve("suggestion-id"));
    },
    async fail(index: number) {
      await act(() => requests[index]!.reject(new Error("Try again")));
    },
  };
}

test("repeat submission sends one proposal and clears the unchanged draft on success", async () => {
  const ui = await mount();
  ui.edit("proposal A");
  ui.submit(2);
  expect(ui.writes).toEqual([{
    path: "terminals:suggest",
    args: { terminalId: ui.terminalId, teamId: "team1", command: "proposal A" },
  }]);
  expect(ui.button.disabled).toBe(true);
  expect(ui.field.disabled).toBe(false);
  await ui.succeed(0);
  expect(ui.field.value).toBe("");
});

test.each(["proposal B", "proposal A"])("a late success preserves the edited draft: %s", async (draft) => {
  const ui = await mount();
  ui.edit("proposal A");
  ui.submit();
  ui.edit("");
  ui.edit(draft);
  await ui.succeed(0);
  expect(ui.field.value).toBe(draft);
  expect(ui.button.disabled).toBe(false);
});

test("a failed proposal leaves its draft available to retry", async () => {
  const ui = await mount();
  ui.edit("proposal A");
  ui.submit();
  await ui.fail(0);
  expect(ui.field.value).toBe("proposal A");
  expect(ui.button.disabled).toBe(false);
  ui.submit();
  expect(ui.writes).toEqual(Array.from({ length: 2 }, () => ({
    path: "terminals:suggest",
    args: { terminalId: ui.terminalId, teamId: "team1", command: "proposal A" },
  })));
  await ui.succeed(1);
  expect(ui.field.value).toBe("");
});
