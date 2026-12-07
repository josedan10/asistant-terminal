import { describe, expect, it, vi } from "vitest";
import { type Actions, buildCommands, filter, score } from "./commands.ts";
import { card } from "./testing.ts";

const actions = (): Actions => ({
  openSession: vi.fn(),
  stopSession: vi.fn(),
  newSession: vi.fn(),
  newTerminal: vi.fn(),
  reviewApprovals: vi.fn(),
  showBoard: vi.fn(),
  showShortcuts: vi.fn(),
});
const board = (...cards: ReturnType<typeof card>[]) => new Map(cards.map((c) => [c.id, c]));

describe("score", () => {
  it("needs every character in order, ignoring case", () => {
    expect(score("nws", "New session")).not.toBeNull();
    expect(score("NEW", "new session")).not.toBeNull();
    expect(score("xyz", "New session")).toBeNull();
    expect(score("sew", "New session")).toBeNull();
  });

  it("prefers consecutive and word-start matches", () => {
    const tight = score("new", "New session") as number;
    const loose = score("new", "Open a new thing") as number;
    expect(tight).toBeGreaterThan(loose);
    expect(score("", "anything")).toBe(0);
  });
});

describe("filter", () => {
  const cmds = buildCommands(board(card("s1", { task: "fix login", updatedAt: 5 })), actions());

  it("returns everything for an empty query in menu order", () => {
    expect(filter(cmds, "").map((c) => c.id)).toEqual(cmds.map((c) => c.id));
  });

  it("ranks the best match first and drops non-matches", () => {
    expect(filter(cmds, "stop")[0]?.id).toBe("stop:s1");
    expect(filter(cmds, "zzzz")).toEqual([]);
  });
});

describe("buildCommands", () => {
  it("offers open for every root and stop only while running; subagents are left out", () => {
    const a = actions();
    const cmds = buildCommands(
      board(
        card("s1", { task: "a", updatedAt: 1 }),
        card("s2", { task: "b", state: "done", updatedAt: 2 }),
        card("s1:x", { parentId: "s1", rootId: "s1" }),
      ),
      a,
    );
    const ids = cmds.map((c) => c.id);
    expect(ids).toEqual(["new", "terminal", "board", "keys", "open:s2", "open:s1", "stop:s1"]);
    cmds.find((c) => c.id === "keys")?.run();
    expect(a.showShortcuts).toHaveBeenCalled();
    cmds.find((c) => c.id === "stop:s1")?.run();
    cmds.find((c) => c.id === "open:s2")?.run();
    expect(a.stopSession).toHaveBeenCalledWith("s1");
    expect(a.openSession).toHaveBeenCalledWith("s2");
  });

  it("offers the approvals review only when something is waiting", () => {
    expect(buildCommands(board(card("s1")), actions()).some((c) => c.id === "approvals")).toBe(
      false,
    );
    const waiting = buildCommands(board(card("s1", { pendingApprovals: 1 })), actions());
    expect(waiting.some((c) => c.id === "approvals")).toBe(true);
  });
});

describe("New terminal", () => {
  it("is offered, found by typing, and starts a terminal", () => {
    const a = actions();
    const cmds = buildCommands(board(), a);
    expect(cmds.map((c) => c.id).slice(0, 2)).toEqual(["new", "terminal"]);
    const found = filter(cmds, "terminal")[0];
    expect(found?.label).toBe("New terminal");
    found?.run();
    expect(a.newTerminal).toHaveBeenCalledOnce();
  });
});
