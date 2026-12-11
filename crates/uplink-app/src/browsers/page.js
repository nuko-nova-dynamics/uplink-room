/**
 * The shared browser's page (spec #7, ADR 0006), opened in the system browser by the desktop app,
 * which serves it on loopback (crates/uplink-app/src/browsers/page.rs). It hands Hyperbeam's SDK
 * the embed URL and one-time ticket the app got from `browsers.join`, and tells the app how the
 * connection is doing. It never sends the URL or the ticket anywhere but to Hyperbeam.
 */
import Hyperbeam from "./hyperbeam.js";

const line = document.getElementById("state");
let countdown = null;

function say(text) {
  line.textContent = text;
  line.hidden = !text;
}

function tell(event) {
  fetch(`./event/${event}`, { method: "POST", keepalive: true }).catch(() => {});
}

function stopCountdown() {
  clearInterval(countdown);
  countdown = null;
}

const STATE_TEXT = {
  connecting: "Connecting…",
  reconnecting: "Reconnecting…",
  failed: "Connection lost. Open it again from Uplink Room.",
};

const connect = await (await fetch("./connect")).json();
document.title = connect.title;
tell("state/connecting");
try {
  await Hyperbeam(document.getElementById("browser"), connect.embedUrl, {
    webhookUserdata: { ticket: connect.ticket },
    timeout: 10_000,
    onConnectionStateChange: ({ state }) => {
      tell(`state/${state}`);
      stopCountdown();
      say(STATE_TEXT[state] ?? "");
    },
    onCloseWarning: ({ deadline }) => {
      stopCountdown();
      if (!deadline) {
        tell("closing");
        say("");
        return;
      }
      const ends = Date.now() + deadline.delay;
      tell(`closing/${deadline.delay}`);
      const show = () => {
        const seconds = Math.max(1, Math.round((ends - Date.now()) / 1000));
        say(`Ends in ${seconds} seconds unless someone uses it.`);
      };
      show();
      countdown = setInterval(show, 1000);
    },
    onDisconnect: ({ type }) => {
      tell(`ended/${encodeURIComponent(type)}`);
      stopCountdown();
      say(type === "unauthorized" ? "Browser access denied." : "Browser disconnected.");
    },
  });
} catch {
  tell("error");
  say("Couldn't connect to the browser. Open it again from Uplink Room.");
}

addEventListener("pagehide", () => navigator.sendBeacon("./event/closed"));
