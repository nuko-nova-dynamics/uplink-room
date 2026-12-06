import { useState } from "react";
import { Collapsible, CollapsiblePanel, CollapsibleTrigger } from "@ui-sdk/react/collapsible";
import { api, type Id } from "../lib/api";
import { formatTime } from "../lib/format";
import { useSoftRoomQuery } from "../lib/session";

const HANDOFF_LIMIT = 30;

function handoffLabel(action: string) {
  switch (action) {
    case "task.queued":
      return "Queued for a machine";
    case "task.unqueued":
      return "Removed from the queue";
    case "task.queue_started":
      return "Run launch requested";
    case "task.run_kept":
      return "Task closed, run kept";
    default:
      return undefined;
  }
}

export function TaskHandoffHistory({ taskId }: { taskId: Id<"tasks"> }) {
  const [open, setOpen] = useState(false);
  return (
    <Collapsible className="field task-handoff-history" open={open} onOpenChange={setOpen}>
      <CollapsibleTrigger className="btn ghost">Task handoff history</CollapsibleTrigger>
      <CollapsiblePanel>{open ? <HandoffEntries taskId={taskId} /> : null}</CollapsiblePanel>
    </Collapsible>
  );
}

function HandoffEntries({ taskId }: { taskId: Id<"tasks"> }) {
  // This is optional; an unavailable activity query must not hide the current task.
  const recent = useSoftRoomQuery(
    api.activity.list,
    { target: taskId, limit: HANDOFF_LIMIT },
    null,
  );
  if (recent === undefined)
    return (
      <p className="hint" role="status">
        Loading handoff history…
      </p>
    );
  if (recent === null)
    return (
      <p className="hint" role="status">
        Couldn't load handoff history.
      </p>
    );

  // Scope the window before narrowing to handoffs; other or older events are not a complete log.
  // Do not show arbitrary action names or details, which may name other runs or contain raw data.
  const entries = recent.flatMap((event, index) => {
    const label = event.target === taskId ? handoffLabel(event.action) : undefined;
    return label ? [{ label, at: event.at, key: `${event.at}:${index}` }] : [];
  });
  return (
    <>
      {entries.length ? (
        <ol className="task-plan" aria-label="Recent handoffs">
          {entries.map(({ label, at, key }) => (
            <li key={key}>
              <time className="task-plan-label" dateTime={new Date(at).toISOString()}>
                {formatTime(at)}
              </time>
              {label}
            </li>
          ))}
        </ol>
      ) : (
        <p className="hint">No handoff events in recent task activity.</p>
      )}
      <p className="hint">
        Looks at up to {HANDOFF_LIMIT} recent task activity entries. Older handoffs may not appear.
      </p>
    </>
  );
}
