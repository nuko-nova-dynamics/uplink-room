import { useCallback } from "react";
import {
  AlertDialog,
  AlertDialogClose,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogTitle,
  createConfirm,
} from "@ui-sdk/react/alert-dialog";
import { api, type Id } from "../lib/api";
import { useCall } from "../lib/call";
import { log } from "../lib/log";
import { useRoomQuery } from "../lib/session";

/** The call you're in and the room a switch would move it to. */
type Switch = { from: string; to: string };

/** One question for the whole window, made on first use; the shell renders its dialog once (SwitchCallDialog). */
let ask: ReturnType<typeof createConfirm<Switch>> | null = null;
const askSwitch = () => (ask ??= createConfirm<Switch>());

/**
 * Joins a channel's call, the way every Join in the app does. In a call somewhere else it first asks
 * whether to switch, since joining leaves the call you're in: the Voice list doubles as the channel
 * list, so a click there meant for the conversation must never move the call by itself. Resolves
 * false when the person stays where they are.
 */
export function useJoinCall(): (channelId: Id<"channels">) => Promise<boolean> {
  const call = useCall();
  return useCallback(
    async (channelId) => {
      const from = call.status !== "idle" ? call.channelId : null;
      if (from && from !== channelId) {
        const yes = await askSwitch()({ from, to: channelId });
        log.info("call", yes ? "switching calls" : "staying in the call");
        if (!yes) return false;
      }
      await call.join(channelId);
      return true;
    },
    [call],
  );
}

/** The switch question, rendered once by the shell. */
export function SwitchCallDialog() {
  const channels = useRoomQuery(api.channels.list, {});
  const name = (channelId: string | undefined) => {
    const channel = channels?.find((c) => c.channelId === channelId);
    if (!channel) return "this channel";
    return channel.kind === "direct" ? channel.name : `#${channel.name}`;
  };
  return (
    <AlertDialog controller={askSwitch().controller}>
      <AlertDialogContent<Switch> className="overlay">
        {(state) => {
          const from = name(state.payload?.from);
          const to = name(state.payload?.to);
          return (
            <div className="dialog">
              <div className="dialog-head">
                <AlertDialogTitle>Switch to {to}?</AlertDialogTitle>
              </div>
              <div className="dialog-body">
                <AlertDialogDescription>
                  You're in the call in {from}. Switching leaves it and joins {to}.
                </AlertDialogDescription>
              </div>
              <div className="dialog-foot">
                <AlertDialogClose className="btn">
                  <span className="control-label">Stay in {from}</span>
                </AlertDialogClose>
                <AlertDialogClose className="btn primary" value="confirm">
                  <span className="control-label">Switch to {to}</span>
                </AlertDialogClose>
              </div>
            </div>
          );
        }}
      </AlertDialogContent>
    </AlertDialog>
  );
}
