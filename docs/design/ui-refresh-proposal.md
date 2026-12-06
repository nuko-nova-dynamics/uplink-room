# UI refresh proposal

A proposal for the owner to approve slice by slice. It covers what the desktop app looks like today, what to take from Discord (and from Linear where it does better), whether shadcn's UI SDK work helps, and five changes ordered by impact for the effort. Nothing here changes code; each slice would be its own pull request.

**Recommendation in one line:** take Discord's structure (one channel list with live calls nested in it, a call dock that stays, call controls in reach, visible presence) and Linear's findability (search in Settings, one page to connect an agent), keep the app's own calm look, and skip shadcn-distributed components.

## A decision to make first

`DESIGN.md` says the app "was rebuilt on 2026-11-17 after Julio judged the app too close to Slack and Discord", with Grok Bot and T3 Code as the references. "Like Discord, probably" pulls the other way. This proposal reads the two together: borrow Discord's layout and affordances, where people already know where to look, and keep the tokens, type, pills and the amber-only-for-needs-you rule. If the owner wants Discord's look as well (blurple accents, colored presence, dense chrome), that is a different, larger project, and `DESIGN.md` would need rewriting first.

## Current state

Captured from the UI gym on this branch's base (`f92b9ad`, after #55): `pnpm --filter @uplink-room/desktop build`, then `node scripts/gym.ts <out> inbox channel dm call call-others browser people-status settings settings-connector-agent cli-agents-new many-channels`. The shots below are the page without the macOS window frame (see Follow-ups for why). They're in `docs/design/ui-refresh/before/`.

