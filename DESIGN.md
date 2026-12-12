# Uplink Room design

How the desktop app looks. The app is Rust on Rune (`crates/uplink-app`, ADR 0054), and this file describes what its code draws. The look was decided in issue #79: a blend of Discord, Slack and Grok Bot, with an interactive mockup at 1920×1080 whose CSS held the exact colors, sizes, radii and spacing. The app's values come from that CSS, and its code names the CSS rule each one comes from. Product vocabulary comes from `GLOSSARY.md`; the hard-to-reverse choices are in `docs/adr/`.

## What it takes from where

- **Discord:** a team rail, shown only with two or more teams; voice rooms that list who is inside, with camera, mute and LIVE markers; a "Voice connected" panel with Camera, Share screen, noise suppression and Disconnect; a user bar with mute, deafen and settings; a member list grouped Online, Away, Agents and Offline.
- **Slack:** channels, Threads, Mentions with a count, a People section with presence dots, messages with reply counts, and reactions.
- **Grok Bot:** agents first in the sidebar, each with one line in its own words, "Waiting for you" lines in orange; the agent's face showing its state; quiet centered event lines, and work folded into one line that opens; decisions answered in place (Deny and "Allow once", with the rule that paused it); each agent's computer in a side panel, with Take over, run details and routines; a composer that takes the agent's color in a one-to-one conversation.
- **iMessage, for the composer:** a + outside the field that attaches a file, a field that grows with the text, a send button that fills once there is something to send, Enter to send and Shift+Enter for a new line, and "Delivered" under a sent message, then typing dots, then the reply.

The app opens to the Inbox: what needs you, what is working and what is done, with Working and Done folded into one line each until opened (ADR 0004).

## Platforms

- One app for macOS (Apple silicon), Windows (x64) and Linux, dark only.
- It opens at 1320×840 and can be made as small as 960×600 (`crates/uplink-app/src/main.rs`).

## Color

The app's colors are in `crates/uplink-app/src/look.rs`, as sRGB hex values.

| Name | Value | Use |
|---|---|---|
| Rail | `#0d0d0f` | The team rail |
| Dock | `#0f0f11` | The call panel and the user bar at the sidebar's foot |
| Sidebar | `#121214` | The sidebar and the side panel |
| Ground | `#17171a` | The main view |
| Message hover | `#1b1b1f` | A message under the pointer |
| Raised | `#202024` | Buttons, the composer's field, rail buttons |
| Hover | `#26262b` | A row or button under the pointer |
| Line | `#2a2a30` | Dividers and borders |
| Current | `#2c2c32` | The row or button for what the main view shows |
| Button hover | `#303036` | A secondary button under the pointer |
| Field focus | `#3d3d45` | The composer's border while it has focus |
| Text | `#ececef` | Text and icons |
| Muted | `#a3a3ab` | Secondary text, and conversations with nothing new |
| Faint | `#8b8b94` | Section headings, placeholders, times, hints |
| Primary | `#ececef` | The primary button's fill, with `#121214` on it; `#d9d9de` under the pointer |
| Link | `#7fb2ff` | Links |
| Reacted | `#24314a` | A reaction that is yours, and the text selection |
| Team on | `#2f5fd0` | The rail button of the team you're in |
| Wait | `#f2994a` | What needs you: "Waiting for you", and a run's warning over the composer |
| Speak | `#3ecf8e` | "Voice connected" |
| Live | `#c8323a` | The LIVE badge on someone sharing their screen |

A face drawn as initials sits on one of three backgrounds, `#3b4a3a`, `#4a3b46` or `#3a4352`, picked from the member's id so it keeps its color.

## Type

The app names no font family, so text is drawn in Rune's default. Sizes and weights are in `look.rs`:

| Style | Size and weight | Line height | Use |
|---|---|---|---|
| Body | 13, regular | 1.45 | Rows, headers, most text |
| Strong | 13, semibold | 1.45 | Buttons, your name in the user bar |
| Unread | 13, semibold | 1.45 | A conversation with something new |
| Section | 12, semibold | 1.45 | A sidebar section's heading |
| Small | 12, regular | 1.45 | Hints, notes and a message's time |
| Event | 12.5, regular | 1.45 | A quiet centered event line |
| Tag | 11, semibold | 1.45 | Counts and tags |
| Live badge | 11, bold | 1.45 | LIVE |
| Name over doing | 13 semibold over 12 regular | 1.3 | A member's name over what they're doing |
| Title | 15, semibold | 1.45 | The sidebar's team name, panel titles, rail initials |
| Author | 15, semibold | 1.45 | Who wrote a message |
| Message | 15, regular | 1.5 | A message's text |
| Compose | 15, regular | 22 px | The composer |

## The window

`crates/uplink-app/src/shell.rs` lays the window out in four columns:

