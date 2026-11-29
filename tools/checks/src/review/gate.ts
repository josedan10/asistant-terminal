import { readFileSync, writeFileSync } from "node:fs";
import { type CheckResult, result } from "../result.ts";
import { changedLines, isInScope, type Scope } from "./diff-scope.ts";

/**
 * Turns Grok's review output into a GitHub review, deterministically:
 * schema-validated, limited to changed lines, capped, and with @mentions neutralized.
 * Grok's output is untrusted (the diff it read may contain prompt injection).
 */
export const SEVERITIES = ["blocker", "major", "minor", "nit"] as const;
export type Severity = (typeof SEVERITIES)[number];

export interface Finding {
  file: string;
  line: number;
  severity: Severity;
  title: string;
  body: string;
}

export interface Extracted {
  findings: Finding[];
  invalid: number;
  costUsd?: number;
  error?: string;
}

const MAX_TITLE = 120;
const MAX_BODY = 2000;

function isFinding(v: any): v is Finding {
  return (
    v &&
    typeof v.file === "string" &&
    v.file.length > 0 &&
    Number.isInteger(v.line) &&
    v.line > 0 &&
    SEVERITIES.includes(v.severity) &&
    typeof v.title === "string" &&
    v.title.length > 0 &&
    typeof v.body === "string"
  );
}

/**
 * Finds the findings object in Grok's answer. Tries the outermost {...} first, then each fenced block,
 * and accepts the first candidate that parses to an object with a `findings` array. A fenced snippet
 * quoted inside a finding (or planted by a malicious diff) can no longer shadow the real object.
 */
function parseJsonObject(text: string): any {
  const candidates: string[] = [];
  const start = text.indexOf("{");
  const end = text.lastIndexOf("}");
  if (start >= 0 && end > start) candidates.push(text.slice(start, end + 1));
  for (const m of text.matchAll(/```(?:json)?\s*([\s\S]*?)```/g))
    candidates.push((m[1] ?? "").trim());
  let lastError = "no JSON object in Grok's answer";
  for (const c of candidates) {
    try {
      const parsed = JSON.parse(c);
      if (parsed && Array.isArray(parsed.findings)) return parsed;
      lastError = "JSON object has no findings array";
    } catch (e) {
      lastError = (e as Error).message;
    }
  }
  throw new Error(lastError);
}

export function extractFindings(grokJsonOutput: string): Extracted {
  let costUsd: number | undefined;
  try {
    const out = JSON.parse(grokJsonOutput);
    if (typeof out.total_cost_usd === "number") costUsd = out.total_cost_usd;
    const answer = parseJsonObject(String(out.text ?? ""));
    const raw: unknown[] = Array.isArray(answer.findings) ? answer.findings : [];
    const findings = raw.filter(isFinding).map((f) => ({
      ...f,
      title: f.title.slice(0, MAX_TITLE),
      body: f.body.slice(0, MAX_BODY),
    }));
    return {
      findings,
      invalid: raw.length - findings.length,
      ...(costUsd !== undefined ? { costUsd } : {}),
    };
  } catch (e) {
    return {
      findings: [],
      invalid: 0,
      ...(costUsd !== undefined ? { costUsd } : {}),
      error: `could not read a JSON findings object: ${(e as Error).message}`,
    };
  }
}

export interface Gated {
  kept: Finding[];
  outOfScope: number;
  capped: number;
}

export function gateFindings(findings: Finding[], scope: Scope, max = 20): Gated {
  const inScope = findings.filter((f) => isInScope(scope, f.file, f.line));
  const sorted = [...inScope].sort(
    (a, b) => SEVERITIES.indexOf(a.severity) - SEVERITIES.indexOf(b.severity),
  );
  return {
    kept: sorted.slice(0, max),
    outOfScope: findings.length - inScope.length,
    capped: Math.max(0, sorted.length - max),
  };
}

/** Breaks @mentions so the review can never notify people or teams. */
const neutralize = (s: string) => s.replace(/@(?=[A-Za-z0-9-])/g, "@​");

const ICON: Record<Severity, string> = { blocker: "🛑", major: "⚠️", minor: "💡", nit: "✏️" };

export function buildReview(
  gated: Gated,
  meta: { costUsd?: number; invalid?: number; error?: string },
) {
  const n = gated.kept.length;
  const lines = [
    "### 🤖 Grok review (changed lines only, advisory)",
    "",
    n === 0
      ? "No issues found in the changed lines."
      : `${n} finding${n === 1 ? "" : "s"} on changed lines.`,
  ];
  const notes: string[] = [];
  if (gated.outOfScope) notes.push(`${gated.outOfScope} outside the changed lines were dropped`);
  if (gated.capped) notes.push(`${gated.capped} lower-severity findings were capped`);
  if (meta.invalid) notes.push(`${meta.invalid} malformed findings were ignored`);
  if (notes.length) lines.push("", `_${notes.join("; ")}._`);
  if (meta.error)
    lines.push("", `_Review output could not be parsed (${neutralize(meta.error)})._`);
  if (meta.costUsd !== undefined)
    lines.push(
      "",
      `<sub>Cost: $${meta.costUsd.toFixed(4).replace(/0+$/, "").replace(/\.$/, "")}</sub>`,
    );
  return {
    event: "COMMENT" as const,
    body: lines.join("\n"),
    comments: gated.kept.map((f) => ({
      path: f.file,
      line: f.line,
      side: "RIGHT" as const,
      body: neutralize(`${ICON[f.severity]} **${f.severity}: ${f.title}**\n\n${f.body}`),
    })),
  };
}

/** CLI: review-gate <grok-output.json> <pr.diff> <review.json> */
export function reviewGate(args: string[]): CheckResult {
  const [grokOut, diffPath, outPath] = args;
  if (!grokOut || !diffPath || !outPath)
    return result(["usage: review-gate <grok-output.json> <pr.diff> <review.json>"]);
  const extracted = extractFindings(readFileSync(grokOut, "utf8"));
  const gated = gateFindings(extracted.findings, changedLines(readFileSync(diffPath, "utf8")));
  writeFileSync(outPath, JSON.stringify(buildReview(gated, extracted), null, 2));
  console.log(
    `review-gate: ${gated.kept.length} kept, ${gated.outOfScope} out of scope, ${gated.capped} capped`,
  );
  return result([]); // advisory: never fails the build
}
