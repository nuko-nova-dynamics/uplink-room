// @vitest-environment happy-dom
import { settle } from "@ui-sdk/core/testing";
import { ConvexProvider, type ConvexReactClient } from "convex/react";
import { getFunctionName } from "convex/server";
import { act, StrictMode, useState } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, expect, test, vi } from "vitest";
import { FakeConvex } from "../gym/fakeConvex";
import type { Id, MyTeam } from "../lib/api";
import { SessionProvider } from "../lib/session";
import { NewProjectDialog, NewTaskDialog } from "./NewWork";

vi.mock("../lib/telemetry", () => ({ setTelemetryMember: vi.fn() }));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const team: MyTeam = {
  teamId: "fixture-team" as Id<"teams">,
  name: "Fixture team",
  memberId: "fixture-person" as Id<"members">,
  role: "member",
};
const projectId = "fixture-project" as Id<"projects">;
const roots: Root[] = [];
afterEach(() => {
  for (const root of roots.splice(0)) act(() => root.unmount());
  document.body.replaceChildren();
  localStorage.clear();
});

async function open(props: { chooseProject?: boolean; projectId?: Id<"projects"> }) {
  const created = vi.fn();
  const mutate = vi.fn(async (_path: string, _args: Record<string, unknown>) => "fixture-task");
  const client = new FakeConvex(
    (path) => path === "projects:list" ? [{ projectId, name: "Harbor" }]
      : path === "tasks:projectFileChoices" ? { more: false, files: [{ fileId: "brief-id", name: "Brief.pdf", size: 2048 }] } : [],
    mutate,
  );
  const watch = vi.spyOn(client, "watchQuery");
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  roots.push(root);
  act(() =>
    root.render(
      <ConvexProvider client={client as unknown as ConvexReactClient}>
        <SessionProvider team={team}>
          <NewTaskDialog
            {...props}
            initialTitle="Draft checklist"
            onClose={() => {}}
            onCreated={created}
          />
        </SessionProvider>
      </ConvexProvider>,
    ),
  );
  await act(() => settle());
  const projectWatches = () =>
    watch.mock.calls.filter(([ref]) => getFunctionName(ref) === "projects:list");
  const submit = async () => {
    const button = [...document.querySelectorAll("button")].find(
      (b) => b.textContent === "Create task",
    )!;
    await act(async () => button.click());
    expect(created).toHaveBeenCalledExactlyOnceWith("fixture-task");
  };
  return { projectWatches, watch, submit, mutate };
}

test("a fixed-project task uses the board's project without subscribing to project choices", async () => {
  const f = await open({ projectId });
  expect(document.querySelector("#task-project")).toBeNull();
  await f.submit();
  expect(f.mutate).toHaveBeenCalledExactlyOnceWith("tasks:create", {
    teamId: team.teamId,
    title: "Draft checklist",
    projectId,
  });
  expect(f.projectWatches()).toHaveLength(0);
});

test("the Inbox task picker still reads team project choices and files the selected task", async () => {
  const f = await open({ chooseProject: true });
  expect(f.projectWatches().map(([, args]) => args)).toContainEqual({ teamId: team.teamId });
  const picker = document.querySelector<HTMLButtonElement>("#task-project")!;
  expect(picker.textContent).toContain("No project");
  act(() => picker.click());
  await act(() => settle());
  const option = [...document.querySelectorAll<HTMLElement>('[role="option"]')].find((o) =>
    o.textContent?.includes("Harbor"),
  );
  expect(option).toBeDefined();
  act(() => option!.click());
  await act(() => settle());
  expect(picker.textContent).toContain("Harbor");
  await f.submit();
  expect(f.mutate).toHaveBeenCalledExactlyOnceWith("tasks:create", {
    teamId: team.teamId,
    title: "Draft checklist",
    projectId,
  });
});

test.each(["isComposing", "keyCode 229"])(
  "%s: a project name confirmed with an IME is only submitted on the next ordinary Enter",
  async (signal) => {
    const created = vi.fn();
    const mutate = vi.fn(async (_path: string, _args: Record<string, unknown>) => projectId);
    const client = new FakeConvex(
      (path) => (path === "github:accounts" ? { accounts: [] } : []),
      mutate,
    );
    const host = document.createElement("div");
    document.body.append(host);
    const root = createRoot(host);
    roots.push(root);
    act(() =>
      root.render(
        <ConvexProvider client={client as unknown as ConvexReactClient}>
          <SessionProvider team={team}>
            <NewProjectDialog onClose={() => {}} onCreated={created} />
          </SessionProvider>
        </ConvexProvider>,
      ),
    );
    await act(() => settle());
    const input = document.querySelector<HTMLInputElement>("#project-name")!;
    const setValue = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
    const typeName = (value: string) =>
      act(() => {
        setValue.call(input, value);
        input.dispatchEvent(new Event("input", { bubbles: true }));
      });
    typeName("とうきょう");
    const accept = new KeyboardEvent("keydown", {
      key: "Enter",
      bubbles: true,
      cancelable: true,
      isComposing: signal === "isComposing",
    });
    if (signal === "keyCode 229") Object.defineProperty(accept, "keyCode", { value: 229 });
    await act(async () => {
      input.dispatchEvent(accept);
    });
    expect(accept.defaultPrevented).toBe(false);
    expect(input.value).toBe("とうきょう");
    expect(mutate).not.toHaveBeenCalled();
    expect(created).not.toHaveBeenCalled();

    typeName("東京");
    await act(async () => {
      input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    });
    expect(mutate).toHaveBeenCalledExactlyOnceWith("projects:create", {
      teamId: team.teamId,
      name: "東京",
      repos: [],
    });
    expect(created).toHaveBeenCalledExactlyOnceWith(projectId);
  },
);

