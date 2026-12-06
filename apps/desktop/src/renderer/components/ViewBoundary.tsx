import { Component, type ReactNode } from "react";
import { errorFields, log } from "../lib/log";
import { reportCaught } from "../lib/telemetry";
import { Empty } from "./Empty";

/**
 * Keeps an error in one view (a board, a terminal, a Settings section) to that view: the sidebar,
 * the call dock and the call itself go on (lib/call.tsx). Without it, React takes the whole window
 * down, and with it the call's controls. A query that fails throws here too, as 0.2.29's Settings,
 * Agents did against a backend that didn't have its function yet (UPLINK-ROOM-DESKTOP-7).
 *
 * Try again draws the view afresh, so its queries subscribe again. The error goes to the
 * diagnostic log and to Sentry: React hands an error a boundary caught to `console.error` only,
 * which the app's Sentry doesn't capture (lib/telemetry.ts).
 */
export class ViewBoundary extends Component<
  { children: ReactNode; onLeave?: (() => void) | undefined },
  { failed: boolean }
> {
  override state = { failed: false };

  static getDerivedStateFromError() {
    return { failed: true };
  }

  override componentDidCatch(error: unknown) {
    log.error("view", "a view crashed", errorFields(error));
    reportCaught(error);
  }

  override render() {
    if (!this.state.failed) return this.props.children;
    const { onLeave } = this.props;
    return (
      <Empty
        action={
          <div className="view-boundary-actions">
            <button
              className="btn small view-boundary-action"
              type="button"
              onClick={() => this.setState({ failed: false })}
            >
              Try again
            </button>
            {onLeave ? (
              <button className="btn small view-boundary-action" type="button" onClick={onLeave}>
                Open your Inbox
              </button>
            ) : null}
          </div>
        }
      >
        This view hit an error. Your call and the rest of the app are still running.
      </Empty>
    );
  }
}
