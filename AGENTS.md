# Uplink Room

Public MIT repository: keep secrets, personal machine names and addresses, and session transcripts out of code, tests, docs and screenshots. See `README.md` for package layout.

## Commands that run until stopped

A time limit or a killed shell ends only the process it hits, so a program that process started can run on with parent pid 1.

- Read backend logs with `pnpm --filter @uplink-room/backend logs -- <convex logs options>` (stops after 30 s; `--for <seconds>` changes it). Never wrap `npx convex logs` in `timeout` or `perl -e 'alarm …'`: that kills `npx` while `convex` keeps streaming.
- Run `pnpm release:mac` detached (`nohup pnpm release:mac > /tmp/release-mac.log 2>&1 &`), then wait on its pid. It can take over an hour, and a job time limit that kills it discards the notarization already done.
- `convex dev` with a local deployment (`pnpm --filter @uplink-room/backend dev`) stops its local backend on SIGINT, SIGTERM and SIGHUP. `patches/convex@1.49.0.patch` makes the CLI stop it with SIGINT, the only signal on which the backend also stops its Node action executor (get-convex/convex-backend#580).

## Checks

`pnpm lint` (`bun lint` from the pinned `bun-canary` devDependency, with the room's rules in `scripts/lint/room.mjs`), `pnpm typecheck`, `pnpm test`, and `pnpm specs` for the TLA+ models in `specs/` (needs Java 11 or later; see `specs/README.md`). When a Sentry report shows a new kind of error, add a lint rule or a model that catches it (`docs/error-reports.md`, "Kept out by lint and models").

Linux CI jobs on pull requests and `main` — the `linux (<suite>)` test jobs, and `Package`'s Linux job on pull requests — run on `instabox`'s per-job Ubuntu VMs (each VM is deleted when its job ends); fork pull requests require maintainer approval (`all_external_contributors`). The short Linux jobs (`check (linux-static)`, `Check the TLA+ models`, and the `check (linux)` and `check (windows)` gates) run on `ubuntu-latest`, which is free for this public repository. Windows, macOS, and every job that reads the `release` environment (`Package` on tags and manual runs, and `Bridge release`) stay on GitHub-hosted runners. For pushes, tags and manual runs only, repository variables in **Settings → Secrets and variables → Actions → Variables** can name other runners as a JSON label: `CI_RUNS_ON` for Linux jobs, `CI_RUNS_ON_LARGE` for the Linux Electron packaging job, and `CI_RUNS_ON_WINDOWS` for Windows jobs. A self-hosted label containing `fleet` runs Linux jobs in the pinned `node:24-bookworm` container.

To debug one CI job, run only that job, not the whole CI: `gh workflow run ci.yml --ref <branch> -f job='windows (win-bridge-2)'`, adding `-f test='test/runMessages.test.ts'` to run only those files in a bridge, backend or desktop job.

## UI SDK

Desktop controls use [UI SDK](https://ui-sdk.dev) (`@ui-sdk/react`, `@ui-sdk/core`). Before you use one, read `apps/desktop/node_modules/@ui-sdk/react/docs/llms.txt` and the page of each component you use; to build a component from behaviors, search `node_modules/@ui-sdk/react/docs/core.md` by heading and read `rendering.md` beside it. Style parts with the app's tokens through their `data-slot` and state attributes; shared part styles live in `apps/desktop/src/renderer/components/ui-sdk.css`.

`pnpm lint` rejects `@ui-sdk/core/web.css`, native `select`, `dialog`, `textarea` and `input`, `title` on buttons, browser `alert`/`confirm`/`prompt`, and UI SDK `Button` on a synchronous handler. It doesn't pick the component, so:

- A modal: `components/Dialog.tsx`. A question that needs an answer: Alert Dialog. A side panel over the view: Dialog or Drawer.
- A menu from a button or a right-click: Menu (`MenuContent className="pop …"`). Something to edit or explore beside its trigger: Popover.
- A choice from a popup list: Select. An always-visible list: Listbox. Search and choose: Combobox; free text with suggestions: Autocomplete; suggestions at `@` or `/`: Trigger Menu.
- On or off: Switch. One of a set: Radio, or Segmented Control for a few short choices. Several of a set: Checkbox. A button that stays pressed: Toggle. Related panels: Tabs.
- Text inputs go in a Field with their label, description and error. A control's hint: `components/Tip.tsx`. Toasts: `useToast()`.
- A button that runs async work: UI SDK Button, returning the Promise from `onClick`. A plain click handler stays a native `button`.

Popups render in the top layer, portaled to `document.body`: a test finds dialog or menu content with `document.querySelector`, not inside its render host, and waits for focus and `inert` with `await act(() => settle())` from `@ui-sdk/core/testing`.

## Agent skills

### Issue tracker

Issues live in GitHub Issues for `nuko-nova-dynamics/uplink-room`, managed with the `gh` CLI. See `docs/agents/issue-tracker.md`.

### Triage labels

The five default labels: `needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `wontfix`. See `docs/agents/triage-labels.md`.

### Domain docs

Single-context: `GLOSSARY.md` for product terms, `DESIGN.md` for desktop UI decisions, and `docs/adr/` for decisions that are hard to reverse. See `docs/agents/domain.md`.
