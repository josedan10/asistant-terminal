import { act, cleanup, render } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { BoardStore } from "./board.ts";
import {
  diff,
  loadPrefs,
  NO_PREFS,
  type Notifier,
  type Prefs,
  savePrefs,
  useNotifications,
} from "./notifications.ts";
import { card } from "./testing.ts";

const ALL: Prefs = { approval: true, finished: true, errored: true };
const board = (...cards: ReturnType<typeof card>[]) => new Map(cards.map((c) => [c.id, c]));

describe("diff", () => {
  it("notifies when an approval starts waiting", () => {
    const n = diff(
      board(card("s1")),
      board(card("s1", { pendingApprovals: 1, task: "fix bug" })),
      ALL,
    );
    expect(n).toEqual([
      { kind: "approval", id: "s1", title: "claude needs approval", body: "fix bug" },
    ]);
  });

  it("does not repeat for the same pending count, and fires again when it grows", () => {
    const waiting = board(card("s1", { pendingApprovals: 1 }));
    expect(diff(waiting, waiting, ALL)).toEqual([]);
    expect(diff(waiting, board(card("s1", { pendingApprovals: 2 })), ALL)).toHaveLength(1);
  });

  it("notifies on done and failed, not on stopped", () => {
    const run = board(card("a"), card("b"), card("c"));
    const n = diff(
      run,
      board(
        card("a", { state: "done" }),
        card("b", { state: "failed" }),
        card("c", { state: "stopped" }),
      ),
      ALL,
    );
    expect(n.map((x) => [x.id, x.kind])).toEqual([
      ["a", "finished"],
      ["b", "errored"],
    ]);
  });

  it("ignores subagents and sessions that were already finished", () => {
    const n = diff(
      board(card("s1", { state: "done" })),
      board(
        card("s1", { state: "done" }),
        card("s1:a", { parentId: "s1", rootId: "s1", pendingApprovals: 1 }),
      ),
      ALL,
    );
    expect(n).toEqual([]);
  });

  it("a session that appears already waiting gets an approval notice but no finish notice", () => {
    const n = diff(
      board(),
      board(card("s2", { pendingApprovals: 1, state: "needs_approval" })),
      ALL,
    );
    expect(n.map((x) => x.kind)).toEqual(["approval"]);
  });

  it("respects each preference, and nothing is on by default", () => {
    const after = board(card("s1", { state: "done", pendingApprovals: 1 }));
    const before = board(card("s1"));
    expect(diff(before, after, NO_PREFS)).toEqual([]);
    expect(diff(before, after, { ...NO_PREFS, finished: true }).map((x) => x.kind)).toEqual([
      "finished",
    ]);
  });

  it("uses the session id when there is no task, never agent output", () => {
    const n = diff(
      board(card("s1")),
      board(card("s1", { state: "done", lastError: "secret" })),
      ALL,
    );
    expect(n[0]?.body).toBe("s1");
    expect(JSON.stringify(n)).not.toContain("secret");
  });
});

describe("preferences", () => {
  it("round-trip, default to off and survive broken storage", () => {
    const mem = new Map<string, string>();
    const storage = {
      getItem: (k: string) => mem.get(k) ?? null,
      setItem: (k: string, v: string) => void mem.set(k, v),
    };
    expect(loadPrefs(storage)).toEqual(NO_PREFS);
    savePrefs({ approval: true, finished: false, errored: true }, storage);
    expect(loadPrefs(storage)).toEqual({ approval: true, finished: false, errored: true });
    mem.set("rook.notifications", "{not json");
    expect(loadPrefs(storage)).toEqual(NO_PREFS);
    const broken = {
      getItem: () => {
        throw new Error("blocked");
      },
      setItem: () => {
        throw new Error("blocked");
      },
    };
    expect(loadPrefs(broken)).toEqual(NO_PREFS);
    expect(() => savePrefs(ALL, broken)).not.toThrow();
  });
});

function Probe({
  store,
  prefs,
  notifier,
  focused,
}: {
  store: BoardStore;
  prefs: Prefs;
  notifier: Notifier;
  focused: () => boolean;
}) {
  useNotifications(store, prefs, notifier, focused);
  return null;
}

describe("useNotifications", () => {
  afterEach(cleanup);

  function setup(focused = false, granted = true) {
    const store = new BoardStore(() => () => undefined);
    const notifier: Notifier = {
      granted: vi.fn(async () => granted),
      request: vi.fn(async () => granted),
      send: vi.fn(),
    };
    render(<Probe store={store} prefs={ALL} notifier={notifier} focused={() => focused} />);
    const snap = (...cards: ReturnType<typeof card>[]) => {
      act(() => {
        store.push({ type: "snapshot", cards, seq: 1, version: null });
        store.flush();
      });
    };
    return { notifier, snap };
  }

  it("treats the first snapshot as the baseline, then notifies on change", async () => {
    const { notifier, snap } = setup();
    snap(card("s1", { pendingApprovals: 1 }));
    await act(async () => {});
    expect(notifier.send).not.toHaveBeenCalled();
    snap(card("s1", { state: "done" }));
    await act(async () => {});
    expect(notifier.send).toHaveBeenCalledWith({ title: "claude finished", body: "s1" });
  });

  it("stays quiet while the window is focused", async () => {
    const { notifier, snap } = setup(true);
    snap(card("s1"));
    snap(card("s1", { state: "done" }));
    await act(async () => {});
    expect(notifier.send).not.toHaveBeenCalled();
  });

  it("sends nothing without OS permission", async () => {
    const { notifier, snap } = setup(false, false);
    snap(card("s1"));
    snap(card("s1", { state: "failed" }));
    await act(async () => {});
    expect(notifier.send).not.toHaveBeenCalled();
  });
});
