import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";

// AGENTS.md is loaded into every agent's context (Codex, Cursor, Gemini, …) and drives Codex's
// GitHub code review, which looks for the "## Code Review Rules" heading.
const md = readFileSync(resolve(import.meta.dirname, "../../../AGENTS.md"), "utf8");
const section = (heading: string) => {
  const start = md.indexOf(`\n## ${heading}\n`);
  if (start < 0) return undefined;
  const rest = md.slice(start + heading.length + 5);
  const end = rest.search(/\n## /);
  return end < 0 ? rest : rest.slice(0, end);
};

describe("AGENTS.md", () => {
  it("has the Code Review Rules section Codex looks for", () => {
    const rules = section("Code Review Rules");
    expect(rules).toBeDefined();
    expect(rules).toMatch(/only the lines this pull request adds or changes/i);
    expect(rules).toMatch(/### Security/);
  });

  it("stays lean, since every agent loads it into context", () => {
    expect(md.split("\n").length).toBeLessThanOrEqual(60);
  });

  it("states the standing project rules", () => {
    const rules = section("Rules") ?? "";
    expect(rules).toMatch(/tests/);
    expect(rules).toMatch(/pinned exactly/);
    expect(rules).toMatch(/--dangerously-skip-permissions/);
  });

  it("contains no personal paths or emails (public repo)", () => {
    expect(md).not.toMatch(/\/Users\/|\/home\/[a-z]/);
    expect(md).not.toMatch(/[\w.+-]+@[\w-]+\.[\w.]+/);
  });
});
