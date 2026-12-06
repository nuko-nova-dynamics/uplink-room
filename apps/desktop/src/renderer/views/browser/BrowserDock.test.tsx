// @vitest-environment happy-dom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { ConvexProvider, type ConvexReactClient } from "convex/react";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { FakeConvex } from "../../gym/fakeConvex";
import type { Id, MyTeam } from "../../lib/api";
import { SessionProvider, ToastProvider } from "../../lib/session";
import { BrowserDock } from "./BrowserDock";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
let root: Root;
beforeEach(() => {
  // happy-dom cannot load Electron's custom scheme. A local blank document gives each
  // real iframe its own contentWindow, so we can drive its normal message handshake.
  const setAttribute = HTMLIFrameElement.prototype.setAttribute;
  vi.spyOn(HTMLIFrameElement.prototype, "setAttribute").mockImplementation(function (
    this: HTMLIFrameElement,
    name: string,
    value: string,
  ) {
    if (name === "src" && value.startsWith("uplink-frame:")) {
      setAttribute.call(this, "srcdoc", "<!doctype html>");
    } else setAttribute.call(this, name, value);
  });
});
afterEach(() => {
  act(() => root.unmount());
  document.body.innerHTML = "";
  localStorage.clear();
  vi.restoreAllMocks();
});

type Join = { embedUrl: string; ticket: string };
async function mount(join: () => Promise<Join>) {
  const member = { memberId: "m1", name: "Ari", kind: "person", role: "member" };
  const browser = {
    browserId: "b1",
    status: "live",
    driver: member,
    startedBy: member,
    access: "open",
    watching: [],
  };
  const answers: Record<string, unknown> = {
    "teams:members": [member],
    "browsers:settings": { configured: true },
    "browsers:list": [browser],
    "browsers:suggestions": [],
    "browsers:wheelRequests": [],
    "savedLogins:list": [],
  };
  const client = new FakeConvex(
    (path, args) =>
      path === "browsers:list" && args.channelId === "c2"
        ? [{ ...browser, browserId: "b2" }]
        : answers[path],
    (path) => (path === "browsers:join" ? join() : Promise.resolve(null)),
  );
  const host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
  const switchChannel = (id: string) =>
    act(async () =>
      root.render(
        <ConvexProvider client={client as unknown as ConvexReactClient}>
          <ToastProvider>
            <SessionProvider
              team={{ teamId: "t1", memberId: "m1", role: "member", name: "Team" } as MyTeam}
            >
              <BrowserDock
                channelId={id as Id<"channels">}
                channelName="test"
                size="side"
                onClose={() => {}}
                onToggleSize={() => {}}
              />
            </SessionProvider>
          </ToastProvider>
        </ConvexProvider>,
      ),
    );
  await switchChannel("c1");
  return { host, switchChannel };
}

function frameEvent(source: Window, data: Record<string, string>) {
  act(() => {
    window.dispatchEvent(
      new MessageEvent("message", {
        source,
        data: { source: "uplink-browser-frame", ...data },
      }),
    );
  });
}

function retry(host: HTMLElement) {
  const reconnect = [...host.querySelectorAll("button")].find((b) => b.textContent === "Reconnect");
  expect(reconnect).toBeDefined();
  act(() => reconnect!.click());
}

test("Reconnect waits for a fresh ticket instead of remounting the old frame", async () => {
  const fresh = Promise.withResolvers<Join>();
  const joined = (ticket: string) => ({ ticket, embedUrl: "https://example.invalid" });
  const join = vi
    .fn<() => Promise<Join>>()
    .mockResolvedValueOnce(joined("old"))
    .mockReturnValueOnce(fresh.promise);
  const { host } = await mount(join);
  const frame = () => host.querySelector("iframe");
  const oldWindow = frame()!.contentWindow!;
  frameEvent(oldWindow, { type: "state", state: "failed" });
  retry(host);
  expect(join).toHaveBeenCalledTimes(2);
  expect(frame()).toBeNull();
  frameEvent(oldWindow, { type: "error", message: "Late frame failure" });
  await act(async () => fresh.resolve(joined("fresh")));
  const newWindow = frame()!.contentWindow!;
  expect(newWindow).not.toBe(oldWindow);
  const sent = vi.spyOn(newWindow, "postMessage").mockImplementation(() => {});
  frameEvent(newWindow, { type: "ready" });
  expect(sent).toHaveBeenCalledWith(
    expect.objectContaining({ ticket: "fresh" }),
    "uplink-frame://browser",
  );
  frameEvent(oldWindow, { type: "state", state: "failed" });
  frameEvent(newWindow, { type: "state", state: "playing" });
  expect(host.querySelector('.browser-frame[data-playing="true"]')).not.toBeNull();
});

test("a failed join still lets the person reconnect", async () => {
  const join = vi
    .fn<() => Promise<Join>>()
    .mockRejectedValueOnce(new Error("Join unavailable"))
    .mockResolvedValueOnce({ ticket: "next", embedUrl: "https://example.invalid" });
  const { host } = await mount(join);
  expect(host.querySelector("iframe")).toBeNull();
  retry(host);
  await act(async () => {});
  expect(join).toHaveBeenCalledTimes(2);
  expect(host.querySelector("iframe")).not.toBeNull();
});

test("a late join from the previous channel cannot replace the current frame", async () => {
  const a = Promise.withResolvers<Join>();
  const b = Promise.withResolvers<Join>();
  const join = vi
    .fn<() => Promise<Join>>()
    .mockReturnValueOnce(a.promise)
    .mockReturnValueOnce(b.promise);
  const { host, switchChannel } = await mount(join);
  await switchChannel("c2");
  expect(join).toHaveBeenCalledTimes(2);
  await act(async () => b.resolve({ ticket: "b", embedUrl: "https://example.invalid" }));
  const current = host.querySelector("iframe");
  expect(current).not.toBeNull();
  await act(async () => a.resolve({ ticket: "a", embedUrl: "https://example.invalid" }));
  expect(host.querySelector("iframe")).toBe(current);
});

test("the volume control sends this viewer's level to the frame and remembers it", async () => {
  localStorage.setItem("uplink.browserVolume", JSON.stringify({ level: 0.5, muted: false }));
  const join = vi.fn<() => Promise<Join>>().mockResolvedValue({
    ticket: "t1",
    embedUrl: "https://example.invalid",
  });
  const { host } = await mount(join);
  const target = host.querySelector("iframe")!.contentWindow!;
  const sent = vi.spyOn(target, "postMessage").mockImplementation(() => {});
  frameEvent(target, { type: "ready" });
  frameEvent(target, { type: "state", state: "playing" });
  expect(sent).toHaveBeenCalledWith(
    expect.objectContaining({ type: "connect", volume: 0.5 }),
    "uplink-frame://browser",
  );
  const mute = host.querySelector<HTMLButtonElement>('[aria-label="Mute the browser for you"]');
  act(() => mute!.click());
  expect(sent).toHaveBeenLastCalledWith(
    { source: "uplink-room", type: "volume", volume: 0 },
    "uplink-frame://browser",
  );
  expect(JSON.parse(localStorage.getItem("uplink.browserVolume")!)).toEqual({
    level: 0.5,
    muted: true,
  });
});
