/**
 * What a viewer chooses for the people in a call, for their own speakers and screen only: how loud
 * each person's voice and shared-screen sound play, and which video layer each camera and screen
 * comes in at. Nobody else hears or sees a change.
 *
 * Volumes are remembered on this computer by member, not by join, so they hold when someone joins
 * again or from another device. Video choices last for the call.
 */

/** How loud one source plays: `level` from 0 to `MAX_LEVEL` (1 is as sent), and a mute that keeps it. */
export type Volume = { level: number; muted: boolean };

/** A person's microphone, or the sound of the screen they share. */
export type AudioSource = "voice" | "stream";

export type MemberVolume = Record<AudioSource, Volume>;

/** 200%, as Discord allows: past 100% the app adds gain (lib/call.tsx). */
export const MAX_LEVEL = 2;

export const FULL: Volume = { level: 1, muted: false };

const KEY = "uplink.callVolume";

const isLevel = (value: unknown): value is number =>
  typeof value === "number" && Number.isFinite(value) && value >= 0 && value <= MAX_LEVEL;

const isVolume = (value: unknown): value is Volume =>
  typeof value === "object" &&
  value !== null &&
  isLevel((value as Volume).level) &&
  typeof (value as Volume).muted === "boolean";

/** Every member's remembered volumes. Storage that's unavailable or holds something else reads as none. */
export function rememberedVolumes(): Map<string, MemberVolume> {
  const volumes = new Map<string, MemberVolume>();
  try {
    const saved = JSON.parse(localStorage.getItem(KEY) ?? "null") as Record<
      string,
      Partial<MemberVolume>
    > | null;
    if (!saved || typeof saved !== "object") return volumes;
    for (const [memberId, entry] of Object.entries(saved)) {
      if (!entry || typeof entry !== "object") continue;
      volumes.set(memberId, {
        voice: isVolume(entry.voice) ? entry.voice : FULL,
        stream: isVolume(entry.stream) ? entry.stream : FULL,
      });
    }
  } catch {
    // Unreadable: everyone plays as sent.
  }
  return volumes;
}

/** A member's volumes, as sent when nothing is set. */
export function volumeOf(
  volumes: ReadonlyMap<string, MemberVolume>,
  memberId: string,
): MemberVolume {
  return volumes.get(memberId) ?? { voice: FULL, stream: FULL };
}

/**
 * Sets one source's volume for a member and remembers it. A member back at full, unmuted, on both
 * sources is forgotten, so storage holds only people someone changed.
 */
export function withVolume(
  volumes: ReadonlyMap<string, MemberVolume>,
  memberId: string,
  source: AudioSource,
  volume: Volume,
): Map<string, MemberVolume> {
  const next = new Map(volumes);
  const level = Math.min(MAX_LEVEL, Math.max(0, volume.level));
  const entry = { ...volumeOf(volumes, memberId), [source]: { level, muted: volume.muted } };
  if (isFull(entry.voice) && isFull(entry.stream)) next.delete(memberId);
  else next.set(memberId, entry);
  try {
    localStorage.setItem(KEY, JSON.stringify(Object.fromEntries(next)));
  } catch {
    // Not remembered on this computer, but the call still plays at it.
  }
  return next;
}

const isFull = (volume: Volume) => volume.level === 1 && !volume.muted;

/** The gain a source plays at: 0 while muted. */
export const playbackLevel = (volume: Volume) => (volume.muted ? 0 : volume.level);

// ---------- video layers ----------

/**
 * Which layer a camera or screen comes in at. Auto leaves it to adaptive stream (the tile's size)
 * and dynacast; Medium and Low ask for at most that layer whatever the tile's size. There's no
 * High: under adaptive stream a requested quality is a ceiling (LiveKit's RemoteTrackPublication
 * still takes the tile's size when it's smaller), so the top layer as a ceiling is Auto.
 */
export type VideoView = "auto" | "medium" | "low";

/** A video by its join and source, for the per-video choices. */
export type VideoKey = `${string}/${"camera" | "screen"}`;

export const videoKey = (join: string, source: "camera" | "screen"): VideoKey =>
  `${join}/${source}`;

/** One layer the publisher sends (LiveKit's `TrackInfo.layers`: quality 0 low, 1 medium, 2 high). */
export type Layer = { quality: number; width: number; height: number };

export type VideoChoice = { view: VideoView; label: string; hint: string; quality?: number };

/**
 * The choices a video offers: Auto, then each layer its publisher sends below the top one, highest
 * first. A video sent as one layer (no simulcast) offers Auto alone: there's nothing lower to ask for.
 */
export function videoChoices(
  layers: readonly Layer[] | undefined,
  simulcast: boolean,
): VideoChoice[] {
  const auto: VideoChoice = {
    view: "auto",
    label: "Auto",
    hint: "As much as the tile shows and your connection allows",
  };
  if (!simulcast || !layers) return [auto];
  const lower = [...layers]
    .filter((layer) => layer.quality >= 0 && layer.quality <= 2)
    .sort((a, b) => b.quality - a.quality)
    .slice(1);
  return [
    auto,
    ...lower.map((layer, i): VideoChoice => {
      const view: VideoView = i === lower.length - 1 ? "low" : "medium";
      const name = view === "low" ? "Low" : "Medium";
      return {
        view,
        quality: layer.quality,
        label: layer.height > 0 ? `${name}, ${layer.height}p` : name,
        hint:
          view === "low"
            ? "The least detail, for a slow connection"
            : "Less detail, whatever the tile's size",
      };
    }),
  ];
}
