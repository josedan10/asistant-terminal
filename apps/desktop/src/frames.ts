/** Frame-time recorder for the load benchmark (R11). Pure: the clock and scheduler are injected. */

export interface FrameStats {
  frames: number;
  p50Ms: number;
  p95Ms: number;
}

/** Nearest-rank percentile of an ascending list; 0 when empty. */
export function percentile(sorted: readonly number[], p: number): number {
  if (sorted.length === 0) return 0;
  const rank = Math.ceil((p / 100) * sorted.length);
  return sorted[Math.min(sorted.length - 1, Math.max(0, rank - 1))] ?? 0;
}

export function summarize(deltas: readonly number[]): FrameStats {
  const sorted = [...deltas].sort((a, b) => a - b);
  const round = (n: number) => Math.round(n * 10) / 10;
  return {
    frames: sorted.length,
    p50Ms: round(percentile(sorted, 50)),
    p95Ms: round(percentile(sorted, 95)),
  };
}

export interface Recorder {
  stop(): void;
}

/**
 * Record the time between animation frames and report cumulative stats every `everyMs`
 * (the benchmark keeps the last line). The first frame only sets the baseline.
 */
export function recordFrames(
  report: (s: FrameStats) => void,
  everyMs = 5000,
  raf: (cb: (t: number) => void) => number = (cb) => requestAnimationFrame(cb),
  cancel: (id: number) => void = (id) => cancelAnimationFrame(id),
): Recorder {
  const deltas: number[] = [];
  let last: number | null = null;
  let since = 0;
  let id = 0;
  let stopped = false;
  const tick = (t: number) => {
    if (stopped) return;
    if (last !== null) {
      const d = t - last;
      deltas.push(d);
      since += d;
      if (since >= everyMs) {
        since = 0;
        report(summarize(deltas));
      }
    }
    last = t;
    id = raf(tick);
  };
  id = raf(tick);
  return {
    stop() {
      stopped = true;
      cancel(id);
    },
  };
}
