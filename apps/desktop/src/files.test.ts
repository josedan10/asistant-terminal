import { describe, expect, it } from "vitest";
import { childPath, type Listing, moveCursor, parseListing, safeName, step } from "./files.ts";

const listing: Listing = {
  path: "/p/api",
  parent: "/p",
  truncated: false,
  entries: [
    { name: "src", kind: "dir" },
    { name: "out", kind: "link" },
    { name: "a.txt", kind: "file" },
  ],
};

describe("parseListing", () => {
  it("keeps good rows and drops unknown kinds and names that leave the folder", () => {
    const got = parseListing({
      path: "/p/api",
      parent: null,
      truncated: true,
      entries: [
        { name: "src", kind: "dir" },
        { name: "../x", kind: "file" },
        { name: "..", kind: "dir" },
        { name: "a\\b", kind: "file" },
        { name: "z", kind: "socket" },
        { name: 3, kind: "file" },
        "x",
      ],
    });
    expect(got).toEqual({
      path: "/p/api",
      parent: null,
      truncated: true,
      entries: [{ name: "src", kind: "dir" }],
    });
  });
  it("turns anything else into null", () => {
    expect(parseListing(null)).toBeNull();
    expect(parseListing([])).toBeNull();
    expect(parseListing({ path: "/p" })).toBeNull();
    expect(parseListing({ entries: [] })).toBeNull();
  });
});

describe("paths", () => {
  it("joins one segment and refuses the rest", () => {
    expect(safeName("a.txt")).toBe(true);
    for (const n of ["", ".", "..", "a/b", "a\\b", "a\0b"]) expect(safeName(n)).toBe(false);
    expect(childPath("/p/api", "src")).toBe("/p/api/src");
    expect(childPath("/", "src")).toBe("/src");
    expect(childPath("C:\\p", "src")).toBe("C:\\p\\src");
    expect(childPath("/p", "..")).toBeNull();
  });
});

describe("moveCursor", () => {
  it("clamps j, k, paging, gg, G and a counted goto", () => {
    expect(moveCursor(0, 3, { type: "move", by: 1 })).toBe(1);
    expect(moveCursor(0, 3, { type: "move", by: -1 })).toBe(0);
    expect(moveCursor(1, 3, { type: "page", by: 8 })).toBe(2);
    expect(moveCursor(2, 3, { type: "goto", where: "first" })).toBe(0);
    expect(moveCursor(0, 3, { type: "goto", where: "last" })).toBe(2);
    expect(moveCursor(0, 3, { type: "goto", where: 2 })).toBe(1);
    expect(moveCursor(0, 3, { type: "goto", where: 99 })).toBe(2);
    expect(moveCursor(5, 0, { type: "move", by: 1 })).toBe(0);
  });
});

describe("step", () => {
  it("moves the cursor", () => {
    expect(step(listing, 0, { type: "move", by: 2 })).toEqual({ type: "cursor", cursor: 2 });
  });
  it("opens folders and links but not files", () => {
    expect(step(listing, 0, { type: "open" })).toEqual({ type: "go", path: "/p/api/src" });
    expect(step(listing, 1, { type: "open" })).toEqual({ type: "go", path: "/p/api/out" });
    expect(step(listing, 2, { type: "open" })).toEqual({ type: "none" });
    expect(step({ ...listing, entries: [] }, 0, { type: "open" })).toEqual({ type: "none" });
  });
  it("goes up only while there is a parent", () => {
    expect(step(listing, 0, { type: "close" })).toEqual({ type: "go", path: "/p" });
    expect(step({ ...listing, parent: null }, 0, { type: "close" })).toEqual({ type: "none" });
  });
  it("ignores other actions", () => {
    expect(step(listing, 0, { type: "help" })).toEqual({ type: "none" });
  });
});
