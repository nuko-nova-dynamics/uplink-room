// @vitest-environment happy-dom
/**
 * The call bar (DESIGN.md, Calls): one pill under a channel's title with who's in the call, Join or
 * your controls, and no tiles for voice. The session and the call are stood in for.
 */
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { getFunctionName } from "convex/server";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { settle } from "@ui-sdk/core/testing";

const calls: [string, unknown][] = [];
const state = vi.hoisted(() => ({ call: {} as Record<string, unknown> }));

vi.mock("../lib/session", () => ({
  useSession: () => ({
    isAdmin: true,
    team: { name: "Harbor Labs" },
    me: { memberId: "mrosa", name: "Rosa Vega", role: "admin" },
    members: [
      { memberId: "mscout", name: "Scout", kind: "agent" },
      { memberId: "mnotes", name: "Notetaker", kind: "agent" },
    ],
  }),
  useAct: (ref: never) => async (args: unknown) => {
    calls.push([getFunctionName(ref), args]);
    return true;
  },
  useRoomQuery: (ref: never) =>
    getFunctionName(ref) === "channels:list"
      ? [
          {
            channelId: "cgeneral",
            kind: "channel",
            name: "general",
            callQuality: "standard",
            callQualityChosen: "standard",
          },
        ]
      : undefined,
}));

vi.mock("../lib/call", () => ({
  useCall: () => state.call,
  useLiveCalls: () => [],
}));

vi.mock("../lib/desktop", () => ({ fakeMedia: true, desktop: { platform: "darwin" } }));

const { CallBar, CallStage } = await import("./Call");
const { callLayout, reloadStageLayout, updateCallLayout } = await import("../lib/stageLayout");

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const person = (memberId: string, name: string) => ({
  memberId,
  name,
  kind: "person",
  takesNotes: false,
  muted: false,
  camera: false,
  screen: false,
  joinedAt: 0,
});
const live = {
  callId: "call1",
  channelId: "cgeneral",
  startedAt: Date.now() - 65_000,
  participants: [
    person("mrosa", "Rosa Vega"),
    person("mana", "Ana Ruiz"),
    person("mben", "Ben Okafor"),
    person("mchloe", "Chloe Martin"),
    { ...person("mnotes", "Notetaker"), kind: "agent", takesNotes: true },
  ],
};

const roots: Root[] = [];
beforeEach(() => {
  localStorage.clear();
  reloadStageLayout();
  calls.length = 0;
  state.call = {
    callId: null,
    channelId: null,
    status: "idle",
    speaking: new Set(),
    tiles: [],
    join: vi.fn(),
  };
});
afterEach(() => {
  for (const root of roots.splice(0)) act(() => root.unmount());
  document.body.innerHTML = "";
});

async function mount(node: React.ReactNode) {
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  roots.push(root);
  await act(async () => root.render(node));
  return host;
}
const button = (host: HTMLElement, label: string) =>
  [...host.querySelectorAll("button")].find(
    (b) => b.getAttribute("aria-label") === label || b.textContent?.trim() === label,
  );
const faces = (host: HTMLElement) =>
  [...host.querySelectorAll(".call-face-stack .call-face")].map((f) => f.getAttribute("title"));
/** A menu item (UI SDK Menu): popups render in the top layer, in the body beside the host. */
const menuItem = (label: string) =>
  [...document.querySelectorAll<HTMLElement>('[role="menuitem"]')].find(
    (i) => i.textContent?.trim() === label,
  );
async function click(el: HTMLElement | undefined) {
  await act(async () => el!.click());
  await act(() => settle());
}
async function key(el: Element, name: string) {
  await act(async () => {
    el.dispatchEvent(new KeyboardEvent("keydown", { key: name, bubbles: true }));
  });
  await act(() => settle());
}

