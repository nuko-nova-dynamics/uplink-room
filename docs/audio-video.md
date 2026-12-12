# Audio & video

Settings, Audio & video (under You, after Sounds) holds the microphone, speaker and camera calls
use, how a call cleans up your voice, push to talk and the mute shortcut. The gear in the call bar opens it during
a call. Everything is kept on this computer under the `audioVideo` key of the app's preferences,
and a call you're in follows a change at once.

## Microphone

- **Microphone**: System default, or one of the microphones on this computer. The list comes
  from Rune's audio input and is read again every 3 seconds while the page is open, so a device
  plugged in or out shows. A microphone picked that isn't plugged in stays listed as "Not
  connected"; calls use the system default until it's back.
- **Test mic**: opens the microphone picked and moves a level bar while you speak. Nothing is
  recorded or sent. The test stops when you leave the page.
- **Automatic input level**, **Noise suppression** and **Echo cancellation**: WebRTC's own
  processing, on by default. Noise suppression is the same switch as the call bar's waveform
  button; calls at Music quality start without it.

A call finds the microphone picked by its name among the devices WebRTC lists (the two list them
separately), first the same name, then one that holds it. With nothing picked, the call leaves
the system default alone.

## Speaker

- **Speaker**: System default, or one of the outputs WebRTC lists. Only builds with the
  `livekit` feature have call sound, so only they list speakers.
- **Play test sound**: plays the call-join chime through the system's default output at the
  Sounds volume. Sounds always play on the default output (docs/sounds.md), so this tests that
  output, not necessarily the speaker picked.

There is no volume slider for the microphone or the call: the call's audio has no volume
control. Use the system's volume, and Automatic input level for how loud you sound.

## Camera

- **Camera**: First camera, or one of the cameras on this computer, kept by id and name.
  Camera ids are positions that move as cameras come and go, so a camera is found by name when
  its id points elsewhere. The camera picker in a call saves its choice here too.
- **Preview**: shows the camera picked on the page, to you only, and stops when you leave the
  page. In a call with your camera on, the page shows what the call sends instead, since a
  camera can serve one capture at a time. Builds without the `livekit` feature have no call
  video, so they list no cameras.

## Push to talk

With push to talk on, your microphone stays closed during a call until you hold the shortcut,
whichever app is in front. The room still shows you as unmuted; only the microphone follows the
key. The shortcut is one of four presets (Ctrl+Shift+Space, Ctrl+Alt+Space, Alt+Shift+Space,
Ctrl+Alt+M; on a Mac, Ctrl stands for Control) and is taken from other apps only while you're in
a call. If the desktop refuses it (another app has it, or the desktop has no global shortcuts,
as on some Wayland desktops), the microphone works as without push to talk and the call and the
page say why.

## Mute shortcut

The mute shortcut, off until you turn it on, mutes or unmutes you in a call, whichever app is in
front, as the call bar's microphone button does. It's one of three presets (Ctrl+Shift+M,
Alt+Shift+M, Ctrl+Alt+U), none of them a push to talk preset, so both can be on. Like push to
talk it's taken from other apps only while you're in a call, and if the desktop refuses it the
page says why and you mute with the button.

Settings, Keyboard shortcuts (under App) lists both once they're on, with the app's other
shortcuts.

## Devices that come and go

During a call, the devices are checked every 3 seconds. When the microphone or speaker picked is
unplugged, the call moves to the system default and says so under the voice rooms, and moves back
once it's plugged in again. Picking a device in Settings during a call switches at once. Going
back to the default mid-call picks the device WebRTC lists as "Default", else its first, which is
best-effort on systems that list no default.
