import { act, cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { PlansPanel } from "./PlansPanel.tsx";
import { fetchPlans, type Plans, parsePlans } from "./plans.ts";

const NOW = 1_795_824_000_000;

describe("PlansPanel", () => {
  beforeEach(() => vi.useFakeTimers({ now: NOW }));
  afterEach(() => {
    cleanup();
    vi.useRealTimers();
  });

  async function show(result: Plans) {
    const fetcher = vi.fn(async () => result);
    render(<PlansPanel fetcher={fetcher} />);
    await act(async () => {});
    return fetcher;
  }

  it("shows a gauge per window with its source and a reset countdown", async () => {
    await show({
      error: null,
      plans: parsePlans([
        {
          provider: "anthropic",
          account: "default",
          window: "5h",
          usedPct: 42.4,
          resetsAt: NOW + 2 * 3600_000 + 5 * 60_000,
          source: "reported",
          observedAt: NOW,
        },
        {
          provider: "openai",
          account: "default",
          window: "weekly",
          usedPct: 91,
          source: "parsed_log",
          observedAt: NOW,
        },
        { provider: "x" },
      ]),
    });
    const bars = screen.getAllByRole("progressbar");
    expect(
      bars.map((b) => [b.getAttribute("aria-label"), b.getAttribute("aria-valuenow")]),
    ).toEqual([
      ["anthropic 5-hour", "42"],
      ["openai weekly", "91"],
    ]);
    const panel = screen.getByRole("region", { name: "plans" });
    expect(panel.textContent).toContain("reported");
    expect(panel.textContent).toContain("from log");
    expect(panel.textContent).toContain("resets in 2h 05m");
    act(() => {
      vi.advanceTimersByTime(60_000);
    });
    expect(panel.textContent).toContain("resets in 2h 04m");
  });

  it("explains missing readings and failures, and refreshes periodically", async () => {
    const fetcher = await show({ plans: [], error: null });
    expect(screen.getByText("No plan readings yet.")).toBeTruthy();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(30_000);
    });
    expect(fetcher).toHaveBeenCalledTimes(2);
    cleanup();
    await show({ plans: [], error: "offline" });
    expect(screen.getByText("Plan usage unavailable.")).toBeTruthy();
  });

  it("fetchPlans reports backend errors", async () => {
    const r = await fetchPlans((async () => {
      throw new Error("no daemon");
    }) as never);
    expect(r.error).toContain("no daemon");
    const ok = await fetchPlans((async () => [
      { provider: "a", window: "5h", source: "estimated" },
    ]) as never);
    expect(ok.plans).toHaveLength(1);
  });
});
