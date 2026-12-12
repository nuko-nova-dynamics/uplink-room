# Calls: local setup

Calls (spec #5, ADRs 0007 and 0008) need a LiveKit server. Production uses LiveKit Cloud; development uses LiveKit's open-source server with its documented dev keys (`devkey` / `secret`).

## Joins, identities and the lease

- **Each `calls.join` is its own participation** (one per join, so one per device) and returns a `participationId`. `calls.leave`, `calls.heartbeat` (every 20 seconds) and `calls.updateMedia` take that id and act on that join only, so a slow or stale leave can never remove a newer join, on the same device or another. A member is in the call while any of their joins is live; each join expires on its own after 60 quiet seconds. The call ends when no person has a live join.
- **`calls.join` with `callId`** joins only that call and fails with a conflict once it has ended, instead of starting a new one. Agents answering an invite pass it.
- **A member on two devices shows once**, with the devices' media together: the camera or a screen if any device has it on, muted only if every device is muted.
- **LiveKit identities name one join**: `<member id>.<participation id>`. A member on two devices therefore never knocks the other out of the room (LiveKit disconnects a duplicate identity). Clients take the member id from the part before the dot; a webhook ends exactly the join its identity names.
- **One process per agent takes calls.** `calls.claimLease({ holder })` claims or renews the agent's call lease (45 seconds; renew about every 15) and returns `held: false` while another process holds an unexpired one. `calls.releaseLease({ holder })` gives it up. The Notetaker watches invites only while it holds the lease, so a restart that overlaps the old process can't make two copies join and write notes; the newer one takes over once the old one releases the lease or stops renewing it. `claimLease` also returns `leaseMs`, and the holder times the lease on its own clock from when it sent the claim, 5 seconds short. It starts no join once that time has passed, and stops watching invites when a renewal fails after it, so a process cut off from the room can't join a call alongside the one that took over. Each join belongs to the lease it started under: if that lease is lost (or lost and won back) before the join is set up, the Notetaker leaves that join and disconnects from LiveKit, since another process may have joined the call meanwhile.
- **A Notetaker that takes over finishes what the old one left.** `calls.unfinished` lists the calls the agent joined when asked in the last day and isn't in any more: live ones (`ended: false`), which it joins again, and ended ones with a transcript whose notes aren't complete (`ended: true`), for which it writes the notes and proposes tasks. Notes are complete once `calls.propose` has run after the call ended, even with no tasks, so a call with notes but no proposals is still unfinished. Each process does this once per call, unless it lost the lease while writing them: then it tries again once it holds the lease again. Proposal keys make a repeat harmless, and posting notes again replaces them. Stopping disconnects from its calls at once, then waits for these notes and proposals, renewing the lease (and taking no new calls) until they're written; then it releases the lease. If the lease is lost meanwhile, it doesn't write them, and the process holding the lease does.

## Staying in a call

The app's call is in `crates/uplink-app/src/calls`: the room's side (the voice rooms, joining and leaving, mute and deafen, asking someone to join) in `mod.rs`, which works and is tested without sound, and the sound and the screen over LiveKit in `media.rs`, built with the `livekit` feature.

- **The heartbeat** goes every 20 seconds from the join on; the room keeps a join 60 seconds without one.
- **A failed beat is tried again** after 2, 4, then every 8 seconds, inside the room's 60 second window.
- **Joining again.** When the room drops the join, or LiveKit disconnects for a reason that joining again could undo, the app joins the same channel again, at most 4 times in 5 minutes. An ending that joining again wouldn't undo (you left, a duplicate identity, removed, the room closed or deleted) stays ended.
- **Out of the call for good.** A beat the room refuses for good ends the call here, and the app says "You're no longer in this call."
- **What a share sends.** The share picker lists the screens and windows the capture library finds (`calls/media.rs` `sources`), screens as "Screen 1", "Screen 2" with the system's name beside, windows by their title, when there's more than one to choose from; with one screen and no window, Share sends it. While sharing, Change under the Voice connected panel sends another instead. On macOS, ScreenCaptureKit's own picker asks which screen or window once the share starts, and on Linux under Wayland the desktop portal's does; the capture library lists nothing to choose from there, so the share picker says the computer will ask (`system_picks`).
- **Sound.** The microphone and speakers go through the computer's own audio, with its echo cancellation, noise suppression and gain control; a call at Music quality starts without noise suppression. The app doesn't capture a camera's picture or a screen share's own sound yet.

## Call quality

Issue #87 and ADR 0017. Which choices a team's limit allows is in `packages/backend/convex/lib/callQuality.ts`.

- **A channel's voice quality** is on its row (`channels.callQuality`, absent means Standard), set with `channels.setCallQuality`: by admins in a team channel, by any member in a private channel or direct message. `channels.list` returns `callQuality` (what calls use, after the team's limit) and `callQualityChosen`; `calls.join` returns `callQuality` too, so an agent's LiveKit client can publish with it. Standard is Opus mono up to 48 kbps, High mono up to 96 kbps, Music stereo at 128 kbps without DTX or RED, with noise suppression and auto gain off and echo cancellation on. The app takes the quality `calls.join` returns when it joins.
- **The team's limit** is `teams.callQualityLimit` (`standard`, `high`, absent or `none`), set with `teams.setCallQualityLimit` by admins and returned by `teams.settings`. Admins pick it in the app's Settings, Calls (under Team); everyone else sees it there. It caps the voice quality (a channel set higher keeps its choice and calls use the best the limit allows), the share choices the app offers, and the camera (720p under Standard). Lowering it lowers a running share or camera in each app at once. The share and camera caps are the app's: LiveKit has no grant that limits a publisher's bitrate.