test.each(["project", "task"] as const)(
  "a dismissed %s creation cannot close a replacement dialog or navigate to the old result",
  async (kind) => {
    const first = Promise.withResolvers<string>();
    const mutate = vi
      .fn<() => Promise<string>>()
      .mockReturnValueOnce(first.promise)
      .mockRejectedValueOnce(new Error("Synthetic retry"))
      .mockResolvedValueOnce("replacement-id");
    const client = new FakeConvex(
      (path) => (path === "github:accounts" ? { accounts: [] } : []),
      mutate,
    );
    const navigate = vi.fn();
    function Host() {
      const [open, setOpen] = useState(true);
      const close = () => setOpen(false);
      const created = (id: string) => {
        close();
        navigate(id);
      };
      if (!open) return <button onClick={() => setOpen(true)}>Open again</button>;
      return kind === "project" ? (
        <NewProjectDialog onClose={close} onCreated={created} />
      ) : (
        <NewTaskDialog onClose={close} onCreated={created} />
      );
    }
    const host = document.createElement("div");
    document.body.append(host);
    const root = createRoot(host);
    roots.push(root);
    act(() =>
      root.render(
        <StrictMode>
          <ConvexProvider client={client as unknown as ConvexReactClient}>
            <SessionProvider team={team}>
              <Host />
            </SessionProvider>
          </ConvexProvider>
        </StrictMode>,
      ),
    );
    await act(() => settle());
    const field = () =>
      document.querySelector<HTMLInputElement>(
        kind === "project" ? "#project-name" : "#task-title",
      );
    const type = (name: string) =>
      act(() => {
        const input = field()!;
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(
          input,
          name,
        );
        input.dispatchEvent(new Event("input", { bubbles: true }));
      });
    const button = (name: string) =>
      [...document.querySelectorAll("button")].find((b) => b.textContent === name)!;
    const click = async (name: string) => {
      act(() => button(name).click());
      await act(() => settle());
    };
    const submit = `Create ${kind}`;
    type("First");
    await click(submit);
    await click(submit);
    expect(mutate).toHaveBeenCalledTimes(1);
    await click("Cancel");
    await click("Open again");
    type("Replacement");
    await act(async () => {
      first.resolve("old-id");
    });
    expect(navigate).not.toHaveBeenCalled();
    expect(field()?.value).toBe("Replacement");
    await click(submit);
    expect(navigate).not.toHaveBeenCalled();
    expect(field()?.value).toBe("Replacement");
    await click(submit);
    expect(navigate).toHaveBeenCalledExactlyOnceWith("replacement-id");
    expect(mutate).toHaveBeenCalledTimes(3);
  },
);


test("a project file is linked explicitly; switching projects clears the chosen IDs", async () => {
  const f = await open({ chooseProject: true, projectId });
  const calls = () => f.watch.mock.calls.filter(([ref]) => getFunctionName(ref) === "tasks:projectFileChoices");
  const button = (text: string) => [...document.querySelectorAll("button")].find((b) => b.textContent?.startsWith(text))!;
  expect(calls()).toHaveLength(0);
  act(() => button("Link a project file").click());
  await act(() => settle());
  expect(calls().some(([, args]) => args?.projectId === projectId && args?.prefix === "")).toBe(true);
  act(() => button("Link: Brief.pdf").click());
  expect(document.querySelector('[aria-label="Unlink Brief.pdf"]')).not.toBeNull();
  act(() => document.querySelector<HTMLButtonElement>("#task-project")!.click());
  await act(() => settle());
  act(() => [...document.querySelectorAll<HTMLElement>('[role="option"]')].find((o) => o.textContent?.includes("No project"))!.click());
  await act(() => settle());
  expect(document.querySelector('[aria-label="Unlink Brief.pdf"]')).toBeNull();
  await f.submit();
  expect(f.mutate).toHaveBeenCalledExactlyOnceWith("tasks:create", { teamId: team.teamId, title: "Draft checklist" });
});

test("the create dialog sends a selected existing file ID without uploading it", async () => {
  const f = await open({ projectId });
  const button = (text: string) => [...document.querySelectorAll("button")].find((b) => b.textContent?.startsWith(text))!;
  act(() => button("Link a project file").click());
  await act(() => settle());
  act(() => button("Link: Brief.pdf").click());
  await f.submit();
  expect(f.mutate).toHaveBeenCalledExactlyOnceWith("tasks:create", { teamId: team.teamId, projectId, title: "Draft checklist", projectFileIds: ["brief-id"] });
});
