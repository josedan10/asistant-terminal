import { describe, expect, it, vi } from "vitest";
import { BoardStore, INITIAL, navOrder, reduce, rootOf, rootsByCwd, watchBoard } from "./board.ts";
import { card } from "./testing.ts";

describe("reduce", () => {
  it("a snapshot replaces the board and drops malformed cards", () => {
    const s = reduce(INITIAL, {
      type: "snapshot",
      cards: [card("s1"), { state: "running" }, "x", { ...card("s2"), children: ["a", 3] }],
      seq: 4,
      version: "0.0.9",
    });
    expect(s.connection).toBe("online");
    expect(s.version).toBe("0.0.9");
    expect([...s.cards.keys()]).toEqual(["s1", "s2"]);
    expect(s.cards.get("s2")?.children).toEqual(["a"]);
  });

  it("deltas update and remove cards, keeping unchanged ones identical", () => {
    const a = reduce(INITIAL, {
      type: "snapshot",
      cards: [card("s1"), card("s2")],
      seq: 1,
      version: null,
    });
    const b = reduce(a, {
      type: "delta",
      cards: [card("s2", { state: "done" })],
      removed: ["s1"],
    });
    expect([...b.cards.keys()]).toEqual(["s2"]);
    expect(b.cards.get("s2")?.state).toBe("done");
    const c = reduce(b, { type: "delta", cards: [card("s3")], removed: [] });
    expect(c.cards.get("s2")).toBe(b.cards.get("s2"));
  });

  it("offline keeps the last board and records the error", () => {
    const a = reduce(INITIAL, { type: "snapshot", cards: [card("s1")], seq: 1, version: null });
    const b = reduce(a, { type: "offline", error: "rpc error" });
    expect(b.connection).toBe("offline");
    expect(b.error).toBe("rpc error");
    expect(b.cards.size).toBe(1);
  });
});

describe("BoardStore", () => {
  it("applies a burst of messages in one flush per frame", () => {
    let frame: (() => void) | null = null;
    const store = new BoardStore((flush) => {
      frame = flush;
      return () => {
        frame = null;
      };
    });
    const listener = vi.fn();
    store.subscribe(listener);
    store.push({ type: "snapshot", cards: [card("s1")], seq: 1, version: null });
    for (let i = 0; i < 50; i++) {
      store.push({ type: "delta", cards: [card("s1", { step: `step ${i}` })], removed: [] });
    }
    expect(listener).not.toHaveBeenCalled();
    expect(frame).not.toBeNull();
    (frame as unknown as () => void)();
    expect(listener).toHaveBeenCalledTimes(1);
    expect(store.getSnapshot().cards.get("s1")?.step).toBe("step 49");
  });

  it("dispose cancels the scheduled frame", () => {
    const cancel = vi.fn();
    const store = new BoardStore(() => cancel);
    store.push({ type: "offline", error: null });
    store.dispose();
    expect(cancel).toHaveBeenCalledOnce();
  });
});

describe("watchBoard", () => {
  it("feeds channel messages into the store and reports a failed start", async () => {
    const store = new BoardStore(() => () => undefined);
    const channel = { onmessage: (_: unknown) => undefined } as never as {
      onmessage: (m: unknown) => void;
    };
    const call = vi.fn(async () => undefined);
    await watchBoard(store, call as never, () => channel as never);
    expect(call).toHaveBeenCalledWith("board_watch", { onEvent: channel });
    channel.onmessage({ type: "offline", error: null });
    store.flush();
    expect(store.getSnapshot().connection).toBe("offline");

    const failing = new BoardStore(() => () => undefined);
    await watchBoard(
      failing,
      (async () => {
        throw new Error("no backend");
      }) as never,
      () => ({ onmessage: null }) as never,
    );
    failing.flush();
    expect(failing.getSnapshot().error).toContain("no backend");
  });
});

describe("rootsByCwd", () => {
  it("groups roots by project, newest first, and leaves subagents to their parents", () => {
    const cards = new Map(
      [
        card("a", { cwd: "/x", updatedAt: 5 }),
        card("a:1", { cwd: "/x", parentId: "a", rootId: "a", updatedAt: 9 }),
        card("b", { cwd: "/y", updatedAt: 7 }),
        card("c", { cwd: "/x", updatedAt: 2 }),
        card("orphan", { cwd: "/y", parentId: "gone", updatedAt: 1 }),
      ].map((c) => [c.id, c]),
    );
    expect(rootsByCwd(cards)).toEqual([
      ["/y", ["b", "orphan"]],
      ["/x", ["a", "c"]],
    ]);
  });
});

describe("navOrder and rootOf", () => {
  const cards = new Map(
    [
      card("r1", { children: ["r1:a"] }),
      card("r1:a", { parentId: "r1", children: ["r1:b", "r1"] }),
      card("r1:b", { parentId: "r1:a" }),
      card("r2"),
    ].map((c) => [c.id, c]),
  );
  it("lists each root then its subagents depth first, cutting cycles", () => {
    expect(navOrder(cards, ["r1", "r2"])).toEqual(["r1", "r1:a", "r1:b", "r2"]);
  });
  it("finds the root a subagent sits under", () => {
    expect(rootOf(cards, "r1:b")).toBe("r1");
    expect(rootOf(cards, "r2")).toBe("r2");
    expect(rootOf(cards, "gone")).toBe("gone");
  });
});
