import { invoke } from "@tauri-apps/api/core";

/** If animation frames never run (e.g. a throttled headless WebKitGTK), report anyway. */
export const READY_FALLBACK_MS = 2000;

/**
 * Tell the backend the first frame has painted. The backend only prints the
 * `ROOK_READY` line when `ROOK_BENCH=1`, which the memory benchmark waits for.
 * Reports exactly once: after two animation frames, or after the fallback timer.
 */
export function reportReady(
  start: number = performance.timeOrigin,
  call: typeof invoke = invoke,
  raf: (cb: () => void) => void = (cb) => requestAnimationFrame(() => cb()),
  timer: (cb: () => void, ms: number) => void = (cb, ms) => setTimeout(cb, ms),
): Promise<void> {
  return new Promise((resolve) => {
    let reported = false;
    const report = () => {
      if (reported) return;
      reported = true;
      const ms = Math.round(Date.now() - start);
      call("app_ready", { ms })
        .catch(() => undefined)
        .finally(resolve);
    };
    // Two frames: the first schedules paint, the second runs after it.
    raf(() => raf(report));
    timer(report, READY_FALLBACK_MS);
  });
}
