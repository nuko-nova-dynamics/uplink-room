---
status: accepted
supersedes: ADR 0042, "The app bundles both programs, as it bundles the bridge" and "The launchers set `UPLINK_BIN_DIR`, and the tool runs itself again through them"
---

# The app and its programs are Rust, on Rune

Until 0.3.0 the desktop app was an Electron app (`apps/desktop`), and the programs it shipped were TypeScript run on Electron's own binary in Node mode: `uplink` and `uplink-mcp` from `packages/room-client`, and the bridge from `packages/bridge`, each started by a launcher in the app's `resources/bin` that set `ELECTRON_RUN_AS_NODE=1` (ADR 0042). The bridge shared terminals through node-pty, which the repo patched and the app's packaging rebuilt for each platform. The Notetaker (`packages/notetaker`) ran on Node too. Issue #79 rewrote the app in Rust on Rune, Anomaly's GPU-rendered Rust UI framework, and the programs in Rust with it. A Rune app has no Node inside it, so the programs could not keep running the way ADR 0042 set up.

## Decisions

- **The app is `crates/uplink-app`, on Rune**, pinned to a git rev in the workspace's `Cargo.toml`. Its look is in `DESIGN.md`. Everything the Electron app did is rebuilt except the developer harness pages (the gym and the `*-harness.html` pages), which are dropped.
- **Each program is one native executable.** `uplink` (`crates/uplink`) is the command line, and `uplink mcp` is its MCP server in place of `uplink-mcp`. `uplink-bridge` (`crates/uplink-bridge`) and `uplink-notetaker` (`crates/uplink-notetaker`) are the other two. They share `crates/uplink-core`: the sign-in config (`$UPLINK_HOME/cli.json`, `UPLINK_URL`, `UPLINK_AGENT_KEY`), the Room API, and live queries through `live:query`. Every installer carries the three beside the app's own executable (`packaging/`).
- **No program re-runs itself through a launcher.** Each is a real executable, so `ELECTRON_RUN_AS_NODE` and `UPLINK_BIN_DIR` are gone. A hook names the `uplink` executable, and `uplink mcp install` registers that executable with `mcp`, so on Windows the harness no longer runs it through `cmd /c`.
- **The Electron app's command paths keep working.** PATH links, agent hooks and MCP settings made with the Electron app name its `resources/bin` paths. The macOS app keeps small launchers in `Contents/Resources/bin` and the Windows install in `resources\bin` (a `.cmd` and a sh script for each) that run the new executables; `uplink-mcp` there runs `uplink mcp`. The Linux packages ship an `uplink-mcp` script beside `uplink`.
- **Add to PATH covers `uplink` and `uplink-bridge`**, with ADR 0042's rules for each command (`crates/uplink-app/src/desktop/path.rs`). The .deb links `uplink`, `uplink-bridge` and `uplink-mcp` into `/usr/bin`.
- **The uplink skill lives with the command line** (`crates/uplink/skills/uplink/SKILL.md`), compiled into `uplink`, which installs it with `uplink skills install` as ADR 0042 describes.
- **Terminals run on `portable-pty`**, not node-pty. On Windows each terminal's processes go in a job object that ends them when the bridge goes, in place of the TypeScript bridge's cleanup of orphaned consoles.
- **Updates keep the same feed and signatures.** The Rust app reads `https://uplinkroom.com/updates/<channel>/` in electron-builder's feed format, and checks the same Ed25519 `.sig` files, so an installed Electron app updates into the Rust app (`docs/releases.md`). Package (Rust) and `uplink-release` build and publish releases; the Electron Package workflow is gone.
- **The backend and the protocol stay TypeScript.** Convex runs its functions in TypeScript, so `packages/backend` and `packages/protocol` stay, and the Room API's functions and contracts didn't change for this.
- **The TypeScript bridge stays for cloud machines.** A cloud machine (ADR 0013) installs the bridge at boot from the npm tarball at `UPLINK_BRIDGE_TARBALL_URL` (`packages/backend/convex/lib/cloudBoot.ts`), which the Bridge release workflow builds from `packages/bridge` and sets on prod. Until a Linux build of `uplink-bridge` is published there and the backend boots it instead, `packages/bridge`, its node-pty patch and the Bridge release workflow stay.

## Consequences

- `apps/desktop`, `packages/room-client` and `packages/notetaker` are gone, and with them Electron, electron-builder, the launchers ADR 0042 added, and the UI lint that checked the Electron app's renderer. node-pty and its patch remain only for `packages/bridge`.
- The Rust app sends no product analytics and no error reports, and writes no log files. `docs/analytics.md` and `docs/logs.md` stay as the record of what the Electron app did; the TypeScript bridge and the backend still report to Sentry (`docs/error-reports.md`).
- The Rust app doesn't restart on its own for a ready update, as the Electron app did when the computer was idle: an update waits for Restart to update or the next quit.
- An installed app moved after `uplink mcp install` or `uplink join` breaks the registration and the hooks until they run again, as ADR 0042 said of the launchers.
- A fix to the Electron app can no longer be released from `main`.
