import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { type CheckResult, result } from "./result.ts";

/** Phase 0 Track C: research deliverables are linted like code (spec 7). */
export const AGENTS = [
  "claude",
  "codex",
  "cursor",
  "gemini",
  "junie",
  "grok",
  "local",
  "antigravity",
] as const;
export const REQUIRED_HEADINGS = [
  "Invocation",
  "Event schema",
  "Subagents",
  "Approvals",
  "Token usage",
  "Cost",
  "Plan usage",
  "MCP injection",
  "Cancel/Resume",
  "Process memory",
  "Version",
] as const;
const ACCURACY_AGENTS = new Set(["claude", "codex"]);
const USAGE_VALUES = new Set([
  "reported",
  "parsed_log",
  "provider_api",
  "estimated",
  "unavailable",
  "unverified",
]);

/** Splits markdown into `## Heading` → body. */
function sections(md: string, level = 2): Map<string, string> {
  const marker = `${"#".repeat(level)} `;
  const map = new Map<string, string>();
  let current: string | null = null;
  let body: string[] = [];
  for (const line of md.split("\n")) {
    if (line.startsWith(marker)) {
      if (current !== null) map.set(current, body.join("\n").trim());
      current = line.slice(marker.length).trim();
      body = [];
    } else if (current !== null) {
      if (level === 2 && /^#\s/.test(line)) continue;
      body.push(line);
    }
  }
  if (current !== null) map.set(current, body.join("\n").trim());
  return map;
}

export function lintSpikeReport(file: string, md: string, needsAccuracy: boolean): string[] {
  const v: string[] = [];
  const s = sections(md);
  for (const h of REQUIRED_HEADINGS) {
    const body = s.get(h);
    if (body === undefined) v.push(`${file}: missing section "## ${h}"`);
    else if (!body) v.push(`${file}: section "${h}" is empty`);
    else if (/^N\/A\.?$/i.test(body.trim()))
      v.push(`${file}: section "${h}" is N/A without a reason`);
  }
  if (needsAccuracy) {
    const acc = s.get("Accuracy") ?? "";
    const rows = acc.split("\n").filter((l) => /^\|\s*[\d.,~]+/.test(l));
    if (!acc || rows.length === 0) {
      v.push(
        `${file}: needs an "## Accuracy" table (captured | official | delta | tolerance) with numbers`,
      );
    }
  }
  return v;
}

export function lintMatrix(md: string): string[] {
  const v: string[] = [];
  // Only the matrix table: from its "| Agent | Tier |" header to the first non-table line.
  const all = md.split("\n");
  const start = all.findIndex((l) => /^\|\s*Agent\s*\|\s*Tier\s*\|/i.test(l));
  const table: string[] = [];
  for (const l of start >= 0 ? all.slice(start + 1) : []) {
    if (!l.startsWith("|")) break;
    table.push(l);
  }
  const rows = table
    .filter((l) => !/^\|\s*-/.test(l))
    .map((l) =>
      l
        .split("|")
        .slice(1, -1)
        .map((c) => c.trim()),
    );
  const byAgent = new Map(rows.map((r) => [r[0]?.toLowerCase() ?? "", r]));
  for (const agent of AGENTS) {
    const r = byAgent.get(agent);
    if (!r) {
      v.push(`ADAPTER_MATRIX.md: missing row for ${agent}`);
      continue;
    }
    const [, tier, version, iface, acp, ...usage] = r;
    if (!["1", "2", "3", "1-2", "2-3"].includes(tier ?? ""))
      v.push(`${agent}: tier "${tier}" must be 1, 2 or 3`);
    if (!version) v.push(`${agent}: version is required`);
    if (!iface) v.push(`${agent}: interface is required`);
    if (!["yes", "no", "adapter"].includes((acp ?? "").toLowerCase()))
      v.push(`${agent}: ACP must be yes/no/adapter`);
    for (const u of usage.slice(0, 3)) {
      if (!USAGE_VALUES.has(u))
        v.push(`${agent}: usage value "${u}" must be one of ${[...USAGE_VALUES].join("|")}`);
    }
  }
  if (!sections(md).get("ACP verdict"))
    v.push('ADAPTER_MATRIX.md: needs an "## ACP verdict" section');
  return v;
}

export function lintContextTools(md: string): string[] {
  const v: string[] = [];
  const s = sections(md);
  for (const tool of ["Serena", "Context7"]) {
    const body = s.get(tool);
    if (!body) {
      v.push(`context-tools.md: missing "## ${tool}" section`);
      continue;
    }
    const verdict = sections(`${body}\n`, 3).get("Verdict") ?? "";
    if (!verdict) v.push(`context-tools.md: ${tool} needs a "### Verdict"`);
    else if (!/\d+(\.\d+)?\s*MB/.test(verdict))
      v.push(`context-tools.md: ${tool} verdict needs memory figures in MB`);
  }
  return v;
}

export function checkSpikes(root: string): CheckResult {
  const dir = join(root, "docs/spikes");
  const read = (f: string) =>
    existsSync(join(dir, f)) ? readFileSync(join(dir, f), "utf8") : null;
  const v: string[] = [];
  for (const agent of AGENTS) {
    const md = read(`${agent}.md`);
    if (md === null) v.push(`docs/spikes/${agent}.md is missing`);
    else v.push(...lintSpikeReport(`${agent}.md`, md, ACCURACY_AGENTS.has(agent)));
  }
  const matrix = read("ADAPTER_MATRIX.md");
  if (matrix === null) v.push("docs/spikes/ADAPTER_MATRIX.md is missing");
  else v.push(...lintMatrix(matrix));
  const ctx = read("context-tools.md");
  if (ctx === null) v.push("docs/spikes/context-tools.md is missing");
  else v.push(...lintContextTools(ctx));
  return result(v);
}
