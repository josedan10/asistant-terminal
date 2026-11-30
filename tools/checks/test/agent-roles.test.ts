import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import {
  type Candidate,
  checkAgentRoles,
  type Profile,
  ROLES,
  type RolesConfig,
  resolveRoles,
  type Usage,
  validateRoles,
  vendorOf,
} from "../src/agent-roles.ts";

const root = resolve(import.meta.dirname, "../../..");
const load = (): RolesConfig =>
  JSON.parse(readFileSync(resolve(root, "config/agent-roles.json"), "utf8"));
const p = (c: RolesConfig, name: string): Profile => {
  const prof = c.profiles[name];
  if (!prof) throw new Error(`no profile ${name}`);
  return prof;
};
const label = (c: Candidate) => `${c.agent}/${c.model ?? "default"}`;
const picks = (r: ReturnType<typeof resolveRoles>, role: (typeof ROLES)[number]) =>
  r.roles[role].picks.map(label);

describe("agent-roles: repo config", () => {
  it("is valid", () => {
    expect(validateRoles(load())).toEqual([]);
    expect(checkAgentRoles(root).ok).toBe(true);
  });

  it("defaults to the balanced profile", () => {
    expect(load().defaultProfile).toBe("balanced");
    expect(resolveRoles(load())).toMatchObject({ profile: "balanced", reason: "default" });
  });

  it("never assigns a local model to any role", () => {
    for (const profile of Object.values(load().profiles)) {
      for (const role of ROLES) {
        for (const c of profile.roles[role].candidates) expect(c.agent).not.toBe("local");
      }
    }
  });

  it("balanced: primaries per role", () => {
    const r = resolveRoles(load());
    expect(picks(r, "orchestrator")).toEqual(["claude/claude-haiku-5-5"]);
    expect(picks(r, "planner")).toEqual(["grok/grok-4.7-build-fast"]);
    expect(picks(r, "coder")).toEqual(["claude/claude-sonnet-5-5"]);
    expect(picks(r, "tester")).toEqual(["codex/default"]);
    expect(picks(r, "reviewer")).toEqual(["codex/default"]);
    expect(Object.values(r.roles).every((a) => !a.fallback && !a.exhausted)).toBe(true);
  });

  it("balanced: a 'hard' task gets Opus as coder", () => {
    expect(picks(resolveRoles(load(), { tags: ["hard"] }), "coder")).toEqual([
      "claude/claude-opus-5-5",
    ]);
  });

  it("switches to the fallback at 85% of any window", () => {
    const r = resolveRoles(load(), { usage: { codex: { fiveHour: 0.85 } } });
    expect(r.profile).toBe("balanced");
    expect(picks(r, "tester")).toEqual(["cursor/default"]);
    expect(r.roles.tester.fallback).toBe(true);
    // Reviewer: codex is out, Claude wrote the code, so Grok reviews.
    expect(picks(r, "reviewer")).toEqual(["grok/grok-4.7"]);
  });

  it("keeps the primary just below the threshold", () => {
    const r = resolveRoles(load(), { usage: { codex: { fiveHour: 0.84 } } });
    expect(picks(r, "tester")).toEqual(["codex/default"]);
  });

  it("reviewer never shares a vendor with the coder", () => {
    // Claude's 5h window is exhausted (weekly fine): Codex codes, Claude can't review → Grok.
    const r = resolveRoles(load(), { usage: { claude: { fiveHour: 0.9 } } });
    expect(r.profile).toBe("balanced");
    expect(picks(r, "coder")).toEqual(["codex/default"]);
    expect(picks(r, "reviewer")).toEqual(["grok/grok-4.7"]);
    for (const profile of Object.keys(load().profiles)) {
      const usages: Usage[] = [{}, { claude: { weekly: 0.99 } }, { codex: { weekly: 0.99 } }];
      for (const usage of usages) {
        const res = resolveRoles(load(), { profile, usage });
        const coders = res.roles.coder.picks.map(vendorOf);
        for (const rv of res.roles.reviewer.picks) expect(coders).not.toContain(vendorOf(rv));
      }
    }
  });

  it("Claude weekly ≥ 70% switches to save-claude", () => {
    const r = resolveRoles(load(), { usage: { claude: { weekly: 0.7 } } });
    expect(r.profile).toBe("save-claude");
    expect(r.reason).toContain("claude weekly");
    expect(picks(r, "coder")).toEqual(["codex/default"]);
    expect(picks(r, "reviewer")).toEqual(["grok/grok-4.7"]);
  });

  it("save-claude: Sonnet reviews security tasks when Grok is out, Haiku otherwise", () => {
    const usage = { grok: { weekly: 0.95 } };
    const sec = resolveRoles(load(), { profile: "save-claude", tags: ["security"], usage });
    expect(picks(sec, "reviewer")).toEqual(["claude/claude-sonnet-5-5"]);
    const plain = resolveRoles(load(), { profile: "save-claude", usage });
    expect(picks(plain, "reviewer")).toEqual(["claude/claude-haiku-5-5"]);
  });

  it("'critical' tag selects quality with two parallel reviewers", () => {
    const r = resolveRoles(load(), { tags: ["critical"], usage: { claude: { weekly: 0.8 } } });
    expect(r.profile).toBe("quality"); // tag rule wins over the usage rule
    expect(picks(r, "coder")).toEqual(["claude/claude-opus-5-5"]);
    expect(picks(r, "reviewer")).toEqual(["codex/default", "grok/grok-4.7"]);
  });

  it("an explicit profile overrides auto-switching", () => {
    const r = resolveRoles(load(), { profile: "balanced", tags: ["critical"] });
    expect(r).toMatchObject({ profile: "balanced", reason: "explicit" });
    expect(() => resolveRoles(load(), { profile: "nope" })).toThrow(/unknown profile/);
  });

  it("marks a role exhausted when every candidate is out", () => {
    const usage = { grok: { weekly: 1 }, cursor: { weekly: 1 } };
    const r = resolveRoles(load(), { profile: "save-claude", usage });
    expect(r.roles.orchestrator.exhausted).toBe(true);
    expect(r.roles.orchestrator.picks).toEqual([]);
  });
});

