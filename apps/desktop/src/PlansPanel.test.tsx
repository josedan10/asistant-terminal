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

  it("does not show a window that has reset as current, and says how old a reading is", async () => {
    await show({
      error: null,
      plans: parsePlans([
        {
          provider: "anthropic",
          account: "default",
          window: "5h",
          usedPct: 25,
          resetsAt: NOW - 60_000,
          source: "reported",
          observedAt: NOW - 9 * 3600_000,
        },
        {
          provider: "anthropic",
          account: "default",
          window: "weekly",
          usedPct: 30,
          resetsAt: NOW + 3 * 86_400_000,
          source: "reported",
          observedAt: NOW - 9 * 3600_000,
        },
      ]),
    });
    const [fiveHour, weekly] = screen.getAllByRole("progressbar");
    expect(fiveHour?.getAttribute("aria-valuenow")).toBeNull();
    expect(weekly?.getAttribute("aria-valuenow")).toBe("30");
    const text = screen.getByRole("region", { name: "plans" }).textContent ?? "";
    expect(text).toContain("This window has reset");
    expect(text).not.toContain("25%");
    expect(text).toContain("30%");
    expect(text).toContain("reading 9h 00m ago");
  });

  it("says a fresh reading is just now", async () => {
    await show({
      error: null,
      plans: parsePlans([
        {
          provider: "anthropic",
          account: "default",
          window: "5h",
          usedPct: 10,
          resetsAt: NOW + 3600_000,
          source: "reported",
          observedAt: NOW - 5_000,
        },
      ]),
    });
    expect(screen.getByRole("region", { name: "plans" }).textContent).toContain("reading just now");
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
