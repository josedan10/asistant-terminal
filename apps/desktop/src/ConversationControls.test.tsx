import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ConversationControls } from "./ConversationControls.tsx";
import type { LauncherApi, Models } from "./launcher.ts";
import { conversationTargets } from "./SessionDetail.tsx";
import type { SharingApi } from "./sharing.ts";
import { card } from "./testing.ts";

const models: Models = {
  claude: [{ id: "claude-opus-5-5", label: "Opus 5.5", source: "builtin" }],
  codex: [],
  grok: [],
  antigravity: [],
};

function sharing(items: { source: string; chars: number }[] = []): SharingApi & {
  setModel: ReturnType<typeof vi.fn>;
  clearShared: ReturnType<typeof vi.fn>;
  setAssisted: ReturnType<typeof vi.fn>;
  setSandbox: ReturnType<typeof vi.fn>;
} {
  return {
    setModel: vi.fn(async () => undefined),
    share: vi.fn(async () => 1),
    shared: vi.fn(async () => items),
    clearShared: vi.fn(async () => undefined),
    setAssisted: vi.fn(async () => undefined),
    setSandbox: vi.fn(async () => undefined),
  };
}

const launcher: Pick<LauncherApi, "models"> = { models: async () => models };

describe("ConversationControls", () => {
  afterEach(cleanup);

  it("switches the model for the next message, and goes back to the default", async () => {
    const api = sharing();
    render(
      <ConversationControls id="s1" agent="claude" version={1} sharing={api} launcher={launcher} />,
    );
    const select = await screen.findByLabelText("model for the next message");
    await waitFor(() => expect(screen.getByRole("option", { name: "Opus 5.5" })).toBeTruthy());
    await act(async () => fireEvent.change(select, { target: { value: "claude-opus-5-5" } }));
    expect(api.setModel).toHaveBeenLastCalledWith("s1", "claude-opus-5-5");
    expect(screen.getByText("Next message runs on claude-opus-5-5.")).toBeTruthy();
    await act(async () => fireEvent.change(select, { target: { value: "" } }));
    expect(api.setModel).toHaveBeenLastCalledWith("s1", null);
  });

  it("lets a codex conversation edit its folder from the next message, and only codex", async () => {
    const api = sharing();
    const { rerender } = render(
      <ConversationControls id="s1" agent="codex" version={1} sharing={api} launcher={launcher} />,
    );
    const select = screen.getByLabelText("what codex may touch");
    await act(async () => fireEvent.change(select, { target: { value: "workspace-write" } }));
    expect(api.setSandbox).toHaveBeenLastCalledWith("s1", "workspace-write");
    expect(screen.getByText("Next message may edit files in this session's folder.")).toBeTruthy();

    api.setSandbox.mockRejectedValueOnce("session s1 is not waiting for a reply");
    await act(async () => fireEvent.change(select, { target: { value: "read-only" } }));
    expect(screen.getByRole("alert").textContent).toContain("not waiting");

    rerender(
      <ConversationControls id="s1" agent="claude" version={1} sharing={api} launcher={launcher} />,
    );
    expect(screen.queryByLabelText("what codex may touch")).toBeNull();
  });

  it("shows what is shared with the next message and clears it", async () => {
    const api = sharing([{ source: "terminal · cargo test", chars: 120 }]);
    render(<ConversationControls id="s1" agent="codex" version={2} sharing={api} />);
    expect(await screen.findByText(/1 SHARED SELECTION WITH YOUR NEXT MESSAGE/)).toBeTruthy();
    expect(screen.getByText("terminal · cargo test · 120 characters")).toBeTruthy();
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Clear" })));
    expect(api.clearShared).toHaveBeenCalledWith("s1");
    await waitFor(() => expect(screen.queryByText(/SHARED SELECTION/)).toBeNull());
  });

  it("turns assisted mode on for a running conversation, and off again", async () => {
    const api = sharing();
    const { rerender } = render(
      <ConversationControls id="s1" agent="claude" version={1} sharing={api} assisted={false} />,
    );
    const box = screen.getByLabelText("ASSISTED") as HTMLInputElement;
    expect(box.checked).toBe(false);
    await act(async () => fireEvent.click(box));
    expect(api.setAssisted).toHaveBeenLastCalledWith("s1", true);
    expect(box.checked).toBe(true);
    expect(screen.getByText(/only reads, explains and suggests/)).toBeTruthy();

    // The card catches up, then the person turns it off.
    rerender(
      <ConversationControls id="s1" agent="claude" version={2} sharing={api} assisted={true} />,
    );
    expect(box.checked).toBe(true);
    await act(async () => fireEvent.click(box));
    expect(api.setAssisted).toHaveBeenLastCalledWith("s1", false);
    expect(box.checked).toBe(false);
  });

  it("keeps the choice where it was and says why when the daemon refuses", async () => {
    const api = sharing();
    api.setAssisted.mockRejectedValue("wait until the agent's turn ends");
    render(<ConversationControls id="s1" agent="codex" version={1} sharing={api} />);
    const box = screen.getByLabelText("ASSISTED") as HTMLInputElement;
    await act(async () => fireEvent.click(box));
    expect(box.checked).toBe(false);
    expect(screen.getByRole("alert").textContent).toContain("wait until the agent's turn ends");
  });

  it("offers no model choice for Grok, which picks its own", () => {
    render(<ConversationControls id="s1" agent="grok" version={1} sharing={sharing()} />);
    expect(screen.queryByLabelText("model for the next message")).toBeNull();
  });
});

describe("conversationTargets", () => {
  it("lists only the conversations waiting for a message, newest first", () => {
    const cards = new Map([
      ["a", card("a", { agent: "claude", state: "waiting_input", updatedAt: 5, task: "fix it" })],
      ["b", card("b", { agent: "codex", state: "running", updatedAt: 9 })],
      ["c", card("c", { agent: "claude", state: "waiting_input", updatedAt: 7, parentId: "a" })],
      ["d", card("d", { agent: "grok", state: "waiting_input", updatedAt: 6 })],
    ]);
    expect(conversationTargets(cards)).toEqual([
      { id: "d", label: "grok · d" },
      { id: "a", label: "claude · fix it" },
    ]);
  });
});
