import { useCallback, useEffect, useReducer, useRef } from "react";
import { useMutation } from "convex/react";
import { api, type Id } from "../../lib/api";
import { useRoomQuery, useSession } from "../../lib/session";

/** How long after someone's last keystroke they show as typing (channels.typing's TYPING_SHOWN_MS). */
export const TYPING_SHOWN_MS = 6000;
/** A row already this old by this computer's clock when it arrives is past typing (lib/typing.ts TYPING_FRESH_MS). */
export const TYPING_FRESH_MS = 8000;
/** The composer says you're typing at most this often while you write. */
const PING_MS = 3000;

type Typist = { name: string; kind: "person" | "agent" };

/** "Ana is typing", "Ana and Theo are typing", an agent "is writing"; four or more are "Several people". */
export function typingText(typists: Typist[]): string {
  if (typists.length === 0) return "";
  if (typists.length > 3) return "Several people are typing";
  const names = typists.map((t) => t.name);
  const list = names.length === 1 ? names[0]! : `${names.slice(0, -1).join(", ")} and ${names.at(-1)}`;
  if (typists.length === 1) return `${list} ${typists[0]!.kind === "agent" ? "is writing" : "is typing"}`;
  return `${list} are typing`;
}

/**
 * The composer's side: tells the room you're writing here (or in this thread), at most every few
 * seconds while the text changes, and that you stopped when the box empties. Posting ends it in the
 * room. A room without channels.typing is left alone.
 */
export function useTypingPing(channelId: Id<"channels">, replyTo: Id<"messages"> | undefined): (body: string) => void {
  const { teamId } = useSession();
  const ping = useMutation(api.channels.typing);
  const last = useRef(0);
  return useCallback(
    (body: string) => {
      const now = Date.now();
      const quiet = () => undefined;
      if (!body.trim()) {
        if (last.current === 0) return;
        last.current = 0;
        ping({ teamId, channelId, ...(replyTo ? { replyTo } : {}), stop: true }).catch(quiet);
        return;
      }
      if (now - last.current < PING_MS) return;
      last.current = now;
      ping({ teamId, channelId, ...(replyTo ? { replyTo } : {}) }).catch(quiet);
    },
    [ping, teamId, channelId, replyTo],
  );
}

/** `working`: an agent working on a message sent to it over A2A (ADR 0024), shown for as long as the row is there. */
type TypingRow = { member: Typist & { memberId: string }; at: number; replyTo?: string | undefined; working?: boolean | undefined };
type Seen = Map<string, { at: number; seenAt: number }>;

/**
 * Notes when each typist's latest keystroke reached this computer. A row whose keystroke is already
 * older than TYPING_FRESH_MS by this computer's clock is never activity, however late it arrives: a
 * draft abandoned days ago doesn't come back as typing when the channel opens.
 */
export function noteTyping(seen: Seen, rows: TypingRow[], now: number): void {
  for (const r of rows) {
    const known = seen.get(r.member.memberId);
    if (known && known.at === r.at) continue;
    seen.set(r.member.memberId, { at: r.at, seenAt: now - r.at > TYPING_FRESH_MS ? Number.NEGATIVE_INFINITY : now });
  }
}

/** Visible typists in this place, and the first time the list can change without another room update. */
function typingState(seen: Seen, rows: TypingRow[], replyTo: string | undefined, now: number) {
  const typists: Typist[] = [];
  let nextExpiry = Infinity;
  for (const row of rows) {
    if ((row.replyTo ?? undefined) !== replyTo) continue;
    if (!row.working) {
      const known = seen.get(row.member.memberId);
      if (!known || known.at !== row.at) continue;
      const expiry = known.seenAt + TYPING_SHOWN_MS;
      if (expiry <= now) continue;
      nextExpiry = Math.min(nextExpiry, expiry);
    }
    typists.push(row.member);
  }
  return { typists, nextExpiry };
}

export function typistsNow(seen: Seen, rows: TypingRow[], replyTo: string | undefined, now: number): Typist[] {
  return typingState(seen, rows, replyTo, now).typists;
}

/**
 * Who else is writing here: under the composer, in the channel (not in a thread) or in the thread
 * open in Replies. A typist shows for a few seconds after their last keystroke reached this
 * computer, timed by this computer's clock.
 */
export function TypingLine({ channelId, replyTo }: { channelId: Id<"channels">; replyTo?: Id<"messages"> | undefined }) {
  const rows = useRoomQuery(api.channels.whoIsTyping, { channelId });
  const seen = useRef<Seen>(new Map());
  const [, refresh] = useReducer((count: number) => count + 1, 0);
  const now = Date.now();
  if (rows) noteTyping(seen.current, rows, now);
  const { typists, nextExpiry } = typingState(seen.current, rows ?? [], replyTo, now);
  useEffect(() => {
    if (!Number.isFinite(nextExpiry)) return;
    let timer: ReturnType<typeof setTimeout>;
    function schedule() {
      const left = nextExpiry - Date.now();
      if (left <= 0) refresh();
      else timer = setTimeout(schedule, Math.min(left, TYPING_SHOWN_MS));
    }
    schedule();
    return () => clearTimeout(timer);
  }, [nextExpiry]);
  const text = typingText(typists);
  return (
    <div className="typing-line" aria-live="polite">
      {text ? <span className="truncate">{text}…</span> : null}
    </div>
  );
}
