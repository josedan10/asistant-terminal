import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentCard, subagentSummary } from "./AgentCard.tsx";
import { BoardStore } from "./board.ts";
import { card } from "./testing.ts";

function storeWith(...cards: ReturnType<typeof card>[]) {
  const store = new BoardStore(() => () => undefined);
  store.push({ type: "snapshot", cards, seq: 1, version: null });
  store.flush();
  return store;
}

describe("AgentCard", () => {
  beforeEach(() => vi.useFakeTimers({ now: 100_000 }));
  afterEach(() => {
    cleanup();
    vi.useRealTimers();
  });

  it("shows only what you scan for: agent, state, task, step and approvals", () => {
    const store = storeWith(
      card("s1", {
        task: "fix the build",
        step: "Bash: cargo test",
        model: "claude-sonnet-5-5",
        createdAt: 40_000,
        tokens: { input: 12_300, output: 950, cacheRead: 5000, cacheWrite: 0, reasoning: 0 },
        costUsd: 0.5,
        rssBytes: 50 * 1024 * 1024,
        pendingApprovals: 2,
      }),
    );
    render(<AgentCard store={store} id="s1" cursor="s1" />);
    const el = screen.getByRole("article", { name: "claude session s1" });
    expect(el.textContent).toContain("running");
    expect(el.textContent).toContain("fix the build");
    expect(el.textContent).toContain("Bash: cargo test");
    expect(el.textContent).toContain("2 pending");
    for (const gone of [
      "12.3k",
      "$0.50",
      "50 MB",
      "claude-sonnet-5-5",
      "1m 00s",
      "Current",
      "Open",
    ])
      expect(el.textContent).not.toContain(gone);
    expect(el.textContent).not.toContain("s1");
  });

  it("opens the session from its task", () => {
    const onSelect = vi.fn();
    render(
      <AgentCard store={storeWith(card("s1", { task: "fix" }))} id="s1" onSelect={onSelect} />,
    );
    fireEvent.click(screen.getByRole("button", { name: "open session s1" }));
    expect(onSelect).toHaveBeenCalledWith("s1");
  });

  it("marks an assisted session, and only that one", () => {
    const store = storeWith(card("s1", { assisted: true }), card("s2"));
    render(
      <>
        <AgentCard store={store} id="s1" />
        <AgentCard store={store} id="s2" />
      </>,
    );
    expect(
      within(screen.getByRole("article", { name: "claude session s1" })).getByText("Assisted"),
    ).toBeTruthy();
    expect(
      within(screen.getByRole("article", { name: "claude session s2" })).queryByText("Assisted"),
    ).toBeNull();
  });

  it("a failed session shows its error", () => {
    const store = storeWith(
      card("s1", { state: "failed", createdAt: 0, updatedAt: 45_000, lastError: "boom" }),
    );
    render(<AgentCard store={store} id="s1" />);
    const el = screen.getByRole("article");
    expect(el.textContent).toContain("failed");
    expect(el.textContent).toContain("boom");
    expect(el.textContent).not.toContain("45s");
  });

  it("renders the subagent tree and sums approvals across it, cutting cycles", () => {
    const store = storeWith(
      card("s1", { children: ["s1:a"], pendingApprovals: 1 }),
      card("s1:a", {
        parentId: "s1",
        rootId: "s1",
        task: "explore",
        children: ["s1:a:b", "s1"],
        pendingApprovals: 1,
      }),
      card("s1:a:b", { parentId: "s1:a", rootId: "s1", task: "deeper", state: "done" }),
    );
    render(<AgentCard store={store} id="s1" />);
    expect(screen.getByRole("article").textContent).toContain("2 pending");
    expect(screen.queryByRole("list", { name: "subagents" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: /2 subagents/ }));
    const tree = screen.getByRole("list", { name: "subagents" });
    const items = within(tree).getAllByRole("listitem");
    expect(items.map((i) => i.firstElementChild?.textContent)).toEqual([
      "runningexplore1 approval",
      "donedeeper",
    ]);
  });

  it("says how many subagents there are and how many work, wait or finished", () => {
    const cards = new Map(
      [
        card("s1", { children: ["s1:a", "s1:b", "s1:c", "s1:d"] }),
        card("s1:a", { parentId: "s1", rootId: "s1", state: "running" }),
        card("s1:b", { parentId: "s1", rootId: "s1", state: "needs_approval" }),
        card("s1:c", { parentId: "s1", rootId: "s1", state: "done" }),
        card("s1:d", { parentId: "s1", rootId: "s1", state: "failed", children: ["s1:a"] }),
      ].map((c) => [c.id, c]),
    );
    expect(subagentSummary(cards, "s1")).toBe("4 subagents · 1 working · 1 waiting · 2 finished");
    expect(subagentSummary(cards, "s1:c")).toBe("");
  });

  it("keeps subagents to one summary line until opened, then shows each task in full", () => {
    const store = storeWith(
      card("s1", { children: ["s1:a"] }),
      card("s1:a", {
        parentId: "s1",
        rootId: "s1",
        task: "general-purpose: Survey every module in the repository for dead code",
        state: "running",
        tokens: { input: 1500, output: 200, cacheRead: 0, cacheWrite: 0, reasoning: 0 },
      }),
    );
    render(<AgentCard store={store} id="s1" />);
    const toggle = screen.getByRole("button", { name: /1 subagent · 1 working/ });
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    expect(screen.queryByText(/Survey every module/)).toBeNull();
    fireEvent.click(toggle);
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    const task = screen.getByText(
      "general-purpose: Survey every module in the repository for dead code",
    );
    expect(task.className).not.toContain("truncate");
    expect(screen.getByRole("list", { name: "subagents" }).textContent).not.toContain("1.5k");
    fireEvent.click(toggle);
    expect(screen.queryByRole("list", { name: "subagents" })).toBeNull();
  });

  it("updates when its card changes and renders nothing for an unknown id", () => {
    const store = storeWith(card("s1"));
    const view = render(<AgentCard store={store} id="s1" />);
    act(() => {
      store.push({ type: "delta", cards: [card("s1", { state: "done" })], removed: [] });
      store.flush();
    });
    expect(screen.getByRole("article").textContent).toContain("done");
    view.rerender(<AgentCard store={store} id="nope" />);
    expect(screen.queryByRole("article")).toBeNull();
  });
});
