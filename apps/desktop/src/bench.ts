import { invoke } from "@tauri-apps/api/core";
import { type FrameStats, recordFrames } from "./frames.ts";

/**
 * The load benchmark (R11) sets `ROOK_BENCH_LOAD=1`: the page opens the first running session's
 * terminal and reports frame-time stats to the backend. Returns whether load mode is on.
 */
export async function startLoadBench(
  call: typeof invoke = invoke,
  record: typeof recordFrames = recordFrames,
): Promise<boolean> {
  const on = await call<boolean>("bench_load").catch(() => false);
  if (on) {
    record((s: FrameStats) => {
      void call("bench_frames", { frames: s.frames, p50Ms: s.p50Ms, p95Ms: s.p95Ms }).catch(
        () => undefined,
      );
    });
  }
  return on;
}
