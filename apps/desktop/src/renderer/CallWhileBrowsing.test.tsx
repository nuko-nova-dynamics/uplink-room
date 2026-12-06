// @vitest-environment happy-dom
/**
 * The owner's report (Dec 6): "when you click another channel or message or direct message, it drops
 * you from the call. That's not how Discord or Slack work." In a call, moving around the app never
 * ends, mutes or switches it, and its dock stays on screen; moving the call to another room is a
 * choice the person makes on purpose.
 */
import { act, useMemo, useState, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { ConvexProvider, type ConvexReactClient } from "convex/react";
import { settle } from "@ui-sdk/core/testing";
import { afterEach, expect, test, vi } from "vitest";
import { FakeConvex } from "./gym/fakeConvex";
import type { MyTeam } from "./lib/api";
import type { CallContextValue } from "./lib/call";
import { SessionProvider, ToastProvider } from "./lib/session";
import { usePreferences } from "./lib/theme";

// The call provider stands in for the app's: in #general's call, recording what's asked of it and
// whether it's ever unmounted (which would mute the microphone and stop the camera, lib/call.tsx).
const calls = vi.hoisted(() => ({
  join: [] as string[],
  leave: 0,
  media: 0,
  mounts: 0,
  unmounts: 0,
}));
vi.mock("./lib/call", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./lib/call")>();
  const { useEffect } = await import("react");
  function CallProvider({ children }: { children: ReactNode }) {
    const [channelId, setChannelId] = useState<string | null>("general");
    useEffect(() => {
      calls.mounts++;
      return () => void calls.unmounts++;
    }, []);
    const value = useMemo(
      () =>
        ({
          callId: channelId ? `call-${channelId}` : null,
          channelId,
          status: channelId ? "connected" : "idle",
          muted: false,
          camera: false,
          screen: false,
          speaking: new Set<string>(),
          tiles: [],
          join: async (target: string) => {
            calls.join.push(target);
            setChannelId(target);
          },
          leave: async () => {
            calls.leave++;
            setChannelId(null);
          },
          toggleMute: async () => void calls.media++,
          toggleCamera: async () => void calls.media++,
          shareScreen: async () => {},
          stopScreen: async () => {},
          shareQuality: null,
          changeShareQuality: async () => {},
          voice: "standard",
          videoViews: new Map(),
          setVideoView: () => {},
          videoChoicesFor: () => [{ view: "auto", label: "Auto", hint: "" }],
          volumes: new Map(),
          setVolume: () => {},
          cameraQuality: "720p",
          setCameraQuality: async () => {},
          micTrack: null,
          selfCamera: null,
          krisp: { state: "off", why: "a test" },
        }) as unknown as CallContextValue,
      [channelId],
    );
    return <actual.CallContext.Provider value={value}>{children}</actual.CallContext.Provider>;
  }
  return { ...actual, CallProvider };
});
vi.mock("./views/Settings", () => ({ SettingsView: () => <div>Settings</div> }));
const { Shell } = await import("./Shell");

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const roots: Root[] = [];
afterEach(() => {
  for (const root of roots.splice(0)) act(() => root.unmount());
  document.body.replaceChildren();
  localStorage.clear();
  Object.assign(calls, { join: [], leave: 0, media: 0, mounts: 0, unmounts: 0 });
});

const team = {
  teamId: "team1",
  memberId: "m1",
  role: "member",
  name: "Harbor Labs",
} as unknown as MyTeam;
const members = [
  { memberId: "m1", kind: "person", name: "Rosa" },
  { memberId: "m2", kind: "person", name: "Ana" },
];
const channel = (channelId: string, name: string, kind = "channel") => ({
  channelId,
  name,
  kind,
  unread: 0,
  mentions: 0,
  readSeq: 0,
  lastSeq: 0,
  notify: "mentions",
  callQuality: "standard",
  callQualityChosen: "standard",
});
const answers: Record<string, unknown> = {
  "teams:members": members,
  "teams:mine": [team],
  "channels:list": [
    channel("general", "general"),
    channel("design", "design"),
    { ...channel("dm-ana", "Ana", "direct"), members },
  ],
  "calls:live": [
    {
      callId: "call-general",
      channelId: "general",
      startedAt: Date.now() - 60_000,
      participants: [
        {
          kind: "person",
          memberId: "m1",
          name: "Rosa",
          muted: false,
          camera: false,
          screen: false,
          takesNotes: false,
          joinedAt: Date.now() - 60_000,
        },
        {
          kind: "person",
          memberId: "m2",
          name: "Ana",
          muted: false,
          camera: false,
          screen: false,
          takesNotes: false,
          joinedAt: Date.now() - 60_000,
        },
      ],
    },
  ],
  "inbox:get": { needsYou: [], working: [], done: [] },
  "tasks:boardPresence": { hasAny: false, hasOpen: false },
  "github:accounts": { accounts: [] },
  "members:link": null,
};

