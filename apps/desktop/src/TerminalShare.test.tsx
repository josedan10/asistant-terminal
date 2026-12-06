import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { TerminalView } from "./TerminalView.tsx";
import type { TermHandle, TerminalApi } from "./terminal.ts";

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

const api: TerminalApi = {
  attach: vi.fn(async () => undefined),
  input: vi.fn(async () => undefined),
  detach: vi.fn(async () => undefined),
};

describe("TerminalView sharing", () => {
  afterEach(cleanup);

  it("shares the selected text into the chosen conversation", async () => {
    const onShare = vi.fn(async () => undefined);
    render(
      <TerminalView
        sessionId="s9"
        api={api}
        create={async () => term("error[E0308]: mismatched types")}
        shareTargets={[
          { id: "s1", label: "claude · fix it" },
          { id: "s2", label: "codex · review" },
        ]}
        onShare={onShare}
      />,
    );
    await act(async () => undefined);
    fireEvent.change(screen.getByLabelText("share target"), { target: { value: "s2" } });
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Share selection" })));
    expect(onShare).toHaveBeenCalledWith("s2", "error[E0308]: mismatched types");
    expect(screen.getByRole("status").textContent).toContain("Shared 30 characters.");
  });

  it("asks for a selection first, and says so when no conversation is waiting", async () => {
    const onShare = vi.fn(async () => undefined);
    render(
      <TerminalView
        sessionId="s9"
        api={api}
        create={async () => term("   ")}
        shareTargets={[{ id: "s1", label: "claude · fix it" }]}
        onShare={onShare}
      />,
    );
    await act(async () => undefined);
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Share selection" })));
    expect(onShare).not.toHaveBeenCalled();
    expect(screen.getByRole("status").textContent).toContain("Select some text");
  });

  it("explains itself when there is nowhere to share to", async () => {
    render(
      <TerminalView
        sessionId="s9"
        api={api}
        create={async () => term("x")}
        shareTargets={[]}
        onShare={vi.fn()}
      />,
    );
    await act(async () => undefined);
    expect(
      screen.getByText("Selections go to a conversation that is waiting for a message."),
    ).toBeTruthy();
  });
});
