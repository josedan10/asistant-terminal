import { describe, expect, it } from "vitest";
import { loadInteraction, loadPane, PANE_DEFAULT } from "./interaction.ts";

describe("loadPane", () => {
  it("uses the default until a width has been saved", () => {
    const storage = { getItem: () => null };
    expect(loadPane(storage)).toBe(PANE_DEFAULT);
    expect(loadPane({ getItem: () => "" })).toBe(PANE_DEFAULT);
    expect(loadPane({ getItem: () => "nope" })).toBe(PANE_DEFAULT);
    expect(loadPane({ getItem: () => "320" })).toBe(320);
    expect(loadPane({ getItem: () => "10" })).toBe(220);
    expect(loadPane({ getItem: () => "9000" })).toBe(420);
  });
});

describe("loadInteraction", () => {
  it("leaves the pointer on unless it was turned off", () => {
    expect(loadInteraction({ getItem: () => null }).mouse).toBe(true);
    expect(loadInteraction({ getItem: () => "{" }).mouse).toBe(true);
    expect(loadInteraction({ getItem: () => JSON.stringify({ mouse: false }) }).mouse).toBe(false);
  });
});
