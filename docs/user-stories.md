# Uplink Room: 100 user stories from daily use

These are 100 stories written from the view of someone who opens Uplink Room every day for chat, calls and agents, the way they would use Slack, Discord or Zoom. Each one was checked against the Rust desktop app (`crates/uplink-app`, `crates/uplink-core`) and the room's API (`packages/backend/convex`) as of 2026-12-12. Paths are under `crates/uplink-app/src/` unless they say otherwise.

Legend:
- **Works**: the app does it today, with the code named.
- **Partial**: some of it is there, or the room supports it and the app has no UI for it.
- **Missing**: neither the app nor (usually) the room does it.

## Getting started and sign-in

1. As a new user, I want to sign in through my browser on first launch, so that the app and the `uplink` command line share one sign-in. — **Works** (`setup/mod.rs`, `setup/view.rs` "Sign in to Uplink Room"; `crates/uplink-core/src/sign_in.rs`)
2. As a founder, I want to create a team from the first-run setup, so that my people have a place to start with a #general channel. — **Works** (`setup/view.rs` "Create a team", `teams.create` in `setup/mod.rs`)
3. As an invited teammate, I want to join from an invite link or a pasted code and be told plainly when it expired, was used, was revoked or is for another account, so that I know what to ask for. — **Works** (`setup/mod.rs` `invites.preview` and `invites.accept`; `desktop/link.rs`; invite states in `setup/view.rs`)
4. As a Mac user, I want the setup to ask for microphone, camera and screen recording access, so that my first call doesn't fail on a permission. — **Partial** (`setup/permissions.rs` lists Microphone and Screen Recording only; there is no Camera row, since Rune exposes the microphone's permission, `rune::MicPermission`, but no camera permission to read or ask for)
5. As someone on a shared or work computer, I want to sign out of the app, or switch to another account, so that the next person can't read my teams. — **Works** (Settings, Account, Sign out asks once more, then `account.rs` `sign_out` runs `uplink logout`, which revokes this computer's sign-in in the room and forgets it in cli.json, since the app and the command line share it; the app leaves any call, drops the room and everything the account brought, keeps this computer's settings, and shows the setup's sign-in step, where any account can sign in, `shell.rs` `forget_account`, `setup/mod.rs` `signed_out`. Nothing in the room is deleted. A sign-in the room couldn't revoke is still forgotten, and the step says how to revoke it later)

## Account and profile

6. As a teammate, I want to set a custom status like "Reviewing PRs", so that people know what I'm on before they ping me. — **Works** (`people.rs` "Your status", `members.setStatus`)
7. As a teammate, I want to show as Away automatically when I stop using the app, so that nobody expects an instant answer. — **Works** (`people.rs` `input`, `members.heartbeat`, Away group in the Members panel)
8. As a teammate, I want to set Do not disturb by hand or on a schedule (quiet hours), so that I can focus or sleep without the app pulling me back. — **Missing** (status is free text only; no presence choice or schedule in `people.rs` or Settings)
9. As a teammate, I want to change my display name and add a profile picture, so that people recognize me in the sidebar and in calls. — **Missing** (no name field in the app and no rename call in the room; faces are initials, DESIGN.md "People are faces drawn as their initials")
10. As someone who uses the command line, I want to see which computers are signed in as me and revoke one, so that a lost laptop can't act for me. — **Works** (`settings/you.rs` `command_line`, `people.revokeSignIn`; a sign-in or revoke older than a week now reads "Signed in on Nov 28, 4:51 AM" rather than "Signed in Nov 28, 4:51 AM ago", `inbox.rs` `ago_said`)
11. As a person leaving the product, I want to delete my account from the app, so that I don't have to email anyone. — **Missing** (deletion only through the Clerk webhook, `packages/backend/convex/accounts.ts` `deleteFromClerk`; no UI)

## Teams, members and roles