- **The team rail**, 72 wide, only when you're in two or more teams: Direct messages, a short divider, each team as a 48 px button with its initials (the first letters of its first two words), then Add a team. A button rounds its corners to 16, and to 14 under the pointer or for the team you're in, which also gets the team-on fill and a 4×28 pill at the rail's edge.
- **The sidebar**, 288 wide. A 56 px header holds the team's name with a chevron, Search and New message (which opens the quick switcher). Under it: Inbox, Threads, Mentions (with a count) and Direct messages, then the sections Agents, People, Channels, your Pairs, Projects, and Voice. Each section's + says what it adds in a tooltip: Agents and People open Settings at Agents and Members, Channels and Voice make a new channel. A section the room says is empty shows one faint row that says what goes there and adds one when pressed. The list fades at an edge with rows hidden under it, and a "More below" chip at its foot scrolls to the end. At its foot: a notice or the update row, the "Voice connected" panel during a call, and the user bar (your face, your name, mute, deafen and the gear that opens Settings).
- **The main view** on the ground color, with a 56 px header over what the place shows. Every header starts at the left the same way: a 24 px mark (a channel's # or lock, a person's face, an agent's cat, or a place's icon), the name in Strong type, and a quiet Small line after it (a person's status, what an agent is on). A conversation's messages and composer sit in a column at most 780 wide.
- **The call bar**, 44 tall on the dock color, sits under the main view's header during a call whenever the call's own conversation isn't the one shown: the call's state, its channel and how many are in it, mute, Open call and Leave.
- **The side panel**, 408 wide, on the sidebar color, with a 56 px header. It shows the members, an open thread, a call's transcript, a task, a shared browser, a run with its terminal's suggestions, a Space's side, or an agent's computer. It sits beside the main view while that leaves the main view at least 408 wide, and over it when the window is narrower.

Popovers sit at the window's root, so no scrolling list clips them.

## Empty and loading

A view with nothing in it yet says so in the middle of the main view (`crates/uplink-app/src/empty.rs`): a 48 px raised round well with the view's icon, a short title in Strong type, one or two lines of Body in the muted color on what goes there, and at most one button for the next step. Loading uses the same layout with the loading icon and no button. Threads, Mentions, Direct messages, the Inbox, a channel or direct message with no messages, and a direct message the room is still making all use it.

## Quick switcher

⌘K on macOS, Ctrl+K elsewhere, or New message opens a 560 wide panel 88 from the window's top over a dimmed window (`crates/uplink-app/src/switcher.rs`): a field, then up to 8 matches (agents, people, channels and the app's places), each with its face or icon, its name, a quiet detail and its kind. Typing narrows them: an exact name first, then names that start with it, words that start with it, names that contain it, and names that have its letters in order. Up and Down pick (the picked row takes the current fill), Return opens, and Escape or a press outside closes it.

## Keys

- Escape closes the topmost thing that's open: a dialog, a popover, the quick switcher, then the side panel.
- Every control that does something is reachable with Tab, in reading order.

## Rows and buttons

- A sidebar row is padded 8 by 6, with a 10 gap between its icon and label, rounded to 8. It takes the hover fill under the pointer and the current fill for the place the main view shows.
- A section heading is Section type in the faint color, with its + at the right.
- An icon button is round, holding one icon, and takes the hover fill under the pointer. Its tooltip names what it does.
- Icons are MingCute (Apache-2.0), in the line style; a control that is on uses the fill style, as noise suppression does (`crates/uplink-app/src/icons.rs`).

## Motion

The app moves only when the move tells you something, and never makes you wait. The tokens are in
`look.rs` (`look::motion`).

How often decides how much:

- Many times a day, or from the keyboard: nothing moves. Switching conversation, place, team or
  settings section, the quick switcher and its list, Up, Down, Return, Escape, ⌘K, typing and
  sending all land on the next frame (`shell::nav`, `tx.instant()`).
- Tens of times a day: colour only, under 150 ms. Hover, press, mute, a check box, a selected
  segment (`motion::STATE`).
- Now and then: popovers, the side panel, dialogs, the Inbox's toast, opening a fold, joining a
  call. Under 300 ms.
- Rarely: setup's steps and its last screen may stagger and slide a little. Nowhere else.

Curves and timing:

- Things enter on a strong ease-out (`motion::OUT`, cubic 0.23, 1, 0.32, 1) and leave faster,
  fading only. Nothing uses an ease-in. Springs never bounce.
- Things that move from one place to another on screen use `motion::IN_OUT`.
- A popover grows from 0.96 at its button's edge in 150 ms and fades out in 100 ms. Escape closes
  it at once. A dialog grows from 0.97 at its centre in 200 ms.
- The side panel slides in on a drawer curve in 240 ms: from the window's edge when it lies over
  the main view, 16 points when it sits beside it. It closes at once.
- A press shows on pointer-down: buttons shrink to 0.97 (round icon buttons 0.95) and come back in
  160 ms without bounce; rows darken instead.

Feedback:

- Copy, Save and similar say so in place for 1.6 s ("Copied", a check), then go back.
- The Inbox's toast drops in from above and its Undo waits while the pointer rests on it.
- A message you send shows at once, faint until the room has it.
- An approval you give shows "You allowed it" as soon as the room takes it.
- A count you changed rolls its digits; a count the room changed just changes.
- An incoming call slides in and its Join button breathes until you answer.
- Loading shows only after 400 ms, with a turning mark; old content stays while new loads.

