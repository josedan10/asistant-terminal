import { describe, expect, it, vi } from "vitest";
import { percentile, recordFrames, summarize } from "./frames.ts";

describe("percentile", () => {
  it("uses nearest rank and tolerates empty input", () => {
    const v = Array.from({ length: 100 }, (_, i) => i + 1);
    expect(percentile(v, 50)).toBe(50);
    expect(percentile(v, 95)).toBe(95);
    expect(percentile([], 95)).toBe(0);
    expect(percentile([7], 95)).toBe(7);
  });
});

describe("summarize", () => {
  it("sorts and rounds to a tenth", () => {
    expect(summarize([30, 16.66, 16.7, 16.68])).toEqual({ frames: 4, p50Ms: 16.7, p95Ms: 30 });
  });
});

describe("recordFrames", () => {
  function manual() {
    let cb: ((t: number) => void) | null = null;
    return {
      raf: (f: (t: number) => void) => {
        cb = f;
        return 1;
      },
      step: (t: number) => cb?.(t),
    };
  }

  it("skips the baseline frame and reports cumulative stats each window", () => {
    const m = manual();
    const report = vi.fn();
    recordFrames(report, 100, m.raf, () => undefined);
    m.step(0); // baseline
    m.step(16);
    m.step(32);
    expect(report).not.toHaveBeenCalled();
    for (let t = 48; t <= 120; t += 16) m.step(t);
    expect(report).toHaveBeenCalledTimes(1);
    expect(report.mock.calls[0]?.[0]).toMatchObject({ p50Ms: 16, p95Ms: 16 });
  });

  it("stops scheduling and reporting after stop()", () => {
    const m = manual();
    const cancel = vi.fn();
    const report = vi.fn();
    const rec = recordFrames(report, 10, m.raf, cancel);
    m.step(0);
    rec.stop();
    expect(cancel).toHaveBeenCalled();
    m.step(16);
    m.step(32); // late callbacks are ignored
    expect(report).not.toHaveBeenCalled();
  });
});
