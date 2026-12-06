import { useCallback, useState } from "react";
import { isVolume } from "./browserFrameMessage";

/**
 * How loud the shared browser plays for this viewer, remembered on this computer. Hyperbeam's
 * volume is local playback, so it changes only what this viewer hears.
 */
export type BrowserVolume = { level: number; muted: boolean };

const KEY = "uplink.browserVolume";
const FULL: BrowserVolume = { level: 1, muted: false };

export function rememberedBrowserVolume(): BrowserVolume {
  try {
    const saved = JSON.parse(localStorage.getItem(KEY) ?? "null") as Partial<BrowserVolume> | null;
    if (saved && isVolume(saved.level) && typeof saved.muted === "boolean")
      return { level: saved.level, muted: saved.muted };
  } catch {
    // Storage can be unavailable or hold something else; full volume is the default.
  }
  return FULL;
}

function remember(volume: BrowserVolume) {
  try {
    localStorage.setItem(KEY, JSON.stringify(volume));
  } catch {
    // Ignore: the level just isn't remembered.
  }
}

/** The level the frame plays at: 0 while muted. */
export const playbackLevel = (volume: BrowserVolume) => (volume.muted ? 0 : volume.level);

export function useBrowserVolume(): [BrowserVolume, (next: BrowserVolume) => void] {
  const [volume, setVolume] = useState(rememberedBrowserVolume);
  const change = useCallback((next: BrowserVolume) => {
    setVolume(next);
    remember(next);
  }, []);
  return [volume, change];
}
