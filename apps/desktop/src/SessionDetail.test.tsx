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

  it("starts on the timeline and mounts the terminal only while its tab is open", async () => {
    const { term, api } = fakes();
    const onClose = vi.fn();
    render(
      <SessionDetail
        store={storeWith(card("s1", { task: "fix it" }))}
        id="s1"
        onClose={onClose}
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

  it("explains that subagents have no terminal of their own", async () => {
    const { api } = fakes();
    render(
      <SessionDetail
        store={storeWith(card("s1"), card("s1:a", { parentId: "s1", rootId: "s1" }))}
        id="s1:a"
        onClose={vi.fn()}
        fetcher={noEvents}
        terminalApi={api}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Terminal" }));
    await act(async () => {});
    expect(screen.getByText(/Subagents run inside their parent's process/)).toBeTruthy();
    expect(api.attach).not.toHaveBeenCalled();
  });
});
