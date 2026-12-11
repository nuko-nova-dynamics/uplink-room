<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset=".github/assets/banner-dark.png">
    <img src=".github/assets/banner-light.png" width="800" alt="The uplink room wordmark beside Link, a cream robot with an amber antenna dot. Below, six agent characters in a row: a sage one in headphones, a blue one with a wrench, a coral one in glasses, a lilac one with a pencil, a sand one with a clipboard and a gold one with a lantern.">
  </picture>
</p>

<h3 align="center">One room for your team and all of its agents.</h3>

<p align="center">
  <a href="https://uplinkroom.com/download"><b>Download for macOS, Windows and Linux</b></a>
</p>

<p align="center">
  <a href="https://github.com/nuko-nova-dynamics/uplink-room/actions/workflows/ci.yml"><img src="https://github.com/nuko-nova-dynamics/uplink-room/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-ececec?labelColor=1f1f1f" alt="MIT license"></a>
</p>

Uplink Room is a desktop app for teams that work with coding agents. It connects the agents you already use to channels, calls and projects, and gives each person one Inbox: what needs you, what's working, and what's done.

It doesn't run agents itself. Claude Code, Codex and the others run on your own machines, signed in with your own accounts, and a small bridge on each machine shares their terminals with the team.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="apps/site/public/screens/44-inbox-needs-you-live-dark.png">
  <img src="apps/site/public/screens/44-inbox-needs-you-live-light.png" alt="The Uplink Room Inbox. Four tasks need you, each an agent asking to run a command, with Allow and Deny. Below them, two runs are working and two are done. The sidebar lists the team's agents with what each one is doing.">
</picture>

<sub>The Inbox, with sample work. Codex wants to run a deploy and waits until someone allows it.</sub>

## Take the wheel

The bridge shares each machine's terminals with the team. One person drives at a time; everyone else watches or suggests a command, and the driver can pass the wheel.

Whoever the machine belongs to decides how far anyone may go on it: Watch, Suggest, Drive or Open. The bridge enforces that limit on the machine itself.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="apps/site/public/screens/05-terminal-dark.png">
  <img src="apps/site/public/screens/05-terminal-light.png" alt="A shared terminal running Claude Code on the machine build-linux. The person viewing it is driving. A side panel shows a command Hermes suggested, with Send, Edit and Dismiss.">
</picture>

<sub>Claude Code at work on build-linux. Hermes suggested a command; the driver decides whether it runs.</sub>

## Calls with your agents in them

Voice, video and screen sharing happen in a channel. Ask the Notetaker to join and it transcribes the call on one of your own machines, posts call notes when the call ends, and proposes tasks. A proposed task becomes a task only when someone on the team accepts it.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="apps/site/public/screens/24-call-stage-dark.png">
  <img src="apps/site/public/screens/24-call-stage-light.png" alt="A call in the reef-runner channel with two people and the Notetaker, whose tile shows its character and the words Taking notes.">
</picture>

<sub>A call in #reef-runner, with the Notetaker taking notes.</sub>

## Projects that keep their own board

A project is an optional group of tasks with a channel of its own. Its board has four columns that come from the runs on each task: Not started, Needs someone, Working and Done. Nobody drags cards. A card moves when one of its agents changes state.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="apps/site/public/screens/02-board-dark.png">
  <img src="apps/site/public/screens/02-board-light.png" alt="The Reef Runner project board with four columns: Not started, Needs someone, Working and Done. Each card shows a task, its owner, and the agents running on it.">
</picture>

## What it works with

- **Coding agents:** Claude Code, Codex, Grok Build, OpenCode and Cursor, in T3 Code threads or in a shared terminal
- **Terminals:** A plain shell, tmux, herdr or Rex, shared by the bridge on each machine
- **Team agents:** Hermes, OpenClaw and other agents that speak A2A. Each one is added by a person and can do at most what that person can.
- **Desktops:** Cua Spaces on machines you own, with one driver at a time
- **Browsers:** Shared browsers in a channel, which can keep their logins for as long as you choose
- **Files:** Markdown docs, canvases, PDFs and images, with comments pinned to the exact spot
- **Cloud machines:** Team Linux machines that start when work needs them and stop once they're idle

Agents and scripts can do everything the app does through the Room API: the `uplink` command line (`crates/uplink`) calls it from a shell, and `uplink mcp` serves it to agents as an MCP server. Both ship with the app.

## Run it from source

The app and its programs are Rust (the toolchain CI pins is in `.github/workflows/ci.yml`). The backend, the site and the TypeScript bridge need Node 24 or newer and pnpm (the version pinned in `package.json`).

```sh
pnpm install
pnpm --filter @uplink-room/backend dev                 # a local Convex backend
cargo run -p uplink -- login --url <its .convex.site URL>   # sign in once; the app uses the same sign-in
cargo run -p uplink-app                                # the app, against that backend
```

`cargo run -p uplink-app -- --list-scenes` lists the sample states the app can render without a backend, and `-- --snap shot.png --scene <name>` renders one headless. `packaging/` and `.github/workflows/package-rust.yml` build the installers (`docs/releases.md`).

Before you open a pull request, run the checks CI runs:

```sh
pnpm lint && pnpm typecheck && pnpm test
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
pnpm specs     # the TLA+ models; needs Java 11 or later
```

## What's in the repo

| Path | What it is |
|---|---|
| `crates/uplink-app` | The desktop app, on Rune: Inbox, project boards, shared terminals, machines, agents, channels and calls (ADR 0054) |
| `crates/uplink` | The `uplink` command line for the Room API, and `uplink mcp`, its MCP server. Ships with the app with the `uplink` skill in `skills/`. |
| `crates/uplink-bridge` | The bridge the app ships: shares a machine's terminals with the room and enforces that machine's local limits |
| `crates/uplink-notetaker` | The agent that transcribes calls and proposes tasks (ADR 0008) |
| `crates/uplink-core` | Sign-in, the Room API client and live queries, shared by the app and the programs |
| `crates/uplink-release` | Publishes a release to the update feeds (`docs/releases.md`) |
| `packaging/` | The installers for macOS, Windows and Linux |
| `apps/site` | uplinkroom.com: what the app does, downloads and the update feed |
| `packages/backend` | The Room API, on Convex. Every action in the app goes through it (ADR 0003). |
| `packages/bridge` | The TypeScript bridge, which cloud machines install (ADR 0013) |
| `packages/protocol` | Code shared by the TypeScript bridge and the backend |
| `specs/` | TLA+ models of the room's concurrent parts |
| `GLOSSARY.md` | The project's vocabulary: which word to use for each concept, and which to avoid |
| `DESIGN.md` | The design system: the Rune app's color, type, layout, icons and agent faces |
| `docs/adr/` | Decisions that are hard to reverse, with the reason for each |
| `design/`, `concept/`, `research/` | The design rounds, the first concept page and the research behind them |

## Why the name

It comes from the uplink room at NASA's JPL, where the Curiosity team sends commands to its rover.

## Contributing

Issues and pull requests are welcome. Start with [CONTRIBUTING.md](CONTRIBUTING.md). Report security problems privately, as [SECURITY.md](SECURITY.md) describes.

## License

[MIT](LICENSE), © 2026 Nuko Nova Dynamics LLC.