test("outside the call: three faces and +N, the time, who's taking notes, and Join; voice takes no tiles", async () => {
  const host = await mount(
    <>
      <CallBar call={live as never} channelId={"cgeneral" as never} />
      <CallStage call={live as never} />
    </>,
  );
  expect(button(host, "5 in the call")?.textContent).toContain("+2");
  expect(faces(host)).toEqual(["Rosa Vega", "Ana Ruiz", "Ben Okafor"]);
  expect(host.querySelector(".call-time")?.textContent).toBe("01:05");
  expect(host.querySelector(".call-notes")?.getAttribute("title")).toBe(
    "Notetaker is taking notes",
  );
  // The notice never sits in a strip a narrow column can drop (spec #5, story 22).
  expect(host.querySelector('.call-notes[role="img"]')?.getAttribute("aria-label")).toBe(
    "Notetaker is taking notes",
  );
  expect(host.querySelector(".call-notes")?.closest(".call-drop")).toBeNull();
  expect(host.querySelector(".call-stage")).toBeNull();
  expect(button(host, "Mute")).toBeUndefined();

  await click(button(host, "Join call"));
  expect(state.call["join"]).toHaveBeenCalledWith("cgeneral");

  await click(button(host, "5 in the call"));
  expect(
    [...document.querySelectorAll(".call-people .call-member .truncate")].map((n) => n.textContent),
  ).toEqual(["Rosa Vega", "Ana Ruiz", "Ben Okafor", "Chloe Martin", "Notetaker"]);
});

test("in the call: whoever talks comes first, and the menu holds the camera, devices, the layout, voice quality and agents", async () => {
  state.call = {
    ...state.call,
    callId: "call1",
    channelId: "cgeneral",
    status: "connected",
    speaking: new Set(["mchloe"]),
    muted: false,
    camera: false,
    screen: false,
  };
  const host = await mount(<CallBar call={live as never} channelId={"cgeneral" as never} />);
  expect(faces(host)[0]).toBe("Chloe Martin");
  expect(host.querySelector(".call-face-stack .call-face.speaking")?.getAttribute("title")).toBe(
    "Chloe Martin",
  );
  expect(button(host, "Join call")).toBeUndefined();
  for (const label of ["Mute", "Share a screen", "More call controls", "Leave the call"])
    expect(button(host, label), label).toBeDefined();

  await click(button(host, "More call controls"));
  const items = [...document.querySelectorAll('.call-menu [role="menuitem"]')].map(
    (i) => i.textContent,
  );
  expect(items).toEqual([
    "Turn camera on",
    "Microphone, speaker and camera",
    "Reset layout",
    "Voice qualityStandard",
    "Scout",
  ]);

  await click(menuItem("Scout"));
  expect(calls).toEqual([["calls:invite", { callId: "call1", memberId: "mscout" }]]);
  expect(document.querySelector(".call-menu")).toBeNull();

  // Voice quality is a submenu: the arrow key opens it on its first choice. Escape closes the
  // choices, and Escape (once more, if the menu is still open) returns to the menu's button.
  await click(button(host, "More call controls"));
  const voice = menuItem("Voice qualityStandard")!;
  // ui-sdk.css lays out menu rows by data-slot: a submenu trigger is `menu-trigger` with role menuitem.
  expect([voice.dataset["slot"], voice.getAttribute("role")]).toEqual(["menu-trigger", "menuitem"]);
  await act(async () => voice.focus());
  await key(voice, "ArrowRight");
  expect(document.querySelectorAll('.quality-choices [role="menuitemradio"]')).toHaveLength(3);
  const choice = document.querySelector<HTMLElement>('[role="menuitemradio"]')!;
  expect(document.activeElement).toBe(choice);
  await key(choice, "Escape");
  expect(document.querySelector('[role="menuitemradio"]')).toBeNull();
  if (document.querySelector(".call-menu")) await key(document.activeElement!, "Escape");
  expect(document.querySelector(".call-menu")).toBeNull();
  expect(document.activeElement).toBe(button(host, "More call controls"));
});

