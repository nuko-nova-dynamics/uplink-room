# Shared browser provider trial (#35)

The current provider remains Hyperbeam. A replacement is a measured pilot,
not a switch. `BrowserProvider` abstracts the backend operations, but the
desktop frame and transport, allowed origins, and provider auth/timeout
callbacks are still Hyperbeam-specific. A backend adapter alone is not an
integration.

## Trial setup

- Compare a disposable Neko session with a disposable Hyperbeam session on
  the same scripted, non-sensitive pages. Use one driver and one viewer on
  different networks. Do not bring saved logins, real browsing history,
  production sessions, or public anonymous access into the trial.
- Record provider and client versions, host resources, transport/network
  conditions, and sample counts. Repeat cold starts and interaction samples
  on both sides; report medians and upper percentiles rather than one run.
- Measure time to first usable frame, input-to-frame latency at the driver
  and viewer, and peak/steady CPU and RAM. Run keyboard layouts, audio,
  clipboard, popups, tabs, downloads, reconnect, and control handoff.
- Verify that a current viewer can watch but not drive, that removed access
  disconnects the affected connection and bars reconnect, and that ending
  a disposable session leaves no accessible profile or stale session. These
  must pass independently of latency.

## Decision gate

Do not change the default unless the trial demonstrates the permission
and session lifecycle, the measured experience is acceptable against the
same Hyperbeam baseline, and the owner agrees to the media/network operating
cost. Keep a provider rollout and rollback boundary; do not copy profiles
between systems by default. The December 4 cloud code pass did not have a
container/display host or a second approved client/network and made no live
provider measurements or changes.
