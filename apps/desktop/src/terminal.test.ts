import { describe, expect, it, vi } from "vitest";
import { makeXtermLoader, type TermHandle } from "./terminal.ts";

describe("makeXtermLoader", () => {
  const mod = () => ({
    createXterm: vi.fn(() => ({ id: Math.random() }) as unknown as TermHandle),
  });

  it("imports once however many views load at the same time (StrictMode mounts twice)", async () => {
    const m = mod();
    const importer = vi.fn(async () => m);
    const load = makeXtermLoader(importer);
    const [a, b] = await Promise.all([load(), load()]);
    expect(importer).toHaveBeenCalledTimes(1);
    expect(m.createXterm).toHaveBeenCalledTimes(2);
    expect(a).not.toBe(b); // one terminal per view, one import for all
    await load();
    expect(importer).toHaveBeenCalledTimes(1);
  });

  it("forgets a failed import so the next try can succeed", async () => {
    const m = mod();
    const importer = vi
      .fn<() => Promise<typeof m>>()
      .mockRejectedValueOnce(new Error("network"))
      .mockResolvedValue(m);
    const load = makeXtermLoader(importer);
    await expect(load()).rejects.toThrow("network");
    await expect(load()).resolves.toBeDefined();
    expect(importer).toHaveBeenCalledTimes(2);
  });
});