12. As someone in two teams, I want to switch teams from the rail and add another team there, so that moving between clients takes one click. — **Works** (`shell.rs` team rail; its "Add a team" had no press and now opens the setup's "Make or join a team" step, which Not now closes, `setup/mod.rs` `add_team`. The rail shows only with two teams or more, so someone in one team has no Add a team button and joins another by an invite link)
13. As an admin, I want to invite by email or link with a role, resend, regenerate or revoke a waiting invite, change roles, remove members and turn invite reminders on or off, so that I run the team without the command line. — **Works** (`settings/members.rs`: `invites.create`, `invites.resend`, `invites.regenerate`, `invites.revoke`, `members.setRole`, `members.remove`, `teams.setInviteReminders`)
14. As a member, I want to leave a team myself, so that I don't have to ask an admin to remove me. — **Works** (Settings, Account, Leave asks once more naming the team, then calls the room's `members.leave` (`packages/backend/convex/members.ts`, tested in `packages/backend/tests/membersLeave.test.ts`), which does what `members.remove` does for yourself and refuses the team's only admin; the page says so up front and opens Members instead. The app then opens your next team, or the setup's team step when it was your last, `settings/account.rs`, `account.rs` `left_team`)
15. As an admin, I want a Team page where I can rename the team and see its settings in one place, so that a typo in the team name isn't permanent. — **Missing** (no team rename in the room or the app; Settings has Members but no Team page, `settings/mod.rs` `Section::ALL`)
16. As an admin, I want to set the team's call quality limit, so that calls fit our bandwidth. — **Works** (Settings, Calls: No limit, High or Standard, set with `teams.setCallQualityLimit` by admins and shown read-only to everyone else, `settings/calls.rs`; the camera and share pickers say where an admin changes it, `calls/view.rs` `ABOVE_LIMIT`)

## Channels and private channels

17. As a teammate, I want to create a public or private channel from the sidebar's + and pick who's in a private one, so that conversations have a home. — **Works** (`private.rs` "New channel", `channels.create`, `channels.createPrivate`, `channels.addMembers`)
18. As a member of a private channel, I want to leave it with a confirm, so that I stop seeing a project I've moved off. — **Works** (`private.rs` "Leave {name}? A member must add you back.")
19. As a teammate, I want to leave a public channel I no longer need, so that my sidebar stays short. — **Partial** (room's `channels.leave` works for any channel, but the app offers Leave only in a private channel's members popover, `private.rs` `members_button`, shown only for private channels in `chat/view.rs`)
20. As the person who made a private channel, I want to remove someone from it, so that a contractor loses access when their work ends. — **Partial** (room has `channels.removeMember`, no UI)
21. As an admin, I want to archive a finished channel and reopen it later, so that old projects stop cluttering the list. — **Partial** (room has `channels.close` and `channels.reopen`, no UI)
22. As a channel owner, I want to rename a channel or set its topic, so that its purpose is clear to new people. — **Missing** (no rename or topic in the room or the app)
23. As a teammate, I want to pin important messages and see a channel's pins, so that links and decisions don't scroll away. — **Partial** (room has `messages.pin`, `messages.unpin`, `channels.pins`, no UI)

## Direct messages and Pairs

24. As a teammate, I want to open a direct message from the People section or ⌘K, and see all my DMs in one list, so that one-to-one talk is quick. — **Works** (`chat/mod.rs` `channels.openDirect`; `switcher.rs`; `lists.rs` `directs`)
25. As a teammate, I want a group DM with two or three people, so that a quick side conversation doesn't need a channel. — **Partial** (room's `channels.openDirect` takes 2 to 10 members; the app always sends one, `chat/mod.rs`)
26. As someone working with a person outside my team, I want to start a Pair, pass a code, and later leave or end it, so that we can work together without a shared team. — **Works** (`pairs.rs`: `pairs.create`, `pairs.code`, `pairs.join`, `pairs.leave`, `pairs.end`)
27. As someone in a Pair, I want to send and see files there, so that I can share a screenshot or log. — **Partial** (ADR 0048; room has `pairs.attachUrl` and `pairs.attachmentLink`, the app calls neither and shows no files)

## Messages, threads, reactions, editing, files in chat

