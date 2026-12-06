# Isolated hosted run-feed smoke

This checks the deployed Convex function and real database limits, not a local mock.
It does not change the default client. Use **only a disposable development deployment
designated for this test**. Never use production, a personal/shared dev deployment,
or an implicit target. This harness neither creates a deployment nor signs in.

The reviewed mapping is
`miami-web-ai:uplink-room:dev/dot-checkpoint-test-20261203` →
`energized-grouse-609` (one-day expiry). Verify it is still a dedicated, unexpired dev
deployment in Convex before continuing. If it expired, stop. To use a newly approved
one-day test deployment, review and change the allowlists in **both** the runner and
the server fixture. Do not add a wildcard or override the check.

1. Use a dedicated, clean checkout of the approved commit and its pinned dependencies.
   Work in `packages/backend`, with no other editor, deployment, or Convex watcher active.
   If account sign-in is needed, hand it to the operator. Do not put credentials in the repo.
2. Set the exact reference and deployment name above. Pinned CLI 1.49.0 does not initialize
   its Sentry reporter when `CI=1` and `VERCEL` is unset. Do not provide a deploy key or
   any URL override. Verify the preflight **before** even the temporary fixture push:
   ```sh
   set -eu
   export CI=1
   unset VERCEL CONVEX_DEPLOY_KEY CONVEX_DEPLOYMENT CONVEX_SELF_HOSTED_URL CONVEX_SELF_HOSTED_ADMIN_KEY
   REF=miami-web-ai:uplink-room:dev/dot-checkpoint-test-20261203
   NAME=energized-grouse-609
   test "$(pnpm exec convex run --deployment "$REF" --inline-query '(await ctx.meta.getDeploymentMetadata()).name')" = "\"$NAME\""
   ```
   Run these blocks in order in the same dedicated shell. On failure, do not continue
   the smoke; go directly to cleanup if you created the temporary module.
3. Copy `scripts/smokeRunChangePage.fixture.ts.txt` to the **new** file
   `convex/feedSmoke.ts` in this disposable checkout; abort if that path already exists.
   Typecheck and push this test copy **only to the verified development target**:
   ```sh
   (set -C; cat scripts/smokeRunChangePage.fixture.ts.txt > convex/feedSmoke.ts)
   pnpm typecheck
   pnpm exec convex run --deployment "$REF" --push --typecheck disable --codegen disable \
     --inline-query '(await ctx.meta.getDeploymentMetadata()).name'
   smoke_status=0
   node scripts/smokeRunChangePage.mjs "$REF" "$NAME" || smoke_status=$?
   printf 'Smoke exit status: %s\n' "$smoke_status"
   ```
   The runner checks the target again before setup. The temporary internal-only mutations
   independently verify the server name; each case creates a fresh synthetic
   person/team/member without email or scheduled jobs. The dense seed is one transaction
   using the application stamp helper. A pass verifies the numeric feed's expected
   conflict, the *exact 602 distinct IDs* over 13 pages, a second commit at the same
   wall timestamp, and a quiet resume.

   A separate case creates two runs without a commit stamp before taking a new baseline.
   Neither appears on an unchanged resume. Changing one run with the real stamp helper,
   at the same wall timestamp, must return exactly that run and never the untouched one
   when repeating the original checkpoint. A new start-from-now request must advance
   past the change without replaying it.
   The runner checks exact cleanup of all 602 dense rows and both legacy-shape rows.
   This is not a live Clerk or Electron test.
4. **Always remove the throwaway module**, whether the smoke passed or failed. Verify that
   `convex/feedSmoke.ts` still matches the fixture copy, then remove only that temporary
   file. If the test push was attempted, recheck target name and push the original
   approved functions to the same target. If the shell closed, rerun only the setup and
   preflight in step 2 before cleanup, not the temporary install or smoke.
   ```sh
   cmp convex/feedSmoke.ts scripts/smokeRunChangePage.fixture.ts.txt || exit 1
   rm convex/feedSmoke.ts
   # The rest of this block is required only if the test push was attempted.
   test "$(pnpm exec convex run --deployment "$REF" --inline-query '(await ctx.meta.getDeploymentMetadata()).name')" = "\"$NAME\""
   pnpm exec convex run --deployment "$REF" --push --typecheck disable --codegen disable \
     --inline-query '(await ctx.meta.getDeploymentMetadata()).name'
   ```
   Confirm `feedSmoke` is absent from the target's function list. Do not commit the temporary
   module. If execution or cleanup was interrupted, record it: partial data/functions may
   remain until the dedicated deployment expires. Never broaden cleanup to other rooms.

The offline harness assertions do not count as a hosted run:
`node --test scripts/smokeRunChangePage.offline.mjs`.

## Evidence before hosted rollout

On December 3, a disposable, loopback-only native Convex instance in the cloud
passed the initial feed assertions: 602 distinct runs in 13 pages, the expected
legacy conflict, a second commit at the same wall timestamp, quiet resume, and
cleanup. The expanded native check subsequently exposed a cached empty page
that survived a matching commit when retrying an open checkpoint. After the
cache-dependency fix, the same run was delivered, the untouched legacy-shape
row stayed absent, and a fresh baseline took no backlog. The scratch bundle used the actual schema, feed, visibility code, and
run-stamp helpers. It omitted unrelated Node action, HTTP, and cron entrypoints:
the cloud sandbox denied the Node executor's Unix socket for the full bundle.
No hosted deployment, real Clerk session, or default client change was tested.
