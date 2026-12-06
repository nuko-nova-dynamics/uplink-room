import { useEffect, useRef, useState } from "react";

/** The current time, ticking every `every` ms while a live timer is displayed. */
export function useNow(every = 1000, active = true): number {
  const [now, setNow] = useState(() => Date.now());
  const paused = useRef(false);
  useEffect(() => {
    if (!active) {
      paused.current = true;
      return;
    }
    if (paused.current) {
      paused.current = false;
      setNow(Date.now());
    }
    const id = setInterval(() => setNow(Date.now()), every);
    return () => clearInterval(id);
  }, [every, active]);
  return now;
}

/** One clock per view, running only while a row or card uses it. Each subscriber selects its display. */
export function createRunCardClock() {
  let now = Date.now();
  let timer: ReturnType<typeof setInterval> | undefined;
  const listeners = new Set<() => void>();
  return {
    read: () => now,
    subscribe(listener: () => void) {
      listeners.add(listener);
      if (timer === undefined) {
        now = Date.now();
        timer = setInterval(() => {
          now = Date.now();
          for (const changed of listeners) changed();
        }, 1000);
      }
      return () => {
        listeners.delete(listener);
        if (listeners.size === 0) {
          clearInterval(timer);
          timer = undefined;
        }
      };
    },
  };
}
export type RunCardClock = ReturnType<typeof createRunCardClock>;
