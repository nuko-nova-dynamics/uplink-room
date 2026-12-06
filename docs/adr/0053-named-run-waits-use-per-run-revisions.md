---
status: accepted
---

# Named run waits use per-run revisions

`runs.changes` sorts latest run states by millisecond timestamps. A change written at the checkpoint's timestamp can be missed. Using the same timestamp twice would instead replay old states, and adding a run ID to the timestamp does not distinguish successive changes on one run.

`runs.changesNamed` is opt-in and follows one to 50 explicitly named runs. The same write that advances a run's state-change timestamp advances its revision. A run without a stored revision starts at zero, so existing rows need no backfill. Each write affects that run only; there is no shared sequence row or new index. The numeric `runs.changes` contract and display timestamps stay unchanged.

The new query starts with a snapshot of visible revisions and returns no history until a checkpoint is supplied. Its versioned string checkpoint belongs to the authenticated member, team, and canonical set of requested IDs; it is not a credential. Every page rechecks visibility. Results are latest visible snapshots, at most one per run, not a record of all intermediate transitions. Read a run directly when you need to confirm its current state. The first response after a run becomes visible can include its current snapshot.

The general driver/starter feed is separate. A per-run vector works here because the caller names a bounded set; it is not a solution for an unbounded feed. A team-wide event history would need its own retention, ordering, visibility and concurrency design.

## Verification

Freeze time around terminal transitions, step the clock backward, and verify an old numeric client can still use its earlier cursor. Check one, ten and fifty named runs, including reordered input and an unchanged repeat. Include each state writer in synthetic tests, especially a new prompt while a run is already Waiting.
