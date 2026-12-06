# Shared browser egress through a team network

Research for the question "can we add a Tailscale functionality?" after YouTube showed "Something went wrong. Refresh or try again later" on a video in a shared browser (2026-12-05). The idea: send the shared browser's traffic out through one of the team's own machines, so sites see a home (residential) IP instead of a cloud datacenter IP. Sources were read on 2026-12-05. Nothing was built, and no session, proxy, node or account was created.

## Recommendation

1. **Confirm the cause before building anything.** The datacenter-IP explanation is plausible but unproven for this case (see [Premise](#premise-is-it-datacenter-ip-blocking)). Run the test in that section. It costs a few Hyperbeam minutes.
2. **If signing in fixes playback, ship nothing.** Use saved logins (ADR 0011) with a dedicated Google account that belongs to the team, not anyone's personal account. This is the cheapest fix and needs no code.
3. **If a residential IP is still needed, it is buildable.** Hyperbeam's FAQ documents an `http_proxy` session option (a PAC script plus a username and password). Tailscale fits only as the way Hyperbeam reaches the proxy: **Tailscale Funnel** (Tailscale's feature that publishes one port of a tailnet machine to the internet) in front of a password-protected forward proxy on a team machine. An exit node can't work, because Hyperbeam's browser isn't on the tailnet.
4. **Limit the blast radius in the first version.** The PAC script sends only YouTube and Google video hosts through the proxy, and everything else goes direct from Hyperbeam. The proxy itself refuses every other host, so a leaked password can't turn it into an open proxy. The password lives in the Convex environment, and an admin turns the route on per team.

A team machine's home IP would carry YouTube traffic for everyone in a shared browser. Its owner should agree to that first.

## 1. What Hyperbeam's session API takes

**Proxy: yes, but only the FAQ documents it.** The REST reference for `POST https://engine.hyperbeam.com/v0/vm` ([Starting a Chromium Session](https://docs.hyperbeam.com/rest-api/dispatch/start-chromium-session)) lists no proxy field. Hyperbeam's [FAQ, "Proxies"](https://docs.hyperbeam.com/home/faq#proxies) gives the body:

```json
{
  "http_proxy": {
    "pac": "function FindProxyForURL(url, host) {return 'PROXY <pac_ip>'}",
    "username": "<username>",
    "password": "<password>"
  }
}
```

The same FAQ section (in the [hyperbeam/docs repo](https://github.com/hyperbeam/docs/blob/master/docs/home/faq.mdx), commit `f11ed4b`, 2026-10-14) says:

- "Only HTTP traffic is sent through the proxy server. WebRTC traffic is excluded. Hence, there is no functional difference between the use of SOCKS, HTTP or HTTPS protocol on the proxy server."
- "Authentication is not supported for SOCKS protocol. This is due to it not being implemented by Chrome."
- It recommends HTTPS "to authenticate and secure communication between Hyperbeam and the proxy server", linking Chromium's [HTTPS proxy scheme](https://chromium.googlesource.com/chromium/src/+/HEAD/net/docs/proxy.md#HTTPS-proxy-scheme). With that scheme the browser opens TLS to the proxy itself, so the password never crosses the internet in clear text.
- On allowlisting: "Hyperbeam uses a variety of server providers which makes it difficult to whitelist Hyperbeam servers based on IP. You can use username/password authentication to ensure traffic originates from Hyperbeam." So a proxy can't admit only Hyperbeam by IP; the password is the only gate.

**The third-party claim "HTTPS proxies only" is wrong.** The blog ([send.win](https://blog.send.win/how-to-configure-a-hyperbeam-proxy-for-virtual-computers/)) overstates the FAQ. Because the option is a PAC script, any proxy type Chrome's PAC supports works (`PROXY`, `HTTPS`, `SOCKS5`). What holds: SOCKS can't take a password, and Hyperbeam recommends HTTPS.

**Caveat.** Two of the fields the repo already sends, `default_roles` and `auth`, are documented in Hyperbeam's guides rather than the start-session reference, and they work. That suggests `http_proxy` works too. Profiles were also gated per account (`err_api_restricted` until Hyperbeam turned them on, ADR 0011), and `http_proxy` may be gated the same way. Until one live start with `http_proxy` succeeds, treat it as unconfirmed.

**Other egress controls, from the same reference.** None of them changes the IP's type:

| Field | What it does |
| --- | --- |
| `region` | `NA`, `EU` or `AS`. Moves the VM to another datacenter. The repo always sends `"NA"`. |
| `locale` | `language` (Accept-Language) and `country`. Doesn't change the IP. |
| `user_agent` | Only `"chrome_android"` is supported. |
| `profile` | Saved logins (ADR 0011). |

There is no residential, custom-network or VPN option.

## 2. Reaching a team machine with Tailscale

Hyperbeam's servers connect to the proxy, so the proxy must be reachable from the public internet. That rules out anything that is reachable only inside the tailnet.

### a. Tailscale Funnel in front of an authenticated forward proxy (the workable option)

How it works, from [Tailscale Funnel](https://tailscale.com/kb/1223/funnel) and the [`tailscale funnel` command](https://tailscale.com/docs/reference/tailscale-cli/funnel):

- Funnel publishes a port at `<machine>.<tailnet>.ts.net`. Public DNS resolves to a Tailscale relay, not the machine: "It ensures that your device's IP address is never exposed to the internet." The relay can't read the traffic, and `tailscaled` on the machine terminates TLS with a valid certificate.
- Limits: ports `443`, `8443` or `10000` only; TLS only; "Traffic sent over a Funnel is subject to non-configurable bandwidth limits"; it needs MagicDNS, HTTPS certificates and a `funnel` node attribute in the tailnet policy; on macOS it needs one of Tailscale's open source app variants. It is in beta and available on every plan.
- `--tls-terminated-tcp=<port>` forwards the decrypted TCP stream to a local port. That suits a forward proxy. The default `--https` mode is an HTTP reverse proxy, which wouldn't pass the `CONNECT` requests a forward proxy needs.

Setup sketch (a hypothesis, not tested): run a forward proxy that listens only on `127.0.0.1:3128`, requires Basic auth and allows `CONNECT` only to a host allowlist. Then run `tailscale funnel --bg --tls-terminated-tcp=443 tcp://127.0.0.1:3128`. Hyperbeam's PAC returns `HTTPS <machine>.<tailnet>.ts.net:443` for allowlisted hosts and `DIRECT` for the rest. To verify: a live Hyperbeam session with that PAC plays a YouTube video, and an IP-lookup page loaded through the proxy shows the home ISP.

Risks:

- **The owner's home IP is on every request it carries.** YouTube, Google and anything else routed through it see that IP. Abuse reports and rate limits come back to that household. The PAC allowlist and the proxy's own allowlist keep it to YouTube.
- **Open-proxy abuse.** Funnel puts the port on the internet. With no password and no host allowlist, anyone who finds it gets a free residential proxy. With both, a stolen password reaches YouTube only. The `ts.net` name appears in certificate transparency logs, so assume people will find it.
- **Credentials.** Hyperbeam holds the password (it is in the session body), and so does the Convex environment. Rotate it by changing both. A static password is enough for a first version; per-session passwords need the proxy to ask the Room API, which is more moving parts.
- **Bandwidth.** The video downloads to the team machine and uploads again to Hyperbeam. YouTube recommends 5 Mbps sustained for 1080p ([YouTube Help, system requirements](https://support.google.com/youtube/answer/78358)), about 2.25 GB an hour in each direction. Home upload speed and Funnel's undisclosed limit cap the quality. Viewers still get the stream from Hyperbeam over WebRTC, so the team machine carries one copy however many people watch.
- **Availability.** If the machine sleeps or goes offline, YouTube fails. The PAC can return `HTTPS …:443; DIRECT` to fall back to a direct (possibly blocked) connection.
- **Terms.** YouTube's [Terms of Service](https://www.youtube.com/t/terms) forbid circumventing "features that … limit the use of the Service" and access "using any automated means". A person watching through a team member's home connection isn't automated, but routing around an IP-based restriction could be read as circumvention. Many home ISPs restrict running servers or reselling the connection; this wasn't checked for any particular ISP.

Cost: $0 in fees (Funnel is on every plan, and the proxy is free software). The cost is the home connection's bandwidth and an always-on machine.

### b. An exit node (doesn't work)

An [exit node](https://tailscale.com/kb/1103/exit-nodes) routes internet traffic for *devices in the tailnet*. Hyperbeam's VM isn't one, and Hyperbeam offers no way to install Tailscale in it. Ruled out.

### c. A proxy on a team machine that admits only Hyperbeam with per-session credentials

The machine still has to be reachable from the internet, through Funnel or a port forward on the home router. A port forward exposes the home IP directly; Funnel doesn't. Per-session credentials are better than a static password: the backend mints a random password for each browser and revokes it when the browser ends, so a password leaked from one session dies with it. The proxy then has to check passwords against the Room API, or against a list the bridge keeps current. This is option (a) with stronger credentials, not a separate route. It costs one more endpoint and a sync job. Leave it for a second version.

## 3. Alternatives without Tailscale

- **Sign in with saved logins (no code).** If YouTube accepts a signed-in session from Hyperbeam's IPs, a saved login fixes it. Risks: anyone who drives that browser acts as the Google account (ADR 0011 already warns about this), and Google may challenge or lock an account that keeps signing in from datacenter IPs. Use a dedicated team account with no payment methods.
- **Another Hyperbeam region.** `region: "EU"` or `"AS"` is still a datacenter, so it's unlikely to help, but it's a one-line experiment.
- **A residential proxy provider.** Same `http_proxy` wiring and no home machine. Listed prices: Decodo $4/GB pay as you go, down to $2/GB at volume ([pricing](https://decodo.com/proxies/residential-proxies/pricing)); Oxylabs $2–5/GB ([pricing](https://oxylabs.io/pricing/residential-proxy-pool)). At about 2.25 GB per 1080p hour, that's roughly $4.50–9 per hour of video, so the PAC allowlist matters here too. Rotating IPs can themselves be flagged; ask for a sticky session.
- **Run the shared browser on a team machine.** Spaces (ADR 0009, `research/cua-spaces.md`) already share a desktop from a team machine through its bridge, and its traffic leaves through that machine's own connection. The limit: "A teammate sees a Space only when their computer can reach its machine: on the same network or over Tailscale." Tailscale is already the transport there. Video smoothness and audio in a Space haven't been measured for YouTube. The provider trial plan (`docs/shared-browser-provider-trial.md`) compares a self-hosted Neko browser with Hyperbeam and would answer the same question for a self-hosted browser.

## 4. Wiring it into the repo

What exists:

- `packages/backend/convex/lib/browserProvider.ts` builds the Hyperbeam body. `start()` sends `tag`, `region: "NA"`, `profile`, `default_roles`, `auth` and `timeout` for the visible session. The profile seed, erase and `endTagged` sessions load no pages and need no proxy.
- `packages/backend/convex/browsers.ts` calls `provider.start({...})` in provisioning (around line 457) with the team's timeouts from `settingsFor()`.
- Team settings live in the `browserSettings` table (`packages/backend/convex/schema.ts`): `mostOpenAccess`, `maxLive`, `idleMinutes`, `longestMinutes`, set by admins through `browsers.setSettings`.
- Tests that use `hyperbeamProvider` with a fake `fetch`: `packages/backend/tests/browsers.test.ts` and `savedLogins.test.ts`.

A minimal, safe first version:

1. **Prove the field live.** Run a one-off start with `http_proxy` against the dev key. If Hyperbeam refuses it as restricted, ask Hyperbeam to enable it, as with profiles.
2. **Provider.** Add `egress?: { pac: string; username: string; password: string }` to `StartOptions`, and send it as `http_proxy` in `start()`'s visible session only. Keep the password inside the backend the way the profile id is kept.
3. **Configuration.** Use Convex environment variables, with no table: `SHARED_BROWSER_PROXY_HOST` (the `ts.net` name and port), `SHARED_BROWSER_PROXY_USERNAME`, `SHARED_BROWSER_PROXY_PASSWORD`. The backend builds the PAC from a fixed list in code (`youtube.com`, `googlevideo.com`, `ytimg.com`, `youtube-nocookie.com`, and the Google sign-in hosts if sign-in must share the IP). Without the variables, nothing changes.
4. **Per-team switch.** Add an optional `videoThroughTeamProxy: boolean` to `browserSettings`, default off, set through `browsers.setSettings` (admin only, audited like the other limits). It applies to browsers started afterwards. The secret never goes into the table, so settings queries can't leak it.
5. **UI and docs.** Show a line on the browser ("YouTube goes through <team proxy>") so people know whose IP is in use. Record the decision in an ADR once it is made.
6. **Tests.** One test that the body has `http_proxy` only when configured and switched on. One that seed, erase and `endTagged` bodies never have it.
7. **Proxy host (outside the repo).** A forward proxy bound to `127.0.0.1`, Basic auth, `CONNECT` limited to the same host list, and Funnel with `--tls-terminated-tcp=443`. The machine's owner runs it; the repo shouldn't hold its address or password.

## Premise: is it datacenter IP blocking?

**Plausible, not confirmed.** No Google or YouTube statement about datacenter IPs was found. The evidence:

- A yt-dlp maintainer, answering a "Sign in to confirm you're not a bot" report on 2025-02-25: "Youtube blocked anonymous access from many datacenter IPs" ([yt-dlp#12475](https://github.com/yt-dlp/yt-dlp/issues/12475)). That error is a different one from tonight's, and yt-dlp isn't a browser.
- A secondhand summary suggests the bgutil PO-token plugin's README says a token "does not bypass IP-based login restrictions", common on datacenter IPs ([SparkProxy summary](https://www.sparkproxy.io/blog/youtube-sign-in-to-confirm-not-a-bot-proxy)); the README itself wasn't read.
- "Something went wrong. Refresh or try again later" is YouTube's generic player error. Fix lists name VPNs and proxies among causes alongside extensions, cache and outages ([videoregioncheck.com](https://videoregioncheck.com/blog/fix-youtube-something-went-wrong/)), which fits the IP theory without proving it.

The test (not run, because it starts billed Hyperbeam sessions):

1. In a temporary shared browser, open an IP-lookup page and note the ASN (the network that owns the IP). Expect a hosting provider.
2. Open the same video signed out. Then open it in a browser with saved logins signed in to a team Google account.
3. Open the same video from a home connection signed out.

If only the home connection plays it, the IP is the cause. If the signed-in Hyperbeam session also plays it, use saved logins and stop there. If none plays it, look at the video itself (age or region limits, embedding) before touching the network.

## Comparison

| Option | Fixes a datacenter-IP block? | Exposes a home IP | Abuse risk | Cost | Setup |
| --- | --- | --- | --- | --- | --- |
| Saved login (team Google account) | Only if YouTube accepts signed-in datacenter traffic | No | Account may be challenged | $0 | None (exists) |
| Other Hyperbeam `region` | Unlikely | No | None | $0 | One field |
| Funnel + authenticated forward proxy | Yes, if `http_proxy` works | Yes, for allowlisted hosts only | Low with password and host allowlist | $0 fees; home bandwidth, about 2.25 GB/h each way at 1080p | Proxy, Funnel, env vars, small backend change |
| Exit node | No (Hyperbeam isn't on the tailnet) | n/a | n/a | n/a | Not possible |
| Proxy with per-session credentials | Yes | Yes (port forward) or no (Funnel) | Lowest | As Funnel, plus engineering | Proxy that checks the Room API |
| Residential proxy provider | Usually | No | Provider's | $2–5/GB at these two providers, roughly $4.50–9 per 1080p hour at $2–4/GB | Account, env vars, same backend change |
| Space on a team machine | Yes | Yes, all of that desktop's traffic | Same as using that machine | $0 | Exists; viewers need the same network or Tailscale; video and audio unmeasured |
