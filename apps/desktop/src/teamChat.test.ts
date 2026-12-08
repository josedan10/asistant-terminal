import { describe, expect, it } from "vitest";
import { describePlan, stepsLeft, teamLines } from "./teamChat.ts";
import type { Stage, Team } from "./teams.ts";
import type { StoredEvent } from "./timeline.ts";

const stage = (role: Stage["role"], sessionId: string, extra: Partial<Stage> = {}): Stage => ({
  role,
  agent: role === "planner" ? "grok" : role === "reviewer" ? "codex" : "claude",
  model: null,
  sessionId,
  detail: null,
  state: "done",
  round: 0,
  ...extra,
});

function team(extra: Partial<Team> = {}): Team {
  return {
    id: "t1",
    goal: "start the next stage",
    profile: "balanced",
    reason: "default",
    status: "done",
    detail: null,
    worktree: "/wt",
    stages: [],
    roles: [],
    steps: [],
    plannedBy: "orchestrator",
    planNote: null,
    dropped: [],
    followUps: [],
    queued: [],
    createdAt: 0,
    ...extra,
  };
}

let seq = 0;
const msg = (session: string, ts: number, role: "user" | "assistant", text: string) =>
  ({
    seq: ++seq,
    event: { ts, agent: "claude", sessionId: session, kind: { type: "message", role, text } },
  }) as unknown as StoredEvent;
const tool = (session: string, ts: number, name: string) =>
  ({
    seq: ++seq,
    event: {
      ts,
      agent: "claude",
      sessionId: session,
      kind: { type: "tool_call", id: `c${seq}`, name, summary: "docs/ROADMAP.md" },
    },
  }) as unknown as StoredEvent;

const PLAN = '{"steps":[{"role":"planner","task":"plan 5E"},{"role":"coder","task":"build 5E"}]}';

describe("teamLines", () => {
  it("is every session's replies in one conversation, labelled by role and agent", () => {
    const t = team({
      stages: [stage("orchestrator", "o"), stage("planner", "p"), stage("coder", "c")],
    });
    const events = new Map([
      ["o", [msg("o", 10, "assistant", PLAN)]],
      [
        "p",
        [
          msg("p", 20, "user", "You are the planner… (the prompt Rook wrote)"),
          tool("p", 21, "Read"),
          msg("p", 22, "assistant", "Change only docs/ROADMAP.md"),
        ],
      ],
      ["c", [msg("c", 30, "assistant", "Opened PR #89")]],
    ]);
    const lines = teamLines(t, events);
    expect(lines.map((l) => [l.speaker, l.label])).toEqual([
      ["you", "YOU"],
      ["agent", "ORCHESTRATOR · CLAUDE"],
      ["agent", "PLANNER · GROK"],
      ["agent", "CODER · CLAUDE"],
      ["system", "TEAM"],
    ]);
    expect(lines[0]?.text).toBe("start the next stage");
    expect(lines[1]?.text).toContain("1. **planner**: plan 5E\n2. **coder**: build 5E");
    expect(lines.map((l) => l.text).join("\n")).not.toContain("the prompt Rook wrote");
    expect(new Set(lines.map((l) => l.key)).size).toBe(lines.length);

    const withActions = teamLines(t, events, true);
    expect(withActions.find((l) => l.speaker === "action")?.label).toBe("PLANNER · Read");
  });

  it("opens each round with what the person asked, and keeps a reply sent to a stage", () => {
    const t = team({
      followUps: ["you didn't need five agents"],
      stages: [stage("coder", "c0"), stage("orchestrator", "o1", { round: 1 })],
    });
    const events = new Map([
      [
        "c0",
        [
          msg("c0", 1, "assistant", "Which file?"),
          msg("c0", 2, "user", "the roadmap"),
          msg("c0", 3, "assistant", "Done."),
        ],
      ],
      ["o1", [msg("o1", 9, "assistant", '{"steps":[{"role":"coder","task":"docs only"}]}')]],
    ]);
    const said = teamLines(t, events).map((l) => `${l.label}: ${l.text}`);
    expect(said).toEqual([
      "YOU: start the next stage",
      "CODER · CLAUDE: Which file?",
      "YOU: the roadmap",
      "CODER · CLAUDE: Done.",
      "YOU: you didn't need five agents",
      "ORCHESTRATOR · CLAUDE: Plan for this round:\n\n1. **coder**: docs only",
      "TEAM: done",
    ]);
  });

  it("says what the planner dropped, why the coder runs alone, and which stage is working", () => {
    const t = team({
      status: "running",
      planNote: "the orchestrator failed; the coder works on the goal alone",
      dropped: [
        { role: "tester", task: "test 5E" },
        { role: "reviewer", task: "review 5E" },
      ],
      stages: [
        stage("orchestrator", "o"),
        stage("planner", "p"),
        stage("coder", "c", { state: "running" }),
      ],
    });
    const text = teamLines(t, new Map()).map((l) => l.text);
    expect(text).toContain("the orchestrator failed; the coder works on the goal alone");
    expect(text).toContain(
      "the planner dropped the tester and the reviewer: nothing for them to do",
    );
    expect(text.at(-1)).toBe("the coder is working…");
  });

  it("shows a failed stage and a failed team with why", () => {
    const t = team({
      status: "failed",
      detail: "the coder stage failed",
      stages: [stage("coder", "c", { state: "failed", detail: "exit 3" })],
    });
    const lines = teamLines(t, new Map());
    expect(lines.map((l) => [l.text, l.tone])).toEqual([
      ["start the next stage", "neutral"],
      ["the coder failed: exit 3", "fail"],
      ["failed: the coder stage failed", "fail"],
    ]);
  });

  it("shows the raw reply of an orchestrator whose reply is not a plan", () => {
    expect(describePlan("I would use the coder.")).toBeNull();
    expect(describePlan('{"steps":[]}')).toBeNull();
    expect(describePlan('{"steps":[{"role":3}]}')).toBeNull();
    expect(describePlan("{not json}")).toBeNull();
  });
});

describe("stepsLeft", () => {
  it("is the current round's planned steps that have not started", () => {
    const t = team({
      status: "running",
      steps: [
        { role: "coder", task: "a" },
        { role: "tester", task: "b" },
        { role: "reviewer", task: "c" },
      ],
      stages: [stage("tester", "old", { round: 0 }), stage("coder", "c", { round: 1 })],
      followUps: ["more"],
    });
    expect(stepsLeft(t).map((s) => s.role)).toEqual(["tester", "reviewer"]);
  });
});
