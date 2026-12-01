import { describe, expect, it } from "vitest";
import { cost, duration, ended, mb, tokens } from "./format.ts";

describe("format", () => {
  it("abbreviates token counts", () => {
    expect([950, 12_300, 1_250_000].map(tokens)).toEqual(["950", "12.3k", "1.3M"]);
  });

  it("keeps reported and estimated cost apart", () => {
    const base = { costUsd: 0, costEstimatedUsd: 0, unpricedTurns: 0 };
    expect(cost(base)).toBe("$0.00");
    expect(cost({ ...base, costUsd: 0.5 })).toBe("$0.50");
    expect(cost({ ...base, costEstimatedUsd: 0.004 })).toBe("~$0.0040 est.");
    expect(cost({ ...base, costUsd: 1.25, costEstimatedUsd: 0.1 })).toBe("$1.25 + ~$0.10 est.");
    expect(cost({ ...base, unpricedTurns: 2 })).toBe("unpriced");
  });

  it("formats durations and memory", () => {
    expect([45_000, 185_000, 3_720_000, -5].map(duration)).toEqual([
      "45s",
      "3m 05s",
      "1h 02m",
      "0s",
    ]);
    expect(mb(50 * 1024 * 1024)).toBe("50 MB");
    expect(ended("done") && ended("failed") && ended("stopped") && !ended("running")).toBe(true);
  });
});