28. As a writer, I want Return to send, Shift+Return for a new line, Markdown to render, links to open in my browser and code blocks to copy, so that chat feels normal. — **Works** (`chat/view.rs` `composer`; `markdown/mod.rs` `open_link` and the code block Copy)
29. As a teammate, I want to reply in a thread that opens beside the conversation, so that side topics don't bury the channel. — **Works** (`chat/view.rs` "Reply in thread", `messages.replies`, `thread_panel`)
30. As a teammate, I want to add a reaction with any emoji to any message, so that I can acknowledge without writing. — **Works** (the hover bar's Add a reaction opens the emoji picker for that message, `chat/view.rs` `actions`, `chat/emoji.rs`, `messages.react`; pressing a reaction already there adds or takes back yours, `chat/view.rs` `reactions`)
31. As a writer, I want an emoji picker in the composer, so that I can add emoji without memorizing codes. — **Works** (Add an emoji opens a picker with a search field and grouped emoji, and puts the one picked at the caret, `chat/emoji.rs` `overlay` and `pick`, built on `pop.rs`; Return picks the first match. The set is a curated few hundred common emoji, not the full Unicode list)
32. As a teammate, I want to @-mention someone with autocomplete, so that they're notified and it counts in their Mentions. — **Works** (typing @ in the composer lists the conversation's people and agents to pick with the arrows, Return, Tab or a press, `chat/mention.rs` `overlay` and `steer`; the pick is written as @Name and sent as the `<@memberId>` token, `mention::encode`, and the feed draws it as the name, `chat/view.rs` `mentions`. In a channel it offers the whole team, in a private channel or direct message its members)
33. As a writer, I want to edit or delete my own message, so that I can fix a typo or pull something sent to the wrong place. — **Works** (the hover bar has Edit and Delete on messages you may change, `chat/view.rs` `actions`, `chat/mod.rs` `may_edit` and `may_delete`; editing happens in place with Return to save and Escape to cancel, `messages.edit` with `expectedRevision`, and says why if the room refuses; Delete asks first, `delete_pop`, then calls `messages.delete`. An admin, or whoever added the agent, may delete it too; only the author edits)
34. As a teammate, I want to attach a file or screenshot with the + button, and see files others and agents attached, so that I can share logs and images in chat. — **Works** (the + button picks a file and uploads it with `messages.attachUrl`, its chip shows above the field until sent, `chat/attach.rs` `choose`, `upload`, `composer_files`. A picture pasted into the composer becomes a chip named "Pasted image" with the date that uploads the same way, `attach::paste` and `upload_picture`; a file copied in the file manager and pasted is attached as that file. Files dropped on a conversation or a thread attach to its message, with a "Drop to attach to this message" hint while they hover, `chat/view.rs` `drop_target`, `attach::drop_files`. Every message shows its files, agents' included, with name, size, Open and Download, `message_files`, through `messages.attachmentLink`; a png, jpg, gif or webp also shows as a picture up to 360 by 240 that keeps its shape and opens on a press, `poll_pictures`, and a chip for a picture shows it small. A Pair still takes no files, story 27)
35. As a teammate, I want to record a voice message with the mic button, so that I can explain something faster than typing. — **Missing** (not built: the dead "Record a voice message" button was removed from the composer, whose round button is now Send, dimmed until there is something to send, `chat/view.rs` `composer`; the room has no voice messages)
36. As a reader, I want link previews under shared links, and admins to turn them off, so that I can tell what a link is before opening it. — **Partial** (room builds `linkPreviews` and has `teams.setLinkPreviews` and `messages.hidePreview`; the app draws no previews and has no setting)
37. As a teammate, I want to mark a message unread, so that I come back to it later. — **Partial** (room has `channels.markUnread`, no UI)
38. As a teammate, I want to see "Ana is typing" and have others see when I am, so that we don't talk over each other. — **Partial** (the app never sends `channels.typing`; it reads `channels.whoIsTyping` only for agents, `agents/mod.rs`)
39. As a writer, I want a half-written message to still be there after I quit and reopen the app, so that I don't lose a long reply. — **Partial** (drafts are kept per conversation in memory only, `chat/mod.rs` `drafts`; gone after quit)

## Inbox, mentions and notifications

40. As someone who works with agents, I want an Inbox of what needs me, what's working and what's done, with Settle and Snooze that I can Undo, so that I clear my queue fast. — **Works** (`inbox.rs`: "Needs you", "Working", "Done", "Snooze until", "Undo")
41. As a teammate, I want Mentions to list the messages that mention me, so that I can answer each one. — **Works** (`lists.rs` `mentions` lists each message that mentions you, @everyone or replies to you, newest first, with who wrote it, where and a line of it, and opens it at that message; from the room's `messages.mentions`, `chat/lists.rs` `watch_mentions`, watched only while Mentions is shown. It lists the newest 30 of the mentions your counts count, a conversation whose notifications you set to none included; a direct message shows only when it mentions you or replies to you)
42. As a teammate, I want Threads to list the threads I'm in with new replies, so that replies don't get lost. — **Works** (`lists.rs` `threads` lists the threads with replies you haven't read, newest reply first, with how many are new, and opens one beside its conversation; from `messages.unreadThreads` for each conversation with unread messages, `chat/lists.rs` `watch_threads`, watched only while Threads is shown, each conversation's pages of 25 followed to the last)
43. As a teammate, I want a system notification banner for a DM or mention while the app is in the background, so that I don't miss someone waiting on me. — **Works** (`notify/mod.rs` watches the room's `messages.addressed` in each of your teams and posts through `rune-notify` while the window is in the background, quiet while sounds are paused or Focus is on; a click brings the window forward at the conversation, `notify::clicked`; Settings > Notifications has Desktop banners and Show message text in banners, `settings/you.rs` `banners`. A call ask rings but shows no banner; macOS posts only from the bundled app)
44. As a teammate, I want an unread count on the Dock or taskbar icon, so that I can see at a glance that something is waiting. — **Partial** (`notify::poll` sets the count with `WindowHandle::set_taskbar`: unread direct messages plus what each channel's level lets through, for the team shown. Rune has no launcher count for Linux, so nothing shows there)
45. As a teammate, I want to choose all messages, mentions only, or nothing for each channel, so that I can mute a noisy channel. — **Works** (`notify/level.rs`: a button in a channel's header picks All messages, Mentions only or Nothing, `channels.setNotify`; a channel set to nothing is marked Muted in the sidebar, `chat/view.rs` `channel_rows`; banners, sounds and the icon's count follow it)
46. As a teammate, I want to choose which emails I get, so that I hear about what matters when I'm away. — **Partial** (one switch only, "Someone you invited joins", `settings/you.rs` `notifications`)

## Sounds

47. As a teammate, I want a short sound when a DM or mention arrives, so that I notice it without watching the window. — **Works** (`sounds/mod.rs` plays a soft tone for channel messages and a brighter one for mentions and direct messages, synthesized in `sounds/synth.rs`; quiet for the conversation you're reading, folded in bursts, and silent when paused or the system's Focus or Do Not Disturb is on)
48. As a teammate, I want a ring when someone asks me to join a call, so that I don't miss the ask while in another app. — **Works** (`calls/mod.rs` plays `Sound::Ring` on a join ask, repeating until it's answered or dismissed)
49. As a caller, I want join and leave chimes and a mute or unmute click, so that I know when people arrive and whether I'm live. — **Works** (`calls/mod.rs` plays join and leave chimes for you and others, and a click on mute and unmute)
50. As someone running agents, I want a sound when an agent needs my approval or a run finishes, so that I can work elsewhere while it runs. — **Works** (`sounds::Sound::Finished` and `Sound::NeedsYou`, played from `inbox.rs` when a run ends or an agent asks for approval)
51. As a user, I want a Sounds section in Settings to turn sounds on or off, set their volume and pick which events play one, so that the app fits my desk. — **Works** (Settings, Sounds, `settings/sounds.rs`: a main switch, volume, a switch and preview for each kind, Pause sounds, and following the system's quiet mode on macOS and Linux)

## Agents, runs and approvals

52. As someone working with an agent, I want a one-to-one conversation that shows Delivered, its typing, what it's working on with Stop, and its computer with Take over, so that I always know what it's doing. — **Works** (`agents/mod.rs`, `agents/computer.rs`)
53. As a reviewer, I want to approve or deny an agent's request from the Inbox, the run panel or the conversation, so that I answer wherever I see it. — **Works** (`approve.rs`, `inbox.answer`)
54. As a teammate, I want to watch a run's shared terminal, ask for or take control, and suggest commands, so that we can steer a run together. — **Works** (`runs/mod.rs`, `runs/terminal.rs`, `terminals.*`)
55. As an admin, I want to add an agent, make and revoke its keys and scopes, set its webhook, and approve a hosted assistant's connector, so that agents only do what I allow. — **Works** (`settings/agents.rs`, `settings/connectors.rs`)
56. As an admin, I want to limit an agent key to some channels, so that a bot can't read everything. — **Partial** (ADR 0049; room has `agents.setKeyChannels`, no UI)

## Tasks and projects

57. As a lead, I want to create projects and tasks, see a board, and edit a task's title, owner, project and what it waits for in the side panel, so that work is tracked where we talk. — **Partial** (`work/mod.rs` `projects.create`, `tasks.create`, `tasks.board`, `tasks.update`; the side panel edits title, description, owner and project, but what a task waits for is shown read-only, `work/panel.rs` `plan_line`, and the app never sends `needs`, `addNeeds` or `removeNeeds`, though the room's `tasks.update` takes them)
58. As a meeting attendee, I want to read a call's transcript and notes and accept the tasks the notetaker proposes, so that action items don't vanish. — **Works** (`notes/mod.rs` `calls.transcript`, `calls.acceptProposal`, `calls.dismissProposal`)
59. As a lead, I want to rename or archive a project, so that finished work leaves the list. — **Partial** (room has `projects.rename` and `projects.archive`, no UI)
60. As a lead, I want to queue a task for a machine, so that it starts when a machine is free. — **Partial** (room has `tasks.queue` and `tasks.unqueue`; the panel only shows the queue state, `work/panel.rs` "Queued for a machine")

## Machines and profiles

61. As an admin, I want to link a machine with a pairing code, see whether it's online, stop or resume sharing, unlink it, set its access, and manage cloud machines, so that agents have somewhere to run. — **Works** (`settings/machines.rs`)
62. As a teammate, I want my own profile (logins, settings, skills) on a shared machine, so that my runs use my accounts. — **Works** (`settings/profiles.rs` `profiles.create`, `profiles.remove`)

## Calls

63. As a teammate, I want to join a voice room from the sidebar, see who's inside, and get back to the call from anywhere, so that hopping on a call is instant. — **Works** (`calls/view.rs` `voice_rooms`, call bar "Open call", "Leave the call")
64. As a caller, I want mute and deafen in the user bar, kept from call to call, so that I never join unmuted by surprise. — **Works** (`calls/view.rs` `user_buttons`; `calls/mod.rs` `muted`, `deafened`)
65. As a caller, I want to ask a teammate to join, and get a card with Join and Decline when I'm asked, so that pulling someone in is one click. — **Works** (`calls/view.rs` "Ask to join", ring card; `calls.invite`, `calls.invitations`)
66. As a caller, I want a keyboard shortcut to mute and an optional push-to-talk key, so that I can mute without finding the button. — **Works** (push to talk with a global hold shortcut from four presets, `av/mod.rs` `sync_talk`, and a mute shortcut, off by default, from three presets that don't clash with them, `sync_mute`, both in Settings, Audio & video and held only during a call)
67. As a caller, I want to turn one person's volume up or down, so that a quiet or loud teammate is comfortable to hear. — **Missing** (no volume control anywhere in `calls/`)

## Audio and video devices

68. As a caller with a headset, I want to pick which microphone the call uses, so that it doesn't use my laptop's built-in mic. — **Works** (Settings, Audio & video, `settings/audio_video.rs`; applied at join and mid-call by name, `calls/media.rs` `DeviceWatch`)
69. As a caller, I want to pick which speakers or headphones the call plays through, so that it doesn't blast from my monitor. — **Works** (Settings, Audio & video, with the `livekit` feature; `calls/media.rs` `DeviceWatch`)
70. As a caller, I want input and output volume sliders and a mic level meter with a test, so that I know people can hear me before I join. — **Partial** (level meter with Test mic in Settings, Audio & video; no volume sliders, since the call's audio has no volume control: use the system's volume and Automatic input level)
71. As a user, I want an Audio and Video page in Settings that I can open outside a call, so that I can set my devices once. — **Works** (Settings, Audio & video, `settings/audio_video.rs`; the call bar's gear opens it)
72. As a caller in a noisy room, I want to turn noise suppression on or off, so that my keyboard doesn't bother anyone. — **Works** (`calls/view.rs` "Noise suppression", `calls/media.rs` `set_noise`; also in Settings, Audio & video, kept between calls)
73. As a caller, I want to be told and moved to another device when my headset is unplugged mid-call, so that I don't keep talking into nothing. — **Works** (`calls/media.rs` `DeviceWatch` checks every 3 seconds, falls back to the system default and says so under the voice rooms)

## Screen share and camera

74. As a presenter, I want to share my screen at Sharp or Balanced quality and see what I'm sending, so that text stays readable. — **Works** (`calls/view.rs` `share_picker`; `calls/media.rs` `publish_screen`, `Preview`)
75. As a presenter with two monitors, I want to pick which screen or window to share, so that I don't show my email. — **Missing** (`calls/media.rs` `capture` always shares the first screen in `get_source_list()`)
76. As a Mac presenter, I want to share my computer's sound with my screen, so that a video plays for everyone. — **Missing** (works on Windows and Linux only; `calls/mod.rs` `NO_SHARE_SOUND`: "isn't available on macOS yet")
77. As a caller, I want to pick which camera and its quality, so that I use my good webcam. — **Works** (`calls/view.rs` `camera_picker`, 720p and 1080p)
78. As a caller, I want a camera preview before others see me and an optional background blur, so that I can check how I look. — **Partial** (Preview in Settings, Audio & video, with the `livekit` feature; no blur)
79. As a caller, I want to see everyone's cameras and shared screens on the stage, so that the call feels like a meeting. — **Works** (`calls/view.rs` `stage`, `calls/tracks.rs`)

## Files, docs and search

80. As a teammate, I want to upload a PDF or image into a project, so that the team has the file where the work is. — **Works** (`files/mod.rs` `upload`, `files.uploadUrl`)
81. As a writer, I want to create and edit docs and canvases without overwriting a teammate's edits, and comment and resolve on them, so that we review in one place. — **Works** (`files/mod.rs`, `files/view.rs` "Load their version", "Save mine over it", comments)
82. As a teammate, I want to drag a file onto the window or paste a screenshot, so that sharing is as fast as in other chat apps. — **Works** (drop files on a conversation or thread, or paste a picture or a copied file into the composer, and each attaches to the message being written, `chat/view.rs` `drop_target`, `chat/attach.rs` `paste` and `drop_files`; see story 34)
83. As a teammate, I want to search messages and narrow by channel, person, date and whether they have files or links, so that I find a decision from last month. — **Works** (`search.rs`, `messages.search`)
84. As a teammate, I want one search box that also finds files, tasks and people, so that I don't need to know where something lives. — **Partial** (`search.rs` covers messages only; ⌘K finds channels, people, agents and places, `switcher.rs`)

## Shared browsers

85. As a teammate, I want to start a shared browser in a channel, take turns at the controls and reuse saved logins, so that we can debug a site together. — **Works** (`browsers/mod.rs`; opens in the system browser through `browsers/page.rs`)
86. As a teammate, I want to open a Space desktop on a machine and pass control around, so that we can work in a GUI together. — **Works** (`spaces/mod.rs`)

## Settings and preferences

87. As someone who works in daylight, I want a light theme or one that follows the system, so that the app is easy on my eyes. — **Missing** (DESIGN.md: "dark only")
88. As someone with tired eyes, I want to make text bigger or zoom the whole app, so that I can read it from my chair. — **Missing** (no text size or zoom setting)
89. As a Spanish speaker, I want the app in my language, so that my team can use it comfortably. — **Missing** (all copy is English in code; no locale setting)
90. As a user, I want Open at Login and Add to PATH in Settings, so that I can find them on every platform. — **Works** (Settings, General has Open at Login wherever the system can say and change it, Linux's installed builds included, and Add to PATH on macOS and Windows, beside the app menu's items, `settings/app.rs`, `desktop/mod.rs` `about`; on Linux the page says the .deb puts the commands on PATH when it installs and the AppImage can't)
91. As a user, I want Settings to show my app version and a Check for updates button, so that I know whether I'm current. — **Works** (Settings, General shows the version, where updates stand and Check for updates, `settings/app.rs`, `desktop/update.rs`; "Restart to update" shows at the bottom of the sidebar once an update is ready)
92. As a keyboard user, I want a list of shortcuts (next unread, mark read, mute, search) in Settings, so that I can move fast. — **Partial** (Settings, Keyboard shortcuts lists the shortcuts the app has: ⌘K or Ctrl+K, the quick switcher's keys, Return and Shift+Return in a message, saving a document, Escape, and push to talk and the mute shortcut once they're on, `settings/app.rs`; there are no shortcuts for next unread, mark read or search. The false "Settle (S in the Inbox)" hint is gone from `work/panel.rs`)
93. As a user, I want to choose whether to share usage data, so that I control what leaves my computer. — **Missing** (the switch is shown off and disabled: "Usage reporting is disabled in this build.", `settings/you.rs` `privacy`)
94. As a user, I want to export my messages and files, so that I keep a copy of my work. — **Missing**
95. As someone reporting a bug, I want to open or save the app's logs from Diagnostics, so that support can see what happened. — **Partial** (Copy diagnostics copies version, OS and room status; "Logs aren't available in this build.", `settings/you.rs` `diagnostics`)

## Edge cases

96. As a user on bad Wi-Fi, I want the app to say it can't reach the room and offer Try again, so that I know it's the network and not me. — **Works** (`shell.rs` "Can't reach the room", "Connecting…", "Try again")
97. As a caller whose network blips, I want the call to reconnect on its own and say so, so that I don't have to rejoin. — **Works** (`calls/mod.rs` heartbeat retries and rejoins; "Reconnecting" in `calls/view.rs`)
98. As a writer on a slow network, I want to see "Sending…" and get a failed message back in the composer with the reason, so that nothing I wrote is lost. — **Works** (`chat/mod.rs` `SENDING_SAYS`, `send_next`)
99. As someone back from vacation, I want unread counts that cap at 99+ and a "New" line where I left off, so that a busy channel stays readable. — **Works** (`look.rs` `badge_count`; `chat/view.rs` "New", "Jump to the newest messages")
100. As someone on a small laptop with long channel and team names, I want names to truncate and the side panel to slide over the conversation, so that nothing overlaps. — **Works** (`.truncate()` across rows; `shell.rs` docks the side panel only when there's room)

## Gaps by priority

Totals: 64 Works, 22 Partial, 14 Missing.

### P1: daily annoyance or broken expectation for a Slack, Discord or Zoom user (3)

- 44: Unread count on Linux launchers (macOS and Windows have it).
- 70: Volume sliders (the mic meter and test are done).
- 75: Pick which screen or window to share.

### P2 (22)

4, 8, 9, 19, 20, 21, 22, 23, 25, 27, 36, 37, 38, 39, 57, 67, 76, 78, 84, 88, 92, 95

- 4: Camera row in the macOS permission step (needs a camera permission in Rune).
- 8: Do not disturb and quiet hours.
- 9: Display name and profile picture.
- 19, 20, 21: Leave a public channel, remove someone from a private one, archive a channel.
- 22: Rename a channel, set a topic.
- 23: Pins.
- 25: Group DMs.
- 27: Files in Pairs.
- 36: Link previews.
- 37: Mark unread.
- 38: Typing indicators for people.
- 39: Drafts that survive a restart.
- 57: Edit what a task waits for in its side panel (the room's `tasks.update` takes it).
- 67: Per-person volume.
- 76: Share sound on macOS.
- 78: Background blur (the camera preview is done).
- 84: One search for files, tasks and people.
- 88: Text size and zoom.
- 92: Shortcuts for next unread, mark read and search (the list in Settings is done).
- 95: Logs in Diagnostics.

### P3 (10)

11, 15, 46, 56, 59, 60, 87, 89, 93, 94

- 11: Delete account from the app.
- 15: Team page and team rename.
- 46: More email notification choices.
- 56: Limit an agent key to some channels.
- 59: Rename or archive a project.
- 60: Queue a task for a machine.
- 87: Light theme (dark only is a recorded design decision).
- 89: Other languages.
- 93: Usage data switch (disabled).
- 94: Export my data.
