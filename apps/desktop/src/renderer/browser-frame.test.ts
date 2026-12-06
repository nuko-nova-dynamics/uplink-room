// @vitest-environment happy-dom
import { afterEach, beforeEach, expect, test, vi } from "vitest";

const embed = { volume: 1 };
const Hyperbeam = vi.fn(async () => embed);
vi.mock("@hyperbeam/web", () => ({ default: Hyperbeam }));

const EMBED_URL = "https://abc123.hyperbeam.com/session";

/** Each import of the frame script adds its own listener; remove them so each load starts alone. */
const listeners: EventListenerOrEventListenerObject[] = [];
async function load() {
  for (const listener of listeners.splice(0)) window.removeEventListener("message", listener);
  const add = vi.spyOn(window, "addEventListener");
  vi.resetModules();
  Hyperbeam.mockClear();
  await import("./browser-frame");
  for (const [type, listener] of add.mock.calls) if (type === "message") listeners.push(listener);
  add.mockRestore();
}

beforeEach(async () => {
  embed.volume = 1;
  document.body.innerHTML = '<div id="browser"></div>';
  await load();
});
afterEach(() => {
  for (const listener of listeners.splice(0)) window.removeEventListener("message", listener);
});

/** A message as the app posts it; the frame's parent is this window in the test. */
async function post(data: Record<string, unknown>, source: Window | null = window) {
  window.dispatchEvent(new MessageEvent("message", { source, data: { source: "uplink-room", ...data } }));
  await Promise.resolve();
}

test("the frame starts at the viewer's volume and follows later levels", async () => {
  await post({ type: "connect", embedUrl: EMBED_URL, ticket: "t1", volume: 0.25 });
  expect(Hyperbeam).toHaveBeenCalledWith(
    expect.anything(),
    EMBED_URL,
    expect.objectContaining({ volume: 0.25 }),
  );
  await post({ type: "volume", volume: 0 });
  expect(embed.volume).toBe(0);
  await post({ type: "volume", volume: 0.8 });
  expect(embed.volume).toBe(0.8);
});

test("the frame ignores a level outside 0 to 1, or from another window", async () => {
  await post({ type: "connect", embedUrl: EMBED_URL, ticket: "t1", volume: 0.5 });
  for (const volume of [1.5, -0.1, Number.NaN, "0.2", null]) await post({ type: "volume", volume });
  await post({ type: "volume", volume: 0 }, null);
  expect(embed.volume).toBe(0.5);
  // A connect without a usable level is refused, like one with a link the frame won't open.
  await load();
  await post({ type: "connect", embedUrl: EMBED_URL, ticket: "t2", volume: 2 });
  expect(Hyperbeam).not.toHaveBeenCalled();
});
