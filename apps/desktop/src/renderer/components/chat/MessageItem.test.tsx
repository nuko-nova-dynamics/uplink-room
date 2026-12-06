// @vitest-environment happy-dom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { ConvexProvider, type ConvexReactClient } from "convex/react";
import { getFunctionName } from "convex/server";
import { settle } from "@ui-sdk/core/testing";
import { expect, test, vi } from "vitest";
import { FakeConvex } from "../../gym/fakeConvex";
import type { Id, MessageRow, MyTeam } from "../../lib/api";
import { SessionProvider } from "../../lib/session";
import type { Nav } from "../../Shell";
import { MessageItem } from "./MessageItem";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const me = { memberId: "m1", name: "Julio", kind: "person", role: "admin" };
const team = { teamId: "team1", memberId: "m1", role: "admin", name: "Test" } as unknown as MyTeam;
const nav = {} as Nav;
const file = {
  index: 0, name: "build.log", kind: "file" as const, contentType: "text/plain", size: 16,
  restricted: false, url: null, downloadUrl: null,
};
const image = {
  ...file, name: "plan.gif", kind: "image" as const, contentType: "image/gif",
  url: "data:image/gif;base64,R0lGODlhAQABAAAAACw=",
};
const pdf = { ...file, name: "agenda.pdf", kind: "pdf" as const, contentType: "application/pdf" };

function row(index: number, overrides: Partial<MessageRow> = {}): MessageRow {
  return {
    messageId: `msg${index}`, channelId: "general", seq: index, author: me,
    format: "markdown", body: "Message", postedAt: 1700000000000, replyCount: 0,
    repliers: [], mentionedTasks: [], mentionedRuns: [], reactions: [], previews: [],
    attachments: [], ...overrides,
  } as unknown as MessageRow;
}

function fixture() {
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  const mutation = vi.fn(async () => null);
  let projects = [{ projectId: "p1", name: "Harbor" }];
  const listeners = new Set<() => void>();
  const client = new FakeConvex(
    (path) => ({
      "teams:members": [me], "channels:list": [],
      "projects:list": projects,
    })[path],
    mutation,
    (listener) => { listeners.add(listener); return () => { listeners.delete(listener); }; },
  );
  const active = new Set<() => void>();
  const watch = client.watchQuery.bind(client);
  vi.spyOn(client, "watchQuery").mockImplementation((query, args) => {
    const result = watch(query, args);
    if (getFunctionName(query) !== "projects:list") return result;
    return { ...result, onUpdate(listener) {
      const stop = result.onUpdate(listener);
      active.add(listener);
      return () => { active.delete(listener); stop(); };
    } };
  });
  return {
    active, host, mutation,
    setProjects(next: typeof projects) {
      projects = next;
      act(() => { for (const listener of Array.from(listeners)) listener(); });
    },
    render: (messages: MessageRow[]) => act(() => root.render(
      <ConvexProvider client={client as unknown as ConvexReactClient}>
        <SessionProvider team={team}>
          {messages.map((message) => <MessageItem key={message.messageId} message={message} nav={nav} members={[]} everyone />)}
        </SessionProvider>
      </ConvexProvider>,
    )),
    cleanup: () => { act(() => root.unmount()); host.remove(); },
  };
}

test("message rows without a saveable attachment don't observe the project list", () => {
  const f = fixture();
  try {
    f.render(Array.from({ length: 50 }, (_, i) => row(i, i % 4 === 0
      ? { attachments: [file] }
      : i % 4 === 1
        ? { deletedAt: 1700000000001, attachments: [image] }
        : i % 4 === 2
          ? { system: { kind: "pinned", messageId: "pinned" as Id<"messages"> }, attachments: [pdf] }
          : {},
    )));
    expect(f.host.querySelectorAll("[data-message]")).toHaveLength(50);
    expect(f.active.size).toBe(0);
  } finally {
    f.cleanup();
  }
});

test("PDF and image rows retain Save to a project, and stop observing when attachments go away", async () => {
  const f = fixture();
  try {
    f.render([row(1, { attachments: [pdf] }), row(2, { attachments: [image] })]);
    expect(f.active.size).toBe(2);
    expect(f.host.querySelector(".attachment-file")?.textContent).toContain("Save to a project");
    await act(async () => {
      f.host.querySelector<HTMLButtonElement>(".attachment-image")!.click();
      await settle();
    });
    const save = [...document.querySelectorAll<HTMLButtonElement>("button")]
      .find((b) => b.textContent?.trim() === "Save to a project" && !f.host.contains(b));
    expect(save).toBeDefined();
    await act(async () => { save!.click(); await settle(); });
    f.setProjects([{ projectId: "p2", name: "Design review" }]);
    const project = [...document.querySelectorAll<HTMLElement>('[role="menuitem"]')]
      .find((item) => item.textContent?.trim() === "Design review");
    expect(project).toBeDefined();
    await act(async () => project!.click());
    expect(f.mutation).toHaveBeenCalledExactlyOnceWith("files:saveAttachment", {
      teamId: "team1", messageId: "msg2", attachmentIndex: 0, projectId: "p2",
    });
    f.render([row(1), row(2, { attachments: [file] })]);
    expect(f.active.size).toBe(0);
  } finally {
    f.cleanup();
  }
});
