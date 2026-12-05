import { beforeEach, describe, expect, it, vi } from "vitest";

const made: Record<string, unknown>[] = [];
const loaded: unknown[] = [];

vi.mock("@xterm/xterm", () => ({
  Terminal: class {
    constructor(options: Record<string, unknown>) {
      made.push(options);
    }
    loadAddon(a: unknown) {
      loaded.push(a);
    }
    dispose() {}
  },
}));
vi.mock("@xterm/addon-fit", () => ({ FitAddon: class {} }));
vi.mock("@xterm/xterm/css/xterm.css", () => ({}));

const webglOk = () =>
  vi.doMock("@xterm/addon-webgl", () => ({
    WebglAddon: class {
      onContextLoss() {}
      dispose() {}
    },
  }));
const flush = () => new Promise((r) => setTimeout(r, 0));

async function fresh() {
  vi.resetModules();
  return (await import("./xterm.ts")).createXterm;
}

describe("createXterm", () => {
  beforeEach(() => {
    made.length = 0;
    loaded.length = 0;
  });

  it("creates terminals with the daemon's scrollback, every time", async () => {
    webglOk();
    const createXterm = await fresh();
    createXterm().dispose();
    createXterm().dispose();
    expect(made.map((o) => o.scrollback)).toEqual([5000, 5000]);
  });

  it("adds WebGL when the terminal is focused, and not before", async () => {
    webglOk();
    const t = (await fresh())();
    expect(loaded).toHaveLength(1); // the fit addon only
    t.enableWebgl();
    await flush();
    expect(loaded).toHaveLength(2);
    t.enableWebgl(); // already on: not added twice
    await flush();
    expect(loaded).toHaveLength(2);
    t.dispose();
  });

  it("does not add WebGL if focus left or the terminal closed while it loaded", async () => {
    webglOk();
    const a = (await fresh())();
    a.enableWebgl();
    a.disableWebgl();
    await flush();
    expect(loaded).toHaveLength(1);
    const b = (await fresh())();
    loaded.length = 0;
    b.enableWebgl();
    b.dispose();
    await flush();
    expect(loaded).toHaveLength(0);
  });

  it("keeps working, on the plain renderer, when the WebGL addon cannot load", async () => {
    vi.doMock("@xterm/addon-webgl", () => {
      throw new TypeError("Attempted to assign to readonly property.");
    });
    const t = (await fresh())();
    expect(() => t.enableWebgl()).not.toThrow();
    await flush();
    t.enableWebgl(); // and asking again is harmless
    await flush();
    expect(loaded).toHaveLength(1);
    expect(() => t.disableWebgl()).not.toThrow();
    expect(() => t.dispose()).not.toThrow();
  });
});
