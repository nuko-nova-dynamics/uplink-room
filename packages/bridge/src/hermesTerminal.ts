/**
 * Hermes Agent in one of this bridge's terminals (ADR 0040). The terminal's `hermes` runs its session
 * on the profile's gateway and records it in a breadcrumb named after the terminal's tty; the bridge,
 * which owns that tty, reads it and attaches to the session as one more gateway client. The breadcrumb
 * first names a provisional id the gateway doesn't know, then the session once it exists (Hermes
 * v0.23.0, 2026-11-05), and a new one after `/new` or `/resume`, so the bridge keeps reading it.
 *
 * The session's events give the run's state. When the room says messages wait, the bridge claims them
 * at once and puts them in: with `session.steer` during a turn (`mid_task`), which Hermes hands the
 * agent after the next tool call without stopping one, or with `prompt.submit` (`next_turn`), which
 * on the gateway always queues: it starts a turn on an idle session and waits behind a running one,
 * never stopping it. A steer the turn ends without using becomes the session's next turn.
 */
import type { RunMessageHow } from "@uplink-room/protocol";
import { drainer, type Step } from "@uplink-room/protocol/drain";
import type { RunUpdate } from "./adapters/types.ts";
import { hermesEventUpdate } from "./adapters/hermes.ts";
import {
  HermesRefusal,
  breadcrumbFile,
  openHermesGateway,
  readBreadcrumb,
  type HermesConnection,
  type HermesEvent,
  type HermesEvents,
} from "./hermesGateway.ts";
import type { Handed } from "./runMessages.ts";

/** What a Hermes terminal needs from the bridge. */
export interface HermesHost {
  /** Claims the messages waiting for this terminal's run; nothing when none wait or the room can't answer. */
  claim(how: RunMessageHow): Promise<Handed | undefined>;
  /** Tells the room how a claim went. `unsure`: Hermes may have them. */
  settle(ack: string, status: "delivered" | "released" | "unsure", how?: RunMessageHow): void;
  waiting(): boolean;
  waitAgain(): void;
  report(update: RunUpdate): void;
  /** The run hears messages now: the bridge follows its session. */
  heard(): void;
}

// Gateway v0.23 live frames and resume mark the same per-session replay cursor.
type Frame = HermesEvent & { seq?: number; replay_epoch?: string };
type Cursor = { seq: number; epoch: string };
const MAX_RESUME_FRAMES = 128;

type Open = (home: string, events: HermesEvents) => Promise<HermesConnection>;

export interface HermesTerminalOptions {
  home: string;
  /** The terminal's tty, such as `/dev/ttys004`. */
  tty: string;
  host: HermesHost;
  open?: Open;
  /** How often the breadcrumb is read again; 1 second by default. */
  pollMs?: number;
  sleep?: (ms: number) => Promise<void>;
}

export class HermesTerminal {
  readonly breadcrumb: string;
  /** The session the bridge follows, once the gateway knew the breadcrumb's id. */
  session?: string;
  private home: string;
  private host: HermesHost;
  private open: Open;
  private connection?: Promise<HermesConnection>;
  private running = false;
  private lastReportedState?: RunUpdate["state"];
  private resuming?: { id: string; frames: Frame[]; lost: boolean };
  private cursor?: Cursor;
  private generation = 0;
  private closed = false;
  private reading?: Promise<void>;
  private timer?: ReturnType<typeof setInterval>;
  private pollMs: number;
  private delivery: { kick: () => void; stop: () => void };

  constructor(options: HermesTerminalOptions) {
    this.home = options.home;
    this.breadcrumb = breadcrumbFile(options.home, options.tty);
    this.host = options.host;
    this.open = options.open ?? openHermesGateway;
    this.pollMs = options.pollMs ?? 1000;
    this.delivery = drainer(
      () => this.step(),
      options.sleep ?? ((ms) => new Promise((resolve) => setTimeout(resolve, ms).unref())),
    );
  }

  start() {
    void this.poll();
    this.timer = setInterval(() => void this.poll(), this.pollMs);
    this.timer.unref?.();
  }

  /** Messages wait in the room: deliver them. */
  kick() {
    if (!this.closed) this.delivery.kick();
  }

  close() {
    this.closed = true;
    clearInterval(this.timer);
    this.delivery.stop();
    void this.connection?.then((connection) => connection.close()).catch(() => {});
    this.connection = undefined;
  }

