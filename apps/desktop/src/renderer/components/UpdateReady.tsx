import "./remaining.css";
import { useContext, useEffect, useRef, useState, type ReactNode } from "react";
import { Button } from "@ui-sdk/react/button";
import {
  AlertDialog,
  AlertDialogClose,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogTitle,
} from "@ui-sdk/react/alert-dialog";
import { Tip } from "./Tip";
import { isReady, restartWarnings, type RestartCost, type UpdateState } from "../../main/updateSpec";
import { restartTerminals, restartToUpdate, useUpdates } from "../lib/updates";
import { api } from "../lib/api";
import { CallContext, type CallContextValue } from "../lib/call";
import { useRoomQuery } from "../lib/session";

/** What "Restart to update" needs: what restarting would end, leaving the call, and the restart. */
export type RestartActions = {
  cost(): Promise<RestartCost>;
  leaveCall(): Promise<void>;
  /** False when the main process refused (nothing ready any more). */
  restart(): Promise<boolean>;
};

/** How long leaving the call may take before the restart goes ahead anyway (offline, say). */
const LEAVE_WAIT_MS = 5_000;

/**
 * "Restart to update": shown once an update is downloaded, checked and ready to install, at the
 * bottom of the sidebar and on the sign-in screen, during a call too. Clicking it asks first when
 * restarting would end a call or terminals. If nobody clicks it, the app restarts on its own once
 * nobody is at the computer (main/updateSpec.ts).
 */
export function UpdateReady({ placement }: { placement: "sidebar" | "gate" }) {
  const state = useUpdates();
  return (
    <WithRestartActions>
      {(actions) => <UpdateReadyView placement={placement} state={state} actions={actions} />}
    </WithRestartActions>
  );
}

/**
 * The restart actions for where it's rendered: with the call you're in when a CallProvider is
 * above (the shell, Settings), without one on the sign-in screen.
 */
export function WithRestartActions({ children }: { children: (actions: RestartActions) => ReactNode }) {
  const call = useContext(CallContext);
  return call ? <WithCall call={call}>{children}</WithCall> : <>{children(NO_CALL)}</>;
}

const NO_CALL: RestartActions = {
  cost: async () => ({ call: null, terminals: await restartTerminals() }),
  leaveCall: async () => {},
  restart: restartToUpdate,
};

function WithCall({
  call,
  children,
}: {
  call: CallContextValue;
  children: (actions: RestartActions) => ReactNode;
}) {
  const inCall = call.status !== "idle";
  const channels = useRoomQuery(api.channels.list, inCall ? {} : "skip");
  const channel = channels?.find((c) => c.channelId === call.channelId);
  // Read after the terminal probe, not before: a call joined while it was pending must still be named.
  const latest = useRef({ call, inCall, channel });
  latest.current = { call, inCall, channel };
  const actions: RestartActions = {
    cost: async () => {
      const terminals = await restartTerminals();
      const now = latest.current;
      return {
        call: now.inCall
          ? {
              // As the channel's header names it (ChannelView.tsx, channelTitle).
              name: now.channel
                ? now.channel.kind === "channel"
                  ? `#${now.channel.name}`
                  : now.channel.name
                : "",
              direct: now.channel?.kind === "direct",
            }
          : null,
        terminals,
      };
    },
    // The same path as the call's Leave button, so others see you leave instead of timing out.
    leaveCall: () =>
      Promise.race([
        latest.current.call.leave(),
        new Promise<void>((resolve) => setTimeout(resolve, LEAVE_WAIT_MS)),
      ]),
    restart: restartToUpdate,
  };
  return <>{children(actions)}</>;
}

/** The prompt itself, for any state; update-harness.tsx renders it with sample data. */
export function UpdateReadyView({
  placement,
  state,
  actions,
}: {
  placement: "sidebar" | "gate" | "settings";
  state: UpdateState | null;
  actions: RestartActions;
}) {
  const [restarting, setRestarting] = useState(false);
  /** What the restart would end, while the question is open. */
  const [asked, setAsked] = useState<{ cost: RestartCost; lines: string[] } | null>(null);
  // "Restarting" lasts only while a restart can still happen: not after a failure.
  const ready = state ? isReady(state) : false;
  useEffect(() => {
    if (!ready) {
      setRestarting(false);
      setAsked(null);
    }
  }, [ready]);
  if (!state || !ready) return null;
  const restart = async () => {
    if (await actions.restart()) setRestarting(true);
  };
  return (
    <section className={`update-ready update-ready-${placement}`} aria-label="Update">
      {placement === "settings" ? null : (
        <span className="update-ready-text">Version {state.next} is ready</span>
      )}
      {/* Pending while main restarts, and still Restarting after: the app is closing. */}
      <Tip label="Uplink Room closes, installs the update and opens again.">
        <Button
          className={placement === "settings" ? "btn primary" : "btn"}
          disabled={restarting}
          focusableWhenDisabled
          onClick={async () => {
            const cost = await actions.cost();
            const lines = restartWarnings(cost);
            if (lines.length > 0) setAsked({ cost, lines });
            else await restart();
          }}
        >
          {(button) => (button.pending || restarting ? "Restarting" : "Restart to update")}
        </Button>
      </Tip>
      <AlertDialog
        open={asked !== null}
        onOpenChange={(open) => {
          if (!open) setAsked(null);
        }}
        pendingAnnouncement="Restarting"
      >
        <AlertDialogContent className="overlay">
          <div className="dialog">
            <div className="dialog-head">
              <AlertDialogTitle>Restart to update?</AlertDialogTitle>
            </div>
            <div className="dialog-body">
              <AlertDialogDescription className="update-restart-warnings">
                {(asked?.lines ?? []).map((line) => (
                  <span key={line}>{line}</span>
                ))}
              </AlertDialogDescription>
            </div>
            <div className="dialog-foot">
              <AlertDialogClose className="btn">
                <span className="control-label">Not now</span>
              </AlertDialogClose>
              <AlertDialogClose
                className="btn primary"
                value="confirm"
                action={async () => {
                  if (asked?.cost.call) await actions.leaveCall();
                  await restart();
                }}
              >
                <span className="control-label">Restart now</span>
              </AlertDialogClose>
            </div>
          </div>
        </AlertDialogContent>
      </AlertDialog>
    </section>
  );
}
