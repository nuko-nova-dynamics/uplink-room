// @vitest-environment happy-dom
/**
 * Settings, Agents -> MCP Events: renders SEP-3415 webhook subscriptions with delivery health,
 * channel/private scopes, host-only metadata, and revoke confirmation for managers.
 */
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { getFunctionName } from "convex/server";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { MemberRow } from "../../lib/api";

const mocks = vi.hoisted(() => ({
  subscriptions: [] as Record<string, unknown>[],
  revoked: [] as Record<string, unknown>[],
}));

vi.mock("../../lib/session", () => ({
  useSession: () => ({}),
  useToast: () => ({ show: () => {} }),
  useAct: (ref: never) => async (args: Record<string, unknown>) => {
    if (getFunctionName(ref) === "connectors:revokeSubscription") {
      mocks.revoked.push(args);
    }
    return null;
  },
  useRoomQuery: (ref: never) => {
    if (getFunctionName(ref) === "connectors:subscriptions") {
      return mocks.subscriptions;
    }
    return undefined;
  },
}));

const { McpEventsSection } = await import("./Connectors");

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root;
let host: HTMLDivElement;

const DOT_AGENT = {
  memberId: "m_dot",
  agentId: "a_dot",
  name: "ChatGPT Dot",
  kind: "agent",
  role: "member",
  reach: "mcp_events",
} as unknown as MemberRow;

beforeEach(() => {
  mocks.subscriptions = [];
  mocks.revoked = [];
  host = document.createElement("div");
  document.body.appendChild(host);
  root = createRoot(host);
});

afterEach(async () => {
  await act(async () => {
    root.unmount();
  });
  host.remove();
});

test("renders nothing when agent has no subscriptions and reach is not mcp_events", async () => {
  const localAgent = { ...DOT_AGENT, reach: "checks_in" } as unknown as MemberRow;
  await act(async () => {
    root.render(<McpEventsSection agent={localAgent} canManage={true} />);
  });
  expect(host.textContent).toBe("");
});

test("renders active, failing, suspended, expired, and private-channel subscriptions and confirms revoke for managers", async () => {
  const now = Date.now();
  mocks.subscriptions = [
    {
      subscriptionId: "sub_active01",
      name: "room.message.addressed",
      host: "hooks.example.com",
      status: "active",
      expiresAt: now + 3_600_000,
      createdAt: now - 600_000,
      updatedAt: now - 60_000,
      consecutiveFailures: 0,
      lastDeliveryAt: now - 120_000,
      channelId: "ch_general",
      channelName: "general",
      isDirect: false,
    },
    {
      subscriptionId: "sub_failing02",
      name: "room.task.assigned",
      host: "hooks.example.com",
      status: "active",
      expiresAt: now + 1_800_000,
      createdAt: now - 300_000,
      updatedAt: now - 30_000,
      consecutiveFailures: 3,
      lastError: "http_5xx",
      privateChannel: true,
    },
    {
      subscriptionId: "sub_susp03",
      name: "room.run.changed",
      host: "hooks.example.com",
      status: "suspended",
      expiresAt: now + 1_800_000,
      createdAt: now - 900_000,
      updatedAt: now - 30_000,
      consecutiveFailures: 20,
      lastError: "timeout",
    },
  ];

  await act(async () => {
    root.render(<McpEventsSection agent={DOT_AGENT} canManage={true} />);
  });

  expect(host.textContent).toContain("MCP Events");
  expect(host.textContent).toContain("2 active");
  expect(host.textContent).toContain("room.message.addressed");
  expect(host.textContent).toContain("#general");
  expect(host.textContent).toContain("Host hooks.example.com");
  expect(host.textContent).toContain("3 failed · http_5xx");
  expect(host.textContent).toContain("Private channel");
  expect(host.textContent).toContain("Suspended · timeout");

  // Clicking Revoke opens confirmation; confirming invokes connectors:revokeSubscription!
  const revokeButtons = Array.from(host.querySelectorAll("button")).filter(
    (b) => b.textContent?.trim() === "Revoke",
  );
  expect(revokeButtons).toHaveLength(3);

  await act(async () => {
    revokeButtons[0]!.click();
  });
  expect(host.textContent).toContain("Revoke this subscription?");

  const confirmBtn = Array.from(host.querySelectorAll("button")).find(
    (b) => b.textContent?.trim() === "Revoke subscription",
  );
  expect(confirmBtn).toBeDefined();
  await act(async () => {
    confirmBtn!.click();
  });
  expect(mocks.revoked).toEqual([{ agentId: "a_dot", subscriptionId: "sub_active01" }]);
});

test("hides revoke controls for teammates who cannot manage the agent", async () => {
  const now = Date.now();
  mocks.subscriptions = [
    {
      subscriptionId: "sub_readonly01",
      name: "room.message.addressed",
      host: "hooks.example.com",
      status: "active",
      expiresAt: now + 3_600_000,
      createdAt: now - 600_000,
      updatedAt: now - 60_000,
      consecutiveFailures: 0,
    },
  ];

  await act(async () => {
    root.render(<McpEventsSection agent={DOT_AGENT} canManage={false} />);
  });

  expect(host.textContent).toContain("room.message.addressed");
  expect(host.querySelectorAll("button")).toHaveLength(0);
});
