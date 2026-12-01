import { useSyncExternalStore } from "react";

/**
 * One shared one-second clock for every elapsed time and countdown on screen. It ticks only
 * while something listens.
 */
class Clock {
  private now = Date.now();
  private timer: ReturnType<typeof setInterval> | null = null;
  private listeners = new Set<() => void>();

  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    if (!this.timer) {
      this.now = Date.now();
      this.timer = setInterval(() => {
        this.now = Date.now();
        for (const l of this.listeners) l();
      }, 1000);
    }
    return () => {
      this.listeners.delete(listener);
      if (this.listeners.size === 0 && this.timer) {
        clearInterval(this.timer);
        this.timer = null;
      }
    };
  };

  getSnapshot = () => this.now;
}

export const clock = new Clock();

/** The current time in ms, updated once a second. */
export function useNow(): number {
  return useSyncExternalStore(clock.subscribe, clock.getSnapshot);
}
