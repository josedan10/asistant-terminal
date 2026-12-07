import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { PlansPanel } from "./PlansPanel.tsx";
import { fetchPlans, type Plans, parsePlans, type Refresher } from "./plans.ts";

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
        {
          provider: "xai",
          account: "grok",
          window: "weekly",
          usedPct: 37,
          resetsAt: NOW + 2 * 24 * 3600_000,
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
      ["Claude 5-hour", "42"],
      ["Codex weekly", "91"],
      ["Grok weekly", "37"],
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

describe("PlansPanel refresh", () => {
  beforeEach(() => vi.useFakeTimers({ now: NOW }));
  afterEach(() => {
    cleanup();
    vi.useRealTimers();
  });

  async function show(refresher: Refresher) {
    const fetcher = vi.fn(async () => ({ plans: [], error: null }));
    render(<PlansPanel fetcher={fetcher} refresher={refresher} />);
    await act(async () => {});
    return fetcher;
  }

  it("refreshes Codex at once (it is free) and reloads the readings", async () => {
    const refresher = { run: vi.fn(async () => undefined) };
    const fetcher = await show(refresher);
    const before = fetcher.mock.calls.length;
    fireEvent.click(screen.getByRole("button", { name: "Refresh Codex" }));
    await act(async () => {});
    expect(refresher.run).toHaveBeenCalledWith("codex");
    expect(fetcher.mock.calls.length).toBeGreaterThan(before);
    expect(screen.getByText("Checked Codex's log.")).toBeTruthy();
  });

  it("asks before spending Claude tokens, and Cancel runs nothing", async () => {
    const refresher = { run: vi.fn(async () => undefined) };
    await show(refresher);
    fireEvent.click(screen.getByRole("button", { name: "Refresh Claude…" }));
    expect(refresher.run).not.toHaveBeenCalled();
    expect(screen.getByText(/one small Claude request \(a few tokens of your plan\)/)).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("region", { name: "confirm claude refresh" })).toBeNull();
    expect(refresher.run).not.toHaveBeenCalled();
  });

  it("runs the Claude refresh only after confirmation and looks again as the answer arrives", async () => {
    const refresher = { run: vi.fn(async () => undefined) };
    const fetcher = await show(refresher);
    fireEvent.click(screen.getByRole("button", { name: "Refresh Claude…" }));
    fireEvent.click(screen.getByRole("button", { name: "Run it" }));
    await act(async () => {});
    expect(refresher.run).toHaveBeenCalledWith("claude");
    expect(screen.getByText(/Asked Claude/)).toBeTruthy();
    const after = fetcher.mock.calls.length;
    await act(async () => {
      await vi.advanceTimersByTimeAsync(3000);
    });
    expect(fetcher.mock.calls.length).toBeGreaterThan(after);
    const second = fetcher.mock.calls.length;
    await act(async () => {
      await vi.advanceTimersByTimeAsync(5000);
    });
    expect(fetcher.mock.calls.length).toBeGreaterThan(second);
  });

  it("shows the daemon's reason when a refresh fails", async () => {
    const refresher = {
      run: vi.fn(async () => {
        throw new Error("refreshed a moment ago; try again in 42 s");
      }),
    };
    await show(refresher);
    fireEvent.click(screen.getByRole("button", { name: "Refresh Codex" }));
    await act(async () => {});
    expect(screen.getByRole("alert").textContent).toContain("try again in 42 s");
  });

  it("disables both buttons while a refresh runs", async () => {
    let finish: () => void = () => undefined;
    const refresher = {
      run: vi.fn(
        () =>
          new Promise<void>((resolve) => {
            finish = resolve;
          }),
      ),
    };
    await show(refresher);
    fireEvent.click(screen.getByRole("button", { name: "Refresh Codex" }));
    await act(async () => {});
    expect(
      (screen.getByRole("button", { name: "Refresh Codex" }) as HTMLButtonElement).disabled,
    ).toBe(true);
    expect(
      (screen.getByRole("button", { name: "Refresh Claude…" }) as HTMLButtonElement).disabled,
    ).toBe(true);
    await act(async () => {
      finish();
    });
    expect(
      (screen.getByRole("button", { name: "Refresh Codex" }) as HTMLButtonElement).disabled,
    ).toBe(false);
  });
});
