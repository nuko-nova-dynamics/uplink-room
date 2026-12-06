"use client";

import Link from "next/link";
import { useEffect, useState } from "react";
import { appInviteLink, appOpenLink, inviteToken, openPath } from "../../lib/handoff";
import { platformOf } from "../../lib/platform";

type Read =
  | { state: "reading" }
  | { state: "missing" }
  | { state: "ready"; appLink: string; token: string | null; desktop: boolean };

/**
 * Reads the link's fragment in the browser (never sent to the server, see lib/handoff.ts) and
 * opens Uplink Room with it. Chromium browsers open the app straight away and do nothing when it
 * isn't installed; Safari and Firefox show an error page for an app they don't know, so there the
 * person opens it with the button. Phones get a note that the app is for computers.
 */
export function OpenInApp({ kind }: { kind: "invite" | "open" }) {
  const [read, setRead] = useState<Read>({ state: "reading" });
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    const hash = window.location.hash;
    const nav = navigator as Navigator & { userAgentData?: { platform?: string; brands?: unknown[] } };
    const desktop = platformOf(nav.userAgent, nav.userAgentData?.platform) !== null;
    let next: Read = { state: "missing" };
    if (kind === "invite") {
      const token = inviteToken(hash);
      if (token) next = { state: "ready", appLink: appInviteLink(token), token, desktop };
    } else {
      const path = openPath(hash);
      if (path) next = { state: "ready", appLink: appOpenLink(path), token: null, desktop };
    }
    setRead(next);
    if (next.state === "ready" && desktop && nav.userAgentData) window.location.href = next.appLink;
  }, [kind]);

  const title = kind === "invite" ? "Join your team on Uplink Room" : "Open Uplink Room";
  const token = read.state === "ready" ? read.token : null;

  if (read.state === "missing") {
    return (
      <div className="handoff">
        <h1>{kind === "invite" ? "Incomplete invite link" : "Incomplete link"}</h1>
        <p className="lead">
          {kind === "invite"
            ? "This link is missing its fragment after #. Reopen it from your email, or ask for a new invite."
            : "This link is missing its fragment after #. Reopen it from your email."}
        </p>
      </div>
    );
  }

  return (
    <div className="handoff">
      <h1>{title}</h1>
      {read.state === "ready" && !read.desktop ? (
        <p className="lead">
          Uplink Room is a desktop app. Open this link on macOS, Windows, or Linux.
        </p>
      ) : (
        <p className="lead">
          {kind === "invite"
            ? "Open Uplink Room to accept this invite, or download the app first."
            : "Open this link in Uplink Room, or download the app first."}
        </p>
      )}
      <div className="actions">
        {read.state === "ready" ? (
          <a className="button" href={read.appLink}>
            Open Uplink Room
          </a>
        ) : (
          <span className="button" aria-disabled="true">
            Open Uplink Room
          </span>
        )}
        <Link className="button quiet" href="/download">
          Download Uplink Room
        </Link>
      </div>
      {token ? (
        <section className="handoff-token" aria-labelledby="paste-token">
          <h2 id="paste-token">Or paste the invite token</h2>
          <p>
            In Uplink Room, open the team menu → <b>Create or join a team</b> and paste this under{" "}
            <b>Join with an invite token</b>.
          </p>
          <div className="token-row">
            <code className="token-box">{token}</code>
            <button
              className="button quiet"
              type="button"
              onClick={async () => {
                try {
                  await navigator.clipboard.writeText(token);
                  setCopied(true);
                  setTimeout(() => setCopied(false), 2000);
                } catch {
                  setCopied(false);
                }
              }}
            >
              {copied ? "Copied" : "Copy token"}
            </button>
          </div>
          <p className="handoff-note">
            Single-use token. It lives in the URL fragment after # and is never sent to
            uplinkroom.com.
          </p>
        </section>
      ) : null}
    </div>
  );
}