test("while joining, the bar says so in place of the time", async () => {
  state.call = {
    ...state.call,
    callId: "call1",
    channelId: "cgeneral",
    status: "joining",
    speaking: new Set(),
  };
  const host = await mount(<CallBar call={live as never} channelId={"cgeneral" as never} />);
  expect(host.querySelector('.call-status[role="status"]')?.textContent).toBe("Joining");
  expect(button(host, "Mute")?.disabled).toBe(true);
});

test("someone muted for you from their tile can be unmuted from their row once their camera is off", async () => {
  const { withVolume } = await import("../lib/callVolume");
  const camera = { isMuted: false, attach: () => {}, detach: () => [] };
  const anaWithCamera = { ...live.participants[1]!, camera: true };
  let call = {
    ...live,
    participants: [live.participants[0]!, anaWithCamera, live.participants[2]!],
  };
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  roots.push(root);
  const render = () =>
    act(async () =>
      root.render(
        <>
          <CallBar call={call as never} channelId={"cgeneral" as never} />
          <CallStage call={call as never} />
        </>,
      ),
    );
  state.call = {
    ...state.call,
    callId: "call1",
    channelId: "cgeneral",
    status: "connected",
    muted: false,
    camera: false,
    screen: false,
    tiles: [
      { identity: "mrosa", join: "mrosa.j1", isLocal: true },
      { identity: "mana", join: "mana.j1", isLocal: false, camera },
    ],
    videoViews: new Map(),
    videoChoicesFor: () => [{ view: "auto", label: "Auto", hint: "" }],
    volumes: new Map(),
    setVolume: vi.fn((memberId: string, source: "voice" | "stream", volume: unknown) => {
      state.call = {
        ...state.call,
        volumes: withVolume(state.call["volumes"] as never, memberId, source, volume as never),
      };
      void render();
    }),
  };
  const mutedForAna = () => (state.call["volumes"] as Map<string, any>).get("mana")?.voice.muted;
  const checkbox = (label: string) =>
    [...document.querySelectorAll<HTMLElement>('[role="menuitemcheckbox"]')].find(
      (i) => i.textContent?.trim() === label,
    );
  await render();

  // Muted for you from her camera tile.
  await click(button(host, "Volume and quality for Ana Ruiz"));
  await click(checkbox("Mute Ana for you"));
  expect(mutedForAna()).toBe(true);
  await key(document.activeElement!, "Escape");
  await act(() => settle());

  // Her camera goes off: no tile, so no tile menu.
  call = {
    ...call,
    participants: [live.participants[0]!, live.participants[1]!, live.participants[2]!],
  };
  state.call = { ...state.call, tiles: [{ identity: "mrosa", join: "mrosa.j1", isLocal: true }] };
  await render();
  expect(host.querySelector(".call-stage")).toBeNull();
  expect(button(host, "Volume and quality for Ana Ruiz")).toBeUndefined();

  // Her row in the people list says she's muted for you, and unmutes her.
  await click(host.querySelector<HTMLElement>(".call-faces")!);
  const row = [...document.querySelectorAll<HTMLElement>(".call-people .call-member")].find((r) =>
    r.textContent?.includes("Ana Ruiz"),
  )!;
  expect(row.querySelector('[aria-label="Muted for you"]')).not.toBeNull();
  // Your own row has no volume menu.
  const mine = [...document.querySelectorAll<HTMLElement>(".call-people .call-member")].find((r) =>
    r.textContent?.includes("Rosa Vega"),
  )!;
  expect(mine.querySelector("button")).toBeNull();
  await click(row.querySelector<HTMLElement>('button[aria-label="Volume for Ana Ruiz"]')!);
  const unmute = checkbox("Mute Ana for you")!;
  expect(unmute.getAttribute("aria-checked")).toBe("true");
  await click(unmute);
  expect(mutedForAna()).toBeUndefined();
  expect(state.call["setVolume"]).toHaveBeenLastCalledWith("mana", "voice", {
    level: 1,
    muted: false,
  });
});

