# Notifications

What the desktop app tells you outside its window: system banners, the unread count on its
icon, and how much each channel tells you about. The code is in `crates/uplink-app/src/notify/`;
sounds are separate (`docs/sounds.md`).

## Banners

A banner comes for each message the room addresses to you (`messages.addressed`): a direct
message, a mention of you or @everyone, a reply to your message, or any message in a channel set
to all messages. The app watches this list for every team you're in, so a direct message in
another team shows too, and the list's `seq` decides what is new. The first answer after
connecting is what was already waiting and shows nothing. The list holds only the newest few:
when none of it was seen before, more may have come than it holds, so the app asks for the rest
with `after`, a page at a time, before it moves on, and none is left out of the count.

Banners are posted with `rune-notify`: `UNUserNotificationCenter` on macOS, toast notifications
on Windows, and `org.freedesktop.Notifications` (or the notification portal in Flatpak) on Linux.
They're silent: the app's own chimes play instead, under the Sounds settings.

A banner shows who wrote and where ("Maria", or "Maria in #design") over the message's text, cut
at 180 characters. With **Show message text in banners** off, it says what the message is in its
place ("Mentioned you", "Sent you a message"). Messages that come within three seconds of a banner
join it: it's replaced by one that counts them ("3 new messages") rather than stacking. The app
keeps only the count and the banner's id for it, however long a burst runs.

Clicking a banner brings the window forward (with the server's activation token on Wayland) and
opens its conversation, switching team if it's in another one. A click reaches the app while it
runs; a banner left in the notification center after the app quit doesn't start it.

### When no banner shows

- **Desktop banners** is off in Settings, Notifications.
- The app's window has the focus: you see the message arrive.
- Sounds are paused, or the system's Focus or Do Not Disturb is on and the sounds follow it
  (`sounds::Prefs::hushed`). Settings, Notifications says so while it's the reason.
- The conversation's level doesn't let it through (below), including a level changed after the
  room wrote the alert.
- The system doesn't allow it: notifications for Uplink Room are turned off, macOS runs the app
  outside its bundle (a development build), or Linux has no notification server. Settings,
  Notifications says which.

### Identity

Before the window opens the app registers who banners come from (`notify::register`). On Windows
that gives the process its AppUserModelID (`com.nukonovadynamics.uplinkroom`, or `.test` after it
for test builds) and registers the
name and the installer's `icon.ico` for it under `HKEY_CURRENT_USER`; the Start menu shortcut the
installer makes doesn't carry that id yet. On Linux banners name the desktop entry
`uplink-room.desktop`, where the server finds the icon. macOS reads both from the bundle and asks
for permission at the first banner.

## The unread count on the icon

The Dock icon on macOS and the taskbar button on Windows show a count
(`WindowHandle::set_taskbar`): unread direct messages and Pairs, every unread message in a channel
set to all messages, and unread mentions in a channel set to mentions only. A muted conversation
adds nothing. It counts the team the window shows, the same numbers as its sidebar.

Rune has no launcher count for Linux (Unity's `LauncherEntry`), so nothing shows there.

## Each channel's level

A channel's header (a private channel's too) has a button with its level: **All messages**,
**Mentions only** or **Nothing**. Picking one changes it at once and tells the room
(`channels.setNotify`), which keeps it per person; if the room refuses, the old level comes back
with why. The room's defaults are mentions only for channels and all messages for direct messages.

A channel set to nothing is drawn fainter in the sidebar with a **Muted** mark, shows no unread
count, and makes no banner or sound. Mentions only lets through mentions of you, @everyone and
replies to you. Banners, sounds and the icon's count all follow the level.

## Settings

Settings, Notifications has **Desktop banners** (on by default) and **Show message text in
banners** (on by default), kept on this computer under the `notifications` key of the app's
preferences, beside a line on the sounds and the email switch.

## Not yet

- A banner for someone asking you to join a call: it rings (`docs/sounds.md`) but shows no banner.
- A count on Linux launchers.
- The icon's count for teams other than the one shown.
