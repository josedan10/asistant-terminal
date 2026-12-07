import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { BoardStore } from "./board.ts";
import { SessionDetail } from "./SessionDetail.tsx";
import type { SharedItem, SharingApi } from "./sharing.ts";
import type { TermHandle, TerminalApi } from "./terminal.ts";
import { card, stubLayout } from "./testing.ts";

stubLayout(800, 600, 22);

function sharingFake() {
  const items = new Map<string, SharedItem[]>();
  const api: SharingApi = {
    setModel: vi.fn(async () => undefined),
    setAssisted: vi.fn(async () => undefined),
    setSandbox: vi.fn(async () => undefined),
    share: vi.fn(async (id: string, source: string, text: string) => {
      const list = [...(items.get(id) ?? []), { source, chars: text.length }];
      items.set(id, list);
      return list.length;
    }),
    shared: vi.fn(async (id: string) => items.get(id) ?? []),
    clearShared: vi.fn(async () => undefined),
  };
  return api;
}

function term(selection: string): TermHandle {
  return {
    open: vi.fn(),
    write: vi.fn(),
    onData: () => ({ dispose: vi.fn() }),
    fit: vi.fn(),
    enableWebgl: vi.fn(),
    disableWebgl: vi.fn(),
    dispose: vi.fn(),
    selection: () => selection,
  };
}

const terminalApi: TerminalApi = {
  attach: vi.fn(async () => undefined),
  input: vi.fn(async () => undefined),
  detach: vi.fn(async () => undefined),
};

async function show(
  cards: ReturnType<typeof card>[],
  id: string,
  sharing: SharingApi,
  terminalText = "",
) {
  const store = new BoardStore();
  act(() => {
    store.push({ type: "snapshot", cards, seq: 1, version: null });
    store.flush();
  });
  render(
    <SessionDetail
      store={store}
      id={id}
      onClose={vi.fn()}
      onOpen={vi.fn()}
      controls={{ stop: vi.fn(), restart: vi.fn(), reply: vi.fn(async () => undefined) }}
      fetcher={async () => ({ events: [], nextBefore: null })}
      terminalApi={terminalApi}
      createTerminal={async () => term(terminalText)}
      sharing={sharing}
    />,
  );
  await act(async () => {});
}

const pressCmdL = async () => {
  await act(async () => {
    fireEvent.keyDown(window, { key: "l", metaKey: true });
  });
};

const note = () => screen.getByLabelText("add to chat").textContent ?? "";

describe("⌘L adds the highlighted text to the next message", () => {
  afterEach(() => {
    window.getSelection()?.removeAllRanges();
    cleanup();
  });

  it("sends the terminal selection into this conversation, lists it and focuses the reply", async () => {
    const sharing = sharingFake();
    await show(
      [card("s1", { state: "waiting_input", task: "fix build" })],
      "s1",
      sharing,
      "error[E0308]: mismatched types",
    );
    fireEvent.click(screen.getByRole("button", { name: "Terminal" }));
    await act(async () => {});

    await pressCmdL();

    expect(sharing.share).toHaveBeenCalledWith(
      "s1",
      "terminal · fix build",
      "error[E0308]: mismatched types",
    );
    expect(note()).toContain("Added 30 characters");
    expect(screen.getByText(/1 SHARED SELECTION/)).toBeTruthy();
    expect(screen.getByText("terminal · fix build · 30 characters")).toBeTruthy();
    expect(document.activeElement?.id).toBe("reply-text");
  });

  it("takes text highlighted on the page inside the session", async () => {
    const sharing = sharingFake();
    await show([card("s1", { state: "waiting_input", task: "fix build" })], "s1", sharing);
    const range = document.createRange();
    range.selectNodeContents(screen.getByText("fix build"));
    window.getSelection()?.addRange(range);

    await pressCmdL();

    expect(sharing.share).toHaveBeenCalledWith("s1", "timeline · fix build", "fix build");
  });

  it("sends from a busy session to the newest conversation that waits", async () => {
    const sharing = sharingFake();
    await show(
      [
        card("s1", { state: "running", task: "build" }),
        card("s2", { state: "waiting_input", task: "older", updatedAt: 1 }),
        card("s3", { state: "waiting_input", agent: "codex", task: "newer", updatedAt: 5 }),
      ],
      "s1",
      sharing,
      "panic at main.rs:4",
    );
    fireEvent.click(screen.getByRole("button", { name: "Terminal" }));
    await act(async () => {});

    await pressCmdL();

    expect(sharing.share).toHaveBeenCalledWith("s3", "terminal · build", "panic at main.rs:4");
    expect(note()).toContain("codex · newer");
  });

  it("explains when nothing is highlighted or nothing is waiting, and leaves Ctrl-L alone", async () => {
    const sharing = sharingFake();
    await show([card("s1", { state: "running" })], "s1", sharing);
    await pressCmdL();
    expect(note()).toContain("Highlight some text first");

    await act(async () => {
      fireEvent.keyDown(window, { key: "l", ctrlKey: true });
    });
    const range = document.createRange();
    range.selectNodeContents(screen.getByRole("button", { name: "Timeline" }));
    window.getSelection()?.addRange(range);
    await pressCmdL();
    expect(note()).toContain("No conversation is waiting");
    expect(sharing.share).not.toHaveBeenCalled();
  });

  it("shows the daemon's refusal", async () => {
    const sharing = sharingFake();
    sharing.share = vi.fn(async () => {
      throw "shared text would pass 100000 characters";
    });
    await show([card("s1", { state: "waiting_input" })], "s1", sharing, "x");
    fireEvent.click(screen.getByRole("button", { name: "Terminal" }));
    await act(async () => {});
    await pressCmdL();
    expect(screen.getByRole("alert", { name: "add to chat" }).textContent).toContain(
      "100000 characters",
    );
  });
});