test("a camera pinned from its menu becomes the big one, moves in the strip by its menu, and Reset layout puts it all back", async () => {
  const camera = () => ({ isMuted: false, attach: () => {}, detach: () => [] });
  const withCamera = (i: number) => ({ ...live.participants[i]!, camera: true });
  const call = { ...live, participants: [withCamera(0), withCamera(1), withCamera(2)] };
  state.call = {
    ...state.call,
    callId: "call1",
    channelId: "cgeneral",
    status: "connected",
    muted: false,
    camera: true,
    screen: false,
    tiles: [
      { identity: "mrosa", join: "mrosa.j1", isLocal: true, camera: camera() },
      { identity: "mana", join: "mana.j1", isLocal: false, camera: camera() },
      { identity: "mben", join: "mben.j1", isLocal: false, camera: camera() },
    ],
    videoViews: new Map(),
    videoChoicesFor: () => [{ view: "auto", label: "Auto", hint: "" }],
    volumes: new Map(),
  };
  const host = await mount(
    <>
      <CallBar call={call as never} channelId={"cgeneral" as never} />
      <CallStage call={call as never} />
    </>,
  );
  const names = (where: string) =>
    [...host.querySelectorAll(`${where} .tile-name .truncate`)].map((n) => n.textContent);
  const openMenu = async (name: string) => {
    const tile = [...host.querySelectorAll<HTMLElement>(".call-stage .tile")].find((t) =>
      t.textContent?.includes(name),
    )!;
    await act(async () => {
      tile.dispatchEvent(
        new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 10, clientY: 10 }),
      );
    });
    await act(() => settle());
  };
  expect(names(".call-stage")).toEqual(["Rosa Vega", "Ana Ruiz", "Ben Okafor"]);
  // Each camera has a handle the arrow keys move.
  expect(button(host, "Move Ana Ruiz's camera")).toBeDefined();
  expect(button(host, "Move your camera")).toBeDefined();

  // Pin Ben: he's the big one, and the rest are one strip under him.
  await openMenu("Ben Okafor");
  await click(menuItem("Pin"));
  expect(names(".stage-screens")).toEqual(["Ben Okafor"]);
  expect(names(".stage-strip")).toEqual(["Rosa Vega", "Ana Ruiz"]);

  // Move Rosa (your own tile, whose menu holds only the layout) right, past Ana.
  await openMenu("Rosa Vega");
  expect(menuItem("Move left")?.getAttribute("aria-disabled")).toBe("true");
  await click(menuItem("Move right"));
  expect(names(".stage-strip")).toEqual(["Ana Ruiz", "Rosa Vega"]);
  expect(callLayout().order.slice(0, 2)).toEqual(["mana", "mrosa"]);

  // Unpin: back to a grid of cameras, in the order the viewer chose.
  await openMenu("Ben Okafor");
  await click(menuItem("Unpin"));
  expect(host.querySelector(".stage-screens")).toBeNull();
  expect(names(".call-stage")).toEqual(["Ana Ruiz", "Rosa Vega", "Ben Okafor"]);

  // The arrow keys on a handle move a camera too.
  const handle = button(host, "Move Ben Okafor's camera")!;
  await act(async () => handle.focus());
  await key(handle, "ArrowLeft");
  expect(names(".call-stage")).toEqual(["Ana Ruiz", "Ben Okafor", "Rosa Vega"]);
  expect(document.activeElement).toBe(button(host, "Move Ben Okafor's camera"));

  // Reset layout: join order again.
  await openMenu("Ben Okafor");
  await click(menuItem("Pin"));
  await click(button(host, "More call controls"));
  await click(menuItem("Reset layout"));
  expect(host.querySelector(".stage-screens")).toBeNull();
  expect(names(".call-stage")).toEqual(["Rosa Vega", "Ana Ruiz", "Ben Okafor"]);
  expect(callLayout()).toMatchObject({ order: [], pinned: null, pill: "top" });
});

