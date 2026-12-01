import type { AgentEvent } from "@rook/protocol";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, describe as group, it, vi } from "vitest";
import { describe, Timeline } from "./Timeline.tsx";
import { stubLayout } from "./testing.ts";
import { merge, type Page, parsePage, type StoredEvent } from "./timeline.ts";

stubLayout(800, 600, 22);

const ev = (seq: number, kind: AgentEvent["kind"]): StoredEvent => ({
  seq,
  event: { sessionId: "s1", agent: "claude", ts: 1_795_824_000_000 + seq * 1000, kind },
});
const msg = (seq: number, text: string) => ev(seq, { type: "message", role: "assistant", text });

group("describe", () => {
  it("gives every event kind a line, except plan readings", () => {
    const lines = [
      { type: "started", cwd: "/w", model: "m" },
      { type: "state", state: "needs_approval" },
      { type: "tool_call", id: "c", name: "Bash", summary: "ls" },
      { type: "tool_result", id: "c", ok: false },
      { type: "approval_request", id: "a", action: "rm -rf x", risk: "high" },
      { type: "approval_resolved", id: "a", allowed: false, by: "session_ended" },
      { type: "permission_denied", id: "p", tool: "Edit", message: "read-only" },
      { type: "subagent_spawned", childId: "s1:a", task: "explore" },
      { type: "usage", model: "m", inputTokens: 1200, outputTokens: 30, costUsd: 0.5 },
      { type: "error", message: "boom" },
      { type: "finished", summary: "done it" },
    ].map((kind) => describe(ev(1, kind as AgentEvent["kind"]).event)?.text);
    expect(lines).toEqual([
      "started in /w (m)",
      "state → needs approval",
      "Bash: ls",
      "✗ tool failed",
      "needs approval: rm -rf x (high risk)",
      "denied by session ended",
      "Edit denied: read-only",
      "subagent: explore",
      "m: 1.2k in · 30 out · $0.50",
      "boom",
      "finished: done it",
    ]);
    expect(describe(ev(1, { type: "progress" }).event)).toBeNull();
  });
});

group("timeline data", () => {
  it("parses pages leniently and merges by seq", () => {
    const p = parsePage({ events: [msg(2, "b"), { seq: "x" }, { seq: 3 }], nextBefore: 2 });
    expect(p.events.map((e) => e.seq)).toEqual([2]);
    expect(p.nextBefore).toBe(2);
    expect(parsePage(null)).toEqual({ events: [], nextBefore: null });
    expect(merge([msg(1, "a"), msg(3, "c")], [msg(2, "b"), msg(3, "c")]).map((e) => e.seq)).toEqual(
      [1, 2, 3],
    );
  });
});

group("Timeline", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => {
    cleanup();
    vi.useRealTimers();
  });

  const texts = () => screen.getAllByRole("listitem").map((r) => r.textContent?.slice(8));

  it("shows the newest page and loads older pages on request", async () => {
    const newest: Page = { events: [msg(3, "three"), msg(4, "four")], nextBefore: 3 };
    const older: Page = { events: [msg(1, "one"), msg(2, "two")], nextBefore: null };
    const fetcher = vi.fn(async (_id: string, before: number | null) =>
      before === null ? newest : older,
    );
    render(<Timeline sessionId="s1" live={false} fetcher={fetcher} />);
    await act(async () => {});
    expect(texts()).toEqual(["three", "four"]);
    fireEvent.click(screen.getByRole("button", { name: "Load older events" }));
    await act(async () => {});
    expect(fetcher).toHaveBeenLastCalledWith("s1", 3);
    expect(texts()).toEqual(["one", "two", "three", "four"]);
    expect(screen.queryByRole("button", { name: "Load older events" })).toBeNull();
  });

  it("re-reads the newest page while the session is live", async () => {
    let page: Page = { events: [msg(1, "one")], nextBefore: null };
    const fetcher = vi.fn(async () => page);
    render(<Timeline sessionId="s1" live fetcher={fetcher} />);
    await act(async () => {});
    page = { events: [msg(1, "one"), msg(2, "two")], nextBefore: null };
    await act(async () => {
      await vi.advanceTimersByTimeAsync(2000);
    });
    expect(texts()).toEqual(["one", "two"]);
  });

  it("explains an empty history and errors", async () => {
    render(
      <Timeline
        sessionId="s1"
        live={false}
        fetcher={async () => ({ events: [], nextBefore: null })}
      />,
    );
    await act(async () => {});
    expect(screen.getByText("No events yet.")).toBeTruthy();
    cleanup();
    render(
      <Timeline
        sessionId="s1"
        live={false}
        fetcher={async () => {
          throw new Error("daemon gone");
        }}
      />,
    );
    await act(async () => {});
    expect(screen.getByRole("alert").textContent).toContain("daemon gone");
  });
});
