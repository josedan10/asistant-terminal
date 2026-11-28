import { readdirSync, readFileSync, statSync } from "node:fs";
import { join, relative } from "node:path";
import { parse as parseToml } from "smol-toml";
import { parse as parseYaml } from "yaml";
import { type CheckResult, result } from "./result.ts";

/** Project rule: every dependency is pinned to one exact version. */
const EXACT_NPM = /^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$/;
const EXACT_CARGO = /^=\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$/;
const NPM_SECTIONS = [
  "dependencies",
  "devDependencies",
  "peerDependencies",
  "optionalDependencies",
];
const SKIP_DIRS = new Set(["node_modules", "target", "dist", ".git", "fixtures", "gen"]);

export function npmViolations(file: string, json: string): string[] {
  const pkg = JSON.parse(json) as Record<string, Record<string, string> | undefined>;
  const v: string[] = [];
  for (const section of NPM_SECTIONS) {
    for (const [name, spec] of Object.entries(pkg[section] ?? {})) {
      if (spec.startsWith("workspace:") || spec.startsWith("link:")) continue;
      if (!EXACT_NPM.test(spec))
        v.push(`${file}: ${section}.${name} = "${spec}" must be an exact version`);
    }
  }
  return v;
}

function cargoTables(doc: any): [string, Record<string, any>][] {
  const tables: [string, Record<string, any>][] = [];
  for (const key of ["dependencies", "dev-dependencies", "build-dependencies"]) {
    if (doc[key]) tables.push([key, doc[key]]);
  }
  if (doc.workspace?.dependencies)
    tables.push(["workspace.dependencies", doc.workspace.dependencies]);
  for (const [target, t] of Object.entries<any>(doc.target ?? {})) {
    for (const key of ["dependencies", "dev-dependencies", "build-dependencies"]) {
      if (t[key]) tables.push([`target.${target}.${key}`, t[key]]);
    }
  }
  return tables;
}

export function cargoViolations(file: string, toml: string): string[] {
  const v: string[] = [];
  for (const [table, deps] of cargoTables(parseToml(toml))) {
    for (const [name, spec] of Object.entries<any>(deps)) {
      const where = `${file}: [${table}] ${name}`;
      if (typeof spec === "string") {
        if (!EXACT_CARGO.test(spec)) v.push(`${where} = "${spec}" must be "=x.y.z"`);
        continue;
      }
      if (spec.workspace === true) continue;
      if (spec.git && !spec.rev) v.push(`${where}: git dependency must pin a rev`);
      if (spec.version !== undefined && !EXACT_CARGO.test(spec.version)) {
        v.push(`${where} version "${spec.version}" must be "=x.y.z"`);
      }
      if (spec.version === undefined && !spec.path && !spec.git)
        v.push(`${where}: missing version`);
    }
  }
  return v;
}

export function pnpmWorkspaceViolations(yaml: string): string[] {
  const cfg = (parseYaml(yaml) ?? {}) as Record<string, unknown>;
  return cfg.savePrefix === ""
    ? []
    : ['pnpm-workspace.yaml: set savePrefix: "" so `pnpm add` saves exact versions'];
}

function findFiles(dir: string, name: string, out: string[] = []): string[] {
  for (const entry of readdirSync(dir)) {
    if (SKIP_DIRS.has(entry)) continue;
    const path = join(dir, entry);
    if (statSync(path).isDirectory()) findFiles(path, name, out);
    else if (entry === name) out.push(path);
  }
  return out;
}

export function checkExactVersions(root: string): CheckResult {
  const rel = (p: string) => relative(root, p);
  return result([
    ...findFiles(root, "package.json").flatMap((f) =>
      npmViolations(rel(f), readFileSync(f, "utf8")),
    ),
    ...findFiles(root, "Cargo.toml").flatMap((f) =>
      cargoViolations(rel(f), readFileSync(f, "utf8")),
    ),
    ...pnpmWorkspaceViolations(readFileSync(join(root, "pnpm-workspace.yaml"), "utf8")),
  ]);
}