/** Three people in the call with their cameras on, you (Rosa) among them. */
function threeCameras() {
  const camera = () => ({ isMuted: false, attach: () => {}, detach: () => [] });
  const withCamera = (i: number) => ({ ...live.participants[i]!, camera: true });
  state.call = {
    ...state.call,
    callId: "call1",
    channelId: "cgeneral",
    status: "connected",
    muted: false,
    camera: true,
    screen: false,
    tiles: [
      { identity: "mrosa", join: "mrosa.j1", isLocal: true, camera: camera() },
      { identity: "mana", join: "mana.j1", isLocal: false, camera: camera() },
      { identity: "mben", join: "mben.j1", isLocal: false, camera: camera() },
    ],
    videoViews: new Map(),
    videoChoicesFor: () => [{ view: "auto", label: "Auto", hint: "" }],
    volumes: new Map(),
  };
  return { ...live, participants: [withCamera(0), withCamera(1), withCamera(2)] };
}

test("a pinned camera leads the minimized strip, and is still pinned when the stage comes back", async () => {
  const call = threeCameras();
  updateCallLayout({ pinned: "camera:mben" });
  const host = await mount(
    <>
      <CallBar call={call as never} channelId={"cgeneral" as never} />
      <CallStage call={call as never} />
    </>,
  );
  const names = (where: string) =>
    [...host.querySelectorAll(`${where} .tile-name .truncate`)].map((n) => n.textContent);
  expect(names(".stage-screens")).toEqual(["Ben Okafor"]);

  await click(button(host, "Minimize the stage"));
  expect(names(".call-stage.minimized .stage-strip")).toEqual(["Ben Okafor", "Rosa Vega", "Ana Ruiz"]);

  await click(button(host, "Show the stage"));
  expect(names(".stage-screens")).toEqual(["Ben Okafor"]);
  expect(callLayout().pinned).toBe("camera:mben");
});

test("dragging a camera inside the floating strip moves the camera, not the strip", async () => {
  const call = threeCameras();
  const strip = { side: "left", edge: "top", dx: 100, dy: 100, w: 400, h: 72 } as const;
  updateCallLayout({ strip });
  // happy-dom lays nothing out: give the column a size, so the strip can be dragged at all.
  const width = vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(1000);
  const height = vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockReturnValue(700);
  try {
    const host = await mount(
      <>
        <CallBar call={call as never} channelId={"cgeneral" as never} />
        <CallStage call={call as never} />
      </>,
    );
    await click(button(host, "Minimize the stage"));
    const press = async (el: Element, dx: number) => {
      const at = { bubbles: true, cancelable: true, button: 0, pointerId: 1 };
      await act(async () => {
        el.dispatchEvent(new PointerEvent("pointerdown", { ...at, clientX: 300, clientY: 130 }));
        window.dispatchEvent(new PointerEvent("pointermove", { ...at, clientX: 300 + dx, clientY: 130 }));
        window.dispatchEvent(new PointerEvent("pointerup", { ...at, clientX: 300 + dx, clientY: 130 }));
      });
      await act(() => settle());
    };
    const ana = [...host.querySelectorAll(".call-stage.minimized .tile")].find((t) =>
      t.textContent?.includes("Ana Ruiz"),
    )!;
    await press(ana, 120);
    expect(callLayout().strip).toEqual(strip);

    // The strip's own body still drags it: the check above isn't empty.
    await press(host.querySelector(".call-stage.minimized .stage-strip")!, 120);
    expect(callLayout().strip).not.toEqual(strip);
  } finally {
    width.mockRestore();
    height.mockRestore();
  }
});
