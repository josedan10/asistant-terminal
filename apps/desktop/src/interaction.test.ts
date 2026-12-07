import { describe, expect, it, vi } from "vitest";
import {
  clampZoom,
  loadInteraction,
  loadPane,
  loadSplit,
  loadZoom,
  PANE_DEFAULT,
  SPLIT_DEFAULT,
  SPLIT_MAX,
  saveSplit,
  saveZoom,
} from "./interaction.ts";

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

describe("zoom", () => {
  it("defaults to overview and clamps what was saved", () => {
    expect(loadZoom({ getItem: () => null })).toBe(0);
    expect(loadZoom({ getItem: () => "nope" })).toBe(0);
    expect(loadZoom({ getItem: () => "1" })).toBe(1);
    expect(loadZoom({ getItem: () => "9" })).toBe(1);
    expect(loadZoom({ getItem: () => "-3" })).toBe(0);
    expect(clampZoom(Number.NaN)).toBe(0);
  });

  it("saves a clamped step", () => {
    const set = vi.fn();
    saveZoom(7, { setItem: set });
    expect(set).toHaveBeenCalledWith("rook.teamsZoom", "1");
  });
});

describe("split", () => {
  it("defaults, clamps what was saved, and saves a clamped fraction", () => {
    expect(loadSplit({ getItem: () => null })).toBe(SPLIT_DEFAULT);
    expect(loadSplit({ getItem: () => "nope" })).toBe(SPLIT_DEFAULT);
    expect(loadSplit({ getItem: () => "0.5" })).toBe(0.5);
    expect(loadSplit({ getItem: () => "0" })).toBe(0);
    expect(loadSplit({ getItem: () => "3" })).toBe(SPLIT_MAX);
    expect(loadSplit({ getItem: () => "-1" })).toBe(0);
    expect(
      loadSplit({
        getItem: () => {
          throw new Error("no storage");
        },
      }),
    ).toBe(SPLIT_DEFAULT);
    const setItem = vi.fn();
    saveSplit(0.333, { setItem });
    expect(setItem).toHaveBeenCalledWith("rook.teamsSplit", "0.33");
  });
});