| | |
|---|---|
| ![A channel with the People panel](ui-refresh/before/channel.png) | ![33 channels: the sidebar](ui-refresh/before/many-channels.png) |
| Channel `general` with People open (`channel`) | A team with 33 channels (`many-channels`) |
| ![In a call](ui-refresh/before/call.png) | ![A call you're not in](ui-refresh/before/call-others.png) |
| In a call (`call`) | Someone else's call (`call-others`) |
| ![A direct message](ui-refresh/before/dm.png) | ![Small window in a call](ui-refresh/before/call-small.png) |
| A direct message (`dm`) | In a call at 960 × 600 (`call`, small) |
| ![Shared browser panel](ui-refresh/before/browser.png) | ![Settings, Command line](ui-refresh/before/cli-agents-new.png) |
| Shared browser, before it starts (`browser`) | Settings, Command line (`cli-agents-new`) |
| ![Settings, Agents](ui-refresh/before/settings-connector-agent.png) | ![Settings, Machines, light](ui-refresh/before/settings-machines-light.png) |
| Settings, Agents (`settings-connector-agent`) | Settings, Machines in light (`settings`) |

### The biggest problems, each from a screenshot

1. **Every channel is listed twice.** In `channel`, `general` is a row under Voice and again under Conversations. Voice lists every channel as a room whether or not anyone is talking, so the sidebar's longest section repeats the second longest.
2. **With many channels, conversations fall below the fold.** In `many-channels`, Voice takes five rows plus "All voice rooms (33)" before Conversations starts, and `releases` is already cut off by the footer. The rooms are the same 33 channels.
3. **The team's channels are hidden by default.** The folded Conversations list in `channel` shows only the open channel and one direct message. To see what channels exist you open "All conversations", which also mixes in direct messages and Pairs.
4. **Being in a call has no anchor in the sidebar.** In `call`, the only sign in the sidebar is "Connected" in 11 px muted gray at the end of the `general` row. The dock steps aside while the channel is on screen, so the controls live only in the floating call bar.
5. **The call bar hides the camera and all volume.** In `call`, the bar holds the faces, the timer, Mute, Share, a menu and Leave. Turning the camera on, choosing a device or changing how loud anyone is takes the menu. There is no input or output volume anywhere in the call UI; the shared browser's volume is the same gap, already in flight.
6. **Two treatments for one person in one call.** In `call`, Rosa's face has a green ring in the call bar and a white double ring under `general` in the sidebar.
7. **Presence is close to invisible.** In `call-others`, Ana and Ben are listed under Online with no presence dot; only "you" has one, an 8 px dot that reads as gray. In `dm`, Ana Ruiz (offline) and Lena Okafor (unknown) look the same in the sidebar: direct-message rows carry no presence at all.
8. **People opens on a one-to-one conversation.** In `dm`, the People panel takes 280 px to list the two people already named in the title pill and the conversation's first line.
9. **Small windows keep every column.** In `call` at 960 × 600, the sidebar keeps 288 px and People keeps 240 px, so messages wrap at about 400 px, and the last conversation row slides under the footer ("Lena Okafor and Sam Ito" is cut in half).
10. **The team name is cut off.** Every shot shows "Harbor L…" in the sidebar's top row: the switcher gets only the width left between the traffic-light gap and the search and + icons.
11. **The owner couldn't find how to connect an agent over MCP, and the screenshots show why.** Settings has 16 sections and no search (`cli-agents-new`). The local MCP server is the fourth row of Command line, under "You", in a block titled "On this Mac". The hosted-assistant connector is under Team, Agents (`settings-connector-agent`), where "The connector address is not configured for this room." has no action. Neither place uses the words "MCP server" in a heading, and the two halves of one job sit in different groups.
12. **Settings pages read as paragraphs.** In `cli-agents-new`, every row carries two or three lines of explanation with inline monospace, and the block opens with a three-line paragraph. The action (Add to PATH, Install, Add) is the only thing a returning person needs.
13. **Weak heading hierarchy in Settings and side panels.** The dialog title is 20 px, while the page title ("Command line", "Machines", "Agents") is 13 px, the same as the rows under it, and Machines sits under a group also called Machines (`settings`). Side-panel titles go the other way: "People 2" and "Shared browser" are 20 px, louder than the 13 px channel name in the center pill (`channel`, `browser`).
14. **List and detail squeezed inside a dialog.** Machines (`settings`) and Agents (`settings-connector-agent`) split into a list column and a detail column inside the 1040 px dialog; Duet's detail wraps its description to four lines.
15. **The shared browser's start form is crowded.** In `browser`, the four-option "Teammates can" control wraps to two rows, and "Use saved", which is unavailable, has a dashed outline that reads as a focus ring. (The alignment fixed in #55 holds; this is about the control choice at this width.)

Known issues left out because they're fixed or in flight: closing finished direct messages (#56), the call menu's Voice quality row and the browser access picker alignment (#55), and the shared browser's volume control (in flight; slice 3 should reuse it).

## References

Saved to a private Mobbin collection, "Uplink Room UI refresh" (open to the owner's Mobbin team): <https://mobbin.com/collections/c9c45441-5c0c-48a6-8385-0ebdb9ad643a/mobile/screens>. Screenshots stay on Mobbin; only links are in the repo.

**Discord**

- [Server sidebar](https://mobbin.com/screens/d8271352-0fa8-4a51-811f-d20f3cf27017): Text Channels and Voice Channels as two short headed lists, each with its +, the full server name across the top, and the user panel (mic, headphones, settings) at the foot. Voice channels list only voice channels, so nothing repeats.
- [Voice connected](https://mobbin.com/screens/59bdf2b9-f848-4fca-ae43-8139522c4f1c): the people in a voice channel nest under its row in the sidebar, and a green "Voice Connected" panel above the user panel names the channel and holds Video, Screen and disconnect on every screen.
- [Call controls with devices and volume](https://mobbin.com/screens/8116a236-d17e-4634-a38c-36d0930fd203): mic and camera each have a chevron; the mic's opens input and output device and input and output volume.
- [Direct messages with call state](https://mobbin.com/screens/e9c667cf-ddcb-4079-9e15-d2c3268fe402): each DM row has a presence dot, and "In a call" under the name when they are.
- [Direct message list](https://mobbin.com/screens/4d3a155c-9e4b-4065-8802-57ef25362e66): DMs under their own heading with +, faces with presence.
- [A DM's profile panel](https://mobbin.com/screens/49e393d9-8c3e-42de-8612-4c026d321f50): a one-to-one conversation shows the other person's profile on the side, not a member list.
- [Settings with search](https://mobbin.com/screens/c2ceea6d-6711-48f8-9ded-438c29c880b5): a search box heads the settings sidebar, over grouped sections; the page title is large and the close button says ESC.

**Linear**, where it does better than Discord for this app

- [API settings](https://mobbin.com/screens/fc41ba13-34f5-429c-8f96-d37e18311c2d): OAuth applications, webhooks and API keys on one page, each with a one-line explanation, a Docs link and its action. That is the shape for "connect an agent".
- [Settings sidebar with AI & Agents](https://mobbin.com/screens/77293c1e-e1ba-48f3-b414-32587d93d62e): agents have a named section, and forms ask for only what's needed, each choice with one line.
- [Search across kinds](https://mobbin.com/screens/a2f96ae5-202c-4747-a959-d33d7e5c0f72): one search with tabs for kinds (All, Issues, Projects, Documents). The app's sidebar search could include settings the same way.

## "shadcn has UI SDK": what's true and whether to use it

**Verified, from primary sources:**

- UI SDK is Vercel Labs' library ([github.com/vercel-labs/ui](https://github.com/vercel-labs/ui), [ui-sdk.dev](https://ui-sdk.dev/docs)), announced on 2026-11-12 ([changelog](https://ui-sdk.dev/docs/core/changelog/introducing-ui-sdk)). shadcn is a contributor to the repo and announced it on X. The app already uses it: `@ui-sdk/react` and `@ui-sdk/core` 0.1.0-beta.13 (`apps/desktop/package.json`).
- UI SDK ships behavior only. Its own docs: "No styles, no dependencies, no providers, no portals" (`node_modules/@ui-sdk/react/docs/llms.txt`). Its optional default styling is `@ui-sdk/core/dist/web.css`, which AGENTS.md says the app doesn't load. The UI SDK docs list no registry and no theme.
- **The official shadcn/ui does not offer UI SDK components.** ui.shadcn.com builds its components on Base UI, React Aria and Radix (its [changelog](https://ui.shadcn.com/docs/changelog), latest entry October 2026: "available for Base UI, React Aria and Radix across all eight styles"), and its [llms.txt](https://ui.shadcn.com/llms.txt) doesn't mention UI SDK. A site search of ui.shadcn.com for "UI SDK" returns nothing.
- What does exist is [shadcn.io/ui/ui-sdk](https://www.shadcn.io/ui/ui-sdk): 155 components built on UI SDK, installed with the shadcn CLI (`npx shadcn@latest add @shadcnio/ui-sdk/button`). Its own FAQ says it is not official: "shadcn.io is an independent project built on the same ideas." The components are styled with Tailwind CSS and shadcn's token names (background, foreground, primary, muted, accent, destructive, border), use Lucide icons, and need a free account token (`SHADCNIO_TOKEN`) to install.

**What a shadcn-distributed UI SDK would add:** ready-styled parts, a CLI that copies them into the repo, and a theme expressed as shadcn's CSS variables.

**Fit with this app:** poor. It wouldn't load `web.css`, so it doesn't break that rule, but it brings Tailwind, which the app doesn't use (no Tailwind in `apps/desktop/package.json`), a second token vocabulary to map onto `look.css`, a second icon set beside `components/Icon.tsx`, and a third-party registry behind an account token. The behaviors it wraps are the ones the app already imports from `@ui-sdk/react` directly. Every component would arrive styled for shadcn's look and need restyling to the app's, which is the work the app already does in `components/ui-sdk.css`.

**Recommendation: skip.** Keep `@ui-sdk/react` with the app's own styling. Use shadcn.io's demos only as a reference for how a part can be laid out. Look again if ui.shadcn.com itself adds a UI SDK base; even then, adopt only a part the app lacks, restyled through `ui-sdk.css`.

## The proposal: five slices

Each slice ships alone, in this order. Each one updates `DESIGN.md` in the same pull request, since `DESIGN.md` wins over code, and proves itself with gym screenshots of the named states before and after.

### Slice 1: find it in Settings (search, and one place to connect an agent)

![Mockup: Settings search for "mcp" lands on Agents, Connect an agent](ui-refresh/mockups/slice-1-settings.png)

- **Problem:** 11 and 12. The MCP server and the connector address are in two groups under headings that don't say MCP, and Settings has no search.
- **Reference:** Discord's [settings search](https://mobbin.com/screens/c2ceea6d-6711-48f8-9ded-438c29c880b5); Linear's [API page](https://mobbin.com/screens/fc41ba13-34f5-429c-8f96-d37e18311c2d) with every way in on one page.
- **Change:**
  - A search field at the top of the Settings sidebar. It filters sections and matches rows inside them through a keyword list per row ("mcp", "connector", "PATH", "token", "skill", "webhook"), showing the matched row under its section. Escape clears it. A UI SDK Combobox or Autocomplete with the app's styling.
  - A **Connect an agent** block at the top of Team, Agents, with three tabs (UI SDK Tabs or Segmented Control): On this Mac (the existing `McpRow` per harness, plus "Any other MCP client" with the command and Copy), Hosted assistant (the connector address with Copy; when it isn't configured, who can configure it), and Another computer (`uplink login`).
  - Command line keeps PATH, skills and sign-ins, and its MCP row links to the new block instead of repeating it.
  - The mockup is [`ui-refresh/mockups/slice-1-settings.html`](ui-refresh/mockups/slice-1-settings.html).
- **Files:** `apps/desktop/src/renderer/views/Settings.tsx` (sections, search), `views/settings/Agents.tsx`, `views/settings/Connectors.tsx` (address and Copy), `views/settings/CommandLine.tsx`, `components/AgentSetup.tsx` (reuse `McpRow`), `gym/states.ts` (a new `settings-search-mcp` state), `DESIGN.md` (Window chrome, Settings; Adding an agent).
- **Proof:** gym `cli-agents-new`, `settings-connector-agent`, `settings-connectors-waiting`, `settings-agents-empty` before and after, plus the new `settings-search-mcp`. A test that typing "mcp" lists Agents and Command line.
- **Effort:** small. No backend change.

### Slice 2: one channel list, with live calls in it

![Mockup: one channel list with a live call nested under general, direct messages with presence](ui-refresh/mockups/slice-2-sidebar-and-call.png)

- **Problem:** 1, 2, 3 and 10.
- **Reference:** Discord's [server sidebar](https://mobbin.com/screens/d8271352-0fa8-4a51-811f-d20f3cf27017) and the people nested under a [voice channel](https://mobbin.com/screens/59bdf2b9-f848-4fca-ae43-8139522c4f1c); its [DM list](https://mobbin.com/screens/4d3a155c-9e4b-4065-8802-57ef25362e66).
- **Change:**
  - Drop the Voice section. Every channel already is a room (DESIGN.md, Voice), so its row carries the call: a volume glyph and a count when a call is live, the people in it nested under the row, and Join on hover. The Join behavior stays the same (one click joins and opens).
  - Split Conversations into **Channels** (always listed, five then "All channels (N)", live and unread first) and **Direct messages** (with Pairs), each with its +.
  - The team switcher takes the row's free width before truncating.
  - The mockup is [`ui-refresh/mockups/slice-2-sidebar-and-call.html`](ui-refresh/mockups/slice-2-sidebar-and-call.html).
- **Files:** `apps/desktop/src/renderer/Shell.tsx`, `components/VoiceRooms.tsx` and its test (becomes the call part of a channel row), `views/shell.css`, `look.css`, `DESIGN.md` (Sidebar, Voice, Conversations).
- **Proof:** gym `channel`, `many-channels` (both sizes), `call`, `call-others` and `long-names`, before and after. Each channel name should appear once in the sidebar; in `many-channels` the first direct message should be above the fold at 1320 × 840.
- **Effort:** medium. Rendering only; the data is already there (the Voice list reads it).

### Slice 3: call controls in reach, and a dock that stays

- **Problem:** 4, 5 and 6.
- **Reference:** Discord's [Voice Connected panel](https://mobbin.com/screens/59bdf2b9-f848-4fca-ae43-8139522c4f1c) and [call controls with device and volume](https://mobbin.com/screens/8116a236-d17e-4634-a38c-36d0930fd203).
- **Change:**
  - The sidebar dock stays on every view while you're in a call, the open channel included, with "Connected" and the channel and time on its first line, in the `speaking` green (already the call's green).
  - In the call bar, the camera gets its own button. The microphone gets a chevron that opens a popover with the microphone and speaker pickers and an input and output volume slider (UI SDK Slider), reusing the shared browser's volume work.
  - One speaking ring everywhere: green on whoever talks, nothing else, in the bar and in the sidebar alike.
  - Shown in the same mockup as slice 2 (notes 3 and 4).
- **Files:** `apps/desktop/src/renderer/components/Call.tsx`, `components/CallSettings.tsx`, `components/Devices.tsx`, `components/calls.css`, `components/remaining.css` (dock), `lib/call.tsx` (output volume, if the shared browser's work doesn't already add it), `DESIGN.md` (Calls, Sidebar footer).
- **Proof:** gym `call`, `call` small, `call-others`, `call-notes`, `call-many`, before and after. The dock shows in `call`; a CallBar test that the camera button and the volume popover exist.
- **Effort:** medium. Output volume per call depends on what the in-flight browser volume change adds to `lib/call.tsx`.

### Slice 4: presence you can see, and People only where it helps

- **Problem:** 7, 8 and 9.
- **Reference:** Discord's [DM rows with presence and "In a call"](https://mobbin.com/screens/e9c667cf-ddcb-4079-9e15-d2c3268fe402) and its [profile panel for a one-to-one conversation](https://mobbin.com/screens/49e393d9-8c3e-42de-8612-4c026d321f50).
- **Change:**
  - Show the presence dot on every person's face in People and in direct-message rows, at 10 px with the ground-colored ring, and count someone in a call as active. Keep it neutral (filled for active, hollow for away), so green stays the speaking color and amber stays "needs you".
  - In a one-to-one direct message, the people button opens that person's card (the one People already uses) instead of the two-row list, and People doesn't open there by default.
  - Under a set width (the 600 px narrow-column rule DESIGN.md already has), People folds and the people button shows it as an overlay.
- **Files:** `apps/desktop/src/renderer/components/People.tsx` and `People.test.ts`, `components/Faces.tsx`, `components/remaining.css`, `components/people.css`, `views/ChannelView.tsx`, `Shell.tsx` (DM rows), `DESIGN.md` (Conversations, People; Sidebar marks).
- **Proof:** gym `dm`, `people-status`, `call-others`, `call` small, `many-members`, before and after.
- **Effort:** small to medium.

### Slice 5: Settings and side-panel type and layout

- **Problem:** 12, 13, 14 and 15.
- **Reference:** Discord's [settings](https://mobbin.com/screens/c2ceea6d-6711-48f8-9ded-438c29c880b5) (a large page title, sections as plain stacked groups); Linear's [settings forms](https://mobbin.com/screens/77293c1e-e1ba-48f3-b414-32587d93d62e) (one line per choice).
- **Change:**
  - Settings page titles at 20 px and the dialog title folded into the sidebar, so each page has one heading. Rename the Machines group or its first section so they differ.
  - Side-panel titles at 15 px medium, below the view's own title.
  - Each Settings row's explanation cut to one line, with the rest in a tooltip or a Learn more link to `docs/`.
  - Machines and Agents: the list becomes a Select or a row list above the detail, so the detail takes the full width.
  - Shared browser start form: Teammates can as a Select with each level's line under it, and an unavailable choice drawn as unavailable (muted text, no outline) with its reason as a tooltip.
- **Files:** `apps/desktop/src/renderer/views/Settings.tsx`, `views/settings/*.tsx` and their CSS, `views/browser/BrowserPanel.tsx`, `views/browser/browser.css`, `look.css`, `DESIGN.md` (Scales, Window chrome).
- **Proof:** gym `settings`, `settings-connector-agent`, `cli-agents-new`, `browser`, `settings-machines-many`, in both themes, before and after.
- **Effort:** medium, mostly CSS and copy.

## Follow-ups found along the way

- `scripts/gym.ts` stops with an error when `peekaboo window list` is refused (here: macOS hadn't granted Peekaboo the Accessibility permission), instead of falling back to page screenshots as it does when `screencapture` fails. The shots in this proposal were taken by putting a stand-in `peekaboo` on PATH that reports no windows, so the gym used its page-screenshot fallback. The real fix is to treat a failed `peekaboo` call the same way as a failed capture.
- Slice 1's keyword list could also feed the sidebar search, so "mcp" typed there offers the Settings row.
