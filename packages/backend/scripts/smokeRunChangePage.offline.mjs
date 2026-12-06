import assert from "node:assert/strict";
import test from "node:test";
import { smoke, TARGET } from "./smokeRunChangePage.mjs";

const WALL = 1_790_000_000_000;
const ids = Array.from({ length: 602 }, (_, index) => "run" + index);
const priorIds = ["prior0", "prior1"];
const row = (runId, state) => ({ runId, state, stateChangedAt: WALL });
function transport(options = {}) {
  const calls = [];
  const cleanups = [];
  const fixtures = [];
  let read = 0;
  let priorRead = 0;
  let priorSeeded = false;
  let priorRevised = false;
  return { calls, cleanups, call: ({ inline, fn, args, as }) => {
    calls.push(inline ? "preflight" : fn);
    if (inline) return { name: options.remoteName ?? TARGET.deployment };
    if (fn === "feedSmoke:setup") {
      const n = fixtures.length;
      assert.ok(n < 2);
      assert.notEqual(args.nonce, fixtures[0]?.nonce);
      const fixture = { teamId: `team${n}`, personId: `person${n}`, memberId: `member${n}`, nonce: args.nonce };
      fixtures.push(fixture);
      return fixture;
    }
    const fixture = fixtures.find(({ teamId }) => teamId === args.teamId);
    assert.ok(fixture, "Unknown synthetic team.");
    const isPrior = fixture === fixtures[1];
    if (fn.startsWith("feedSmoke:")) {
      assert.equal(args.nonce, fixture.nonce);
      assert.equal(args.personId, fixture.personId);
      assert.equal(args.memberId, fixture.memberId);
    }
    if (fn === "feedSmoke:seed") { assert.equal(isPrior, false); return ids; }
    if (fn === "feedSmoke:seedLegacy") {
      assert.ok(isPrior && !priorSeeded && priorRead === 0);
      priorSeeded = true;
      return priorIds;
    }
    if (fn === "feedSmoke:cleanup") {
      const count = isPrior ? options.priorCleanupCount ?? 2 : options.cleanupCount ?? 602;
      cleanups.push([fixture.teamId, count]);
      return count;
    }
    if (fn === "feedSmoke:revise") {
      assert.equal(args.runId, isPrior ? priorIds[0] : ids[0]);
      if (isPrior) {
        assert.equal(priorRead, 2);
        priorRevised = true;
      }
      return null;
    }
    assert.equal(as.subject, "uplink-feed-smoke-" + fixture.nonce);
    if (fn === "runs:changes") {
      assert.equal(isPrior, false);
      assert.equal(args.acceptsRefusals, true);
      return { refused: { code: "conflict", message: "Too many runs share one timestamp." } };
    }
    assert.equal(fn, "runs:changesPage");
    if (isPrior) {
      assert.ok(priorSeeded);
      switch (++priorRead) {
        case 1:
          assert.equal(args.after, undefined);
          return { changes: [], cursor: "prior-baseline", more: false };
        case 2:
          assert.equal(args.after, "prior-baseline");
          return { changes: options.replayedPrior ? [row(priorIds[0], "working")] : [], cursor: "prior-quiet", more: false };
        case 3:
          assert.ok(priorRevised);
          assert.equal(args.after, "prior-baseline");
          if (options.stalePrior) return { changes: [], cursor: "prior-quiet", more: false };
          return { changes: [row(priorIds[0], "done"), ...(options.untouchedDelivered ? [row(priorIds[1], "working")] : [])],
            cursor: "prior-updated", more: false };
        case 4:
          assert.equal(args.after, "prior-updated");
          return { changes: [], cursor: "prior-end", more: false };
        case 5:
          assert.equal(args.after, undefined);
          return { changes: [], cursor: options.staleBaseline ? "prior-baseline" : "prior-fresh", more: false };
        case 6:
          assert.equal(args.after, "prior-fresh");
          return { changes: [], cursor: "prior-fresh", more: false };
        default: assert.fail("Unexpected legacy-shape page");
      }
    }
    if (!read++) return { changes: [], cursor: "0", more: false };
    assert.equal(args.after, String(read - 2));
    const n = read - 1;
    const changes = n <= 13 ? ids.slice(50 * (n - 1), 50 * n).map(id => row(id, "working"))
      : n === 14 ? [row(ids[0], "done")] : [];
    if (options.duplicate && n === 2) changes[0] = row(ids[0], "working");
    return { changes, cursor: String(n), more: n < 13 };
  } };
}

test("refuses implicit, shared, prod or mismatched destinations before a write", async () => {
  for (const invalid of [{}, { ...TARGET, reference: "prod" }, { ...TARGET, reference: "miami-web-ai:uplink-room:dev/julio" },
    { ...TARGET, deployment: "focused-fish-459" }]) {
    const t = transport();
    await assert.rejects(smoke(invalid, t.call));
    assert.deepEqual(t.calls, []);
  }
  const t = transport({ remoteName: "other-server-123" });
  await assert.rejects(smoke(TARGET, t.call), /different deployment/);
  assert.deepEqual(t.calls, ["preflight"]);
});

test("counts every ID, reads the later same-clock update, and verifies cleanup", async () => {
  const t = transport();
  assert.deepEqual(await smoke(TARGET, t.call), {
    deployment: TARGET.deployment, seen: 602, pages: 13, sameWallTimeUpdate: true, legacy: "conflict", legacyShapeUpdate: true,
    freshBaseline: true,
  });
  assert.equal(t.calls.at(-1), "feedSmoke:cleanup");
  assert.equal(t.calls.filter(fn => fn === "runs:changesPage").length, 22);
  assert.deepEqual(t.cleanups, [["team0", 602], ["team1", 2]]);
});

test("rejects duplicate deliveries and missing cleanup, even if the page lengths look right", async () => {
  const dup = transport({ duplicate: true });
  await assert.rejects(smoke(TARGET, dup.call), /duplicate/);
  assert.equal(dup.calls.at(-1), "feedSmoke:cleanup");
  const leak = transport({ cleanupCount: 601 });
  await assert.rejects(smoke(TARGET, leak.call), /Not all/);
});

test("rejects legacy-shape replay, stale repeat reads or baselines, untouched row delivery, and partial cleanup", async () => {
  for (const failure of [{ replayedPrior: true }, { stalePrior: true }, { staleBaseline: true }, { untouchedDelivered: true }]) {
    const t = transport(failure);
    await assert.rejects(smoke(TARGET, t.call), { code: "ERR_ASSERTION" });
    assert.deepEqual(t.cleanups, [["team0", 602], ["team1", 2]]);
  }
  const t = transport({ priorCleanupCount: 1 });
  await assert.rejects(smoke(TARGET, t.call), /Not all/);
});
