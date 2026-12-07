import type { AgentEvent } from "@rook/protocol";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, describe as group, it, vi } from "vitest";
import { MainFocusContext, type MainKeyHandler } from "./mainFocus.ts";
import { Timeline } from "./Timeline.tsx";
import { stubLayout } from "./testing.ts";
import { merge, type Page, parsePage, type StoredEvent } from "./timeline.ts";

stubLayout(800, 600, 22);

const ev = (seq: number, kind: AgentEvent["kind"]): StoredEvent => ({
  seq,
  event: { sessionId: "s1", agent: "claude", ts: 1_795_824_000_000 + seq * 1000, kind },
});
const msg = (seq: number, text: string) => ev(seq, { type: "message", role: "assistant", text });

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

  /** The words of each message, in order. */
  const texts = () => screen.getAllByText(/^(one|two|three|four)$/).map((r) => r.textContent);

  it("shows only the chosen speakers", async () => {
    const page: Page = {
      events: [
        ev(1, { type: "message", role: "user", text: "one" }),
        msg(2, "two"),
        ev(3, { type: "tool_call", id: "c", name: "Read", summary: "three" }),
      ],
      nextBefore: null,
    };
    render(<Timeline sessionId="s1" live={false} fetcher={async () => page} speakers={["you"]} />);
    await act(async () => {});
    expect(texts()).toEqual(["one"]);
  });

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

  it("walks the steps from the keyboard while the main region has the focus", async () => {
    const bus: { current: MainKeyHandler | null } = { current: null };
    const page: Page = {
      events: [msg(1, "one"), msg(2, "two"), msg(3, "three"), msg(4, "four")],
      nextBefore: null,
    };
    const fetcher = async () => page;
    const view = (active: boolean) => (
      <MainFocusContext.Provider value={{ active, bus }}>
        <Timeline sessionId="s1" live={false} fetcher={fetcher} />
      </MainFocusContext.Provider>
    );
    const { rerender } = render(view(false));
    await act(async () => {});
    const press = (action: Parameters<MainKeyHandler>[0]) =>
      act(() => {
        expect(bus.current?.(action)).toBe(true);
      });
    const marked = () =>
      document
        .querySelector("[aria-current='step']")
        ?.textContent?.match(/one|two|three|four/)?.[0];
    press({ type: "move", by: -1 });
    expect(marked()).toBeUndefined();
    rerender(view(true));
    await act(async () => {});
    expect(marked()).toBe("three");
    press({ type: "goto", where: "first" });
    expect(marked()).toBe("one");
    press({ type: "move", by: 2 });
    expect(marked()).toBe("three");
    press({ type: "page", by: 8 });
    expect(marked()).toBe("four");
    press({ type: "goto", where: 2 });
    expect(marked()).toBe("two");
    expect(bus.current?.({ type: "open" })).toBe(false);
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

  it("formats the agent's markdown but leaves your message as you typed it", async () => {
    const page: Page = {
      events: [
        ev(1, { type: "message", role: "user", text: "**as typed**" }),
        msg(2, "## Plan\n\n- read `src/a.rs`\n- **fix** it\n\n```sh\ncargo test\n```"),
      ],
      nextBefore: null,
    };
    render(<Timeline sessionId="s1" live={false} fetcher={async () => page} />);
    await act(async () => {});
    expect(screen.getByText("**as typed**")).toBeTruthy();
    expect(screen.getByRole("heading", { name: "Plan" })).toBeTruthy();
    const items = screen
      .getAllByRole("listitem")
      .filter((li) => li.parentElement?.getAttribute("aria-label") !== "timeline");
    expect(items.map((li) => li.textContent)).toEqual(["read src/a.rs", "fix it"]);
    expect(screen.getByText("src/a.rs").tagName).toBe("CODE");
    expect(screen.getByText("fix").tagName).toBe("STRONG");
    expect(screen.getByText("cargo test").closest("pre")).toBeTruthy();
  });

  it("shows who said what: you, the agent, and what the agent did", async () => {
    const page: Page = {
      events: [
        ev(1, { type: "message", role: "user", text: "fix the docs" }),
        ev(2, { type: "message", role: "assistant", text: "on it" }),
        ev(3, { type: "tool_call", id: "c1", name: "Edit", summary: "docs/a.md" }),
        ev(4, { type: "tool_result", id: "c1", ok: true }),
        ev(5, { type: "tool_call", id: "c2", name: "Bash", summary: "cargo test" }),
        ev(6, { type: "tool_result", id: "c2", ok: false }),
        ev(7, { type: "tool_call", id: "c3", name: "Read", summary: "src/lib.rs" }),
        ev(8, { type: "state", state: "waiting_input" }),
      ],
      nextBefore: null,
    };
    render(<Timeline sessionId="s1" live={false} fetcher={async () => page} />);
    await act(async () => {});
    const rows = screen.getAllByRole("listitem").map((r) => r.textContent ?? "");
    // One line per message or action: a tool's result is on its call, not a line of its own.
    expect(rows).toHaveLength(6);
    expect(rows[0]).toContain("You said: ");
    expect(rows[0]).toContain("fix the docs");
    expect(rows[1]).toContain("Agent said: ");
    expect(rows[1]).toContain("CLAUDE");
    expect(rows[2]).toContain("Agent action: ");
    expect(rows[2]).toContain("Edit");
    expect(rows[2]).toContain("done");
    expect(rows[3]).toContain("failed");
    expect(rows[4]).toContain("running");
    expect(rows[5]).toContain("System: ");
  });
});
