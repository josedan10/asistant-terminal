import { act, cleanup, render, screen, within } from "@testing-library/react";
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

  it("shows agent, state, task, step, tokens, cost, memory and model", () => {
    const store = storeWith(
      card("s1", {
        task: "fix the build",
        step: "Bash: cargo test",
        model: "claude-sonnet-5-5",
        createdAt: 40_000,
        tokens: { input: 12_300, output: 950, cacheRead: 5000, cacheWrite: 0, reasoning: 0 },
        costUsd: 0.5,
        rssBytes: 50 * 1024 * 1024,
      }),
    );
    render(<AgentCard store={store} id="s1" />);
    const el = screen.getByRole("article", { name: "claude session s1" });
    expect(el.textContent).toContain("running");
    expect(el.textContent).toContain("fix the build");
    expect(el.textContent).toContain("Bash: cargo test");
    expect(el.textContent).toContain("12.3k in · 950 out · 5.0k cached");
    expect(el.textContent).toContain("$0.50");
    expect(el.textContent).toContain("50 MB");
    expect(el.textContent).toContain("claude-sonnet-5-5");
    expect(el.textContent).toContain("1m 00s");
    act(() => {
      vi.advanceTimersByTime(5000);
    });
    expect(el.textContent).toContain("1m 05s");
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

  it("finished sessions show their total time and errors", () => {
    const store = storeWith(
      card("s1", { state: "failed", createdAt: 0, updatedAt: 45_000, lastError: "boom" }),
    );
    render(<AgentCard store={store} id="s1" />);
    const el = screen.getByRole("article");
    expect(el.textContent).toContain("45s");
    expect(el.textContent).toContain("boom");
    expect(el.textContent).not.toContain("memory");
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

  it("shows the summary, each subagent's task in full, and its time and tokens", () => {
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
    expect(screen.getByText("1 subagent · 1 working")).toBeTruthy();
    const task = screen.getByText(
      "general-purpose: Survey every module in the repository for dead code",
    );
    expect(task.className).not.toContain("truncate");
    expect(task.getAttribute("title")).toBe(
      "general-purpose: Survey every module in the repository for dead code",
    );
    expect(screen.getByRole("list", { name: "subagents" }).textContent).toContain(
      "1.5k in · 200 out",
    );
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
