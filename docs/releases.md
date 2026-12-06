# Releases and updates

The desktop app updates itself from **https://uplinkroom.com/updates/&lt;channel&gt;/**. The site (`apps/site`, Vercel project `uplink-room-website`, team Miami Web AI) rewrites that path to the public Vercel Blob store `uplink-room-updates` in the same team, so the files can move to another store without breaking installed apps: only `UPDATES_ORIGIN` in `apps/site/lib/feed.ts` changes.

## Channels

| Channel | Versions | Who gets it |
| --- | --- | --- |
| `latest` | `0.2.0`, `0.2.1` | Everyone. The download page lists it. |
| `test` | `0.2.1-test.1`, `0.2.1-test.2` | Test builds only, to check a release before it ships. `uplinkroom.com/download?channel=test` lists it. |

A version's prerelease tag names its channel (`channelOf` in `apps/desktop/src/main/updateSpec.ts`), and electron-builder bakes the channel's folder into the app (`publish` in `apps/desktop/electron-builder.yml`, written to the app as `app-update.yml`). So a test build only ever sees newer test builds, and a release build only newer releases. Any other prerelease tag (`-beta.1`) belongs to no channel: the release script refuses it and the app doesn't update. Test-channel builds keep their data in `Uplink Room (test)` under the OS's app-data folder, apart from the released app's, and report errors to Sentry under the `test` environment.

Each channel's folder holds what electron-builder makes for each platform:

