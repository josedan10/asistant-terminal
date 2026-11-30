import { execFileSync } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { parse as parseToml } from "smol-toml";
import { type CheckResult, result } from "./result.ts";

const REVIEW_BY = /review-by:\s*\d{4}-\d{2}-\d{2}/;

/** cargo-deny: each advisories.ignore entry must be a table with a reason containing review-by. */
export function denyIgnores(toml: string): string[] {
  const cfg = parseToml(toml) as any;
  return (cfg.advisories?.ignore ?? []).flatMap((e: any) => {
    const id = typeof e === "string" ? e : e.id;
    const reason = typeof e === "string" ? "" : (e.reason ?? "");
    return REVIEW_BY.test(reason)
      ? []
      : [`deny.toml: ignore "${id}" needs reason with "review-by: YYYY-MM-DD"`];
  });
}

/** osv-scanner: each [[IgnoredVulns]] needs reason and ignoreUntil. */
export function osvIgnores(toml: string): string[] {
  const cfg = parseToml(toml) as any;
  return (cfg.IgnoredVulns ?? []).flatMap((e: any) => {
    const v: string[] = [];
    if (!e.reason) v.push(`osv-scanner.toml: ignore "${e.id}" needs a reason`);
    if (!e.ignoreUntil) v.push(`osv-scanner.toml: ignore "${e.id}" needs ignoreUntil`);
    return v;
  });
}

/** gitleaks: each allowlist needs a description containing review-by. */
export function gitleaksIgnores(toml: string): string[] {
  const cfg = parseToml(toml) as any;
  const lists = [...(cfg.allowlists ?? []), ...(cfg.allowlist ? [cfg.allowlist] : [])];
  return lists.flatMap((a: any, i: number) =>
    REVIEW_BY.test(a.description ?? "")
      ? []
      : [`.gitleaks.toml: allowlist #${i + 1} needs description with "review-by: YYYY-MM-DD"`],
  );
}

/** .semgrepignore: each pattern must follow a "# reason: ... review-by: DATE" comment. */
export function semgrepIgnores(text: string): string[] {
  const v: string[] = [];
  let justified = false;
  for (const [n, raw] of text.split("\n").entries()) {
    const line = raw.trim();
    if (!line) continue;
    if (line.startsWith("#")) {
      justified = /reason:/.test(line) && REVIEW_BY.test(line);
      continue;
    }
    if (!justified)
      v.push(
        `.semgrepignore:${n + 1}: "${line}" needs a preceding "# reason: ... review-by: YYYY-MM-DD"`,
      );
    justified = false;
  }
  return v;
}

const INLINE = /(\/\/|#)\s*nosemgrep\b/;
const JUSTIFIED = (line: string) => /reason:/.test(line) && REVIEW_BY.test(line);

/** Inline `nosemgrep` needs "reason: ... review-by: DATE" on the same line or the line above. */
export function inlineSuppressions(file: string, text: string): string[] {
  const lines = text.split("\n");
  return lines.flatMap((line, i) => {
    if (!INLINE.test(line)) return [];
    const ok = JUSTIFIED(line) || (i > 0 && JUSTIFIED(lines[i - 1] ?? ""));
    return ok
      ? []
      : [
          `${file}:${i + 1}: nosemgrep needs "reason: ... review-by: YYYY-MM-DD" on the same or previous line`,
        ];
  });
}

/** Product code and CI only; the checker's own tests contain sample suppressions. */
const SCANNED = /^(crates|apps|packages|\.github)\/.*\.(rs|ts|tsx|js|yml|yaml|toml)$/;

function trackedFiles(root: string): string[] {
  try {
    return execFileSync("git", ["-C", root, "ls-files"], { encoding: "utf8" })
      .split("\n")
      .filter((f) => SCANNED.test(f));
  } catch {
    return [];
  }
}

export function checkIgnorePolicy(root: string): CheckResult {
  const read = (f: string) =>
    existsSync(join(root, f)) ? readFileSync(join(root, f), "utf8") : null;
  const v: string[] = [];
  const deny = read("deny.toml");
  const osv = read("osv-scanner.toml");
  const gl = read(".gitleaks.toml");
  const sg = read(".semgrepignore");
  if (deny !== null) v.push(...denyIgnores(deny));
  if (osv !== null) v.push(...osvIgnores(osv));
  if (gl !== null) v.push(...gitleaksIgnores(gl));
  if (sg !== null) v.push(...semgrepIgnores(sg));
  for (const f of trackedFiles(root)) {
    if (existsSync(join(root, f)))
      v.push(...inlineSuppressions(f, readFileSync(join(root, f), "utf8")));
  }
  return result(v);
}
