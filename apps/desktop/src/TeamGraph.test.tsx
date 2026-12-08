import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { MainKeyHandler } from "./mainFocus.ts";
import { TeamGraph } from "./TeamGraph.tsx";
import { graphNodes, type Stage, type Team } from "./teams.ts";
import { card } from "./testing.ts";

afterEach(cleanup);

const ROLES = [
  {
    role: "planner" as const,
    agent: "claude",
    model: null,
    source: "routed" as const,
    reason: null,
  },
  { role: "coder" as const, agent: "claude", model: null, source: "routed" as const, reason: null },
  {
    role: "tester" as const,
    agent: "claude",
    model: null,
    source: "routed" as const,
    reason: null,
  },
  {
    role: "reviewer" as const,
    agent: "codex",
    model: null,
    source: "routed" as const,
    reason: null,
  },
];

function stage(extra: Partial<Stage> & Pick<Stage, "role">): Stage {
  return {
    agent: "claude",
    model: null,
    sessionId: null,
    state: "done",
    detail: null,
    round: 0,
    ...extra,
  };
}

function team(extra: Partial<Team> = {}): Team {
  return {
    id: "t1",
    goal: "add subtract",
    profile: "balanced",
    reason: "default",
    status: "running",
    detail: null,
    worktree: "/wt",
    stages: [],
    roles: ROLES,
    steps: [],
    plannedBy: "pending",
    planNote: null,
    dropped: [],
    followUps: [],
    queued: [],
    createdAt: 0,
    ...extra,
  };
}

describe("graphNodes", () => {
  it("shows only the orchestrator, waiting, before the team has a plan", () => {
    const nodes = graphNodes(team());
    expect(nodes.map((n) => [n.role, n.state])).toEqual([["orchestrator", "waiting"]]);
  });

  it("lists the orchestrator, then its planned steps in pipeline order, waiting until they start", () => {
    const nodes = graphNodes(
      team({
        plannedBy: "orchestrator",
        steps: [
          { role: "coder", task: "add subtract" },
          { role: "reviewer", task: "review it" },
        ],
        stages: [
          stage({ role: "orchestrator", sessionId: "o1", state: "done" }),
          stage({ role: "coder", sessionId: "c1", state: "running" }),
        ],
      }),
    );
    expect(nodes.map((n) => [n.role, n.state])).toEqual([
      ["orchestrator", "done"],
      ["coder", "running"],
      ["reviewer", "waiting"],
    ]);
    expect(nodes[2]?.task).toBe("review it");
    expect(nodes[1]?.sessionId).toBe("c1");
  });

  it("keeps each follow-up round as its own row, earlier rounds unplanned", () => {
    const nodes = graphNodes(
      team({
        followUps: ["do more"],
        plannedBy: "orchestrator",
        steps: [{ role: "tester", task: "test it" }],
        stages: [
          stage({ role: "orchestrator", round: 0, sessionId: "o0" }),
          stage({ role: "coder", round: 0, sessionId: "c0" }),
          stage({ role: "orchestrator", round: 1, sessionId: "o1", state: "done" }),
        ],
      }),
    );
    expect(nodes.map((n) => `${n.round}:${n.role}:${n.state}`)).toEqual([
      "0:orchestrator:done",
      "0:coder:done",
      "1:orchestrator:done",
      "1:tester:waiting",
    ]);
  });
});

function renderGraph(t: Team, onOpen = vi.fn()) {
  const keys: { current: MainKeyHandler | null } = { current: null };
  const cards = new Map([["c1", card("c1", { step: "editing math.rs" })]]);
  render(<TeamGraph team={t} cards={cards} onOpen={onOpen} keys={keys} />);
  return { keys, onOpen };
}

const running = () =>
  team({
    plannedBy: "orchestrator",
    steps: [
      { role: "coder", task: "add subtract" },
      { role: "tester", task: "test it" },
    ],
    stages: [
      stage({ role: "orchestrator", sessionId: "o1", state: "done" }),
      stage({ role: "coder", sessionId: "c1", state: "running" }),
    ],
  });

describe("TeamGraph", () => {
  it("draws each box with its role, agent, state and the live step of its session", () => {
    renderGraph(running());
    const graph = screen.getByRole("region", { name: "team graph" });
    const coder = within(graph).getByRole("button", { name: "coder running" });
    expect(coder.textContent).toContain("editing math.rs");
    expect(within(graph).getByRole("button", { name: "tester waiting" }).textContent).toContain(
      "test it",
    );
  });

  it("opens a box's session when it is clicked", () => {
    const { onOpen } = renderGraph(running());
    fireEvent.click(screen.getByRole("button", { name: "coder running" }));
    expect(onOpen).toHaveBeenCalledWith(expect.objectContaining({ sessionId: "c1" }));
  });

  it("starts the highlight on the running box and moves it with the motions", () => {
    const { keys } = renderGraph(running());
    const current = () =>
      screen.getAllByRole("button").find((b) => b.getAttribute("aria-current") === "step");
    expect(current()?.getAttribute("aria-label")).toBe("coder running");
    act(() => {
      expect(keys.current?.({ type: "move", by: 1 })).toBe(true);
    });
    expect(current()?.getAttribute("aria-label")).toBe("tester waiting");
    act(() => {
      keys.current?.({ type: "move", by: 5 });
    });
    expect(current()?.getAttribute("aria-label")).toBe("tester waiting");
    act(() => {
      keys.current?.({ type: "goto", where: "first" });
    });
    expect(current()?.getAttribute("aria-label")).toBe("orchestrator done");
  });

  it("opens the highlighted session on Enter, and leaves a waiting box alone", () => {
    const { keys, onOpen } = renderGraph(running());
    act(() => {
      expect(keys.current?.({ type: "open" })).toBe(true);
    });
    expect(onOpen).toHaveBeenCalledWith(expect.objectContaining({ sessionId: "c1" }));
    act(() => {
      keys.current?.({ type: "move", by: 1 });
    });
    act(() => {
      expect(keys.current?.({ type: "open" })).toBe(false);
    });
    expect(onOpen).toHaveBeenCalledTimes(1);
  });

  it("leaves other motions to the view under it", () => {
    const { keys } = renderGraph(running());
    act(() => {
      expect(keys.current?.({ type: "zoom", to: "in" })).toBe(false);
    });
  });

  it("releases the keys when it leaves the screen", () => {
    const keys: { current: MainKeyHandler | null } = { current: null };
    const { unmount } = render(
      <TeamGraph team={running()} cards={new Map()} onOpen={() => {}} keys={keys} />,
    );
    expect(keys.current).not.toBeNull();
    unmount();
    expect(keys.current).toBeNull();
  });
});