function App() {
  const prefs = usePreferences();
  return (
    <Shell
      prefs={prefs}
      teams={[team]}
      onSwitch={() => {}}
      onPick={() => {}}
      account={<span>Account</span>}
      setupStep={null}
      initialRoute={{ name: "channel", channelId: "general" as never }}
    />
  );
}

async function mount() {
  // Every conversation listed, not only the open and unread ones.
  localStorage.setItem("uplink.sidebar.allConversations", "1");
  const fake = new FakeConvex(
    (path, args) => {
      if (path in answers) return answers[path];
      if ("paginationOpts" in args) return { page: [], isDone: true, continueCursor: "" };
      return [];
    },
    async () => null,
  );
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  roots.push(root);
  await act(async () => {
    root.render(
      <ConvexProvider client={fake as unknown as ConvexReactClient}>
        <ToastProvider>
          <SessionProvider team={team}>
            <App />
          </SessionProvider>
        </ToastProvider>
      </ConvexProvider>,
    );
    await settle();
  });
  const click = async (element: HTMLElement | undefined | null) => {
    expect(element).toBeTruthy();
    await act(async () => {
      element!.click();
      await settle();
    });
  };
  const nav = (label: string) =>
    [...host.querySelectorAll<HTMLButtonElement>(".sidebar-scroll button.nav-item")].find(
      (b) => b.querySelector(".label-text")?.textContent === label,
    );
  const voiceRoom = (name: string) =>
    [...host.querySelectorAll<HTMLElement>('.voice-rooms [role="option"]')].find(
      (o) => o.querySelector(".label-text")?.textContent === name,
    );
  const dock = () => host.querySelector(".call-dock");
  return { host, click, nav, voiceRoom, dock };
}

test("moving to another channel, a direct message, the Inbox and Settings keeps the call, its media and its dock", async () => {
  const app = await mount();
  for (const [where, open] of [
    ["#design", () => app.nav("design")],
    ["the direct message", () => app.nav("Ana")],
    ["the Inbox", () => app.nav("Inbox")],
    ["Settings", () => app.host.querySelector<HTMLElement>('[aria-label="Settings"]')],
  ] as const) {
    await app.click(open());
    expect(app.dock(), `the dock in ${where}`).not.toBeNull();
    expect(app.dock()?.textContent).toContain("#general");
  }
  expect(calls).toMatchObject({ join: [], leave: 0, media: 0, mounts: 1, unmounts: 0 });
});

test("a text channel in Conversations opens it and never joins or switches calls", async () => {
  const app = await mount();
  await app.click(app.nav("design"));
  expect(app.host.querySelector(".main")?.textContent).toContain("design");
  expect(calls.join).toEqual([]);
  expect(calls.leave).toBe(0);
});

test("in a call, a click on another voice room asks before moving the call there", async () => {
  const app = await mount();
  await app.click(app.voiceRoom("design"));
  // Not moved yet: the question names both rooms.
  expect(calls.join).toEqual([]);
  const dialog = document.querySelector<HTMLElement>('[role="alertdialog"]');
  expect(dialog?.textContent).toContain("#general");
  expect(dialog?.textContent).toContain("#design");
  // Staying keeps the call where it was.
  await app.click(
    [...dialog!.querySelectorAll("button")].find((b) => b.textContent?.includes("Stay")),
  );
  expect(calls.join).toEqual([]);
  expect(app.dock()?.textContent).toContain("#general");
  // Asked again and confirmed, the call moves.
  await app.click(app.voiceRoom("design"));
  const again = document.querySelector<HTMLElement>('[role="alertdialog"]')!;
  await app.click(
    [...again.querySelectorAll("button")].find((b) => b.textContent?.includes("Switch")),
  );
  expect(calls.join).toEqual(["design"]);
});

test("in a call, Join call in another channel's header asks too, and staying keeps the call", async () => {
  const app = await mount();
  await app.click(app.nav("design"));
  await app.click(app.host.querySelector<HTMLElement>(".main .call-head-join"));
  const dialog = document.querySelector<HTMLElement>('[role="alertdialog"]');
  expect(dialog?.textContent).toContain("Switch to #design?");
  await app.click(
    [...dialog!.querySelectorAll("button")].find((b) => b.textContent?.includes("Stay")),
  );
  expect(calls.join).toEqual([]);
  expect(app.dock()?.textContent).toContain("#general");
});
