# Uplink Room

Public MIT repository: keep secrets, personal machine names and addresses, and session transcripts out of code, tests, docs and screenshots. See `README.md` for package layout.

## Commands that run until stopped

A time limit or a killed shell ends only the process it hits, so a program that process started can run on with parent pid 1.

- Read backend logs with `pnpm --filter @uplink-room/backend logs -- <convex logs options>` (stops after 30 s; `--for <seconds>` changes it). Never wrap `npx convex logs` in `timeout` or `perl -e 'alarm …'`: that kills `npx` while `convex` keeps streaming.
- `convex dev` with a local deployment (`pnpm --filter @uplink-room/backend dev`) stops its local backend on SIGINT, SIGTERM and SIGHUP. `patches/convex@1.51.2.patch` makes the CLI stop it with SIGINT, the only signal on which the backend also stops its Node action executor (get-convex/convex-backend#580).

## Checks

`pnpm lint` (`bun lint` from the pinned `bun-canary` devDependency, with the room's rules in `scripts/lint/room.mjs`), `pnpm typecheck`, `pnpm test`, `cargo clippy --workspace --all-targets --all-features -- -D warnings` and `cargo test --workspace --all-features` for the Rust crates, and `pnpm specs` for the TLA+ models in `specs/` (needs Java 11 or later; see `specs/README.md`). When a Sentry report shows a new kind of error, add a lint rule or a model that catches it (`docs/error-reports.md`, "Kept out by lint and models").

Every CI, Package (Rust) and Bridge release job runs on GitHub's hosted runners, which are free for this public repository: `ubuntu-latest` for Linux, `windows-latest` for Windows and `macos-latest` for macOS, on pull requests, pushes, tags and manual runs. The labels are written in the workflows, so no repository or organization variable can move a job to another runner. Fork pull requests require maintainer approval (`all_external_contributors`).

To debug one CI job, run only that job, not the whole CI: `gh workflow run ci.yml --ref <branch> -f job='windows (win-bridge-2)'`, adding `-f test='test/runMessages.test.ts'` to run only those files in a bridge or backend job.

## Desktop app

The desktop app is Rust on Rune (`crates/uplink-app`, ADR 0054). `DESIGN.md` describes its look; `cargo run -p uplink-app -- --list-scenes` lists the sample states it renders headless with `--snap`.

## Agent skills

### Issue tracker

Issues live in GitHub Issues for `nuko-nova-dynamics/uplink-room`, managed with the `gh` CLI. See `docs/agents/issue-tracker.md`.

### Triage labels

The five default labels: `needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `wontfix`. See `docs/agents/triage-labels.md`.

### Domain docs

Single-context: `GLOSSARY.md` for product terms, `DESIGN.md` for desktop UI decisions, and `docs/adr/` for decisions that are hard to reverse. See `docs/agents/domain.md`.
