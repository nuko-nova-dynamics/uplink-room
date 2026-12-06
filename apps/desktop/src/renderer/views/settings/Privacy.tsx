import { useUsageData } from "../../lib/analytics";
import { OnOff } from "./Notifications";

/** Settings, Privacy: "Share usage data" (lib/analytics.ts, docs/analytics.md). */
export function Privacy() {
  const [on, setOn, available] = useUsageData();
  return (
    <>
      <div className="pane-title">
        <h2>Privacy</h2>
      </div>
      <div className="panel">
        <div className="panel-section privacy-copy">
          <span className="label" id="usage-label">
            Share usage data
          </span>
          <OnOff
            labelledBy="usage-label"
            on={available && on}
            disabled={!available}
            onChange={setOn}
          />
          <span className="hint">
            Sends usage events (actions, harness types, and member and team IDs) to Nuko Nova. Never
            includes your name, email, messages, terminal output, transcripts, files or web addresses.
          </span>
          <span className="hint">
            Session recordings mask all text and exclude terminals, files, Spaces, and shared
            browsers. Turning this off stops it on this computer right away.
          </span>
          {!available ? (
            <span className="hint">Usage reporting is disabled in this build.</span>
          ) : null}
        </div>
      </div>
    </>
  );
}
