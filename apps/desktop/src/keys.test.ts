import { describe, expect, it } from "vitest";
import { EMPTY_KEYS, type KeyInput, reduceKey } from "./keys.ts";

const key = (k: string, extra: Partial<KeyInput> = {}): KeyInput => ({
  key: k,
  ctrl: false,
  meta: false,
  alt: false,
  ...extra,
});

describe("reduceKey", () => {
  it("moves by one and by a count", () => {
    expect(reduceKey(EMPTY_KEYS, key("j"), 0).action).toEqual({ type: "move", by: 1 });
    const down = reduceKey(reduceKey(EMPTY_KEYS, key("4"), 0).state, key("j"), 10);
    expect(down.action).toEqual({ type: "move", by: 4 });
    expect(down.state.count).toBe("");
    expect(reduceKey({ count: "4", prefix: "", at: 0 }, key("k"), 10).action).toEqual({
      type: "move",
      by: -4,
    });
  });

  it("treats gg as the first row and a count as that row", () => {
    const once = reduceKey(EMPTY_KEYS, key("g"), 0);
    expect(once.action).toEqual({ type: "idle" });
    expect(once.prevent).toBe(true);
    expect(reduceKey(once.state, key("g"), 100).action).toEqual({ type: "goto", where: "first" });
    const counted = reduceKey(reduceKey(EMPTY_KEYS, key("2"), 0).state, key("g"), 10);
    expect(reduceKey(counted.state, key("g"), 20).action).toEqual({ type: "goto", where: 2 });
  });

  it("drops a stale g leader and then runs the next key", () => {
    const held = reduceKey(EMPTY_KEYS, key("g"), 0);
    expect(reduceKey(held.state, key("j"), 100).action).toEqual({ type: "move", by: 1 });
    expect(reduceKey(held.state, key("j"), 2_000).action).toEqual({ type: "move", by: 1 });
  });

  it("goes to the last row with G, or a numbered row with a count", () => {
    expect(reduceKey(EMPTY_KEYS, key("G"), 0).action).toEqual({ type: "goto", where: "last" });
    const counted = reduceKey(EMPTY_KEYS, key("3"), 0);
    expect(reduceKey(counted.state, key("G"), 10).action).toEqual({ type: "goto", where: 3 });
  });

  it("opens, closes, and pages", () => {
    expect(reduceKey(EMPTY_KEYS, key("Enter"), 0).action).toEqual({ type: "open" });
    expect(reduceKey(EMPTY_KEYS, key("h"), 0).action).toEqual({ type: "close" });
    expect(reduceKey(EMPTY_KEYS, key("d", { ctrl: true }), 0).action).toEqual({
      type: "page",
      by: 8,
    });
    expect(reduceKey(EMPTY_KEYS, key("u", { ctrl: true }), 0).action).toEqual({
      type: "page",
      by: -8,
    });
    expect(reduceKey(EMPTY_KEYS, key("f", { ctrl: true }), 0).action).toEqual({
      type: "page",
      by: 16,
    });
  });

  it("zooms and changes focus after Ctrl-w", () => {
    const leader = reduceKey(EMPTY_KEYS, key("w", { ctrl: true }), 0);
    expect(leader.prevent).toBe(true);
    expect(reduceKey(leader.state, key(">"), 10).action).toEqual({ type: "zoom", to: "in" });
    expect(reduceKey(leader.state, key("<"), 10).action).toEqual({ type: "zoom", to: "out" });
    expect(reduceKey(leader.state, key("="), 10).action).toEqual({ type: "zoom", to: "board" });
    expect(reduceKey(leader.state, key("h"), 10).action).toEqual({ type: "close" });
    expect(reduceKey(leader.state, key("w", { ctrl: true }), 10).action).toEqual({
      type: "cycle-pane",
    });
    expect(reduceKey(leader.state, key("w"), 10).action).toEqual({ type: "cycle-pane" });
  });

  it("leaves command chords and bare modifiers alone", () => {
    expect(reduceKey(EMPTY_KEYS, key("k", { meta: true }), 0).prevent).toBe(false);
    expect(reduceKey(EMPTY_KEYS, key("Control"), 0).action).toEqual({ type: "idle" });
    expect(reduceKey(EMPTY_KEYS, key("?"), 0).action).toEqual({ type: "help" });
  });

  it("zooms the teams canvas with + and = in and - out, and keeps Ctrl-w - for agent zoom", () => {
    expect(reduceKey(EMPTY_KEYS, key("+"), 0).action).toEqual({ type: "canvas-zoom", by: 1 });
    expect(reduceKey(EMPTY_KEYS, key("="), 0).action).toEqual({ type: "canvas-zoom", by: 1 });
    expect(reduceKey(EMPTY_KEYS, key("-"), 0).action).toEqual({ type: "canvas-zoom", by: -1 });
    const w = reduceKey(EMPTY_KEYS, key("w", { ctrl: true }), 0);
    expect(reduceKey(w.state, key("-"), 10).action).toEqual({ type: "zoom", to: "out" });
    expect(reduceKey(w.state, key("="), 10).action).toEqual({ type: "zoom", to: "board" });
  });
});
