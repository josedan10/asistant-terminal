import type { RemoteCard } from "@rook/protocol";
import { describe, expect, it } from "vitest";
import { Board } from "../site/board.js";

const card = (id: string, createdAt = 1, state = "running"): RemoteCard =>
  ({
    id,
    rootId: id,
    agent: "claude",
    state,
    createdAt,
    updatedAt: createdAt,
    tokens: {},
    costUsd: 0,
    costEstimatedUsd: 0,
    pendingApprovals: 0,
  }) as unknown as RemoteCard;

describe("Board", () => {
  it("builds from a snapshot and deltas, oldest first", () => {
    const b = new Board();
    expect(b.hasSnapshot()).toBe(false);
    expect(
      b.apply("m", {
        type: "snapshot",
        computerId: "m",
        seq: 1,
        cards: [card("b", 2), card("a", 1)],
      }),
    ).toBe(true);
    expect(b.cards().map((c) => c.id)).toEqual(["a", "b"]);
    expect(
      b.apply("m", {
        type: "delta",
        computerId: "m",
        seq: 2,
        cards: [card("c", 3), card("a", 1, "stopped")],
        removed: ["b"],
      }),
    ).toBe(true);
    expect(b.cards().map((c) => `${c.id}:${c.state}`)).toEqual(["a:stopped", "c:running"]);
  });

  it("ignores a delta before any snapshot, a stale one, and other computers", () => {
    const b = new Board();
    expect(
      b.apply("m", { type: "delta", computerId: "m", seq: 1, cards: [card("x")], removed: [] }),
    ).toBe(false);
    b.apply("m", { type: "snapshot", computerId: "m", seq: 5, cards: [card("a")] });
    expect(
      b.apply("m", { type: "delta", computerId: "m", seq: 5, cards: [card("x")], removed: ["a"] }),
    ).toBe(false);
    expect(b.apply("m", { type: "snapshot", computerId: "other", seq: 9, cards: [] })).toBe(false);
    expect(b.cards().map((c) => c.id)).toEqual(["a"]);
  });

  it("keeps the waiting approvals of the watched computer only", () => {
    const b = new Board();
    const item = {
      id: "ap",
      sessionId: "s",
      agent: "claude",
      tool: "Bash",
      action: "ls",
      risk: "low",
      canAllow: true,
      expiresAt: 1,
    } as const;
    expect(b.apply("m", { type: "approvals", computerId: "other", items: [item] })).toBe(false);
    expect(b.apply("m", { type: "approvals", computerId: "m", items: [item] })).toBe(true);
    expect(b.approvals()).toHaveLength(1);
  });
});
