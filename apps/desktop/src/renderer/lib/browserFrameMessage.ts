/**
 * What the app may post to the shared-browser frame (browser-frame.ts), checked before the frame
 * acts on it. The frame also checks that the message came from its parent window.
 */
export type AppToFrame =
  | { type: "connect"; embedUrl: string; ticket: string; volume: number }
  | { type: "volume"; volume: number };

/** Only Hyperbeam session pages, as the REST API returns them. */
const EMBED_URL = /^https:\/\/[a-z0-9-]+\.hyperbeam\.com\//;

/** A playback level for Hyperbeam's `volume`: a number from 0 (silent) to 1 (full). */
export const isVolume = (value: unknown): value is number =>
  typeof value === "number" && Number.isFinite(value) && value >= 0 && value <= 1;

/**
 * The message, or null for anything that isn't a well-formed message from the room, or
 * "bad-connect" for a connect message the frame refuses (a link it won't open, a wrong field).
 */
export function readAppMessage(data: unknown): AppToFrame | "bad-connect" | null {
  if (!data || typeof data !== "object") return null;
  const message = data as Record<string, unknown>;
  if (message.source !== "uplink-room") return null;
  if (message.type === "volume")
    return isVolume(message.volume) ? { type: "volume", volume: message.volume } : null;
  if (message.type !== "connect") return null;
  const { embedUrl, ticket, volume } = message;
  if (
    typeof embedUrl !== "string" ||
    typeof ticket !== "string" ||
    !EMBED_URL.test(embedUrl) ||
    !isVolume(volume)
  )
    return "bad-connect";
  return { type: "connect", embedUrl, ticket, volume };
}
