import { describe, expect, it } from "vitest";
import { describeError } from "./errors.ts";

describe("describeError", () => {
  it("names where an error happened, not only what", () => {
    const e = new TypeError("Attempted to assign to readonly property.");
    e.stack = [
      `open@${location.origin}/src/xterm.ts:30:12`,
      `@${location.origin}/node_modules/.vite/deps/@xterm_xterm.js?v=1:99:4`,
      "promiseReactionJob@[native code]",
    ].join("\n");
    const text = describeError(e);
    expect(text.split("\n")[0]).toBe("TypeError: Attempted to assign to readonly property.");
    expect(text).toContain("at open@src/xterm.ts:30:12");
    expect(text).not.toContain(location.origin);
    expect(text).toContain("promiseReactionJob@[native code]");
  });

  it("does not repeat the message when the engine puts it first in the stack", () => {
    const e = new Error("boom");
    e.stack = `Error: boom\n    at run (file.js:1:1)`;
    const lines = describeError(e).split("\n");
    expect(lines).toEqual(["Error: boom", "  at run (file.js:1:1)"]);
  });

  it("keeps only the first few frames", () => {
    const e = new Error("deep");
    e.stack = Array.from({ length: 30 }, (_, i) => `f${i}@x.js:${i}:1`).join("\n");
    expect(describeError(e).split("\n")).toHaveLength(6);
    expect(describeError(e, 2).split("\n")).toHaveLength(3);
  });

  it("copes with what is not an error, or has no stack", () => {
    expect(describeError("plain text")).toBe("plain text");
    expect(describeError(42)).toBe("42");
    const e = new Error("no stack");
    e.stack = undefined;
    expect(describeError(e)).toBe("Error: no stack");
  });
});
