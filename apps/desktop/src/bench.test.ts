import { describe, expect, it, vi } from "vitest";
import { startLoadBench } from "./bench.ts";

describe("startLoadBench", () => {
  it("stays off (and records nothing) outside the load benchmark", async () => {
    const call = vi.fn().mockResolvedValue(false);
    const record = vi.fn();
    expect(await startLoadBench(call, record)).toBe(false);
    expect(record).not.toHaveBeenCalled();
  });

  it("is off when the backend is unreachable (plain browser)", async () => {
    const call = vi.fn().mockRejectedValue(new Error("no ipc"));
    expect(await startLoadBench(call, vi.fn())).toBe(false);
  });

  it("records frames and forwards each report to bench_frames", async () => {
    const call = vi.fn().mockResolvedValue(true);
    const record = vi.fn();
    expect(await startLoadBench(call, record)).toBe(true);
    record.mock.calls[0]?.[0]({ frames: 300, p50Ms: 16.7, p95Ms: 18.2 });
    expect(call).toHaveBeenLastCalledWith("bench_frames", {
      frames: 300,
      p50Ms: 16.7,
      p95Ms: 18.2,
    });
  });
});
