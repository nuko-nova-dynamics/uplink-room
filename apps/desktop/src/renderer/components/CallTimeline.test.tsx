// @vitest-environment happy-dom
import { settle } from "@ui-sdk/core/testing";
import { ConvexProvider, type ConvexReactClient } from "convex/react";
import { getFunctionName } from "convex/server";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, expect, test, vi } from "vitest";
import { FakeConvex } from "../gym/fakeConvex";
import type { Id, MyTeam } from "../lib/api";
import { SessionProvider } from "../lib/session";
import { ProposalRow, type ChannelCall } from "./CallTimeline";

vi.mock("../lib/telemetry", () => ({ setTelemetryMember: vi.fn() }));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const roots: Root[] = [];
afterEach(() => {
  for (const root of roots.splice(0)) act(() => root.unmount());
  document.body.innerHTML = "";
  localStorage.clear();
});

type Proposal = ChannelCall["proposals"][number];
const me = {
  memberId: "member-me" as Id<"members">,
  name: "Opal",
  kind: "person" as const,
  role: "admin" as const,
};
const suggested = {
  memberId: "member-suggested" as Id<"members">,
  name: "Robin",
  kind: "person" as const,
  role: "member" as const,
};
const team = {
  teamId: "fixture-team",
  memberId: me.memberId,
  role: me.role,
  name: "Fixture team",
} as MyTeam;
const original: Proposal = {
  proposalId: "fixture-proposal" as Id<"taskProposals">,
  status: "pending" as const,
  title: "Review the checklist",
  owner: suggested,
  proposedBy: me,
  description: undefined,
  taskId: undefined,
  answeredBy: undefined,
};

const project = { projectId: "fixture-project" as Id<"projects">, name: "Fixture project" };

function mount({
  accepted = Promise.resolve("fixture-created-task"),
  initialProposal = original,
  hasChannelProject = true,
} = {}) {
  const calls: { path: string; args: Record<string, unknown> }[] = [];
  const client = new FakeConvex(
    (path) =>
      path === "teams:members" ? [me, suggested] : path === "projects:list" ? [project] : undefined,
    async (path, args) => {
      calls.push({ path, args });
      return accepted;
    },
  );
  const watches = vi.spyOn(client, "watchQuery");
  const projectQueries = () =>
    watches.mock.calls.flatMap(([query, args]) =>
      getFunctionName(query) === "projects:list" ? [args] : [],
    );
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  roots.push(root);
  const render = (proposal: Proposal = initialProposal) =>
    act(() =>
      root.render(
        <ConvexProvider client={client as unknown as ConvexReactClient}>
          <SessionProvider team={team}>
            <ProposalRow
              proposal={proposal}
              channelProjectId={hasChannelProject ? project.projectId : undefined}
              onOpenTask={() => {}}
            />
          </SessionProvider>
        </ConvexProvider>,
      ),
    );
  render();
  const title = () => host.querySelector<HTMLInputElement>('input[aria-label="Task title"]')!;
  const click = async (text: string) => {
    const button = [...host.querySelectorAll("button")].find((b) => b.textContent?.trim() === text);
    expect(button).toBeDefined();
    act(() => button!.click());
    await act(() => settle());
  };
  const setTitle = (value: string) =>
    act(() => {
      const input = title();
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });
  return { calls, render, title, click, setTitle, projectQueries };
}

test.each(["accepted", "dismissed"] as const)("%s proposals don't watch projects in a channel without one", (status) => {
  const f = mount({ initialProposal: { ...original, status }, hasChannelProject: false });
  expect(document.body.textContent).toContain(status === "accepted" ? "Accepted" : "Dismissed");
  expect(f.projectQueries()).toEqual([]);
});

test.each([
  [project.name, project.projectId],
  ["No project", null],
] as const)("Accept in an unassigned channel sends the %s menu choice", async (label, projectId) => {
  const f = mount({ hasChannelProject: false });
  expect(f.projectQueries()).toContainEqual({ teamId: team.teamId });
  await f.click("Accept");
  const items = [...document.querySelectorAll<HTMLElement>('[role="menuitem"]')];
  expect(items.map((item) => item.textContent?.trim())).toEqual([project.name, "No project"]);
  expect(f.calls).toEqual([]);
  await act(async () => items.find((item) => item.textContent?.trim() === label)!.click());
  expect(f.calls).toEqual([
    {
      path: "calls:acceptProposal",
      args: { teamId: team.teamId, proposalId: original.proposalId, projectId },
    },
  ]);
});

test("Cancel discards a new proposal draft before it can be accepted", async () => {
  const f = mount();
  await f.click("Edit");
  f.setTitle("Discard this draft");
  expect(f.title().value).toBe("Discard this draft");
  await f.click("Cancel");
  expect(f.title()).toBeNull();
  expect(f.calls).toEqual([]);
  await f.click("Edit");
  expect(f.title().value).toBe(original.title);
  await f.click("Accept");
  expect(f.calls).toEqual([
    {
      path: "calls:acceptProposal",
      args: {
        teamId: team.teamId,
        proposalId: original.proposalId,
        title: original.title,
        ownerId: suggested.memberId,
      },
    },
  ]);
});

test("a fresh edit picks up the latest proposal title and suggested owner", async () => {
  const f = mount();
  const latest = { ...original, title: "Review the updated checklist", owner: me };
  f.render(latest);
  await f.click("Edit");
  expect(f.title().value).toBe(latest.title);
  await f.click("Accept");
  expect(f.calls).toEqual([
    {
      path: "calls:acceptProposal",
      args: {
        teamId: team.teamId,
        proposalId: original.proposalId,
        title: latest.title,
        ownerId: me.memberId,
      },
    },
  ]);
});

test("a live proposal refresh does not overwrite an edit already in progress", async () => {
  const f = mount();
  await f.click("Edit");
  f.setTitle("My edit in progress");
  f.render({ ...original, title: "Remote refresh", owner: me });
  expect(f.title().value).toBe("My edit in progress");
  await f.click("Accept");
  expect(f.calls).toEqual([
    {
      path: "calls:acceptProposal",
      args: {
        teamId: team.teamId,
        proposalId: original.proposalId,
        title: "My edit in progress",
        ownerId: suggested.memberId,
      },
    },
  ]);
});

test("Accept in a fixed project doesn't fetch choices or send draft edits after Cancel", async () => {
  const f = mount();
  await f.click("Edit");
  f.setTitle(" ");
  const accept = [...document.querySelectorAll<HTMLButtonElement>("button")].find(
    (button) => button.textContent?.trim() === "Accept",
  )!;
  expect(accept.disabled).toBe(true);
  await f.click("Cancel");
  await f.click("Accept");
  expect(f.calls).toEqual([
    {
      path: "calls:acceptProposal",
      args: { teamId: team.teamId, proposalId: original.proposalId },
    },
  ]);
  expect(f.projectQueries()).toEqual([]);
});

test("an in-flight acceptance keeps the submitted edits and the default owner", async () => {
  let resolve!: (taskId: string) => void;
  const f = mount({ accepted: new Promise<string>((done) => (resolve = done)) });
  f.render({ ...original, owner: undefined });
  await f.click("Edit");
  f.setTitle("Submit this title");
  await f.click("Accept");
  f.setTitle("A later local edit");
  expect(f.calls).toEqual([
    {
      path: "calls:acceptProposal",
      args: {
        teamId: team.teamId,
        proposalId: original.proposalId,
        title: "Submit this title",
        ownerId: me.memberId,
      },
    },
  ]);
  await act(async () => resolve("fixture-created-task"));
});
