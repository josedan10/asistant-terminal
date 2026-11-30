import { globSync, readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { checkNodeVersion } from "../src/node-version.ts";

describe("node-version", () => {
  it("keeps workspace Node types and engines aligned with .nvmrc", () => {
    const root = resolve(import.meta.dirname, "../../..");
    const major = readFileSync(resolve(root, ".nvmrc"), "utf8").trim();
    const manifest = (path: string) => JSON.parse(readFileSync(resolve(root, path), "utf8"));
    expect(manifest("package.json").engines.node).toBe(`>=${major} <${Number(major) + 1}`);
    const found = globSync("{apps,packages,tools}/*/package.json", { cwd: root }).filter(
      (path) => manifest(path).devDependencies?.["@types/node"],
    );
    expect(found.length).toBeGreaterThan(0);
    for (const path of found) {
      expect(manifest(path).devDependencies["@types/node"].split(".")[0], path).toBe(major);
    }
  });

  it("passes when majors match", () => {
    expect(checkNodeVersion("24", "24.22.3").ok).toBe(true);
  });

  it("accepts a v-prefixed .nvmrc with whitespace", () => {
    expect(checkNodeVersion("v24\n", "24.1.0").ok).toBe(true);
  });

  it("fails with a message naming the required version", () => {
    const r = checkNodeVersion("24", "23.1.0");
    expect(r.ok).toBe(false);
    expect(r.violations[0]).toContain("Node 24");
    expect(r.violations[0]).toContain("23.1.0");
  });

  it("fails on an unparseable .nvmrc", () => {
    expect(checkNodeVersion("lts/*", "24.0.0").ok).toBe(false);
  });
});