Things that keep their size:

- Every count, time and clock uses tabular figures (`*_NUM` styles). Badges cap at 99+.
- A button whose label changes keeps the width of its longest label (`look::steady_label`).
- Names truncate before the count, tag or button beside them does.

Motion has a cause: what the room sends lands without moving (Rune does this). A handler calls
`tx.animated()` only when the user's own action caused the answer, or a person is calling.

Reduce Motion: Rune turns travel into a short fade, turns off press scaling and shared-element
moves, and holds loops still. Colour and opacity feedback stays.

Checking: `rune::motion_gate` cells in each module's tests, and `--script` with `--strip` on a
scene for a contact sheet of frames.

## Conversations

- A message shows its author in Author type, an Agent tag for an agent, and its time, over its text. A message that follows one by the same author leaves that line out. Reactions sit under the message, and yours take the reacted fill. Replying starts a thread, which opens in the side panel.
- Events are quiet centered lines in Event type, with an icon and their time. A run's line opens the run.
- **The composer** (`crates/uplink-app/src/chat/view.rs`) is a 40 px round + button, then a field on the raised color, rounded to 20 and at least 40 tall, that grows to 8 lines. Its border turns the field-focus color while it has focus. Inside it are Add an emoji, which opens the emoji picker, and, at the right, Send: a 30 px round arrow, faint until there are words or finished uploads to send, then on a filled circle. Send is the primary color, or the agent's color in a one-to-one conversation with an agent. Typing @ opens a list of people and agents to mention above the field, and files being attached show as chips above it. A run's warning shows above the field in the wait color.
- "Delivered" shows under your newest message to an agent. While the agent writes back, its thinking face, its name and three dots show; while it works, a line over the composer says what it's on, breathing, with Stop when it drives a run the room can stop.

## Agents

Agents are cat bots (`crates/uplink-app/src/cat.rs`): one construction, a body, two ears, a dark visor (`#17151f`) and two eye marks, varied by shape and color.

| Cat | Color | Who gets it |
|---|---|---|
| Codex | `#8c6cf2` | An agent whose name has "codex" |
| Claude | `#f08a3c` | An agent whose name has "claude" |
| Hermes | `#4f86f7` | An agent whose name has "hermes" |
| Note | `#59b87b` | An agent whose name has "note" |

Any other agent gets one of the four, picked from its member id so it keeps its cat. The cat's color is the agent's: its one-to-one conversation's send button and its computer's dot.

The eyes say what the agent is doing: idle, working, waiting, blocked (`!`, its run failed), thinking (beside its typing dots) and done. Only a working agent's eyes move: they glance left and right over 2.4 seconds, again and again.

People are faces drawn as their initials on one of the three face backgrounds.

## Calls

- Voice rooms are listed under Voice in the sidebar, with who is inside each and their camera, mute and LIVE markers.
- During a call the sidebar's foot shows the "Voice connected" panel, with "Voice connected" in the speak color, Camera, Share screen, noise suppression and Disconnect.
- The user bar under it has mute and deafen, kept from call to call.

## Updates

A downloaded update that has passed its checks shows as one row at the bottom of the sidebar, "Version 0.3.1 is ready", with **Restart to update**. The app never restarts on its own; otherwise the update installs at the next quit (`docs/releases.md`).

## Checking the look

The app draws itself without a window for named scenes of sample data:

```sh
cargo run -p uplink-app -- --list-scenes
cargo run -p uplink-app -- --snap shot.png --scene <name>
```

A change to what people see is compared against the mockup with a snap of the matching scene.

## Brand

- **Name**: Uplink Room. The JPL origin stays in the name only; no space imagery.
- **Link**, the house mascot: a cream squircle with an antenna ending in an amber dot.
- **Wordmark**: Link as the logomark beside lowercase "uplink room" in Atkinson Hyperlegible Next Bold, with the dot on the i in amber.
- **App icon**: Link's face close up on a graphite tile in the macOS icon shape (`packaging/icon.png`).

## Website

uplinkroom.com (`apps/site`) follows the visitor's light or dark setting, with screenshots of the app in the matching theme.

- Type: Atkinson Hyperlegible Next for everything, at 15 px (captions, meta), 17 px (body), 19 px (lead), 24 to 30 px (section headings) and 36 to 68 px (page headings). Mono only for file names and commands.
- The primary button is a text-colored fill. Amber appears only in the wordmark's dot and where the screenshots show something that needs you.
- The product shows itself: real screenshots with sample data, near their real size, cropped to what a section is about. No feature-card grids, no mockups.

## Open items

- Camera video and a screen share's own sound in calls (issue #79).
- Production artwork for the wordmark and app icon at every size.
- `design/scenes/` holds the stageshow sources for the films in `design/films/`; they import the stageshow kit (`kit/index.ts`) and run in its preview.
