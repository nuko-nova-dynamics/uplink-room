# Releases and updates

The desktop app updates itself from **https://uplinkroom.com/updates/&lt;channel&gt;/**. The site (`apps/site`, Vercel project `uplink-room-website`, team Miami Web AI) rewrites that path to the public Vercel Blob store `uplink-room-updates` in the same team, so the files can move to another store without breaking installed apps: only `UPDATES_ORIGIN` in `apps/site/lib/feed.ts` changes.

## Channels

| Channel | Versions | Who gets it |
| --- | --- | --- |
| `latest` | `0.2.0`, `0.2.1` | Everyone. The download page lists it. |
| `test` | `0.2.1-test.1`, `0.2.1-test.2` | Test builds only, to check a release before it ships. `uplinkroom.com/download?channel=test` lists it. |

A version's prerelease tag names its channel (`channel_of` in `crates/uplink-app/src/desktop/update.rs`), and the app reads only its own channel's folder. So a test build only ever sees newer test builds, and a release build only newer releases. Any other prerelease tag (`-beta.1`) belongs to no channel: the release tool refuses it and the app doesn't update. Test-channel builds keep their data in `Uplink Room (test)` under the OS's app-data folder, apart from the released app's.

Each channel's folder holds, for each platform, a feed file and the installers the packaging scripts in `packaging/` make. The feed files keep the format and names electron-builder used, so apps installed from the earlier Electron releases update into the Rust app (`crates/uplink-release/src/feed.rs`):

| Platform | Feed file | Installers | Updates download |
| --- | --- | --- | --- |
| macOS | `latest-mac.yml` | `Uplink-Room-<v>-mac-arm64.dmg` (Apple silicon only) | the `.zip`, with the new app inside |
| Windows | `latest.yml` | `Uplink-Room-Setup-<v>-x64.exe` | the same `.exe`, run silently |
| Linux | `latest-linux.yml` | `Uplink-Room-<v>-linux-x86_64.AppImage`, `-linux-amd64.deb` | the AppImage; a `.deb` install doesn't update itself |

The test channel's feeds are `test-mac.yml`, `test.yml` and `test-linux.yml`. Feed files are cached for 60 seconds (the shortest Blob allows); installers, whose names carry the version, for the default month. Blob's CDN does that caching. The site's own CDN doesn't cache `/updates/` (`x-vercel-enable-rewrite-caching: 0` in `apps/site/vercel.json`): with it on, it stored a differential download's 206 range response under the plain URL and served those few KB to every later full download.

## What the app does

`crates/uplink-app/src/desktop` decides when to check and offer a restart (`update.rs`), reads the feed (`feed.rs`), downloads, checks and installs an update (`install.rs`), and checks its signature (`signature.rs`):

- Installed builds check at launch, then whenever 4 hours have passed since the last check; debug builds, `UPLINK_NO_UPDATES=1`, and Linux installs other than the AppImage never check.
- Only a version on the app's own channel is taken. A test build in the `latest` feed (or a release in the `test` feed) is refused before anything downloads.
- The app takes only the kind of installer its platform installs (a zip on macOS, the Setup exe on Windows, the AppImage on Linux), for its own architecture: another platform's files are validly signed too.
- An update downloads in the background. Its bytes are checked against the feed's sha512 and its signature against the trusted keys (below), and on macOS the new app is unpacked and its code signature checked: it must be signed with a Developer ID certificate of the same team (8NTMP8848J). Only then does the sidebar show **Restart to update**. A checked update also installs the next time the app quits.
- Windows runs the installer silently, which replaces the app once it has quit. macOS copies the new app beside the old one and swaps them, so a failure leaves the old one. Linux replaces the AppImage file.
- A failed check, download, signature check or install ends the offer, and a later check starts over. Each check starts an attempt and each failure ends it, so work still running for an attempt that ended changes nothing.

## Update signatures

The feed's own hashes only prove a download matches the feed, and anyone holding the Blob store's write token can change the feed. So every installer also gets a detached Ed25519 signature, `<file>.sig` beside it, made with a key that is kept apart from the store. The app (`crates/uplink-app/src/desktop/signature.rs`) trusts only the public keys in `UPDATE_KEYS`, and installs nothing that isn't signed by one of them. The format is the one the Electron app checked (`crates/uplink-core/src/updates.rs`), byte for byte, so installed Electron apps accept the Rust app's installers. The signature covers the channel, the version, the file's name and its sha512, so it can't be moved to another file, version or channel: a signed test build copied into the `latest` folder still carries a `test` signature.

