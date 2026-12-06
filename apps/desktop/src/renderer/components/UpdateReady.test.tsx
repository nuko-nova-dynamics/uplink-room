// @vitest-environment happy-dom
/**
 * The restart actions read the call after the bridge's terminal probe: a call joined while the
 * probe is pending is still named, so "Restart to update" asks before ending it.
 */
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, expect, test, vi } from "vitest";
import type { RestartCost } from "../../main/updateSpec";

let resolveTerminals: (n: number) => void = () => {};
vi.mock("../lib/updates", () => ({
  restartTerminals: () => new Promise<number>((resolve) => (resolveTerminals = resolve)),
  restartToUpdate: async () => true,
  useUpdates: () => null,
}));
vi.mock("../lib/session", () => ({
  useRoomQuery: (_query: unknown, args: unknown) =>
    args === "skip" ? undefined : [{ channelId: "c1", kind: "channel", name: "general" }],
}));

const { CallContext } = await import("../lib/call");
const { WithRestartActions } = await import("./UpdateReady");
type CallValue = NonNullable<React.ContextType<typeof CallContext>>;

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root | undefined;
afterEach(() => {
  act(() => root?.unmount());
  document.body.replaceChildren();
});

test("a call joined while the terminal probe is pending is named in what the restart would end", async () => {
  const host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
  let cost: (() => Promise<RestartCost>) | undefined;
  const view = (call: Partial<CallValue>) => (
    <CallContext.Provider value={{ leave: async () => {}, ...call } as CallValue}>
      <WithRestartActions>{(actions) => ((cost = actions.cost), null)}</WithRestartActions>
    </CallContext.Provider>
  );
  act(() => root!.render(view({ status: "idle", channelId: undefined })));
  // Clicked while idle: the probe is still out when the call starts.
  const pending = cost!();
  act(() => root!.render(view({ status: "connected", channelId: "c1" } as Partial<CallValue>)));
  await act(async () => resolveTerminals(0));
  expect(await pending).toEqual({ call: { name: "#general", direct: false }, terminals: 0 });
});
