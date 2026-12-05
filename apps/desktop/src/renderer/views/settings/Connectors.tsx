import "../../components/agentWork.css";
import { useMutation, useQuery } from "convex/react";
import type { FunctionReturnType } from "convex/server";
import { useState } from "react";
import { api, type Id, type MemberRow } from "../../lib/api";
import { errorMessage } from "../../lib/errors";
import { ago, agoText, timeLeft } from "../../lib/format";
import { useAct, useRoomQuery, useSession, useToast } from "../../lib/session";
import { Button } from "@ui-sdk/react/button";
import {
  AlertDialog,
  AlertDialogClose,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogTitle,
  AlertDialogTrigger,
} from "@ui-sdk/react/alert-dialog";
import { Field, FieldLabel } from "@ui-sdk/react/field";
import { Input } from "@ui-sdk/react/input";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectItemIndicator,
  SelectTrigger,
  SelectValue,
} from "@ui-sdk/react/select";
import { CopyButton } from "../../components/Copy";
import { Icon } from "../../components/Icon";
import { useNow } from "../../components/useNow";
import { DEFAULT_SCOPES, ScopePicker } from "./scopes";

/**
 * Hosted assistants that join through the remote connector (ADR 0028, ADR 0031): the address a
 * person adds in Grok Bot, ChatGPT, Meta AI or Claude, the connections waiting for the person's
 * approval, and those that ended. Approving one picks its team, name and scopes (decision D15 of
 * ADR 0029); it then shows up in the agent list like any agent.
 */
type Connector = FunctionReturnType<typeof api.connectors.list>[number];

/** The room's MCP address: the HTTP actions live on `.convex.site`, beside the `.convex.cloud` the app talks to. */
export function connectorAddress(convexUrl: string | undefined): string | null {
  if (!convexUrl) return null;
  try {
    const url = new URL(convexUrl);
    if (!url.hostname.endsWith(".convex.cloud")) return null;
    url.hostname = url.hostname.replace(/\.convex\.cloud$/, ".convex.site");
    return `${url.origin}/mcp`;
  } catch {
    return null;
  }
}

const CONVEX_URL = import.meta.env["VITE_CONVEX_URL"] as string | undefined;

/** Where a connection came from: its client's host, when the client ID is a URL (a client metadata document). */
function sourceOf(connector: Connector): string | null {
  try {
    return new URL(connector.clientId).host || null;
  } catch {
    return null;
  }
}

/** "from claude.ai", or nothing when the client ID says no more than the client's own name. */
function From({ connector }: { connector: Connector }) {
  const source = sourceOf(connector);
  return source ? (
    <>
      {" "}
      from <span className="connector-origin">{source}</span>
    </>
  ) : null;
}

/** Calls an account function (no team) with the toast `useAct` gives team functions. */
function useRemove() {
  const run = useMutation(api.connectors.remove);
  const toast = useToast();
  return async (connectorId: Id<"connectors">, success: string) => {
    try {
      await run({ connectorId });
      toast.show(success, true);
    } catch (error) {
      toast.show(errorMessage(error));
    }
  };
}

export function HostedAssistants() {
  const connectors = useQuery(api.connectors.list, {});
  const address = connectorAddress(CONVEX_URL);
  const waiting = (connectors ?? []).filter((c) => c.status === "pending");
  const ended = (connectors ?? []).filter((c) => c.status === "ended");

  return (
    <div className="panel connectors work-ui">
      <div className="panel-section">
        <div className="row-flex">
          <span className="label grow">Hosted assistants</span>
          {waiting.length > 0 ? (
            <span className="chip amber">{waiting.length} waiting for you</span>
          ) : null}
        </div>
        <span className="muted connector-intro">
          Grok Bot, ChatGPT, Meta AI and Claude join as agents through a connector. Add Uplink Room
          in the assistant's connector settings
          {address ? " with this address" : " once the room's connector address is configured"} and
          sign in there. It waits here until you add it to a team.
        </span>
        {address ? (
          <div className="cmd-row">
            <code className="cmd-box" aria-label="Connector address">
              {address}
            </code>
            <CopyButton text={address} />
          </div>
        ) : (
          <span className="hint">The connector address is not configured for this room.</span>
        )}
      </div>
      {waiting.map((connector) => (
        <Waiting key={connector.connectorId} connector={connector} />
      ))}
      {ended.map((connector) => (
        <Ended key={connector.connectorId} connector={connector} />
      ))}
    </div>
  );
}

