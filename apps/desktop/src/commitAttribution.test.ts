import { describe, expect, it } from "vitest";
import { COAUTHOR_DEFAULT, loadCoauthor, saveCoauthor } from "./commitAttribution.ts";

describe("the co-author setting", () => {
  it("is on until it is turned off", () => {
    expect(COAUTHOR_DEFAULT).toBe(true);
    expect(loadCoauthor({ getItem: () => null })).toBe(true);
    expect(loadCoauthor({ getItem: () => "maybe" })).toBe(true);
    expect(loadCoauthor({ getItem: () => "false" })).toBe(false);
    expect(loadCoauthor({ getItem: () => "true" })).toBe(true);
  });

  it("is kept as saved", () => {
    const store = new Map<string, string>();
    const storage = {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => void store.set(k, v),
    };
    saveCoauthor(false, storage);
    expect(loadCoauthor(storage)).toBe(false);
    saveCoauthor(true, storage);
    expect(loadCoauthor(storage)).toBe(true);
  });
});
