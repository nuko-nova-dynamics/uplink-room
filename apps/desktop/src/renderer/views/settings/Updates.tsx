import { canCheckNow, type UpdateState } from "../../../main/updateSpec";
import { agoText } from "../../lib/format";
import type { LoginItemState } from "../../../main/loginItemSpec";
import { checkForUpdates, useOpenAtLogin, useUpdates } from "../../lib/updates";
import { UpdateReadyView, WithRestartActions, type RestartActions } from "../../components/UpdateReady";
import { OnOff } from "./Notifications";

/**
 * Settings, Updates: the running version, "Check for updates", "Restart to update" once a version
 * is ready, where the next version stands (main/updates.ts), and "Open at login" (main/loginItem.ts).
 */
export function Updates() {
  const state = useUpdates();
  const [login, setLogin] = useOpenAtLogin();
  return (
    <WithRestartActions>
      {(actions) => (
        <UpdatesView
          state={state}
          onCheck={checkForUpdates}
          restart={actions}
          openAtLogin={login}
          onOpenAtLogin={setLogin}
        />
      )}
    </WithRestartActions>
  );
}

/** The pane for any state; update-harness.tsx renders it with sample data. */
export function UpdatesView({
  state,
  onCheck,
  restart,
  openAtLogin = null,
  onOpenAtLogin = () => {},
}: {
  state: UpdateState | null;
  onCheck: () => Promise<unknown>;
  restart: RestartActions;
  openAtLogin?: LoginItemState | null;
  onOpenAtLogin?: (on: boolean) => void;
}) {
  return (
    <>
      <div className="pane-title">
        <h2>Updates</h2>
      </div>
      <div className="panel updates-panel">
        <div className="panel-section">
          <span className="label">Version</span>
          <span className="update-version">
            {state?.version ?? "Unknown"}
            {state?.channel === "test" ? <span className="tag">Test build</span> : null}
          </span>
        </div>
        <div className="panel-section">
          <div className="row-flex update-actions">
            <button
              className="btn"
              type="button"
              disabled={!state || !canCheckNow(state)}
              onClick={() => void onCheck()}
            >
              {state?.phase === "checking" ? "Checking" : "Check for updates"}
            </button>
            <UpdateReadyView placement="settings" state={state} actions={restart} />
            <span className="hint" role="status">
              {state ? status(state) : "Updates aren't available in this build."}
            </span>
          </div>
          {state && state.phase !== "off" ? (
            <span className="hint update-note">
              Updates download in the background and install when you restart or quit. Otherwise
              Uplink Room restarts by itself once this computer is idle for 30 minutes or locked,
              but never during a call or while terminals run on it.
            </span>
          ) : null}
        </div>
      </div>
      {openAtLogin?.supported ? (
        <div className="panel updates-panel">
          <div className="panel-section">
            <span className="label" id="open-at-login-label">
              Open at login
            </span>
            <OnOff
              labelledBy="open-at-login-label"
              on={openAtLogin.on}
              onChange={onOpenAtLogin}
            />
            <span className="hint">Starts Uplink Room and its bridge when you log in.</span>
            {openAtLogin.needsApproval ? (
              <span className="hint">
                Allow Uplink Room in System Settings, General, Login Items.
              </span>
            ) : null}
          </div>
        </div>
      ) : null}
    </>
  );
}

function status(state: UpdateState): string {
  const checked = state.checkedAt ? ` Checked ${agoText(state.checkedAt)}.` : "";
  switch (state.phase) {
    case "off":
      if (state.off === "development") return "Development builds don't auto-update.";
      if (state.off === "linux-package")
        return "This install doesn't update itself. Get new versions at uplinkroom.com/download.";
      if (state.off === "turned-off") return "Updates are disabled (UPLINK_NO_UPDATES).";
      return "Updates aren't available for this build.";
    case "idle":
      return state.checkedAt ? `Up to date.${checked}` : "Not checked yet.";
    case "checking":
      return "Checking for updates.";
    case "downloading":
      return `Downloading ${state.next ?? ""}${state.percent ? ` (${state.percent}%)` : ""}.`;
    case "preparing":
      return `Verifying ${state.next ?? ""}.`;
    case "ready":
      return `${state.next ?? "An update"} is ready.`;
    case "failed":
      if (state.failure === "signature")
        return `Update blocked: not signed by Nuko Nova.${checked}`;
      if (state.failure === "channel")
        return `Update skipped: wrong release channel.${checked}`;
      return `Update failed. Try again.${checked}`;
  }
}
