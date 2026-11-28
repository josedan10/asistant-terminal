import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import {
  cargoViolations,
  checkExactVersions,
  npmViolations,
  pnpmWorkspaceViolations,
} from "../src/exact-versions.ts";

const root = resolve(import.meta.dirname, "../../..");

describe("exact-versions", () => {
  it("passes on the real repo", () => {
    expect(checkExactVersions(root).violations).toEqual([]);
  });

  describe("npm", () => {
    const pkg = (deps: Record<string, string>) =>
      JSON.stringify({ name: "x", devDependencies: deps });

    it.each(["^1.2.3", "~1.2.3", "1", "1.2", ">=1.0.0", "*", "latest", "1.x"])(
      "rejects range %s",
      (spec) => {
        expect(npmViolations("p/package.json", pkg({ a: spec }))).toHaveLength(1);
      },
    );

    it.each(["1.2.3", "0.0.1", "10.20.30-beta.1", "workspace:*", "link:../x"])(
      "accepts %s",
      (spec) => {
        expect(npmViolations("p/package.json", pkg({ a: spec }))).toEqual([]);
      },
    );

    it("names the file, section and package", () => {
      const v = npmViolations(
        "apps/x/package.json",
        JSON.stringify({ dependencies: { react: "^19" } }),
      );
      expect(v[0]).toContain("apps/x/package.json");
      expect(v[0]).toContain("dependencies");
      expect(v[0]).toContain("react");
    });
  });

  describe("cargo", () => {
    it("rejects caret-style versions in every dependency table", () => {
      const toml = `
[dependencies]
a = "1"
b = { version = "1.2.3", features = ["x"] }
[dev-dependencies]
c = "^2.0.0"
[build-dependencies]
d = "~1.0"
[workspace.dependencies]
e = "1.0.0"
[target.'cfg(unix)'.dependencies]
f = "0.2"
`;
      expect(cargoViolations("Cargo.toml", toml)).toHaveLength(6);
    });

    it("accepts =x.y.z, workspace inheritance and version-less path deps", () => {
      const toml = `
[dependencies]
a = "=1.2.3"
b = { version = "=1.2.3", features = ["x"] }
c.workspace = true
d = { workspace = true, features = ["y"] }
e = { path = "../e" }
`;
      expect(cargoViolations("Cargo.toml", toml)).toEqual([]);
    });

    it("rejects git dependencies without a pinned rev", () => {
      expect(
        cargoViolations("Cargo.toml", '[dependencies]\na = { git = "https://x/y" }'),
      ).toHaveLength(1);
      expect(
        cargoViolations(
          "Cargo.toml",
          '[dependencies]\na = { git = "https://x/y", rev = "abc1234" }',
        ),
      ).toEqual([]);
    });
  });

  it("pnpm must save exact versions", () => {
    expect(pnpmWorkspaceViolations("packages: []\n")).toHaveLength(1);
    expect(pnpmWorkspaceViolations('savePrefix: ""\n')).toEqual([]);
  });
});
