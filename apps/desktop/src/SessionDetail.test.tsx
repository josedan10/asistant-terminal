import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { BoardStore } from "./board.ts";
import { SessionDetail } from "./SessionDetail.tsx";
import type { TermHandle, TerminalApi } from "./terminal.ts";
import { card, stubLayout } from "./testing.ts";

stubLayout(800, 600, 22);

function storeWith(...cards: ReturnType<typeof card>[]) {
  const s = new BoardStore(() => () => undefined);
  s.push({ type: "snapshot", cards, seq: 1, version: null });
  s.flush();
  return s;
}

const noEvents = async () => ({ events: [], nextBefore: null });

function fakes() {
  const term: TermHandle = {
    open: vi.fn(),
    write: vi.fn(),
    onData: () => ({ dispose: vi.fn() }),
    fit: vi.fn(),
    enableWebgl: vi.fn(),
    disableWebgl: vi.fn(),
    dispose: vi.fn(),
  };
  const api: TerminalApi = {
    attach: vi.fn(async () => undefined),
    input: vi.fn(async () => undefined),
    detach: vi.fn(async () => undefined),
  };
  return { term, api };
}

describe("SessionDetail", () => {
  afterEach(cleanup);

  it("shows the id, time, tokens, cost, memory and model that the list leaves out", async () => {
    render(
      <SessionDetail
        store={storeWith(
          card("s1", {
            state: "done",
            createdAt: 0,
            updatedAt: 45_000,
            model: "claude-sonnet-5-5",
            tokens: { input: 12_300, output: 950, cacheRead: 5000, cacheWrite: 0, reasoning: 0 },
            costUsd: 0.5,
            rssBytes: 50 * 1024 * 1024,
          }),
        )}
        id="s1"
        onClose={vi.fn()}
        onOpen={vi.fn()}
        fetcher={noEvents}
      />,
    );
    await act(async () => {});
    const stats = screen.getByLabelText("session stats").textContent;
    for (const want of ["s1", "45s", "12.3k in · 950 out · 5.0k cached", "$0.50", "50 MB"])
      expect(stats).toContain(want);
    expect(stats).toContain("claude-sonnet-5-5");
  });

  it("opens on the tab it is asked to", async () => {
    const { term, api } = fakes();
    render(
      <SessionDetail
        store={storeWith(card("t1"))}
        id="t1"
        initialTab="terminal"
        onClose={vi.fn()}
        onOpen={vi.fn()}
        fetcher={noEvents}
        terminalApi={api}
        createTerminal={async () => term}
      />,
    );
    await act(async () => {});
    expect(api.attach).toHaveBeenCalledWith("t1", expect.any(Function));
  });

  it("starts on the timeline and mounts the terminal only while its tab is open", async () => {
    const { term, api } = fakes();
    const onClose = vi.fn();
    render(
      <SessionDetail
        store={storeWith(card("s1", { task: "fix it" }))}
        id="s1"
        onClose={onClose}
        onOpen={vi.fn()}
        fetcher={noEvents}
        terminalApi={api}
        createTerminal={async () => term}
      />,
    );
    await act(async () => {});
    const panel = screen.getByRole("region", { name: "session s1" });
    expect(panel.textContent).toContain("fix it");
    expect(screen.getByText("No events yet.")).toBeTruthy();
    expect(api.attach).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: "Terminal" }));
    await act(async () => {});
    expect(api.attach).toHaveBeenCalledWith("s1", expect.any(Function));
    expect(screen.getByRole("button", { name: "Terminal" }).getAttribute("aria-pressed")).toBe(
      "true",
    );

    fireEvent.click(screen.getByRole("button", { name: "Timeline" }));
    await act(async () => {});
    expect(api.detach).toHaveBeenCalledWith("s1");
    expect(term.dispose).toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: "close session" }));
    expect(onClose).toHaveBeenCalled();
  });

  it("opens an assisted session on its terminal, which attaches again when the mode changes", async () => {
    const { term, api } = fakes();
    const store = new BoardStore();
    const push = (c: ReturnType<typeof card>) =>
      act(() => {
        store.push({ type: "snapshot", cards: [c], seq: 1, version: null });
        store.flush();
      });
    push(card("s1", { state: "waiting_input", assisted: true }));
    render(
      <SessionDetail
        store={store}
        id="s1"
        onClose={vi.fn()}
        onOpen={vi.fn()}
        fetcher={noEvents}
        terminalApi={api}
        createTerminal={async () => term}
        sharing={{
          setModel: vi.fn(),
          share: vi.fn(async () => 1),
          shared: vi.fn(async () => []),
          clearShared: vi.fn(),
          setAssisted: vi.fn(),
          setSandbox: vi.fn(),
        }}
      />,
    );
    await act(async () => {});
    expect(screen.getByRole("button", { name: "Terminal" }).getAttribute("aria-pressed")).toBe(
      "true",
    );
    expect(api.attach).toHaveBeenCalledTimes(1);
    expect(screen.getByLabelText("ASSISTED")).toBeTruthy();

    push(card("s1", { state: "waiting_input" }));
    await act(async () => {});
    expect(api.detach).toHaveBeenCalledWith("s1");
    expect(api.attach).toHaveBeenCalledTimes(2);
  });

  it("shares only the selected shell text with the assisted conversation", async () => {
    const { term, api } = fakes();
    term.selection = () => "2 tests failed";
    const share = vi.fn(async () => 1);
    const shared = vi.fn(async () => []);
    render(
      <SessionDetail
        store={storeWith(card("s1", { assisted: true, state: "waiting_input", task: "Run tests" }))}
        id="s1"
        onClose={vi.fn()}
        onOpen={vi.fn()}
        fetcher={noEvents}
        terminalApi={api}
        createTerminal={async () => term}
        sharing={{
          setModel: vi.fn(),
          share,
          shared,
          clearShared: vi.fn(),
          setAssisted: vi.fn(),
          setSandbox: vi.fn(),
        }}
      />,
    );
    await act(async () => {});
    expect(share).not.toHaveBeenCalled();

    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Share selection" }));
    });
    expect(share).toHaveBeenCalledExactlyOnceWith("s1", "terminal · Run tests", "2 tests failed");
  });

  it("explains that subagents have no terminal of their own", async () => {
    const { api } = fakes();
    render(
      <SessionDetail
        store={storeWith(card("s1"), card("s1:a", { parentId: "s1", rootId: "s1" }))}
        id="s1:a"
        onClose={vi.fn()}
        onOpen={vi.fn()}
        fetcher={noEvents}
        terminalApi={api}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Terminal" }));
    await act(async () => {});
    expect(screen.getByText(/Subagents run inside their parent's process/)).toBeTruthy();
    expect(api.attach).not.toHaveBeenCalled();
  });

  it("shows the session's controls and opens the restarted session", async () => {
    const store = new BoardStore();
    act(() => {
      store.push({
        type: "snapshot",
        cards: [card("s1", { state: "stopped" })],
        seq: 1,
        version: null,
      });
      store.flush();
    });
    const onOpen = vi.fn();
    render(
      <SessionDetail
        store={store}
        id="s1"
        onClose={vi.fn()}
        onOpen={onOpen}
        controls={{ stop: vi.fn(), restart: vi.fn(async () => "s9"), reply: vi.fn() }}
        fetcher={async () => ({ events: [], nextBefore: null })}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Restart" }));
    await act(async () => {});
    expect(onOpen).toHaveBeenCalledWith("s9");
  });

  it("offers a reply box only to a Claude, Codex or Grok conversation that is waiting for one", async () => {
    const reply = vi.fn(async () => undefined);
    const show = async (c: ReturnType<typeof card>) => {
      cleanup();
      const store = new BoardStore();
      act(() => {
        store.push({ type: "snapshot", cards: [c], seq: 1, version: null });
        store.flush();
      });
      render(
        <SessionDetail
          store={store}
          id={c.id}
          onClose={vi.fn()}
          onOpen={vi.fn()}
          controls={{ stop: vi.fn(), restart: vi.fn(), reply }}
          fetcher={async () => ({ events: [], nextBefore: null })}
        />,
      );
      await act(async () => {});
    };
    await show(card("s1", { state: "waiting_input" }));
    expect(screen.getByRole("form", { name: "Reply" })).toBeTruthy();
    for (const [id, agent] of [
      ["s6", "codex"],
      ["s7", "grok"],
    ] as const) {
      await show(card(id, { state: "waiting_input", agent }));
      expect(screen.getByRole("form", { name: "Reply" })).toBeTruthy();
    }

    for (const c of [
      card("s2", { state: "running" }),
      card("s3", { state: "done" }),
      card("s4", { state: "waiting_input", agent: "gemini" }),
      card("s5", { state: "waiting_input", agent: "claude", parentId: "s1" }),
    ]) {
      await show(c);
      expect(screen.queryByRole("form", { name: "Reply" })).toBeNull();
    }
  });

  it("sends the reply for this session through the controls", async () => {
    const reply = vi.fn(async () => undefined);
    const store = new BoardStore();
    act(() => {
      store.push({
        type: "snapshot",
        cards: [card("s1", { state: "waiting_input" })],
        seq: 1,
        version: null,
      });
      store.flush();
    });
    render(
      <SessionDetail
        store={store}
        id="s1"
        onClose={vi.fn()}
        onOpen={vi.fn()}
        controls={{ stop: vi.fn(), restart: vi.fn(), reply }}
        fetcher={async () => ({ events: [], nextBefore: null })}
      />,
    );
    fireEvent.change(screen.getByLabelText("Waiting for your reply"), {
      target: { value: "go on" },
    });
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Send" }));
    });
    expect(reply).toHaveBeenCalledWith("s1", "go on");
  });
});
