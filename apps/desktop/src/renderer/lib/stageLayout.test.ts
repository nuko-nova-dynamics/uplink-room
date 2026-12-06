// @vitest-environment happy-dom
/** A channel's call stage stays minimized as you left it, per channel, across windows. */
import { beforeEach, expect, test } from "vitest";
import { reloadStageLayout, setStageMinimized, stageMinimized } from "./stageLayout";

beforeEach(() => {
  localStorage.clear();
  reloadStageLayout();
});

test("minimizing one channel's stage is remembered for that channel only, and survives a new window", () => {
  setStageMinimized("cgeneral", true);
  expect(stageMinimized("cgeneral")).toBe(true);
  expect(stageMinimized("cdesign")).toBe(false);

  reloadStageLayout();
  expect(stageMinimized("cgeneral")).toBe(true);

  setStageMinimized("cgeneral", false);
  reloadStageLayout();
  expect(stageMinimized("cgeneral")).toBe(false);
});

test("storage holding something else reads as nothing minimized", () => {
  localStorage.setItem("uplink.stageMinimized", "{oops");
  reloadStageLayout();
  expect(stageMinimized("cgeneral")).toBe(false);
});
