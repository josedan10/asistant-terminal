import { describe, expect, it } from "vitest";
import {
  loadChoices,
  parsePlan,
  parseTeam,
  parseTeams,
  saveChoices,
  type Team,
  teamSessionIds,
  teamSummary,
} from "./teams.ts";

const team = {
  id: "t1",
  goal: "add subtract",
  profile: "balanced",
  reason: "default",
  status: "deferred",
  detail: "no reviewer candidate can take this now",
  worktree: "/wt",
  stages: [{ role: "planner", agent: "claude", model: null, sessionId: "s1", state: "done" }],
  roles: [
    { role: "planner", agent: "claude", model: null, source: "routed", reason: null },
    { role: "reviewer", agent: null, model: null, source: "unrouted", reason: "same vendor" },
  ],
};

describe("parseTeam", () => {
  it("reads a team the daemon sent", () => {
    const t = parseTeam(team);
    expect(t?.status).toBe("deferred");
    expect(t?.roles[1]).toEqual({
      role: "reviewer",
      agent: null,
      model: null,
      source: "unrouted",
      reason: "same vendor",
    });
    expect(t?.stages[0]?.sessionId).toBe("s1");
  });

  it("refuses a team with an unknown status or role, and drops bad lines", () => {
    expect(parseTeam({ ...team, status: "exploded" })).toBeNull();
    expect(parseTeam({ ...team, roles: "x" })).toBeNull();
    const t = parseTeam({
      ...team,
      roles: [{ role: "orchestrator", agent: "x", source: "routed" }],
    });
    expect(t?.roles).toEqual([]);
  });

  it("reads the messages waiting for the orchestrator, and none from an older daemon", () => {
    const t = parseTeam({ ...team, queued: ["use a bigint", 7, "add tests"] });
    expect(t?.queued).toEqual(["use a bigint", "add tests"]);
    expect(parseTeam(team)?.queued).toEqual([]);
  });

  it("reads the steps the planner dropped, and none from an older daemon", () => {
    const t = parseTeam({
      ...team,
      dropped: [{ role: "tester", task: "test it" }, { role: "orchestrator", task: "x" }, 3],
    });
    expect(t?.dropped).toEqual([{ role: "tester", task: "test it" }]);
    expect(parseTeam(team)?.dropped).toEqual([]);
  });

  it("preserves stage failure detail and defaults missing detail to null", () => {
    const planner = team.stages[0];
    const t = parseTeam({
      ...team,
      stages: [planner, { ...planner, role: "coder", state: "failed", detail: "Build failed" }],
    });
    expect(t?.stages.map((stage) => stage.detail)).toEqual([null, "Build failed"]);
  });

  it("parses a list and skips what is not a team", () => {
    expect(parseTeams([team, 3, null]).map((t) => t.id)).toEqual(["t1"]);
    expect(parseTeams({})).toEqual([]);
  });
});

describe("teamSessionIds and teamSummary", () => {
  const parsed = parseTeam({
    ...team,
    stages: [
      { role: "orchestrator", agent: "claude", sessionId: "s0", state: "done", round: 0 },
      { role: "coder", agent: "claude", sessionId: "s1", state: "running", round: 0 },
      { role: "coder", agent: "claude", sessionId: null, state: "failed", round: 0 },
    ],
    createdAt: 7,
  }) as Team;

  it("lists the sessions of every stage", () => {
    expect([...teamSessionIds([parsed])].sort()).toEqual(["s0", "s1"]);
    expect(parsed.createdAt).toBe(7);
  });

  it("names the running stages, else counts the stages", () => {
    expect(teamSummary(parsed)).toBe("3 stages · coder running");
    expect(teamSummary({ ...parsed, stages: parsed.stages.slice(0, 1) })).toBe("1 stage");
  });
});

describe("choosing who takes a role", () => {
  it("reads the first pick of each role from a plan and drops what is malformed", () => {
    const raw = {
      roles: {
        orchestrator: { picks: [{ agent: "claude", model: null }] },
        coder: { picks: [{ agent: "codex", model: "gpt" }, { agent: "claude" }] },
        tester: { picks: [] },
        reviewer: "nope",
      },
    };
    expect(parsePlan(raw)).toEqual({
      orchestrator: { agent: "claude", model: null },
      coder: { agent: "codex", model: "gpt" },
    });
    expect(parsePlan(null)).toEqual({});
  });

  it("keeps the choices for the next team and ignores stored junk", () => {
    let stored = "";
    const storage = {
      getItem: () => stored,
      setItem: (_: string, v: string) => {
        stored = v;
      },
    };
    saveChoices([{ role: "coder", agent: "codex", model: null }], storage);
    expect(loadChoices(storage)).toEqual([{ role: "coder", agent: "codex", model: null }]);
    stored = JSON.stringify([{ role: "coder", agent: "cursor" }, { role: "pilot" }, 3]);
    expect(loadChoices(storage)).toEqual([]);
    stored = "not json";
    expect(loadChoices(storage)).toEqual([]);
  });
});