A `.sig` file holds one signature per line (JSON, one per release key). The app accepts it when any line is a valid signature by a key it trusts, so a release can be signed with an old and a new key while the key is rotated.

`uplink-release publish` (`crates/uplink-release`) signs each installer the feeds list with every key it's given, checks each signature against the keys the app trusts before it uploads anything (so a key the app doesn't trust is caught there), and refuses to publish without a key. A refused update shows "Update blocked: not signed by Nuko Nova." in the app.

The private key (pkcs8, base64) lives in two places only:

- the secret `UPDATES_SIGNING_KEY` in the GitHub environment `release` (Release secrets), which the Package (Rust) workflow's publish step reads;
- the release Mac's login keychain, as the generic password "Uplink Room update signing key" (account `uplink-room-updates`), which `uplink-release publish` reads on a Mac when `UPDATES_SIGNING_KEY` isn't set.

No file holds it. The current key's id is `40fad3ee746fa476`. During a rotation both places hold two keys, separated by a space; `uplink-release publish` signs with each.

### Rotating the key

An app installed before a release that adds a key trusts only the old one, and can be offline for months. So the old key keeps signing for a long overlap, and is retired only once few installs can still be that old.

1. **Add the new key.** Make a new Ed25519 pair, its private half as pkcs8 (as Node's `crypto.generateKeyPairSync("ed25519")` exports it). Add its public key to `UPDATE_KEYS` in `crates/uplink-app/src/desktop/signature.rs` next to the old one, under its id. Replace `UPDATES_SIGNING_KEY` with both private keys, old first, separated by a space, with `gh secret set UPDATES_SIGNING_KEY --env release` reading them from stdin. Do the same for the keychain item with `security -i` reading `add-generic-password -U -a uplink-room-updates -s "Uplink Room update signing key" -w "<old> <new>"` from stdin, so no key appears in a command line or a file. The next release (the bridge release) is signed with both keys, and every app that installs it trusts both.
2. **Sign with both for a long overlap**, at least six months. Every release in it is signed with both keys, so an app from before the bridge release still checks the old key's line, and a newer one either. `uplink-release publish` prints which keys signed, and which trusted keys didn't.
3. **Retire the old key** once the overlap is over and installs older than the bridge release are rare. In one release, remove the old public key from `UPDATE_KEYS` and the old private key from `UPDATES_SIGNING_KEY` and the keychain item. An app still older than the bridge release can't update itself after that; reinstalling from uplinkroom.com/download fixes it.

If a private key leaks, there's no time for an overlap. Installed apps trust only the leaked key, so the way out goes through it: do step 1 and release at once (signed with both keys), then do step 3 in the very next release, signed with the new key only. Apps pick up the second within 4 hours of the first. An app that doesn't update past the first still trusts the leaked key, and whoever holds it and the store's write token can send that app an update, so replace the store token as well.

## Cut a release

Releases build on GitHub's own runners, which are free for this public repo. Nothing runs on a machine of ours.

1. Bump `version` under `[workspace.package]` in `Cargo.toml` (`0.3.1` for latest, `0.3.1-test.1` for test), update `Cargo.lock`, and merge it to `main`.
2. Tag the merge commit `v<version>` and push the tag. Two workflows start:
   - **Package (Rust)** (`.github/workflows/package-rust.yml`) first checks that the tag names the workspace's version, then deploys the backend: its `deploy the backend` job runs `convex deploy` from `packages/backend` with `CONVEX_DEPLOY_KEY`, which pushes the tagged commit's functions, schema and indexes to Convex prod (`fleet-jaguar-632`). Its packaging jobs wait for that job, and a failed deploy publishes nothing, so an app never ships calling a function prod doesn't have yet (ADR 0046). A test tag deploys prod too, since every release build, test channel included, talks to prod. Then it builds the app, `uplink`, `uplink-bridge`, `uplink-notetaker` and the release tool for macOS (`macos-latest`), Windows and Linux, and packages them with `packaging/<os>/package.sh`. On macOS it signs the app and its dmg with the Developer ID certificate, notarizes and staples both, and checks them with `codesign`, `spctl` and `stapler`; a tag without the Mac signing secrets fails instead of publishing an unsigned Mac app. On Windows it installs and uninstalls the installer silently; on Linux it checks the AppImage's contents. Each job then writes its platform's feed and publishes it with `uplink-release publish`. Windows installers aren't Authenticode-signed yet.
   - **Bridge release** publishes the TypeScript bridge that cloud machines install (`packages/bridge/README.md`). It runs beside Package (Rust) and doesn't wait for its backend deploy: GitHub can't order jobs across two workflows.
3. Check https://uplinkroom.com/download (or `?channel=test`): each platform should show the new version. Installed apps pick it up within 4 hours.

If a tagged packaging job built the installers but couldn't publish them, download its `uplink-room-rust-<platform>` artifact. Fix the publish failure, then from the same tagged checkout run `cargo run -p uplink-release -- publish --dist <folder>` with the extracted files. Reuse that exact build: rebuilding can change the installer bytes, and already-uploaded versioned files can't be replaced.

`uplink-release publish --dist <folder>` checks that every feed is for the workspace's version and that each file matches its hash, signs the installers, uploads the installers and signatures before the feeds, and reads them back, checking their hashes against the bytes it uploaded. `--dry-run` checks and lists what it would upload. Files with the version in their name never change once published: a file already in the store with the same bytes is skipped, so running it again for the same build is safe, and a file with different bytes stops the release until the version is bumped. Only the feed files are replaced. A feed is never replaced by an older version unless `--rollback` says so, so a rerun of an old tag can't take apps back.

## Release secrets

The release secrets are in the GitHub environment **`release`** (Settings, Environments), not in repository secrets. GitHub gives an environment's secrets only to a job that names the environment, and this one admits only runs for a tag matching `v*` or for `main`. So a pull request, a fork's pull request, or a branch can't read them, even if it edits a workflow to name the environment. Only people with write access can push a tag or merge to `main`, and `main` takes a pull request that Julio approves. Package (Rust) names the environment only on a tag. Bridge release names it always, because a manual run from `main` changes prod too.

Release jobs install packages from the registry, not from the pnpm cache, so a cache another run wrote can't reach a build that holds the secrets. The workflows pin each action to a commit SHA.

| Secret | What it is | Where it came from |
| --- | --- | --- |
| `MAC_CSC_LINK`, `MAC_CSC_KEY_PASSWORD` | The Developer ID Application certificate and its private key, as a base64 .p12, and its password | Exported from the release Mac's keychain |
| `APPLE_API_KEY_P8`, `APPLE_API_KEY_ID`, `APPLE_API_ISSUER` | An App Store Connect team key with the Developer role, used only to notarize. Not an Admin key. | App Store Connect, Users and Access, Integrations |
| `SENTRY_AUTH_TOKEN` | Uploaded the Electron release build's source maps. No workflow reads it since the Electron app was removed (ADR 0054). | Sentry organization token (org:ci only) "uplink-room GitHub release (public repo)" |
| `UPDATES_BLOB_READ_WRITE_TOKEN` | The `uplink-room-updates` Blob store's read-write token | Vercel project `uplink-room-website`, Development environment only (`BLOB_READ_WRITE_TOKEN`), so the deployed site has none |
| `UPDATES_SIGNING_KEY` | The update signing key. Two keys, separated by a space, during a rotation. See Update signatures. | Also in the release Mac's login keychain ("Uplink Room update signing key") |
| `BLOB_READ_WRITE_TOKEN` | The bridge store `uplink-bridge-releases`' read-write token | Vercel project `uplink-room` |
| `CONVEX_DEPLOY_KEY` | A deploy key for Convex prod (`fleet-jaguar-632`), named `github-release-public-repo` | `npx convex deployment token create github-release-public-repo --deployment fleet-jaguar-632` |

To replace one, pipe it into `gh secret set <NAME> --env release` so it never appears in a command line or a file.

## The site

`apps/site` is a Next.js app: the home page, `/download` (reads the feeds at request time, cached five minutes), and the draft `/privacy` and `/terms`. Its project's root directory is `apps/site`, and it installs with `pnpm install --frozen-lockfile --filter @uplink-room/site...` under Corepack (`ENABLE_EXPERIMENTAL_COREPACK=1`, so it uses the repo's pnpm). Deploy it from the repo root: `vercel deploy --prod --scope miamiwebai`. `.vercelignore` leaves research and design films out of the upload.

DNS for uplinkroom.com is on Cloudflare. The site needs the apex `A` records `216.150.1.1` and `216.150.16.1` and `www` as a `CNAME` to `783716788226adbb.vercel-dns-016.com`, all DNS only (not proxied); `www` redirects to the apex. The `clerk`, `accounts`, `clkmail` and `clk*._domainkey` records belong to Clerk.
