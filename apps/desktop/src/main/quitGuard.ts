/**
 * Quit always quits, within a couple of seconds, also during a call.
 *
 * In 0.2.29 and 0.2.30 the first Quit during a call never closed the window: the page left the
 * call from `beforeunload`, Electron waited on the page to finish closing, and it didn't, so the
 * window stayed open (Electron logged it unresponsive after 5 s) until the person quit again.
 *
 * Now the first `before-quit` is put off while the window leaves its call: the main process sends
 * `uplink:app-quitting`, the page leaves (renderer/lib/call.tsx, `leaveForQuit`, at most 1.5 s)
 * and answers `uplink:app-quit-ready`. Then, or at QUIT_WINDOW_MS whatever the page is doing, the
 * window is destroyed, which runs no `beforeunload` or `unload` and waits on nothing in the page,
 * and the app quits. A second Quit meanwhile quits at once. With no window open (an update's
 * `quitAndInstall` closes them first) the quit goes ahead untouched.
 */

/** The longest Quit waits for the window, past the page's own 1.5 s bound on leaving its call. */
export const QUIT_WINDOW_MS = 2_000;

export type QuitWindow = { isDestroyed(): boolean; destroy(): void; send(channel: string): void };

export type QuitGuardOptions = {
  windows: () => QuitWindow[];
  /** `app.quit()`. */
  quit: () => void;
  log?: (message: string, fields?: Record<string, string | number>) => void;
  boundMs?: number;
};

export class QuitGuard {
  readonly #options: QuitGuardOptions;
  #phase: "open" | "asking" | "closing" = "open";
  #asked = 0;
  #timer: ReturnType<typeof setTimeout> | null = null;

  constructor(options: QuitGuardOptions) {
    this.#options = options;
  }

  /** For `before-quit`: true when the quit goes ahead now, false when it's put off for the window. */
  beforeQuit(event: { preventDefault(): void }): boolean {
    if (this.#phase === "closing") return true;
    const open = this.#options.windows().filter((w) => !w.isDestroyed());
    if (open.length === 0) {
      this.#phase = "closing";
      return true;
    }
    event.preventDefault();
    if (this.#phase === "asking") {
      this.#close("quit again");
      return false;
    }
    this.#phase = "asking";
    this.#asked = Date.now();
    this.#options.log?.("asking the window to leave its call before quitting");
    for (const window of open) window.send("uplink:app-quitting");
    const bound = this.#options.boundMs ?? QUIT_WINDOW_MS;
    this.#timer = setTimeout(() => this.#close("the window didn't answer in time"), bound);
    return false;
  }

  /** The window left its call, or had none (`uplink:app-quit-ready`). */
  ready(): void {
    if (this.#phase === "asking") this.#close("the window is ready");
  }

  #close(why: string) {
    if (this.#timer) clearTimeout(this.#timer);
    this.#timer = null;
    this.#phase = "closing";
    this.#options.log?.("closing the window and quitting", { why, waitedMs: Date.now() - this.#asked });
    for (const window of this.#options.windows()) if (!window.isDestroyed()) window.destroy();
    this.#options.quit();
  }
}