describe("agent-roles: validation", () => {
  const mutate = (fn: (c: RolesConfig) => void) => {
    const c = load();
    fn(c);
    return validateRoles(c).join("\n");
  };

  it("rejects local models in workflow roles", () => {
    expect(
      mutate((c) => {
        p(c, "balanced").roles.tester.candidates.push({ agent: "local" });
      }),
    ).toMatch(/reserved for local RAG/);
  });

  it("rejects Junie (omitted for now)", () => {
    expect(
      mutate((c) => {
        p(c, "balanced").roles.tester.candidates.push({ agent: "junie" });
      }),
    ).toMatch(/"junie" is omitted for now/);
  });

  it("requires a fallback for every role", () => {
    expect(
      mutate((c) => {
        p(c, "balanced").roles.planner.candidates = [{ agent: "grok" }];
      }),
    ).toMatch(/balanced\.planner: needs 2 untagged/);
  });

  it("tagged-only candidates don't count as fallbacks", () => {
    expect(
      mutate((c) => {
        p(c, "balanced").roles.planner.candidates = [
          { agent: "grok" },
          { agent: "antigravity", forTags: ["docs"] },
        ];
      }),
    ).toMatch(/needs 2 untagged/);
  });

  it("requires every role in every profile", () => {
    expect(
      mutate((c) => {
        delete (p(c, "quality").roles as Partial<Profile["roles"]>).tester;
      }),
    ).toMatch(/quality: missing role "tester"/);
  });

  it("rejects a reviewer pool that would review its own vendor's code", () => {
    expect(
      mutate((c) => {
        p(c, "balanced").roles.reviewer.candidates = [
          { agent: "claude", model: "claude-sonnet-5-5" },
          { agent: "codex" },
        ];
      }),
    ).toMatch(/reviewer needs 2 untagged candidates from a vendor other than anthropic/);
  });

  it("rejects unknown agents, efforts, profiles and duplicates", () => {
    const out = mutate((c) => {
      c.defaultProfile = "missing";
      c.autoSwitch.push({ when: { tag: "x" }, profile: "ghost" });
      p(c, "balanced").roles.tester.candidates.push({ agent: "foo" }, { agent: "codex" });
      p(c, "balanced").roles.planner.candidates = [
        { agent: "grok", effort: "extreme" },
        { agent: "antigravity" },
      ];
    });
    expect(out).toMatch(/defaultProfile "missing"/);
    expect(out).toMatch(/unknown profile "ghost"/);
    expect(out).toMatch(/unknown agent "foo"/);
    expect(out).toMatch(/duplicate candidate codex\/default/);
    expect(out).toMatch(/unknown effort "extreme"/);
  });

  it("rejects an out-of-range switch threshold", () => {
    expect(
      mutate((c) => {
        c.switchAtUtilization = 1.5;
      }),
    ).toMatch(/switchAtUtilization/);
  });
});
