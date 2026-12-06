import { describe, expect, it } from "vitest";
import { isAddToChatKey, pickSelection, pickTarget } from "./addToChat.ts";

const key = (
  k: string,
  mods: Partial<Record<"metaKey" | "ctrlKey" | "altKey" | "shiftKey", boolean>>,
) => ({
  key: k,
  metaKey: false,
  ctrlKey: false,
  altKey: false,
  shiftKey: false,
  ...mods,
});

describe("isAddToChatKey", () => {
  it("is ⌘L and nothing else", () => {
    expect(isAddToChatKey(key("l", { metaKey: true }))).toBe(true);
    expect(isAddToChatKey(key("L", { metaKey: true }))).toBe(true);
    // Ctrl-L clears a shell; it must still reach the terminal.
    expect(isAddToChatKey(key("l", { ctrlKey: true }))).toBe(false);
    expect(isAddToChatKey(key("l", { metaKey: true, shiftKey: true }))).toBe(false);
    expect(isAddToChatKey(key("l", { metaKey: true, altKey: true }))).toBe(false);
    expect(isAddToChatKey(key("l", {}))).toBe(false);
    expect(isAddToChatKey(key("k", { metaKey: true }))).toBe(false);
  });
});

describe("pickSelection", () => {
  it("prefers the terminal, falls back to the page, and ignores whitespace", () => {
    expect(pickSelection("cargo error", "timeline text")).toEqual({
      text: "cargo error",
      from: "terminal",
    });
    expect(pickSelection("  ", "timeline text")).toEqual({
      text: "timeline text",
      from: "timeline",
    });
    expect(pickSelection("", " \n ")).toBeNull();
  });
});

describe("pickTarget", () => {
  const targets = [
    { id: "s2", label: "codex · newest" },
    { id: "s1", label: "claude · older" },
  ];

  it("uses the open conversation when it waits for a message", () => {
    expect(pickTarget("s1", true, targets)).toEqual({ id: "s1", label: "claude · older" });
  });

  it("otherwise uses the newest waiting conversation, or none", () => {
    expect(pickTarget("s9", false, targets)).toEqual({ id: "s2", label: "codex · newest" });
    expect(pickTarget("s9", false, [])).toBeNull();
  });
});
