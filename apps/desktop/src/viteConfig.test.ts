import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import config from "../vite.config.ts";

describe("vite config", () => {
  it("reads .env files from the repository root, where .env.example and the guide point", () => {
    const root = resolve(import.meta.dirname, "../../..");
    // `envDir: false` would mean no env files at all.
    const dir = typeof config.envDir === "string" ? config.envDir : ".";
    expect(resolve(import.meta.dirname, "..", dir)).toBe(root);
  });
});
