import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, join } from "node:path";
import { describe, expect, it } from "vitest";

// The desktop shell freezes Object.prototype (tauri.conf.json, freezePrototype) so a compromised
// script cannot pollute it. A frozen prototype refuses `obj.toString = fn` on any new object, and the
// xterm.js bundles do exactly that while loading, so unpatched they threw "Attempted to assign to
// readonly property" and the terminal never opened. `patches/` fixes the two bundles that do it; this
// loads the real ES modules the app ships in a fresh process with the prototype frozen.
const require = createRequire(import.meta.url);

function entry(pkg: string): string {
  const dir = dirname(require.resolve(`${pkg}/package.json`));
  const json = JSON.parse(readFileSync(join(dir, "package.json"), "utf8"));
  return join(dir, json.module ?? json.main);
}

describe("xterm.js with a frozen Object.prototype", () => {
  it.each(["@xterm/xterm", "@xterm/addon-fit", "@xterm/addon-webgl"])("%s loads", (pkg) => {
    const out = execFileSync(
      process.execPath,
      [
        "--input-type=module",
        "-e",
        `Object.freeze(Object.prototype); await import(${JSON.stringify(entry(pkg))}); console.log("loaded");`,
      ],
      { encoding: "utf8" },
    );
    expect(out.trim()).toBe("loaded");
  });

  it("really is frozen in that process, so the check means something", () => {
    const out = execFileSync(
      process.execPath,
      [
        "-e",
        `"use strict"; Object.freeze(Object.prototype); try { ({}).toString = () => 1; console.log("assigned") } catch { console.log("refused") }`,
      ],
      { encoding: "utf8" },
    );
    expect(out.trim()).toBe("refused");
  });
});
