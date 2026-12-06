// Operator runbook: see smokeRunChangePage.md. This runner never signs in or pushes code.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { fileURLToPath, pathToFileURL } from "node:url";

export const TARGET = Object.freeze({
  reference: "miami-web-ai:uplink-room:dev/dot-checkpoint-test-20261203",
  deployment: "energized-grouse-609",
});
const COUNT = 602, WALL = 1_790_000_000_000;

function assertQuiet(page) {
  assert.deepEqual(page.changes, []);
  assert.equal(page.more, false);
  assert.equal(typeof page.cursor, "string");
  return page.cursor;
}

async function withTeam(call, nonce, check) {
  const fixture = await call({ fn: "feedSmoke:setup", args: { nonce } });
  const as = { subject: "uplink-feed-smoke-" + nonce };
  const page = (after) => call({ fn: "runs:changesPage", as, args: { teamId: fixture.teamId, ...(after === undefined ? {} : { after }) } });
  let rowCount = 0;
  const seed = async (fn, expected) => {
    const runIds = await call({ fn, args: fixture });
    rowCount = expected;
    assert.equal(runIds.length, expected);
    assert.equal(new Set(runIds).size, expected);
    return runIds;
  };
  const revise = (runId) => call({ fn: "feedSmoke:revise", args: { ...fixture, runId } });
  let result;
  const failures = [];
  try {
    result = await check({ teamId: fixture.teamId, as, page, seed, revise });
  } catch (error) {
    failures.push(error);
  }
  try {
    const removed = await call({ fn: "feedSmoke:cleanup", args: fixture });
    assert.equal(removed, rowCount, "Not all synthetic rows were removed.");
  } catch (error) {
    failures.push(error);
  }
  if (failures.length === 1) throw failures[0];
  if (failures.length === 2) throw new AggregateError(failures, "Smoke check and cleanup failed.");
  return result;
}

export async function smoke({ reference, deployment }, call, nonce = randomUUID()) {
  // This is intentionally not a generic "use my selected deployment" helper.
  assert.equal(reference, TARGET.reference, "Only the named one-day development deployment is permitted.");
  assert.equal(deployment, TARGET.deployment, "Unexpected deployment name.");
  const meta = await call({ inline: "await ctx.meta.getDeploymentMetadata()" });
  assert.equal(meta?.name, deployment, "Server resolved to a different deployment; did not write.");
  const seenCount = await withTeam(call, nonce, async ({ teamId, as, page, seed, revise }) => {
    let cursor = assertQuiet(await page());
    const expected = new Set(await seed("feedSmoke:seed", COUNT));
    // Expected business refusals are data, not an unhandled backend exception.
    const legacy = await call({ fn: "runs:changes", as, args: { teamId, after: 0, acceptsRefusals: true } });
    assert.equal(legacy?.refused?.code, "conflict");
    assert.match(legacy.refused.message, /share one timestamp/);
    const seen = new Set();
    for (let n = 1; n <= 13; n++) {
      const next = await page(cursor);
      assert.equal(next.changes.length, n === 13 ? 2 : 50);
      assert.equal(next.more, n < 13);
      assert.equal(typeof next.cursor, "string");
      assert.notEqual(next.cursor, cursor);
      for (const { runId, state, stateChangedAt } of next.changes) {
        assert.ok(expected.has(runId) && !seen.has(runId), "Missing, duplicate or foreign run.");
        assert.equal(state, "working");
        assert.equal(stateChangedAt, WALL);
        seen.add(runId);
      }
      cursor = next.cursor;
    }
    assert.equal(seen.size, COUNT);
    const runId = [...seen][0];
    await revise(runId);
    const updated = await page(cursor);
    assert.deepEqual(updated.changes, [{ runId, state: "done", stateChangedAt: WALL }]);
    assert.equal(updated.more, false);
    assert.equal(typeof updated.cursor, "string");
    assertQuiet(await page(updated.cursor));
    return seen.size;
  });

  await withTeam(call, randomUUID(), async ({ page, seed, revise }) => {
    const [runId] = await seed("feedSmoke:seedLegacy", 2);
    const baseline = assertQuiet(await page());
    const quiet = assertQuiet(await page(baseline));
    // Start from the original checkpoint: an unstamped row enters the new feed only
    // once it makes a real transition; the other prior row remains absent.
    await revise(runId);
    const updated = await page(baseline);
    assert.deepEqual(updated.changes, [{ runId, state: "done", stateChangedAt: WALL }],
      "Repeating the original checkpoint after a write must return only the revised prior row.");
    assert.equal(updated.more, false);
    assert.equal(typeof updated.cursor, "string");
    assert.notEqual(updated.cursor, quiet);
    assertQuiet(await page(updated.cursor));
    const fresh = assertQuiet(await page());
    assert.notEqual(fresh, baseline, "Start-from-now must not reuse a pre-write checkpoint.");
    assertQuiet(await page(fresh));
  });
  return {
    deployment, seen: seenCount, pages: 13, sameWallTimeUpdate: true, legacy: "conflict", legacyShapeUpdate: true, freshBaseline: true,
  };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [reference, deployment, ...extra] = process.argv.slice(2);
  assert.equal(extra.length, 0, "Pass only the exact reference and name from the runbook.");
  const cwd = fileURLToPath(new URL("../", import.meta.url));
  const cli = fileURLToPath(new URL("../node_modules/convex/bin/main.js", import.meta.url));
  const call = ({ fn, args, as, inline }) => {
    const argv = ["run", "--deployment", reference,
      ...(inline ? ["--inline-query", inline] : [fn, JSON.stringify(args)]),
      ...(as ? ["--identity", JSON.stringify(as)] : []),
    ];
    // No inherited deployment URLs/keys or Vercel telemetry override. Non-interactive on purpose.
    const env = { PATH: process.env.PATH, HOME: process.env.HOME, CI: "1", NO_COLOR: "1" };
    const out = execFileSync(process.execPath, [cli, ...argv], {
      cwd, env, stdio: ["ignore", "pipe", "inherit"], encoding: "utf8", timeout: 90_000,
    }).trim();
    return out ? JSON.parse(out) : null;
  };
  console.log(JSON.stringify(await smoke({ reference, deployment }, call)));
}
