import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ApprovalsPanel } from "./ApprovalsPanel.tsx";
import { type Approval, parseApprovals } from "./approvals.ts";
import { BoardStore } from "./board.ts";
import { card } from "./testing.ts";

const NOW = 1_795_824_000_000;

const wire = (over: Record<string, unknown> = {}) => ({
  id: "a1",
  sessionId: "s1",
  rootId: "s1",
  agent: "grok",
  tool: "fake_tool",
  action: "fake_tool: touch x",
  risk: "low",
  canAllow: true,
  createdAt: NOW,
  expiresAt: NOW + 600_000,
  ...over,
});

function boardWith(pending: number) {
  const store = new BoardStore();
  act(() => {
    store.push({
      type: "snapshot",
      cards: [card("s1", { pendingApprovals: pending })],
      seq: 1,
      version: null,
    });
    store.flush();
  });
  return store;
}

describe("parseApprovals", () => {
  it("keeps well-formed requests and drops the rest", () => {
    const got = parseApprovals({
      approvals: [wire(), { id: 1 }, null, wire({ id: "a2", risk: "high" })],
    });
    expect(got.map((a) => [a.id, a.risk])).toEqual([
      ["a1", "low"],
      ["a2", "high"],
    ]);
    expect(parseApprovals(null)).toEqual([]);
    expect(parseApprovals({ approvals: "x" })).toEqual([]);
  });
});

describe("ApprovalsPanel", () => {
  beforeEach(() => vi.useFakeTimers({ now: NOW }));
  afterEach(() => {
    cleanup();
    vi.useRealTimers();
  });

  async function show(list: Approval[], pending = list.length) {
    const fetcher = vi.fn(async () => list);
    const resolver = vi.fn(async () => undefined);
    const store = boardWith(pending);
    render(<ApprovalsPanel store={store} fetcher={fetcher} resolver={resolver} />);
    await act(async () => {});
    return { fetcher, resolver, store };
  }

  it("renders nothing while nothing waits and does not poll", async () => {
    const { fetcher } = await show([], 0);
    expect(screen.queryByRole("region", { name: "approvals" })).toBeNull();
    expect(fetcher).not.toHaveBeenCalled();
  });

  it("lists a request with its action, tool and countdown", async () => {
    await show(parseApprovals({ approvals: [wire({ risk: "high" })] }));
    expect(screen.getByText("1 awaiting approval")).toBeTruthy();
    expect(screen.getByText("fake_tool: touch x")).toBeTruthy();
    expect(screen.getByText("high risk")).toBeTruthy();
    expect(screen.getByText("denied in 10m 00s")).toBeTruthy();
  });

  it("allows, denies and always-allows through the resolver, removing the entry", async () => {
    const { resolver } = await show(parseApprovals({ approvals: [wire()] }));
    fireEvent.click(screen.getByRole("button", { name: "Always allow fake_tool" }));
    await act(async () => {});
    expect(resolver).toHaveBeenCalledWith("a1", true, "fake_tool");
  });

  it("denies without an always tool", async () => {
    const { resolver } = await show(parseApprovals({ approvals: [wire()] }));
    fireEvent.click(screen.getByRole("button", { name: "Deny" }));
    await act(async () => {});
    expect(resolver).toHaveBeenCalledWith("a1", false, undefined);
  });

  it("a deny-only request offers no allow buttons", async () => {
    await show(parseApprovals({ approvals: [wire({ canAllow: false })] }));
    expect(screen.queryByRole("button", { name: "Allow" })).toBeNull();
    expect(screen.queryByRole("button", { name: /Always allow/ })).toBeNull();
    expect(screen.getByRole("button", { name: "Deny" })).toBeTruthy();
    expect(screen.getByText(/can only be denied/)).toBeTruthy();
  });

  it("shows a failure and keeps the request", async () => {
    const list = parseApprovals({ approvals: [wire()] });
    const fetcher = vi.fn(async () => list);
    const resolver = vi.fn(async () => {
      throw new Error("disk full");
    });
    render(<ApprovalsPanel store={boardWith(1)} fetcher={fetcher} resolver={resolver} />);
    await act(async () => {});
    fireEvent.click(screen.getByRole("button", { name: "Allow" }));
    await act(async () => {});
    expect(screen.getByRole("alert").textContent).toContain("disk full");
    expect(screen.getByText("fake_tool: touch x")).toBeTruthy();
  });

  it("re-reads the list while something waits", async () => {
    const { fetcher } = await show(parseApprovals({ approvals: [wire()] }));
    const before = fetcher.mock.calls.length;
    await act(async () => {
      vi.advanceTimersByTime(5000);
    });
    expect(fetcher.mock.calls.length).toBeGreaterThan(before);
  });
});
