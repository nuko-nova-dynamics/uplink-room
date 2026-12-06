# Uplink Room

Public MIT repository: keep secrets, personal machine names and addresses, and session transcripts out of code, tests, docs and screenshots. See `README.md` for package layout.

## Commands that run until stopped

- Read backend logs with `pnpm --filter @uplink-room/backend logs -- <convex logs options>` (stops after 30 s; `--for <seconds>` changes it). Never wrap `npx convex logs` in `timeout` or `perl -e 'alarm …'`: that kills `npx` while `convex` keeps streaming.
- Run `pnpm release:mac` detached (`nohup pnpm release:mac > /tmp/release-mac.log 2>&1 &`) so job time limits don't discard notarization work.

## Checks

Run `pnpm lint`, `pnpm typecheck`, `pnpm test`, and `pnpm specs` (needs Java 11+; see `specs/README.md`). When a Sentry report reveals a new error class, add a lint rule (`scripts/lint/room.mjs`) or TLA+ model (`specs/`), not prose.

## UI SDK

Desktop controls use `@ui-sdk/react` and `@ui-sdk/core` (enforced by `pnpm lint`). Before adding a UI SDK control, check `apps/desktop/node_modules/@ui-sdk/react/docs/llms.txt` and `apps/desktop/src/renderer/components/ui-sdk.css`. Use UI SDK `Button` only for async handlers that return a Promise; keep plain click handlers as native `button`. Popups render in the top layer portaled to `document.body`: query dialog/menu content with `document.querySelector` in tests and flush focus/`inert` with `await act(() => settle())` from `@ui-sdk/core/testing`.

## Domain docs

Follow `GLOSSARY.md` for product terms, `DESIGN.md` for desktop UI decisions, and `docs/adr/` for architectural constraints.
