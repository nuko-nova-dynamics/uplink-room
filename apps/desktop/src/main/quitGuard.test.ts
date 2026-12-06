import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { QuitGuard, QUIT_WINDOW_MS } from "./quitGuard";

type FakeWindow = { destroyed: boolean; sent: string[]; isDestroyed(): boolean; destroy(): void; send(channel: string): void };
function fakeWindow(): FakeWindow {
  const w: FakeWindow = {
    destroyed: false,
    sent: [],
    isDestroyed: () => w.destroyed,
    destroy: () => void (w.destroyed = true),
    send: (channel) => void w.sent.push(channel),
  };
  return w;
}
const event = () => {
  const e = { prevented: false, preventDefault: () => void (e.prevented = true) };
  return e;
};

let windows: FakeWindow[];
let quits: number;
let guard: QuitGuard;
beforeEach(() => {
  vi.useFakeTimers();
  windows = [fakeWindow()];
  quits = 0;
  guard = new QuitGuard({ windows: () => windows, quit: () => void quits++ });
});
afterEach(() => vi.useRealTimers());

test("Quit asks the window to leave its call, and quits once it says it's done, without waiting on the page", () => {
  const first = event();
  expect(guard.beforeQuit(first)).toBe(false);
  expect(first.prevented).toBe(true);
  expect(windows[0]!.sent).toEqual(["uplink:app-quitting"]);
  expect(quits).toBe(0);

  guard.ready();
  // Destroyed, not closed: beforeunload and unload don't run, so nothing on the page can hold it.
  expect(windows[0]!.destroyed).toBe(true);
  expect(quits).toBe(1);
  // The quit that follows goes ahead, with the app's own cleanup.
  const second = event();
  expect(guard.beforeQuit(second)).toBe(true);
  expect(second.prevented).toBe(false);
});

test("a window that never answers (a hung page, a leave stuck on the network) is destroyed at the bound and the app quits", () => {
  guard.beforeQuit(event());
  vi.advanceTimersByTime(QUIT_WINDOW_MS - 1);
  expect(windows[0]!.destroyed).toBe(false);
  expect(quits).toBe(0);
  vi.advanceTimersByTime(1);
  expect(windows[0]!.destroyed).toBe(true);
  expect(quits).toBe(1);
  // A late answer changes nothing.
  guard.ready();
  expect(quits).toBe(1);
});

test("Quit again while the window is still leaving quits at once", () => {
  guard.beforeQuit(event());
  expect(guard.beforeQuit(event())).toBe(false);
  expect(windows[0]!.destroyed).toBe(true);
  expect(quits).toBe(1);
  vi.advanceTimersByTime(QUIT_WINDOW_MS);
  expect(quits).toBe(1);
});

test("with no window open (an update's quitAndInstall closes them first), the quit goes ahead at once", () => {
  windows = [];
  const e = event();
  expect(guard.beforeQuit(e)).toBe(true);
  expect(e.prevented).toBe(false);
  windows = [fakeWindow()];
  windows[0]!.destroyed = true;
  expect(new QuitGuard({ windows: () => windows, quit: () => {} }).beforeQuit(event())).toBe(true);
});

test("an answer when no quit was asked for does nothing", () => {
  guard.ready();
  expect(windows[0]!.destroyed).toBe(false);
  expect(quits).toBe(0);
});
