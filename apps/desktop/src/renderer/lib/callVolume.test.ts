// @vitest-environment happy-dom
/** A viewer's volumes, remembered per member on this computer, and the video layers they can pick. */
import { beforeEach, expect, test } from "vitest";
import { FULL, rememberedVolumes, videoChoices, volumeOf, withVolume } from "./callVolume";

beforeEach(() => localStorage.clear());

test("a volume set for a member is remembered on this computer and read back for them alone", () => {
  let volumes = withVolume(rememberedVolumes(), "mben", "voice", { level: 1.5, muted: false });
  volumes = withVolume(volumes, "mben", "stream", { level: 0.4, muted: true });
  expect(volumeOf(volumes, "mben")).toEqual({
    voice: { level: 1.5, muted: false },
    stream: { level: 0.4, muted: true },
  });

  // A new window reads it back; someone never changed plays as sent.
  const read = rememberedVolumes();
  expect(volumeOf(read, "mben")).toEqual({
    voice: { level: 1.5, muted: false },
    stream: { level: 0.4, muted: true },
  });
  expect(volumeOf(read, "mana")).toEqual({ voice: FULL, stream: FULL });
});

test("levels stay between silent and 200%, and a member back at full is forgotten", () => {
  let volumes = withVolume(new Map(), "mben", "voice", { level: 3, muted: false });
  expect(volumeOf(volumes, "mben").voice.level).toBe(2);
  volumes = withVolume(volumes, "mben", "voice", { level: -1, muted: false });
  expect(volumeOf(volumes, "mben").voice.level).toBe(0);
  volumes = withVolume(volumes, "mben", "voice", FULL);
  expect(volumes.has("mben")).toBe(false);
  expect(JSON.parse(localStorage.getItem("uplink.callVolume")!)).toEqual({});
});

test("storage holding something else reads as nobody changed", () => {
  localStorage.setItem("uplink.callVolume", "not json");
  expect(rememberedVolumes().size).toBe(0);
  localStorage.setItem(
    "uplink.callVolume",
    JSON.stringify({ mben: { voice: { level: 9, muted: "no" } } }),
  );
  expect(volumeOf(rememberedVolumes(), "mben")).toEqual({ voice: FULL, stream: FULL });
});

test("a video offers Auto and the layers its publisher sends below the top one", () => {
  const camera = [
    { quality: 2, width: 1280, height: 720 },
    { quality: 0, width: 320, height: 180 },
    { quality: 1, width: 640, height: 360 },
  ];
  expect(videoChoices(camera, true).map((c) => [c.view, c.label, c.quality])).toEqual([
    ["auto", "Auto", undefined],
    ["medium", "Medium, 360p", 1],
    ["low", "Low, 180p", 0],
  ]);
  // A share's two layers: Auto, or the half-size one.
  const share = [
    { quality: 0, width: 960, height: 540 },
    { quality: 2, width: 1920, height: 1080 },
  ];
  expect(videoChoices(share, true).map((c) => c.label)).toEqual(["Auto", "Low, 540p"]);
  // One layer, or no simulcast: nothing lower to ask for.
  expect(videoChoices(camera, false).map((c) => c.view)).toEqual(["auto"]);
  expect(videoChoices(undefined, true).map((c) => c.view)).toEqual(["auto"]);
});
