/**
 * The shared-browser frame (spec #7, ADR 0006). It runs at
 * `uplink-frame://browser/`, an origin apart from the app's, because
 * Hyperbeam's web SDK downloads its client code at runtime and runs it here.
 *
 * The app posts one `connect` message with the embed URL, a one-time ticket
 * and this viewer's volume, then a `volume` message whenever the viewer
 * changes it. The SDK hands the ticket to Hyperbeam, which checks it with our
 * auth webhook. Volume is local playback only: it changes what this viewer
 * hears, not the shared browser. The frame reports its state back; it never
 * sends anything the app gave it.
 */
import Hyperbeam, { type HyperbeamEmbed } from "@hyperbeam/web";
import { readAppMessage } from "./lib/browserFrameMessage";

type FrameState =
  | { type: "state"; state: "waiting" | "connecting" | "playing" | "reconnecting" | "failed" }
  | { type: "closing"; inMs: number | null; reason: string }
  | { type: "ended"; reason: string }
  | { type: "error"; message: string };

const parent = window.parent;
const tell = (message: FrameState | { type: "ready" }) =>
  parent.postMessage({ source: "uplink-browser-frame", ...message }, "*");

let connected = false;
let embed: HyperbeamEmbed | null = null;
let volume = 1;

addEventListener("message", (event) => {
  if (event.source !== parent) return;
  const message = readAppMessage(event.data);
  if (message === null) return;
  if (message === "bad-connect") {
    if (!connected) tell({ type: "error", message: "The room sent a browser link this frame won't open." });
    return;
  }
  if (message.type === "volume") {
    volume = message.volume;
    if (embed) embed.volume = volume;
    return;
  }
  if (connected) return;
  connected = true;
  volume = message.volume;
  void connect(message.embedUrl, message.ticket);
});

async function connect(embedUrl: string, ticket: string) {
  tell({ type: "state", state: "connecting" });
  try {
    embed = await Hyperbeam(document.getElementById("browser") as HTMLDivElement, embedUrl, {
      webhookUserdata: { ticket },
      timeout: 10_000,
      // Start at this viewer's level, so a muted viewer never hears the page before the next message.
      volume,
      onConnectionStateChange: (e) =>
        tell({ type: "state", state: e.state }),
      onCloseWarning: (e) =>
        tell({ type: "closing", inMs: e.deadline ? e.deadline.delay : null, reason: e.type }),
      onDisconnect: (e) => tell({ type: "ended", reason: e.type }),
    });
    // The viewer may have changed the level while the SDK was connecting.
    embed.volume = volume;
  } catch (error) {
    tell({ type: "error", message: error instanceof Error ? error.message : String(error) });
  }
}

tell({ type: "ready" });
tell({ type: "state", state: "waiting" });
