import { describe, expect, it } from "vitest";
import {
  AGENTS,
  lintContextTools,
  lintMatrix,
  lintSpikeReport,
  REQUIRED_HEADINGS,
} from "../src/spike-lint.ts";

const report = (fill: (h: string) => string, extra = "") =>
  `# Spike: x\n\n${REQUIRED_HEADINGS.map((h) => `## ${h}\n\n${fill(h)}\n`).join("\n")}${extra}`;
const complete = report(() => "Verified: does X.");
const accuracy =
  "\n## Accuracy\n\n| Captured | Official | Delta | Tolerance |\n|---|---|---|---|\n| 100 | 101 | 1% | 2% |\n";

describe("spike report", () => {
  it("passes when every section is filled", () => {
    expect(lintSpikeReport("claude.md", complete, false)).toEqual([]);
  });

  it("accepts N/A with a reason", () => {
    expect(
      lintSpikeReport(
        "x.md",
        report((h) => (h === "Cost" ? "N/A — local model, no billing." : "ok")),
        false,
      ),
    ).toEqual([]);
  });

  it("rejects bare N/A, empty sections and missing headings", () => {
    const bare = report((h) => (h === "Cost" ? "N/A" : "ok"));
    expect(lintSpikeReport("x.md", bare, false).join()).toMatch(/Cost.*reason/);
    const empty = report((h) => (h === "Subagents" ? "" : "ok"));
    expect(lintSpikeReport("x.md", empty, false).join()).toMatch(/Subagents.*empty/);
    const missing = complete.replace("## Plan usage", "## Plans");
    expect(lintSpikeReport("x.md", missing, false).join()).toMatch(/missing.*Plan usage/);
  });

  it("requires an Accuracy table with numbers when asked", () => {
    expect(lintSpikeReport("claude.md", complete, true).join()).toMatch(/Accuracy/);
    expect(lintSpikeReport("claude.md", complete + accuracy, true)).toEqual([]);
  });
});

describe("adapter matrix", () => {
  const row = (agent: string, cells: string[]) => `| ${agent} | ${cells.join(" | ")} |`;
  const header =
    "| Agent | Tier | Version | Interface | ACP | Tokens | Cost | Plan window |\n|---|---|---|---|---|---|---|---|";
  const good = (over: Record<string, string[]> = {}) =>
    `# Matrix\n\n${header}\n${AGENTS.map((a) => row(a, over[a] ?? ["1", "1.0.0", "stream-json", "no", "reported", "estimated", "unavailable"])).join("\n")}\n\n## ACP verdict\n\nAdopt later.\n`;

  it("passes with all agents and allowed values", () => {
    expect(lintMatrix(good())).toEqual([]);
  });

  it("ignores other tables that also mention agents", () => {
    const extra =
      "\n## Unblock list\n\n| Agent | Blocker |\n|---|---|\n| cursor | Not logged in |\n";
    expect(lintMatrix(good() + extra)).toEqual([]);
  });

  it("rejects a missing agent", () => {
    const text = good().replace(/\| junie \|.*\n/, "");
    expect(lintMatrix(text).join()).toMatch(/junie/);
  });

  it("rejects disallowed values", () => {
    expect(
      lintMatrix(good({ codex: ["4", "1", "x", "no", "maybe", "reported", "reported"] })).join(),
    ).toMatch(/tier|maybe/);
  });

  it("accepts 'unverified' for agents that could not be captured live", () => {
    expect(
      lintMatrix(
        good({
          cursor: [
            "1",
            "2026.01.23",
            "stream-json",
            "no",
            "unverified",
            "unverified",
            "unverified",
          ],
        }),
      ),
    ).toEqual([]);
  });

  it("requires an ACP verdict", () => {
    expect(lintMatrix(good().replace("## ACP verdict", "## Notes")).join()).toMatch(/ACP verdict/);
  });
});

describe("context tools", () => {
  it("needs a verdict with memory in MB for Serena and Context7", () => {
    const good =
      "## Serena\n\n### Verdict\n\nGo. Idle 45 MB, active 380 MB.\n\n## Context7\n\n### Verdict\n\nGo. 0 MB local (remote).\n";
    expect(lintContextTools(good)).toEqual([]);
    expect(
      lintContextTools(good.replace("380 MB", "a lot").replace("45 MB", "some")).join(),
    ).toMatch(/Serena.*MB/);
    expect(lintContextTools("## Serena\n\nok\n").join()).toMatch(/Context7/);
  });
});
