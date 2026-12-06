import type { ReactNode } from "react";
import { Button } from "@ui-sdk/react/button";
import type { BridgeCli } from "../../main/bridgeCliSpec";
import type { BridgeCliView } from "../lib/bridgeCli";
import { CopyButton } from "./Copy";
import { Icon } from "./Icon";

/**
 * `uplink-bridge` in a terminal on this computer (main/bridgeCli.ts): what a new terminal runs, and
 * the one thing to do about it. One row with the setup's permission rows' anatomy, shown in Setup's
 * link step, in Settings, Setup, and for this computer in Link a machine.
 */
function statusLabel(s: BridgeCli): string {
  if (s.state === "ours") return s.relativeFirst ? "Depends on the folder" : "On PATH";
  return { missing: "Not on PATH", stale: "Another copy", other: "Something else" }[s.state];
}

const path = (value: string | undefined) => (
  <span className="cli-path" title={value}>
    {value}
  </span>
);

/** What is there now, in one sentence, before what the app can do about it. */
function what(s: BridgeCli): ReactNode {
  if (s.state === "stale") {
    return s.runs ? (
      <>Points to another copy: {path(s.target)}. </>
    ) : (
      <>{path(s.found)} points to a removed copy: {path(s.target)}. </>
    );
  }
  if (s.state === "other") {
    if (s.runs) return <>Points to another install: {path(s.target ?? s.found)}. </>;
    return s.target ? (
      <>
        {path(s.found)} points to {path(s.target)}.{" "}
      </>
    ) : (
      <>Non-executable file at {path(s.found)}. </>
    );
  }
  return null;
}

/** Add to PATH links `uplink` and `uplink-mcp` in the same step, where they aren't there yet (ADR 0042). */
function besides(s: BridgeCli): ReactNode {
  const more = (s.tools ?? [])
    .filter((t) => t.state !== "ours" && t.install?.kind === "link")
    .map((t) => t.name);
  return more.length ? (
    <>
      {" "}
      (and{" "}
      {more.map((name, index) => (
        <span key={name}>
          {index ? " and " : ""}
          <span className="mono">{name}</span>
        </span>
      ))}
      )
    </>
  ) : null;
}

function describe(s: BridgeCli): ReactNode {
  if (s.state === "ours") {
    if (s.relativeFirst) {
      return (
        <>
          Found at {path(s.found)}, but your PATH checks a folder relative to the terminal first, so
          what runs depends on where you are. Commands here use the full path.
        </>
      );
    }
    return s.platform === "win32" ? (
      "Ready in new terminals. Reopen existing terminals."
    ) : (
      <>Linked at {path(s.found)}.</>
    );
  }
  const install = s.install;
  if (!install) return what(s);
  if (install.kind === "link") {
    const admin = install.admin ? " (requires administrator password)." : ".";
    return (
      <>
        {what(s)}
        {install.replaces ? "Points " : "Links "}
        {path(install.at)} {install.replaces ? "at this app's bridge instead" : "to this app's bridge"}
        {install.replaces ? "" : besides(s)}
        {admin}
      </>
    );
  }
  if (install.kind === "user-path") {
    return (
      <>
        {what(s)}Puts the app's bin folder first in your PATH. Then open a new terminal.
      </>
    );
  }
  switch (install.why) {
    case "appimage":
      return (
        <>
          {what(s)}AppImage paths change on each launch. Use the .deb package or install via npm.
        </>
      );
    case "package":
      return (
        <>
          {what(s)}
          {s.state === "missing"
            ? "To link in /usr/local/bin, run:"
            : "Remove the existing install, then run:"}
        </>
      );
    case "shadowed":
      return (
        <>
          {what(s)}
          {s.platform === "win32"
            ? "A system PATH entry takes priority (requires administrator)."
            : "Another install comes earlier on PATH than /usr/local/bin."}
        </>
      );
    case "occupied":
      return <>{what(s)}Remove the existing file, then click Add to PATH.</>;
    case "folder-not-on-path":
      return <>{what(s)}Add /usr/local/bin to your PATH first.</>;
  }
}

export function BridgeCliRow({ cli }: { cli: BridgeCliView }) {
  const { status, busy, error, install, refresh } = cli;
  // Outside the installed app there's no launcher to put anywhere.
  if (status === null && !error) return null;
  const action = status?.install && status.install.kind !== "none" ? status.install : null;
  const manual = status?.install?.kind === "none" ? status.install.manual : undefined;
  const ours = status?.state === "ours" && !status.relativeFirst;
  return (
    <ul
      className="setup-perms cli-row"
      aria-label="uplink-bridge in a terminal"
      aria-busy={status === undefined}
    >
      <li className="setup-perm" data-state={status?.state ?? (error ? "error" : "unknown")}>
        <span className="setup-perm-icon">
          <Icon name="terminal" />
        </span>
        <span className="setup-perm-text">
          <b>
            <span className="mono">uplink-bridge</span>
          </b>
          <span className="muted">
            {status ? describe(status) : status === undefined ? "Checking PATH…" : error}
          </span>
        </span>
        {status ? (
          <span className="setup-side">
            <span className={`setup-status${ours ? " status-granted" : ""}`}>
              {ours ? <Icon name="check" /> : null}
              {statusLabel(status)}
            </span>
            {action ? (
              <Button className="btn" disabled={busy} focusableWhenDisabled onClick={() => install()}>
                {(state) =>
                  busy || state.pending
                    ? "Adding…"
                    : status.state === "missing"
                      ? "Add to PATH"
                      : "Use this app's"
                }
              </Button>
            ) : null}
          </span>
        ) : status === null ? (
          <span className="setup-side">
            <button className="btn" type="button" onClick={refresh}>
              Check again
            </button>
          </span>
        ) : null}
        {manual ? (
          <span className="setup-perm-extra cli-manual">
            <code className="cmd-box">{manual}</code>
            <CopyButton text={manual} />
          </span>
        ) : null}
        {status && error ? (
          <span className="setup-perm-extra setup-error" role="alert">
            {error}
          </span>
        ) : null}
      </li>
    </ul>
  );
}
