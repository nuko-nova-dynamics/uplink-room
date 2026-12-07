# uplink-rs (spike)

A throwaway spike that asks one question: can the `uplink` command-line tool (`packages/room-client`) be written in Rust on the [`convex`](https://crates.io/crates/convex) crate, so that a Rust desktop app, the CLI, the MCP server and the bridge could share one crate for talking to the room?

Short answer: yes. Every path the spike tried produced the same bytes as the TS CLI, including the live subscription. Nothing here is wired into pnpm, CI or the release.

```sh
cargo build --release
target/release/uplink-rs whoami
target/release/uplink-rs call tasks.board mine=true
target/release/uplink-rs inbox --count 1          # live inbox.get over Convex's WebSocket
target/release/uplink-rs watch tasks.board --for 60
target/release/uplink-rs tasks board --help       # built at run time from GET /api/v1/functions
```

It reads the saved sign-in from `$UPLINK_HOME/cli.json` (default `~/.uplink-room/cli.json`), with `UPLINK_URL` and `UPLINK_AGENT_KEY` overriding it, as `src/config.ts` does. It never writes that file and has no `login`.

## How the TS client authenticates a live query

`RoomClient.watch` (`packages/room-client/src/client.ts`) opens a plain `ConvexClient` and never calls `setAuth`. It subscribes to the public query `live:query` (`packages/backend/convex/live.ts`) with the credential as an argument:

```js
{ key: "<urs_ sign-in or urk_ agent key>", fn: "inbox.get", args: { ... }, acceptsRefusals: true }
```

`live:query` hashes the key, finds the sign-in, agent key or run token, and runs the Room API query as that caller. ADR 0030 says why: the CLI sign-in "doesn't go through Convex auth either: `auth.config.ts` stays as ADR 0014 left it". So the Rust crate needs no `set_auth` at all, just `ConvexClient::subscribe("live:query", args)`. `set_auth` exists in convex 0.11.1 (`client/mod.rs`) and was not needed or tried.

With `acceptsRefusals: true` (ADR 0046), a refusal comes back as the value `{ refused: { code, message }, thrown: true }`; `room.rs` turns it into the same `code: message` error the TS CLI prints.

## What was compared

All comparisons ran both CLIs against the same deployment with the same saved person sign-in, and compared output bytes without printing them.

| Check | Result |
| --- | --- |
| `whoami`, text and `--json` | byte-identical |
| `call` on 6 read-only queries, with and without `key=value` pairs, `--json` | byte-identical |
| generated subcommands (`tasks board --mine`, `inbox get --view mine`) | byte-identical |
| usage errors (bad boolean, unknown function, stray positional) | byte-identical, exit 1 |
| unknown flag (`tasks board --nope`) | differs: commander prints its error plus the full help, clap prints its own error |
| `--help` of 9 generated commands and modules | byte-identical |
| `inbox --help` | differs: the TS adds one line with `addHelpText` that the spike didn't port |
| live `inbox.get`, `tasks.board`, `people.me`: first value vs the HTTP `call` result | byte-identical |
| live `machines.list` for 90 s, side by side with `RoomClient.watch` | same 10 updates, same values, same order |
| watching a mutation | refused with `invalid: tasks.create changes things; only a query can be watched.` |

## Things a shared crate has to handle

- **Repeated values.** convex 0.11.1 broadcasts the whole result set on every server Transition (`base_client/mod.rs`, `receive_message`), and `QuerySubscription::poll_next` (`client/subscription.rs`) yields its query's current value each time without comparing. The first 90 s run got 14 updates where the TS client got 10; the extra 4 equalled the previous value. `LiveWatch` now drops a result equal to the last one, and the second run matched the TS client exactly.
- **Numbers.** Convex values have no single number type; a whole `Float64` must print as `3`, not `3.0`, and `Int64` has no JSON form the JS client prints. `convex_to_json` handles both. Object keys come out sorted (`convex::Value` objects are a `BTreeMap`); in these runs the HTTP results already had sorted keys, so it made no difference.
- **Help text.** Clap parses the generated commands fine, but its help layout isn't commander's: it indents long-only flags to make room for short ones, lists the positional as `[pairs...]...`, and can't show commander's `name args-hint` term in a module's command list. The spike keeps clap for parsing and renders each help page with a port of commander 15's `formatItem` and `boxWrap` (about 80 lines). With that, the help is byte-identical.
- **TLS.** convex defaults to vendored native-tls; the spike uses `rustls-tls-webpki-roots` for convex and reqwest's default rustls, and both connected without installing a crypto provider by hand.

## Cold start (hyperfine, macOS, 30 runs, 3 warm-ups)

| Command | TS (`node packages/room-client/src/cli.ts`) | Rust (release) |
| --- | --- | --- |
| `whoami` (one HTTPS call) | 389.0 ms ± 74.0, 146 MiB | 179.4 ms ± 24.9, 13.9 MiB |
| `whoami` against a closed local port (startup only) | 170.5 ms ± 9.2, 128 MiB | 7.6 ms ± 0.4, 10 MiB |
| `inbox get --view mine` (catalog fetch, then the call; 20 runs) | 542.8 ms ± 57.5, 156 MiB | 405.9 ms ± 65.6, 21.7 MiB |

Node 24.23.0 runs the `.ts` files directly. The app's copy runs bundled JS on Electron as Node, which was not measured. Generated subcommands spend most of their time on two sequential round trips; caching the catalog would help in either language.

Release binary: 6.6 MB (thin LTO, stripped), 223 crates in the dependency tree.

## Not verified

- Revocation ending a live watch (it would mean revoking a real sign-in).
- Reconnects after a dropped WebSocket, and behavior during a long outage.
- `login`, `logout`, uploads, terminals, events/`tail`/`wait`, joined runs and the MCP server.
- Agent keys (only a person sign-in was available) and a local backend on `127.0.0.1`.
- Windows and Linux builds.
- Room API names nested deeper than `module.function`: none exist today, and the spike doesn't build nested groups.

## Crate versions (from `cargo search` on 2026-12-06)

convex 0.11.1 · clap 4.6.10 (`string`, `wrap_help`) · reqwest 0.13.5 · tokio 1.54.1 · serde_json 1.0.156 (`preserve_order`) · futures 0.3.34 · anyhow 1.0.105 · Rust 1.100.0.