| Platform | Feed file | Installers | Updates download |
| --- | --- | --- | --- |
| macOS | `latest-mac.yml` | `Uplink-Room-<v>-mac-arm64.dmg` (Apple silicon only since 0.2.22; an Intel install's update check then finds no zip and fails) | the `.zip` (Squirrel.Mac needs it) |
| Windows | `latest.yml` | `Uplink-Room-Setup-<v>-x64.exe`, `-arm64.exe` | the same `.exe`, run silently |
| Linux | `latest-linux.yml` | `Uplink-Room-<v>-linux-x86_64.AppImage`, `-linux-amd64.deb` | the AppImage; a `.deb` install doesn't update itself |

The test channel's feeds are `test-mac.yml`, `test.yml` and `test-linux.yml`. Feed files are cached for 60 seconds (the shortest Blob allows); installers, whose names carry the version, for the default month. Blob's CDN does that caching. The site's own CDN doesn't cache `/updates/` (`x-vercel-enable-rewrite-caching: 0` in `apps/site/vercel.json`): with it on, it stored a differential download's 206 range response under the plain URL and served those few KB to every later full download. `release.ts` checks after each release that a range and a whole download both answer correctly.

## What the app does

`apps/desktop/src/main/updates.ts` runs electron-updater on the rules in `updateSpec.ts` (tested in `updateSpec.test.ts` and, against a stand-in for electron-updater, `updates.test.ts`):

- Installed builds check at launch and every 4 hours; development builds, `UPLINK_NO_UPDATES=1`, and Linux installs other than the AppImage never check.
- Only a version on the app's own channel is taken. A test build in the `latest` feed (or a release in the `test` feed) is refused when the check finds it, before anything downloads, and Settings says the last update was for another release channel.
- An update downloads in the background, and its signature is checked (below) before it can install. On macOS, Squirrel.Mac then stages it. Only then do the sidebar, the sign-in screen and Settings, Updates show **Restart to update**, during a call too. Clicking it when the restart would end your call or terminals of the app's bridge (the bridge's local `busy` request) asks first in an Alert Dialog that says what ends; **Restart now** leaves the call the way Leave does, then restarts. With nothing to lose it restarts at once. A checked update also installs the next time the app quits.
- If nobody restarts or quits, the app restarts for a ready update on its own, and opens again: once the computer has had no keyboard or mouse input for 30 minutes (Electron's `powerMonitor.getSystemIdleState`) or its screen is locked, nobody here is in a call, and the app's bridge reports no terminal that quitting would end (the bridge's local `busy` request). It asks every minute while an update is ready, and when the screen locks. A desktop that reports its idle state as unknown (some Wayland sessions) never restarts on its own; the update installs at the next quit (`src/main/updateSpec.ts`, `autoRestartDue`).
- Settings, Updates shows the version, the channel for test builds, **Check for updates** and where a download stands.
- A failed check, download, signature check, staging or install is shown in Settings and reported to Sentry with the stage and the error code as tags (once per code per launch; offline errors aren't reported). It never stops the app. Any of them ends the offer, so the prompt goes and the next check (or **Check for updates**) starts over. A download that throws before it starts (a feed file without a checksum) takes the same path.
- Each check starts an attempt and each failure ends it. A step still running for an attempt that ended (a signature check that finishes after its download failed and a retry began) changes nothing: it can't mark the newer download ready or let it install on quit.

## Update signatures

The feed's own hashes only prove a download matches the feed, and anyone holding the Blob store's write token can change the feed. So every installer also gets a detached Ed25519 signature, `<file>.sig` beside it, made with a key that is kept apart from the store. The app (`src/main/updateSignature.ts`) trusts only the public keys in `UPDATE_KEYS`, and installs nothing that isn't signed by one of them. The signature covers the channel, the version, the file's name and its sha512, so it can't be moved to another file, version or channel: a signed test build copied into the `latest` folder still carries a `test` signature.

A `.sig` file holds one signature per line (JSON, one per release key). The app accepts it when any line is a valid signature by a key it trusts, so a release can be signed with an old and a new key while the key is rotated.

electron-updater emits "update-downloaded" both for a fresh download and for an installer it already has in its cache. It accepts a cached file by its sha512 alone: in 6.8.10, `AppUpdater.executeDownload` returns a cached file through `done(false)` without the NSIS updater's `verifySignature`. So the app checks the signature on "update-downloaded", on every platform, against the version and channel the feed offers. A cached 0.2.1 that someone advertises as 9.9.9 fails, since its signature is for 0.2.1. Until the check passes, `autoInstallOnAppQuit` stays off, so electron-updater adds no install-on-quit handler and MacUpdater doesn't hand the zip to Squirrel.Mac. A refused file is deleted.

| Platform | After the check passes | What else checks the update |
| --- | --- | --- |
| Windows | The app turns `autoInstallOnAppQuit` on and adds electron-updater's install-on-quit handler (`installOnQuit` in `updates.ts`). | Nothing yet: the installers aren't Authenticode-signed, and electron-updater 6.8.10 calls `verifyUpdateCodeSignature` only when `app-update.yml` has a `publisherName`. When Windows signing (Azure Artifact Signing) lands, add `win.signtoolOptions.publisherName` to `electron-builder.yml`; electron-updater then also checks Authenticode on each fresh download. |
| macOS | The app asks Squirrel.Mac to stage the zip, and offers the restart once it has. | Squirrel.Mac's own check that the new app is signed by the same Developer ID (team 8NTMP8848J). |
| Linux (AppImage) | As on Windows. | Nothing else. |

`scripts/release.ts` signs each installer the feeds list with every key it's given, checks each signature against `UPDATE_KEYS` before it uploads anything (so a key the app doesn't trust is caught there), and refuses to publish without a key. A refused update shows "The last update wasn't signed by Nuko Nova" in Settings and reports `ERR_UPLINK_UPDATE_SIGNATURE`; one for another channel reports `ERR_UPLINK_UPDATE_CHANNEL`. The app also takes only the kind of installer its platform installs (a zip on macOS, an exe on Windows, an AppImage on Linux): another platform's files are validly signed too, and on Linux electron-updater deletes the installed AppImage before it finds a zip won't run.

The private key (pkcs8, base64) lives in two places only:

- the secret `UPDATES_SIGNING_KEY` in the GitHub environment `release` (Release secrets), which the Package workflow's publish step reads;
- the release Mac's login keychain, as the generic password "Uplink Room update signing key" (account `uplink-room-updates`), which `pnpm release:mac` reads with `security find-generic-password`.

No file holds it. The current key's id is `40fad3ee746fa476`. During a rotation both places hold two keys, separated by a space; the release script signs with each.

### Rotating the key

An app installed before a release that adds a key trusts only the old one, and can be offline for months. So the old key keeps signing for a long overlap, and is retired only once few installs can still be that old.

1. **Add the new key.** Make a new pair with Node's `crypto.generateKeyPairSync("ed25519")`. Add its public key to `UPDATE_KEYS` next to the old one, under its id (`keyIdOf`). Replace `UPDATES_SIGNING_KEY` with both private keys, old first, separated by a space, with `gh secret set UPDATES_SIGNING_KEY --env release` reading them from stdin. Do the same for the keychain item with `security -i` reading `add-generic-password -U -a uplink-room-updates -s "Uplink Room update signing key" -w "<old> <new>"` from stdin, so no key appears in a command line or a file. The next release (the bridge release) is signed with both keys, and every app that installs it trusts both.
2. **Sign with both for a long overlap**, at least six months. Every release in it is signed with both keys, so an app from before the bridge release still checks the old key's line, and a newer one either. The release script prints which keys signed, and which trusted keys didn't.
3. **Retire the old key** once the overlap is over and installs older than the bridge release are rare. In one release, remove the old public key from `UPDATE_KEYS` and the old private key from `UPDATES_SIGNING_KEY` and the keychain item. An app still older than the bridge release can't update itself after that; reinstalling from uplinkroom.com/download fixes it.

If a private key leaks, there's no time for an overlap. Installed apps trust only the leaked key, so the way out goes through it: do step 1 and release at once (signed with both keys), then do step 3 in the very next release, signed with the new key only. Apps pick up the second within 4 hours of the first. An app that doesn't update past the first still trusts the leaked key, and whoever holds it and the store's write token can send that app an update, so replace the store token as well.

## Cut a release

Releases build on GitHub's own runners, which are free for this public repo. Nothing runs on a machine of ours.

1. Bump `version` in `apps/desktop/package.json` (`0.2.0` for latest, `0.2.1-test.1` for test) and merge it to `main`.
2. Tag the merge commit `v<version>` and push the tag. Two workflows start:
   - **Package** first deploys the backend: its `deploy the backend` job runs `convex deploy` from `packages/backend` with `CONVEX_DEPLOY_KEY`, which pushes the tagged commit's functions, schema and indexes to Convex prod (`fleet-jaguar-632`). Its build jobs wait for that job, and a failed deploy publishes nothing, so an app never ships calling a function prod doesn't have yet (ADR 0046). 0.2.29 did: its backend wasn't deployed, Settings, Agents asked prod for `connectors:subscriptions`, and the window went black (UPLINK-ROOM-DESKTOP-7). A test tag deploys prod too, since every release build, test channel included, talks to prod. Then Package builds macOS (`macos-latest`), Windows and Linux. It signs the Mac app and its dmg with the Developer ID certificate, notarizes and staples both, and checks them with `codesign`, `spctl` and `stapler`, the checks `pnpm release:mac` runs. Each job checks that the tag matches the version, then publishes its platform to the channel with `scripts/release.ts`. A tag without the Mac signing secrets fails instead of publishing an unsigned Mac app, which couldn't update itself. Notarization can take an hour.
   - **Bridge release** publishes the bridge that cloud machines install (packages/bridge/README.md). It runs beside Package and doesn't wait for its backend deploy: GitHub can't order jobs across two workflows.
3. Check https://uplinkroom.com/download (or `?channel=test`): each platform should show the new version. Installed apps pick it up within 4 hours, or at once from Settings, Updates, **Check for updates**.

`pnpm release:mac` still builds, notarizes and publishes the Mac app from a Mac with the Developer ID certificate in its keychain, if the Mac job can't. It takes 30 minutes to over an hour, so run it detached (`nohup pnpm release:mac > /tmp/release-mac.log 2>&1 &`, AGENTS.md). It notarizes with `APPLE_API_KEY`, `APPLE_API_KEY_ID` and `APPLE_API_ISSUER`, or the `asc` CLI's default key, and uploads source maps with `SENTRY_AUTH_TOKEN` or `sentry-cli`'s login. `--no-upload` stops before the upload.

If a tagged Package job built the installers but couldn't publish them, download its `uplink-room-<OS>` artifact. Fix the publish failure, then from the same tagged checkout run `node apps/desktop/scripts/release.ts --dist <folder-with-feed-files>` using the extracted files. Reuse that exact build: rebuilding can change the installer bytes, and already-uploaded versioned files can't be replaced.

`node apps/desktop/scripts/release.ts` (also `pnpm release:upload`) uploads whatever is in `apps/desktop/dist`, or another folder with `--dist` (for example a Package workflow artifact), and `--dry-run` lists what it would upload. It checks that every feed is for the version in `package.json` and that each file matches its hash, signs the installers, uploads the installers, signatures and blockmaps before the feeds, and reads the feeds back through uplinkroom.com, checking their hashes against the bytes it uploaded. Files with the version in their name never change once published: a file already in the store with the same bytes is skipped, so running it again for the same build is safe, and a file with different bytes stops the release until the version is bumped. Only the feed files are replaced. A feed is never replaced by an older version: the script reads the stored feed before it uploads anything and again as it writes each feed, writes only if that feed hasn't changed in between (its ETag), and stops if it already serves a newer version, so a rerun of an old tag or two releases at once can't take apps back. `--rollback` replaces a newer feed on purpose.

To take the test builds down: `pnpm release:empty-test`. It refuses to empty `latest`, since installed apps read it.

## Release secrets

The release secrets are in the GitHub environment **`release`** (Settings, Environments), not in repository secrets. GitHub gives an environment's secrets only to a job that names the environment, and this one admits only runs for a tag matching `v*` or for `main`. So a pull request, a fork's pull request, or a branch can't read them, even if it edits a workflow to name the environment. Only people with write access can push a tag or merge to `main`, and `main` takes a pull request that Julio approves. Package names the environment only on a tag. Bridge release names it always, because a manual run from `main` changes prod too.

Release jobs install packages from the registry, not from the pnpm cache, so a cache another run wrote can't reach a build that holds the secrets. The workflows pin each action to a commit SHA.

| Secret | What it is | Where it came from |
| --- | --- | --- |
| `MAC_CSC_LINK`, `MAC_CSC_KEY_PASSWORD` | The Developer ID Application certificate and its private key, as a base64 .p12, and its password | Exported from the release Mac's keychain |
| `APPLE_API_KEY_P8`, `APPLE_API_KEY_ID`, `APPLE_API_ISSUER` | An App Store Connect team key with the Developer role, used only to notarize. Not an Admin key. | App Store Connect, Users and Access, Integrations |
| `SENTRY_AUTH_TOKEN` | Uploads the release build's source maps | Sentry organization token (org:ci only) "uplink-room GitHub release (public repo)" |
| `UPDATES_BLOB_READ_WRITE_TOKEN` | The `uplink-room-updates` Blob store's read-write token | Vercel project `uplink-room-website`, Development environment only (`BLOB_READ_WRITE_TOKEN`), so the deployed site has none |
| `UPDATES_SIGNING_KEY` | The update signing key. Two keys, separated by a space, during a rotation. See Update signatures. | Also in the release Mac's login keychain ("Uplink Room update signing key") |
| `BLOB_READ_WRITE_TOKEN` | The bridge store `uplink-bridge-releases`' read-write token | Vercel project `uplink-room` |
| `CONVEX_DEPLOY_KEY` | A deploy key for Convex prod (`fleet-jaguar-632`), named `github-release-public-repo` | `npx convex deployment token create github-release-public-repo --deployment fleet-jaguar-632` |

To replace one, pipe it into `gh secret set <NAME> --env release` so it never appears in a command line or a file.

## The site

`apps/site` is a Next.js app: the home page, `/download` (reads the feeds at request time, cached five minutes), and the draft `/privacy` and `/terms`. Its project's root directory is `apps/site`, and it installs with `pnpm install --frozen-lockfile --filter @uplink-room/site...` under Corepack (`ENABLE_EXPERIMENTAL_COREPACK=1`, so it uses the repo's pnpm). Deploy it from the repo root: `vercel deploy --prod --scope miamiwebai`. `.vercelignore` leaves research and design films out of the upload.

DNS for uplinkroom.com is on Cloudflare. The site needs the apex `A` records `216.150.1.1` and `216.150.16.1` and `www` as a `CNAME` to `783716788226adbb.vercel-dns-016.com`, all DNS only (not proxied); `www` redirects to the apex. The `clerk`, `accounts`, `clkmail` and `clk*._domainkey` records belong to Clerk.