  /**
   * Reads the breadcrumb, and follows the session it names when that's new or the connection closed.
   * One read at a time: a caller during a read waits for that one.
   */
  private poll(): Promise<void> {
    if (this.closed) return Promise.resolve();
    return (this.reading ??= (async () => {
      try {
        const id = await readBreadcrumb(this.breadcrumb);
        if (id !== this.session || !this.connection) {
          this.session = undefined;
          if (id) await this.attach(id);
        }
      } finally {
        this.reading = undefined;
      }
    })());
  }

  /** One connection, opened again after it closes. */
  private server(): Promise<HermesConnection> {
    if (this.closed) return Promise.reject(new Error("This terminal ended."));
    if (!this.connection) {
      const opening = Promise.resolve().then(() =>
        this.open(this.home, {
          onEvent: (event) => {
            if (this.connection === opening) this.event(event);
          },
          onClose: () => {
            if (this.connection === opening) {
              this.connection = undefined;
              this.session = undefined;
            }
          },
        }),
      );
      this.connection = opening;
      opening.catch(() => {
        if (this.connection === opening) {
          this.connection = undefined;
          this.session = undefined;
        }
      });
    }
    return this.connection;
  }

  /**
   * Follows a session: `session.resume` subscribes this connection to its events and says whether a
   * turn runs. An id the gateway doesn't know yet (the breadcrumb's provisional one), or no gateway
   * yet, is tried again at the next read.
   */
  private async attach(id: string) {
    const opening = this.server();
    const resuming = { id, frames: [] as Frame[], lost: false };
    this.resuming = resuming;
    let snapshot: any;
    try {
      const connection = await opening;
      if (this.closed || this.connection !== opening) return;
      snapshot = await connection.call("session.resume", { session_id: id, omit_messages: true });
    } catch {
      return;
    } finally {
      this.resuming = undefined;
    }
    if (this.closed || this.connection !== opening || resuming.lost) return;
    const epoch = typeof snapshot?.replay_epoch === "string" ? snapshot.replay_epoch : undefined;
    // A different explicit epoch during resume is the same loss of position as a live replay gap.
    if (
      epoch &&
      resuming.frames.some(
        (frame) => frame.replay_epoch !== undefined && frame.replay_epoch !== epoch,
      )
    )
      return;
    this.session = id;
    this.cursor =
      epoch && Number.isSafeInteger(snapshot?.last_sequence)
        ? { epoch, seq: snapshot.last_sequence }
        : undefined;
    this.running = snapshot?.running === true;
    if (typeof snapshot?.execution_generation === "number")
      this.generation = snapshot.execution_generation;
    const prompt = Array.isArray(snapshot?.prompts) ? snapshot.prompts[0] : undefined;
    let update: RunUpdate | undefined = prompt
      ? hermesEventUpdate(
          prompt.kind === "clarify" ? "clarify.request" : "approval.request",
          prompt,
        )
      : this.running
        ? { state: "working" }
        : undefined;

    // A gateway can push frames between taking the snapshot and replying. Only replay frames we
    // can prove belong after the snapshot, not history or ambiguous frames from an older gateway.
    const cursor = this.cursor;
    const ordered = resuming.frames.every(
      (frame) => !!cursor && frame.replay_epoch === cursor.epoch && Number.isSafeInteger(frame.seq),
    );
    if (ordered && cursor) {
      for (const frame of resuming.frames.sort((a, b) => a.seq! - b.seq!)) {
        if (frame.seq! <= cursor.seq) continue;
        cursor.seq = frame.seq!;
        update = this.applyFrame(frame) ?? update;
      }
    }
    if (update) this.report(update);
    else if (
      ordered &&
      !this.running &&
      snapshot?.running === false &&
      Array.isArray(snapshot.prompts) &&
      snapshot.prompts.length === 0 &&
      (this.lastReportedState === "waiting" || this.lastReportedState === "working")
    ) {
      // The turn or question ended while disconnected. An idle snapshot doesn't say how it ended.
      this.report({ state: "unknown" });
    }
    this.host.heard();
    this.delivery.kick();
  }

  private event(frame: Frame) {
    if (this.closed) return;
    if (this.resuming && frame.session_id === this.resuming.id) {
      if (frame.type === "session.replay_gap") this.resuming.lost = true;
      else if (
        frame.type === "session.info" ||
        hermesEventUpdate(frame.type, frame.payload ?? {})
      ) {
        if (this.resuming.frames.length >= MAX_RESUME_FRAMES) this.resuming.lost = true;
        else this.resuming.frames.push(frame);
      }
      return;
    }
    if (!this.session || frame.session_id !== this.session) return;
    const cursor = this.cursor;
    // A gap or epoch rollover invalidates the current subscription's position.
    if (
      frame.type === "session.replay_gap" ||
      (cursor && frame.replay_epoch !== undefined && frame.replay_epoch !== cursor.epoch)
    ) {
      this.session = undefined;
      return void this.poll();
    }
    if (cursor && frame.replay_epoch === cursor.epoch && Number.isSafeInteger(frame.seq)) {
      if (frame.seq! <= cursor.seq) return;
      cursor.seq = frame.seq!;
    }
    const update = this.applyFrame(frame);
    if (update) this.report(update);
  }

