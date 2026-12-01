import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { CommandBar } from "./CommandBar.tsx";
import type { Command } from "./commands.ts";

const cmds = (): Command[] => [
  { id: "new", label: "New session", run: vi.fn() },
  { id: "board", label: "Show board and plans", run: vi.fn() },
  { id: "open:s1", label: "Open claude: fix login", run: vi.fn() },
];

describe("CommandBar", () => {
  afterEach(cleanup);

  it("focuses the input and lists every command", () => {
    render(<CommandBar commands={cmds()} onClose={vi.fn()} />);
    expect(document.activeElement).toBe(screen.getByLabelText("command"));
    expect(screen.getAllByRole("button")).toHaveLength(3);
  });

  it("narrows as you type, and Enter runs the best match then closes", () => {
    const list = cmds();
    const onClose = vi.fn();
    render(<CommandBar commands={list} onClose={onClose} />);
    const input = screen.getByLabelText("command");
    fireEvent.change(input, { target: { value: "login" } });
    expect(screen.getAllByRole("button")).toHaveLength(1);
    fireEvent.keyDown(input, { key: "Enter" });
    expect(list[2]?.run).toHaveBeenCalledOnce();
    expect(onClose).toHaveBeenCalledOnce();
  });

  it("moves with the arrow keys within the list bounds", () => {
    const list = cmds();
    render(<CommandBar commands={list} onClose={vi.fn()} />);
    const input = screen.getByLabelText("command");
    fireEvent.keyDown(input, { key: "ArrowDown" });
    fireEvent.keyDown(input, { key: "ArrowDown" });
    fireEvent.keyDown(input, { key: "ArrowDown" });
    fireEvent.keyDown(input, { key: "ArrowUp" });
    fireEvent.keyDown(input, { key: "Enter" });
    expect(list[1]?.run).toHaveBeenCalledOnce();
  });

  it("Escape closes without running anything", () => {
    const list = cmds();
    const onClose = vi.fn();
    render(<CommandBar commands={list} onClose={onClose} />);
    fireEvent.keyDown(screen.getByLabelText("command"), { key: "Escape" });
    expect(onClose).toHaveBeenCalledOnce();
    expect(list.every((c) => !vi.mocked(c.run).mock.calls.length)).toBe(true);
  });

  it("says so when nothing matches and Enter does nothing", () => {
    const onClose = vi.fn();
    render(<CommandBar commands={cmds()} onClose={onClose} />);
    const input = screen.getByLabelText("command");
    fireEvent.change(input, { target: { value: "zzzz" } });
    expect(screen.getByText("No match.")).toBeTruthy();
    fireEvent.keyDown(input, { key: "Enter" });
    expect(onClose).not.toHaveBeenCalled();
  });

  it("runs a command on click", () => {
    const list = cmds();
    render(<CommandBar commands={list} onClose={vi.fn()} />);
    fireEvent.click(screen.getByRole("button", { name: "New session" }));
    expect(list[0]?.run).toHaveBeenCalledOnce();
  });
});