## Get `livekit-server`

LiveKit's releases ship Linux and Windows binaries only, so on a Mac build the tagged source with Go (no Homebrew needed):

```sh
mkdir -p ~/.local/opt/livekit-server-1.13.11 && cd ~/.local/opt/livekit-server-1.13.11
git clone --depth 1 --branch v1.13.11 https://github.com/livekit/livekit.git src
cd src && go build -o ../livekit-server ./cmd/server
../livekit-server --version   # livekit-server version 1.13.11
```

`go install …@v1.13.11` doesn't work: the module's `go.mod` has replace directives.

## Run it

Keep every socket on loopback. `--bind` covers only the HTTP port: by default LiveKit also binds its media UDP port on every network interface and its ICE/TCP port on all addresses. On a Mac with the firewall on, that makes macOS ask whether `livekit-server` may accept incoming connections. This config turns ICE/TCP off and binds UDP to 127.0.0.1 alone:

```sh
~/.local/opt/livekit-server-1.13.11/livekit-server --dev --bind 127.0.0.1 --node-ip 127.0.0.1 --config-body $'rtc:\n  tcp_port: 0\n  enable_loopback_candidate: true\n  use_external_ip: false\n  ips:\n    includes:\n      - 127.0.0.1/32\n'
```

Check it with `lsof -nP -a -p $(pgrep -f livekit-server) -i`: only `127.0.0.1` addresses should appear. It listens on `ws://127.0.0.1:7880`. To have it send webhooks to a local Convex backend (optional; without them the heartbeat drops a join within a minute), add to the same config:

```yaml
webhook:
  api_key: devkey
  urls:
    - http://127.0.0.1:3211/livekit/webhook
```

## Point the backend at it

The Convex backend reads three variables from its environment. For a local backend (`pnpm --filter @uplink-room/backend dev`, `CONVEX_AGENT_MODE=anonymous`):

```sh
cd packages/backend
npx convex env set LIVEKIT_URL ws://127.0.0.1:7880
npx convex env set LIVEKIT_API_KEY devkey
npx convex env set LIVEKIT_API_SECRET secret
```

A cloud dev deployment can mint tokens for `ws://127.0.0.1:7880` too (the app connects to LiveKit directly), but it can't receive the local server's webhooks. Without the three variables, `calls.join` answers "Calls aren't set up on this deployment" and the rest of the room works as before.

## Production

- A LiveKit Cloud project on the free Build plan: 5,000 WebRTC minutes a month, 100 concurrent connections.
- On the production Convex deployment: `LIVEKIT_URL` (`wss://<project>.livekit.cloud`), `LIVEKIT_API_KEY`, `LIVEKIT_API_SECRET`.
- In LiveKit Cloud, Settings → Webhooks: a webhook to `https://<deployment>.convex.site/livekit/webhook`, signed with that API key.
- The Notetaker on a team machine: `uplink-notetaker` (`crates/uplink-notetaker`, ADR 0008), with an agent key holding the `room.read`, `messages.post`, `calls.join` and `calls.notes` scopes.