  private applyFrame(frame: Frame): RunUpdate | undefined {
    if (typeof frame.execution_generation === "number")
      this.generation = frame.execution_generation;
    const payload = frame.payload ?? {};
    if (frame.type === "message.start") this.running = true;
    if (frame.type === "message.complete") this.running = false;
    if (frame.type === "session.info" && typeof payload.running === "boolean")
      this.running = payload.running;
    return hermesEventUpdate(frame.type, payload);
  }

  private report(update: RunUpdate) {
    this.lastReportedState = update.state;
    this.host.report(update);
  }

  private follows(opening: Promise<HermesConnection>, session: string): boolean {
    return !this.closed && this.connection === opening && this.session === session;
  }

  /**
   * One delivery: a claim, put into the session. "retry" when Hermes couldn't be reached or didn't take
   * it; the room hears "unsure" only when a call went out and its answer never came.
   */
  private async step(): Promise<Step> {
    if (this.closed || !this.host.waiting()) return "done";
    // The session the breadcrumb names now, so a message never goes to the one `/new` left.
    await this.poll();
    const session = this.session;
    // No session yet: following one delivers what waits.
    if (!session) return "done";
    const opening = this.server();
    const connection = await opening;
    const running = this.running;
    const generation = this.generation;
    const handed = await this.host.claim(running ? "mid_task" : "next_turn");
    if (!handed) return this.host.waiting() ? "retry" : "done";
    await this.poll();
    if (!this.follows(opening, session)) {
      this.host.settle(handed.ack, "released");
      return this.closed ? "done" : "more";
    }
    const put = await this.put(connection, opening, session, running, generation, handed);
    if (put.status !== "delivered") {
      this.host.settle(handed.ack, put.status);
      if (this.closed) return "done";
      this.host.waitAgain();
      return "retry";
    }
    this.host.settle(handed.ack, "delivered", put.how);
    return this.host.waiting() ? "more" : "done";
  }

  private async put(
    connection: HermesConnection,
    opening: Promise<HermesConnection>,
    session: string,
    running: boolean,
    generation: number,
    handed: Handed,
  ): Promise<{ status: "delivered" | "released" | "unsure"; how?: RunMessageHow }> {
    // A steer takes text only: a delivery with images waits for the next turn, where they go in with
    // `image.attach` (Hermes tui_gateway methods_prompt.py), each by the path it was saved at (ADR 0043).
    if (running && !handed.images?.length) {
      try {
        const steered = await connection.call("session.steer", {
          session_id: session,
          execution_generation: generation,
          text: handed.text,
        });
        if (steered?.status === "queued") return { status: "delivered", how: "mid_task" };
        // Rejected: the turn can't take it now, so it starts the next one.
      } catch (error) {
        // Refused (the turn ended meanwhile): it starts the next one. No answer: it may be in.
        if (!(error instanceof HermesRefusal)) return { status: "unsure" };
      }
      // A refused steer admitted no text. Don't start a turn on a terminal that moved on.
      await this.poll();
      if (!this.follows(opening, session)) return { status: "released" };
    }
    // An image Hermes doesn't take stays a path in the text, which still names where it was saved.
    for (const path of handed.images ?? []) {
      await connection.call("image.attach", { session_id: session, path }).catch(() => undefined);
      await this.poll();
      if (!this.follows(opening, session)) return { status: "released" };
    }
    // The claim's id is the submission's: a submit repeated after a lost answer is the same admission.
    const submit = (to: HermesConnection) =>
      to.call("prompt.submit", {
        session_id: session,
        text: handed.text,
        submission_id: handed.ack,
      });
    try {
      await submit(connection);
      return { status: "delivered", how: "next_turn" };
    } catch (error) {
      if (error instanceof HermesRefusal) return { status: "released" };
    }
    // The answer was lost. Only retry the same admission after the breadcrumb still names
    // that session and the bridge has (re)attached. A changed target can't disprove admission.
    try {
      await this.poll();
      const current = this.connection;
      if (!current || !this.follows(current, session)) return { status: "unsure" };
      const again = await current;
      if (!this.follows(current, session)) return { status: "unsure" };
      await submit(again);
      return { status: "delivered", how: "next_turn" };
    } catch {
      return { status: "unsure" };
    }
  }
}
