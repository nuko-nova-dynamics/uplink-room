import { useCallback, useSyncExternalStore } from "react";

/**
 * Whether a channel's call stage is minimized to a strip, remembered on this computer per channel,
 * so the chat stays the way you left it when you come back to the channel or the call.
 */
const KEY = "uplink.stageMinimized";

function read(): Set<string> {
  try {
    const saved = JSON.parse(localStorage.getItem(KEY) ?? "[]") as unknown;
    return new Set(
      Array.isArray(saved) ? saved.filter((id): id is string => typeof id === "string") : [],
    );
  } catch {
    return new Set();
  }
}

let minimized = read();
const listeners = new Set<() => void>();

export function stageMinimized(channelId: string): boolean {
  return minimized.has(channelId);
}

export function setStageMinimized(channelId: string, on: boolean): void {
  if (minimized.has(channelId) === on) return;
  minimized = new Set(minimized);
  if (on) minimized.add(channelId);
  else minimized.delete(channelId);
  try {
    localStorage.setItem(KEY, JSON.stringify([...minimized]));
  } catch {
    // Not remembered, but minimized for now.
  }
  for (const listener of listeners) listener();
}

/** For tests: forget what was read, as a new window would. */
export function reloadStageLayout(): void {
  minimized = read();
}

const subscribe = (listener: () => void) => {
  listeners.add(listener);
  return () => listeners.delete(listener);
};

export function useStageMinimized(channelId: string): [boolean, (on: boolean) => void] {
  const on = useSyncExternalStore(subscribe, () => minimized.has(channelId));
  const set = useCallback((next: boolean) => setStageMinimized(channelId, next), [channelId]);
  return [on, set];
}
