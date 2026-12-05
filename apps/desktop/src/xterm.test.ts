import { beforeEach, describe, expect, it, vi } from "vitest";

const made: Record<string, unknown>[] = [];

vi.mock("@xterm/xterm", () => ({
  Terminal: class {
    constructor(options: Record<string, unknown>) {
      made.push(options);
    }
    loadAddon() {}
    dispose() {}
  },
}));
vi.mock("@xterm/addon-fit", () => ({ FitAddon: class {} }));
vi.mock("@xterm/addon-webgl", () => ({ WebglAddon: class {} }));
vi.mock("@xterm/xterm/css/xterm.css", () => ({}));

describe("createXterm", () => {
  beforeEach(() => {
    made.length = 0;
  });

  it("creates terminals with the daemon's scrollback, every time", async () => {
    const { createXterm } = await import("./xterm.ts");
    createXterm().dispose();
    createXterm().dispose();
    expect(made.map((o) => o.scrollback)).toEqual([5000, 5000]);
  });
});
