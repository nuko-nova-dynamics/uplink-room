import type { WithoutSystemFields } from "convex/server";
import type { Doc } from "../_generated/dataModel";
import type { MutationCtx } from "../_generated/server";

/** Initial state keeps revision zero and enters the commit-ordered feed in the same insert. */
export function initialRunStateStamp(ctx: MutationCtx, at: number) {
  return { stateChangedAt: at, stateCommitTs: ctx.db.vars.commitTs, stateCommitTie: crypto.randomUUID() };
}

type NewRun = Omit<WithoutSystemFields<Doc<"runs">>, "stateChangedAt" | "stateRevision" | "stateCommitTs" | "stateCommitTie">;

/** Stamp every production creation in the existing insert, even while older rows are unstamped. */
export function insertStampedRun(ctx: MutationCtx, at: number, run: NewRun) {
  return ctx.db.insert("runs", { ...run, ...initialRunStateStamp(ctx, at) });
}

/** Stamp a real transition using the row read by this mutation: conflicting writers retry on that row. */
export function runStateStamp(ctx: MutationCtx, run: Pick<Doc<"runs">, "stateRevision">, at: number) {
  return {
    // A new ordinal per update: a page boundary never supplies a stable run identifier.
    ...initialRunStateStamp(ctx, at),
    stateRevision: (run.stateRevision ?? 0) + 1,
  };
}
