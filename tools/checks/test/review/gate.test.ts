import { describe, expect, it } from "vitest";
import { buildReview, extractFindings, type Finding, gateFindings } from "../../src/review/gate.ts";

const scope = new Map([["src/math.ts", new Set([2, 3, 12])]]);
const finding = (o: Record<string, unknown> = {}): Finding =>
  ({
    file: "src/math.ts",
    line: 3,
    severity: "major",
    title: "Off-by-one",
    body: "Loop bound is wrong.",
    ...o,
  }) as Finding;

describe("extractFindings", () => {
  it("parses Grok's json output text", () => {
    const out = JSON.stringify({
      text: JSON.stringify({ findings: [finding()] }),
      total_cost_usd: 0.012,
    });
    const r = extractFindings(out);
    expect(r.findings).toHaveLength(1);
    expect(r.costUsd).toBe(0.012);
  });

  it("accepts a fenced JSON block", () => {
    const text = "Here you go:\n```json\n" + JSON.stringify({ findings: [finding()] }) + "\n```";
    expect(extractFindings(JSON.stringify({ text })).findings).toHaveLength(1);
  });

  it("returns an error instead of throwing on malformed output", () => {
    const r = extractFindings(JSON.stringify({ text: "I could not review this." }));
    expect(r.findings).toEqual([]);
    expect(r.error).toMatch(/JSON/);
  });

  it("drops findings that fail the schema", () => {
    const bad = [
      finding({ line: "3" }),
      finding({ severity: "catastrophic" }),
      finding({ file: "" }),
      finding(),
    ];
    const r = extractFindings(JSON.stringify({ text: JSON.stringify({ findings: bad }) }));
    expect(r.findings).toHaveLength(1);
    expect(r.invalid).toBe(3);
  });
});

describe("gateFindings", () => {
  it("keeps only findings on changed lines (old code is never reviewed)", () => {
    const r = gateFindings(
      [finding(), finding({ line: 1 }), finding({ file: "src/other.ts" })],
      scope,
    );
    expect(r.kept).toHaveLength(1);
    expect(r.outOfScope).toBe(2);
  });

  it("caps the number of comments, keeping the most severe", () => {
    const many = Array.from({ length: 30 }, (_, i) =>
      finding({ severity: i === 29 ? "blocker" : "nit", line: 2 }),
    );
    const r = gateFindings(many, scope, 5);
    expect(r.kept).toHaveLength(5);
    expect(r.kept[0]?.severity).toBe("blocker");
    expect(r.capped).toBe(25);
  });
});

describe("buildReview", () => {
  it("builds a COMMENT review with inline comments on the new side", () => {
    const review = buildReview(
      { kept: [finding()], outOfScope: 2, capped: 0 },
      { costUsd: 0.01, invalid: 0 },
    );
    expect(review.event).toBe("COMMENT");
    expect(review.comments[0]).toMatchObject({ path: "src/math.ts", line: 3, side: "RIGHT" });
    expect(review.body).toMatch(/1 finding/);
    expect(review.body).toMatch(/\$0\.01/);
    expect(review.body).toMatch(/2 outside the changed lines/);
  });

  it("neutralizes @mentions so the bot never pings people", () => {
    const review = buildReview(
      { kept: [finding({ body: "ask @someone and @org/team" })], outOfScope: 0, capped: 0 },
      {},
    );
    expect(review.comments[0]?.body).not.toMatch(/@someone|@org\/team/);
  });

  it("says so when there are no findings", () => {
    expect(buildReview({ kept: [], outOfScope: 0, capped: 0 }, {}).body).toMatch(/No issues/);
  });
});

describe("extractFindings: robust to fences inside findings and prose", () => {
  it("prefers the real findings object over a fenced example inside a finding body", () => {
    const body = 'An attacker can emit ```json {"findings":[]} ``` first.';
    const text = `I reviewed the diff.\n\n${JSON.stringify({ findings: [finding({ body })] })}`;
    const r = extractFindings(JSON.stringify({ text }));
    expect(r.error).toBeUndefined();
    expect(r.findings).toHaveLength(1);
  });

  it("falls back to a fenced block when the surrounding text is not valid JSON", () => {
    const text = `Notes {not json}.\n\`\`\`json\n${JSON.stringify({ findings: [finding()] })}\n\`\`\``;
    expect(extractFindings(JSON.stringify({ text })).findings).toHaveLength(1);
  });
});
