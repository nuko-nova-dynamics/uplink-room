# Paging through runs you drive or started

`runs.changesPage` is opt-in. Existing `runs.changes` (numeric cursor, full run views) and
`runs.changesNamed` (known IDs) keep their behavior. No client should pass a cursor between
these methods or automatically open a new baseline after a failed resume.

1. With no `after`, take an empty baseline from now. Save the returned `cursor`.
2. Pass back the cursor verbatim. Apply the compact `{runId, state, stateChangedAt}` results
   before persisting the returned cursor. Use `runs.get` when the full current view matters.
3. Continue while `more` is true, even on a short or empty page. Otherwise wait before polling.
   Retry the same cursor on transient failures; apply updates idempotently.
4. After the server reports an expired checkpoint, check important runs with `runs.get` before
   deliberately taking a new baseline. Issued checkpoints expire after seven days. That is
   a checkpoint lifetime, not a data-retention guarantee.

## What the feed promises

- Database commits order the pages, not `stateChangedAt`. That wall-clock value can repeat or
  go backward. Within one commit, a randomly assigned per-write ordinal breaks ties.
- The first resume fixes an upper commit. Later pages keep that fence. This is not a frozen
  copy of the database or an event log: if an unread run is updated again, its new head can
  move into the next window. Role and visibility are evaluated on every read. A role change
  by itself is not a state update. A retry is safe, not guaranteed to return identical data.
- There is no historical backfill: older runs count only when a later state/prompt transition
  stamps them. A baseline never replays pre-baseline changes. Each creation and state/prompt
  transition stamps the existing write; there is no extra record or shared counter.
- Checkpoints are scoped to the team and caller (including agent key). They are not a grant
  of access. A filtered page includes no hidden run identifier or payload; as in the numeric
  feed, page progress can indicate that candidates were filtered.
- Each read consumes at most 50 distinct run candidates. Two indexed streams refill in
  small chunks, stopping early if the transaction is approaching its read-byte budget.
  Responses intentionally contain only the three compact fields above.

Before switching default clients, run the feed against an isolated hosted Convex deployment
and verify cold start, migration from unstamped rows, and large/filtered pages with the real
deployment's transaction metrics. Until that verification, keep legacy callers on their
current contracts.