function Waiting({ connector }: { connector: Connector }) {
  const session = useSession();
  const teams = useQuery(api.teams.mine, {});
  const approve = useMutation(api.connectors.approve);
  const remove = useRemove();
  const toast = useToast();
  const [open, setOpen] = useState(false);
  const [name, setName] = useState(connector.label.slice(0, 24));
  const [scopes, setScopes] = useState(DEFAULT_SCOPES);
  const [teamId, setTeamId] = useState<Id<"teams">>(session.teamId);
  // Once approved, the button stays off until the row leaves the list.
  const [added, setAdded] = useState(false);
  const team = (teams ?? []).find((t) => t.teamId === teamId) ?? session.team;

  const add = async () => {
    try {
      await approve({ teamId, connectorId: connector.connectorId, name, scopes });
      setAdded(true);
      toast.show(`${name.trim()} joined ${team.name}`, true);
    } catch (error) {
      toast.show(errorMessage(error));
    }
  };

  return (
    <div className="panel-section">
      <div className="row-flex" style={{ flexWrap: "wrap" }}>
        <div className="grow" style={{ minWidth: 0 }}>
          <b>{connector.label}</b>
          <div className="muted">
            Signed in with your account
            <From connector={connector} />, {ago(connector.createdAt)} ago. Until you add it, it
            can't read or post anything.
          </div>
        </div>
        {open ? null : (
          <>
            <button className="btn" type="button" onClick={() => setOpen(true)}>
              <span className="control-label">Review</span>
            </button>
            <button
              className="btn"
              type="button"
              onClick={() => void remove(connector.connectorId, `Declined ${connector.label}`)}
            >
              <span className="control-label">Decline</span>
            </button>
          </>
        )}
      </div>
      {open ? (
        <>
          <div className="connector-form">
            <Field className="field">
              <FieldLabel className="label">Its name in the team</FieldLabel>
              <Input
                id={`connector-name-${connector.connectorId}`}
                className="input"
                maxLength={24}
                value={name}
                onValueChange={setName}
              />
            </Field>
            {teams && teams.length > 1 ? (
              <Field className="field">
                <FieldLabel className="label">Team</FieldLabel>
                <Select
                  value={teamId as string}
                  items={teams.map((t) => ({ value: t.teamId as string, label: t.name }))}
                  onValueChange={(value) => {
                    if (value) setTeamId(value as Id<"teams">);
                  }}
                >
                  <SelectTrigger id={`connector-team-${connector.connectorId}`} className="select">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent className="pop">
                    {teams.map((t) => (
                      <SelectItem key={t.teamId} value={t.teamId as string}>
                        {t.name}
                        <SelectItemIndicator>
                          <Icon name="check" size={14} />
                        </SelectItemIndicator>
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </Field>
            ) : null}
          </div>
          <div className="field">
            <span className="label">What it may do</span>
            <ScopePicker value={scopes} onChange={setScopes} />
            <span className="hint">
              It starts with the smallest set. You're accountable for it, and it can do at most what
              you can.
            </span>
          </div>
          <div className="row-flex">
            <Button
              className="btn primary"
              disabled={added || !name.trim() || scopes.length === 0}
              onClick={add}
            >
              <span className="control-label">Add to {team.name}</span>
            </Button>
            <button
              className="btn"
              type="button"
              onClick={() => void remove(connector.connectorId, `Declined ${connector.label}`)}
            >
              <span className="control-label">Decline</span>
            </button>
            <button className="btn" type="button" onClick={() => setOpen(false)}>
              <span className="control-label">Cancel</span>
            </button>
          </div>
        </>
      ) : null}
    </div>
  );
}

function Ended({ connector }: { connector: Connector }) {
  const remove = useRemove();
  return (
    <div className="panel-section">
      <div className="row-flex" style={{ flexWrap: "wrap" }}>
        <div className="grow" style={{ minWidth: 0 }}>
          <b>{connector.agent?.name ?? connector.label}</b>
          <div className="muted">
            Its connection ended: {connector.why}. Remove it, and the next time the assistant calls
            it asks you again.
          </div>
        </div>
        <button
          className="btn"
          type="button"
          onClick={() =>
            void remove(
              connector.connectorId,
              `Removed ${connector.agent?.name ?? connector.label}`,
            )
          }
        >
          <span className="control-label">Remove</span>
        </button>
      </div>
    </div>
  );
}

/** In an agent's panel: the connection behind an agent that joined through the connector. */
export function ConnectorSection({ agentId }: { agentId: Id<"agents"> }) {
  const connectors = useQuery(api.connectors.list, {});
  const remove = useRemove();
  const connector = connectors?.find(
    (c) => c.agent?.agentId === agentId && c.status === "approved",
  );
  if (!connector) return null;
  return (
    <div className="panel-section connector-section work-ui">
      <span className="label">Connector</span>
      {connectorAddress(CONVEX_URL) ? (
        <div className="cmd-row">
          <span className="cmd-box connector-address">{connectorAddress(CONVEX_URL)}</span>
          <CopyButton text={connectorAddress(CONVEX_URL)!} />
        </div>
      ) : (
        <span className="hint">The connector address is not configured for this room.</span>
      )}
      <div className="row-flex" style={{ flexWrap: "wrap" }}>
        <span className="muted grow" style={{ minWidth: 0 }}>
          Joined
          <From connector={connector} /> through the room's connector address. Last called{" "}
          {ago(connector.lastSeenAt)} ago.
        </span>
        <button
          className="btn danger"
          type="button"
          onClick={() =>
            void remove(
              connector.connectorId,
              `Disconnected ${connector.agent?.name ?? connector.label}`,
            )
          }
        >
          <span className="control-label">Disconnect</span>
        </button>
      </div>
    </div>
  );
}

type Subscription = FunctionReturnType<typeof api.connectors.subscriptions>[number];

function subscriptionScopeLabel(sub: Subscription): string | null {
  if ("channelName" in sub && sub.channelName) {
    return sub.isDirect ? sub.channelName : `#${sub.channelName}`;
  }
  if ("privateChannel" in sub && sub.privateChannel) {
    return "Private channel";
  }
  if ("runId" in sub && sub.runId) {
    return "Scoped to 1 run";
  }
  if ("privateRun" in sub && sub.privateRun) {
    return "Private run";
  }
  return null;
}

function effectiveSubscriptionStatus(
  sub: Subscription,
  now: number,
): "active" | "suspended" | "expired" {
  return sub.expiresAt <= now ? "expired" : sub.status;
}

function subscriptionStatusChip(
  sub: Subscription,
  status: "active" | "suspended" | "expired",
  now: number,
): { label: string; amber: boolean } {
  if (status === "expired") {
    return { label: "Expired", amber: false };
  }
  if (status === "suspended") {
    return {
      label: sub.lastError ? `Suspended · ${sub.lastError}` : "Suspended",
      amber: true,
    };
  }
  if (sub.consecutiveFailures > 0) {
    const suffix = sub.lastError ? ` · ${sub.lastError}` : "";
    return {
      label: `${sub.consecutiveFailures} failed${suffix}`,
      amber: true,
    };
  }
  return { label: `Active · ${timeLeft(sub.expiresAt, now)}`, amber: false };
}

/**
 * SEP-3415 MCP Events webhook subscriptions for a connector agent (ADR 0052): shows subscribed
 * events, destination host (never secrets or URL paths/query tokens), delivery health, and expiry,
 * with Alert Dialog revoke controls for the agent's accountable person or admins.
 */
export function McpEventsSection({ agent, canManage }: { agent: MemberRow; canManage: boolean }) {
  const agentId = agent.agentId as Id<"agents">;
  const subscriptions = useRoomQuery(api.connectors.subscriptions, { agentId });
  const revoke = useAct(api.connectors.revokeSubscription, {
    success: "MCP Events subscription revoked",
  });
  // Derive expiry on a ticking clock because Convex queries do not rerun solely when Date.now() advances.
  const now = useNow(30_000);

  if (subscriptions === undefined) return null;
  if (subscriptions.length === 0 && agent.reach !== "mcp_events") return null;

  const activeCount = subscriptions.filter(
    (s) => effectiveSubscriptionStatus(s, now) === "active",
  ).length;

  return (
    <div
      className="panel-section mcp-events-section work-ui"
      role="group"
      aria-label="MCP Events subscriptions"
    >
      <div className="row-flex">
        <span className="label grow">MCP Events</span>
        {activeCount > 0 ? <span className="chip">{activeCount} active</span> : null}
      </div>
      {subscriptions.length === 0 ? (
        <span className="muted">No active MCP Events webhook subscriptions.</span>
      ) : (
        subscriptions.map((sub) => {
          const scope = subscriptionScopeLabel(sub);
          const status = effectiveSubscriptionStatus(sub, now);
          const chip = subscriptionStatusChip(sub, status, now);
          return (
            <div key={sub.subscriptionId} className="key-row">
              <div className="row-flex" style={{ flexWrap: "wrap" }}>
                <code className="tag">{sub.name}</code>
                {scope ? <span className="tag">{scope}</span> : null}
                <span className="grow" />
                <span className={chip.amber ? "chip amber" : "chip"}>{chip.label}</span>
              </div>
              <div className="muted">
                {sub.host ? `Host ${sub.host} · ` : ""}
                {sub.lastDeliveryAt !== undefined
                  ? `Last delivered ${agoText(sub.lastDeliveryAt, now)}`
                  : "No deliveries yet"}
                {status === "active" && sub.consecutiveFailures > 0
                  ? ` · ${timeLeft(sub.expiresAt, now)}`
                  : ""}
              </div>
              {canManage ? (
                <div className="row-flex key-actions work-ui">
                  <AlertDialog pendingAnnouncement="Revoking subscription">
                    <AlertDialogTrigger className="btn">
                      <span className="control-label">Revoke</span>
                    </AlertDialogTrigger>
                    <AlertDialogContent className="overlay">
                      <div className="dialog">
                        <div className="dialog-head">
                          <AlertDialogTitle>Revoke this subscription?</AlertDialogTitle>
                        </div>
                        <div className="dialog-body">
                          <AlertDialogDescription>
                            The room will notify the connector and stop pushing{" "}
                            <code>{sub.name}</code> events.
                          </AlertDialogDescription>
                        </div>
                        <div className="dialog-foot">
                          <AlertDialogClose className="btn">
                            <span className="control-label">Cancel</span>
                          </AlertDialogClose>
                          <AlertDialogClose
                            className="btn danger"
                            value="confirm"
                            action={() =>
                              revoke({ agentId, subscriptionId: sub.subscriptionId })
                            }
                          >
                            <span className="control-label">Revoke subscription</span>
                          </AlertDialogClose>
                        </div>
                      </div>
                    </AlertDialogContent>
                  </AlertDialog>
                </div>
              ) : null}
            </div>
          );
        })
      )}
    </div>
  );
}
