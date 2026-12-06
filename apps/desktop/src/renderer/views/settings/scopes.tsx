import { Checkbox } from "@ui-sdk/react/checkbox";

/**
 * The Room API's scopes as people read them, and the picker that grants them: on an agent key
 * (Settings, Agents) and when approving a remote connector (ADR 0031).
 */
/** The Room API's scopes (packages/backend/convex/lib/scopes.ts), in plain words. */
export const SCOPES: { id: string; label: string; detail: string }[] = [
  {
    id: "messages.post",
    label: "Post messages",
    detail: "Post and reply in visible channels",
  },
  { id: "room.read", label: "Read projects", detail: "Read tasks, runs, files, channels and machines" },
  {
    id: "work.manage",
    label: "Manage work",
    detail: "Create projects, channels and tasks, and file runs",
  },
  {
    id: "runs.start",
    label: "Start runs",
    detail: "Start and stop runs, and make profiles",
  },
  {
    id: "terminals.drive",
    label: "Control terminals",
    detail: "Type, suggest, and control terminals",
  },
  {
    id: "browsers.use",
    label: "Use shared browsers",
    detail: "Start, join and control them, which uses Hyperbeam minutes",
  },
  {
    id: "spaces.drive",
    label: "Control Spaces",
    detail: "Click, type and take screenshots on a Space it controls",
  },
  {
    id: "approvals.answer",
    label: "Answer approvals",
    detail: "Allow or deny commands for others",
  },
  { id: "people.invite", label: "Invite people", detail: "Send invites and add agents" },
  {
    id: "pairs.join",
    label: "Join Pairs",
    detail: "Join cross-team Pairs with a pair code",
  },
  {
    id: "machines.manage",
    label: "Manage machines",
    detail: "Slots, access, profiles, link and unlink",
  },
  { id: "team.admin", label: "Team settings", detail: "Manage roles and members" },
];
export const DEFAULT_SCOPES = ["messages.post", "room.read"];

export function ScopePicker({
  value,
  onChange,
}: {
  value: string[];
  onChange: (scopes: string[]) => void;
}) {
  return (
    <div className="scope-grid">
      {SCOPES.map((scope) => (
        <label key={scope.id}>
          <Checkbox
            className="scope-checkbox"
            checked={value.includes(scope.id)}
            onCheckedChange={(checked) =>
              onChange(
                checked === true ? [...value, scope.id] : value.filter((s) => s !== scope.id),
              )
            }
          />
          <span>
            {scope.label}
            <small>{scope.detail}</small>
          </span>
        </label>
      ))}
    </div>
  );
}
