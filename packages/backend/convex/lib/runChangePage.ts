import type { Doc } from "../_generated/dataModel";
import type { QueryCtx } from "../_generated/server";
import type { Actor } from "./actor";
import { sha256 } from "./crypto";
import { roomError } from "./errors";

const VERSION = "rp1";
const MAX_TS = (1n << 63n) - 1n;
const TTL_NS = 7n * 24n * 60n * 60n * 1_000_000_000n;
export const RUN_CHANGE_PAGE_SIZE = 50;
const FETCH_SIZE = 2;
const MIB = 1024 * 1024;
// The visibility path can read the run, a channel and membership, the driver's
// attribution chain, and the run's task and project. Leave 8 max-size documents.
const VISIBILITY_HEADROOM = 8 * MIB;

type Position = { at: bigint; tie: string };
type Cursor = { at: bigint; tie?: string; upper?: bigint };
type Row = { run: Doc<"runs">; pos: Position };

function encode(scope: string, { at, tie, upper }: Cursor): string {
  return `${VERSION}:${scope}:${at}:${tie ?? "-"}:${upper ?? "-"}`;
}

function decode(value: string, scope: string, now: bigint): Cursor {
  const invalid = () => roomError("invalid", "Use the run-change checkpoint returned to this caller in this team.");
  if (value.length > 200) throw invalid();
  const [version, caller, atText, tieText, upperText, extra] = value.split(":");
  const decimal = (s?: string) => s !== undefined && /^(0|[1-9][0-9]{0,18})$/.test(s);
  if (version !== VERSION || caller !== scope || extra !== undefined ||
      !decimal(atText) || !tieText || !upperText ||
      ((tieText === "-") !== (upperText === "-")) ||
      (tieText !== "-" && (!/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(tieText) || !decimal(upperText)))) throw invalid();
  const at = BigInt(atText!);
  const upper = upperText === "-" ? undefined : BigInt(upperText);
  if (at > MAX_TS || at > now || (upper !== undefined && (upper > MAX_TS || upper > now || at > upper))) throw invalid();
  if (now - (upper ?? at) > TTL_NS) {
    throw roomError("conflict", "This run-change checkpoint expired. Recheck important runs with runs.get before starting a new checkpoint.");
  }
  return { at, ...(tieText === "-" ? {} : { tie: tieText, upper }) };
}

function compare(a: Position, b: Position): number {
  if (a.at !== b.at) return a.at < b.at ? -1 : 1;
  return a.tie < b.tie ? -1 : a.tie > b.tie ? 1 : 0;
}

function position(run: Doc<"runs">): Position {
  if (typeof run.stateCommitTs !== "bigint" || !run.stateCommitTie) throw new Error("Incomplete run-change stamp.");
  return { at: run.stateCommitTs, tie: run.stateCommitTie };
}

function stream(ctx: QueryCtx, actor: Actor, role: "driverId" | "startedBy", upper: bigint | undefined, from: Cursor) {
  let next = from;
  let exhausted = false;
  const buffer: Row[] = [];
  const index = role === "driverId" ? "by_driver_commit" : "by_starter_commit";
  return {
    get head() { return buffer[0]; },
    get finished() { return exhausted && buffer.length === 0; },
    take() { buffer.shift(); },
    async peek() {
      if (buffer.length || exhausted) return true;
      // Refills may split between two index ranges, but their total is bounded.
      if ((await ctx.meta.getTransactionMetrics()).bytesRead.remaining < (FETCH_SIZE + 1) * MIB) return false;
      const { at, tie } = next;
      const tied = tie === undefined ? [] : await ctx.db.query("runs")
        .withIndex(index, (q) => q.eq("teamId", actor.teamId).eq(role, actor.member._id)
          .eq("stateCommitTs", at).gt("stateCommitTie", tie)).take(FETCH_SIZE);
      const later = tied.length === FETCH_SIZE || (upper !== undefined && at >= upper) ? [] : await ctx.db.query("runs")
        .withIndex(index, (q) => {
          const after = q.eq("teamId", actor.teamId).eq(role, actor.member._id).gt("stateCommitTs", at);
          // A new window already reads at a fixed database snapshot. An explicit ceiling
          // here would also truncate the cache dependency, so the next commit cannot
          // invalidate a quiet page retried with the same open checkpoint.
          return upper === undefined ? after : after.lte("stateCommitTs", upper);
        }).take(FETCH_SIZE - tied.length);
      for (const run of [...tied, ...later]) buffer.push({ run, pos: position(run) });
      exhausted = buffer.length < FETCH_SIZE;
      if (buffer.length) next = buffer[buffer.length - 1]!.pos;
      return true;
    },
  };
}

export async function runChangePage(
  ctx: QueryCtx,
  actor: Actor,
  after: string | undefined,
  visible: (id: Doc<"runs">["_id"]) => Promise<Doc<"runs"> | null>,
) {
  const scope = await sha256(JSON.stringify([actor.teamId, actor.member._id, actor.agentKeyId ?? null]));
  const now = ctx.meta.getSnapshotTs();
  // Starting a checkpoint doesn't replay history, including never-stamped pre-rollout runs.
  if (after === undefined) {
    // Both tails are empty at this snapshot. Reading the ranges makes a cached baseline
    // invalidate on the next matching commit rather than replaying pre-baseline changes.
    await Promise.all([
      ctx.db.query("runs").withIndex("by_driver_commit", (q) =>
        q.eq("teamId", actor.teamId).eq("driverId", actor.member._id).gt("stateCommitTs", now)).first(),
      ctx.db.query("runs").withIndex("by_starter_commit", (q) =>
        q.eq("teamId", actor.teamId).eq("startedBy", actor.member._id).gt("stateCommitTs", now)).first(),
    ]);
    return { changes: [] as Change[], cursor: encode(scope, { at: now }), more: false };
  }
  const checkpoint = decode(after, scope, now);
  const upper = checkpoint.upper ?? now;
  const driver = stream(ctx, actor, "driverId", checkpoint.upper, checkpoint);
  const starter = stream(ctx, actor, "startedBy", checkpoint.upper, checkpoint);
  let last: Position | undefined;
  const result: Change[] = [];
  for (let consumed = 0; ; consumed++) {
    if (!(await driver.peek()) || !(await starter.peek())) break;
    if (driver.finished && starter.finished) {
      return { changes: result, cursor: encode(scope, { at: upper }), more: false };
    }
    // Peek before ending a full page so a full final page doesn't claim to have more.
    if (consumed === RUN_CHANGE_PAGE_SIZE ||
        (await ctx.meta.getTransactionMetrics()).bytesRead.remaining < VISIBILITY_HEADROOM) break;

    const a = driver.head;
    const b = starter.head;
    const order = a ? (b ? compare(a.pos, b.pos) : -1) : 1;
    const next = order <= 0 ? a! : b!;
    if (order === 0 && a!.run._id !== b!.run._id) throw new Error("Distinct runs share a run-change position.");
    if (order <= 0) driver.take();
    if (order >= 0) starter.take();
    const run = await visible(next.run._id);
    if (run) result.push({ runId: run._id, state: run.state, stateChangedAt: run.stateChangedAt });
    // Progress is over candidates, not visible responses. Never put a run ID or content in the cursor.
    last = next.pos;
  }
  if (!last) throw roomError("conflict", "There is not enough read budget to advance the run-change checkpoint.");
  return { changes: result, cursor: encode(scope, { ...last, upper }), more: true };
}

type Change = Pick<Doc<"runs">, "state" | "stateChangedAt"> & { runId: Doc<"runs">["_id"] };
