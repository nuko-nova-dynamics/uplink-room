# Sounds

Uplink Room plays short, soft sounds for messages, calls and agents. They are made in code
(`crates/uplink-app/src/sounds/synth.rs`) when first needed, so there are no audio files and
no third-party license to keep. Every sound uses one voice: a sine tone with a faint third
harmonic, a 4 ms attack and a fade to silence, at 48 kHz.

## What plays

| Setting | Sound | When |
| --- | --- | --- |
| New messages | one high note | an unread message lands in a channel or Pair you aren't looking at |
| Mentions and direct messages | two rising notes | you're mentioned, or a direct message arrives (only a mention when it's set to mentions only) |
| Message sent | a short tick | your message reaches the server |
| Incoming calls | a three-note ring, repeated | someone invites you to a call (stops on answer, decline, joining another call or after 40 s, and pauses while the system asks for quiet; a single chime instead if you're already in a call) |
| Joining and leaving calls | a rising or falling pair | you join or leave, or someone joins or leaves your call |
| Mute and unmute | a short glide down or up | you toggle your microphone |
| Agent finished | a four-note rise | an agent's run moves to done |
| Agent needs you | two notes | an agent asks for your approval or input |

## When nothing plays

- Sounds are off, paused, or that kind is unchecked in Settings, Sounds.
- The system asks for quiet and "Quiet while ... is on" is checked: Focus or Do Not Disturb on
  macOS or GNOME's Do Not Disturb. Windows has no such check yet, so use Pause sounds there.
  This is read in the background as the app starts and every 20 seconds after; until the first
  answer comes, sounds stay quiet. What can't be read counts as not quiet.
- The message is in the conversation the main view shows while the window has focus (not one
  kept behind a terminal or Space for Back).
- The channel's notifications are set to none, or to mentions only and it isn't a mention.
- The same kind of sound played moments ago (each kind has its own short gap).
- It's the first answer after connecting: the app learns what was already there quietly.

## How it plays

Sounds mix into one output stream on the system's default output device, opened through
Rune's audio output on macOS, Windows and Linux. The stream closes after four quiet seconds. With
no output to open, a sound is dropped rather than kept to play later.
Settings are kept on this computer under the `sounds` key of the app's preferences.
