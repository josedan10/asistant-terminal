import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, assert, describe, expect, it, vi } from "vitest";
import type { LauncherApi, Models } from "./launcher.ts";
import { TeamsPanel } from "./TeamsPanel.tsx";
import type { Team, TeamsApi } from "./teams.ts";
import { card } from "./testing.ts";

const models: Models = {
  claude: [{ id: "claude-opus-5-5", label: "Opus 5.5", source: "builtin" }],
  codex: [],
  grok: [],
  antigravity: [],
};
const launcher: Pick<LauncherApi, "models"> = { models: async () => models };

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
    roles: [
      { role: "planner", agent: "claude", model: null, source: "routed", reason: null },
      {
        role: "coder",
        agent: "claude",
        model: "claude-sonnet-5-5",
        source: "routed",
        reason: null,
      },
      { role: "tester", agent: "claude", model: null, source: "routed", reason: null },
      { role: "reviewer", agent: "codex", model: null, source: "routed", reason: null },
    ],
    steps: [],
    plannedBy: "pending",
    planNote: null,
    followUps: [],
    ...extra,
  };
}

function api(
  teams: Team[] = [team()],
): TeamsApi & Record<keyof TeamsApi, ReturnType<typeof vi.fn>> {
  return {
    list: vi.fn(async () => teams),
    start: vi.fn(async (goal: string) => team({ id: "t2", goal, status: "running" })),
    setRole: vi.fn(async (id: string, role: string, agent: string | null) =>
      team({
        id,
        roles: (teams[0] as Team).roles.map((l) =>
          l.role === role ? { ...l, agent, source: agent ? "chosen" : "routed" } : l,
        ),
      }),
    ),
    stop: vi.fn(async () => team({ status: "stopped" })),
  } as never;
}

describe("TeamsPanel", () => {
  afterEach(cleanup);

  it("starts a team on a goal in the current project", async () => {
    const a = api([]);
    render(<TeamsPanel cwd="/repo" api={a} launcher={launcher} every={60_000} zoom={1} />);
    fireEvent.change(screen.getByLabelText("team goal"), { target: { value: "  add subtract " } });
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Start team" })));
    expect(a.start).toHaveBeenCalledWith("add subtract", "/repo");
    expect(await screen.findByLabelText("team t2")).toBeTruthy();
  });

  it("will not start without a project directory", () => {
    render(<TeamsPanel cwd="" api={api([])} launcher={launcher} every={60_000} />);
    expect(screen.getByRole("button", { name: "Start team" }).hasAttribute("disabled")).toBe(true);
    expect(screen.getByText("Choose a project directory first.")).toBeTruthy();
  });

  it("switches the agent and model of a role that has not started", async () => {
    const a = api();
    render(<TeamsPanel cwd="/repo" api={a} launcher={launcher} every={60_000} zoom={1} />);
    const select = await screen.findByLabelText("reviewer agent");
    await act(async () => fireEvent.change(select, { target: { value: "claude" } }));
    expect(a.setRole).toHaveBeenCalledWith("t1", "reviewer", "claude", null);
    await act(async () =>
      fireEvent.change(screen.getByLabelText("coder model"), { target: { value: "" } }),
    );
    expect(a.setRole).toHaveBeenLastCalledWith("t1", "coder", "claude", null);
  });

  it("locks a role once its stage has started, and stops a running team", async () => {
    const started = team({
      stages: [
        {
          role: "planner",
          agent: "claude",
          model: null,
          sessionId: "s1",
          state: "running",
          round: 0,
        },
      ],
    });
    const a = api([started]);
    render(<TeamsPanel cwd="/repo" api={a} launcher={launcher} every={60_000} zoom={1} />);
    expect(await screen.findByText("stage running")).toBeTruthy();
    expect(screen.queryByLabelText("planner agent")).toBeNull();
    expect(screen.getByLabelText("reviewer agent")).toBeTruthy();
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Stop team" })));
    expect(a.stop).toHaveBeenCalledWith("t1");
    await waitFor(() => expect(screen.getByText("stopped")).toBeTruthy());
  });

  it("shows why a team waits, and a refused change as an alert", async () => {
    const a = api([
      team({ status: "deferred", detail: "no reviewer candidate can take this now" }),
    ]);
    a.setRole = vi.fn(async () => {
      throw new Error("the coder stage has already started");
    }) as never;
    render(<TeamsPanel cwd="/repo" api={a} launcher={launcher} every={60_000} zoom={1} />);
    expect(await screen.findByText("no reviewer candidate can take this now")).toBeTruthy();
    await act(async () =>
      fireEvent.change(screen.getByLabelText("reviewer agent"), { target: { value: "claude" } }),
    );
    expect((await screen.findByRole("alert")).textContent).toContain("already started");
  });

  it("shows one row per team with every stage of a role at overview", async () => {
    const two = team({
      stages: [
        {
          role: "reviewer",
          agent: "claude",
          model: null,
          sessionId: "r1",
          state: "running",
          round: 0,
        },
        { role: "reviewer", agent: "codex", model: null, sessionId: "r2", state: "done", round: 0 },
      ],
    });
    const other = team({ id: "t3", goal: "second goal" });
    const a = api([two, other]);
    render(<TeamsPanel cwd="/repo" api={a} launcher={launcher} every={60_000} />);
    const canvas = within(screen.getByRole("region", { name: "teams" }));
    const list = within(await canvas.findByRole("list", { name: "team list" }));
    expect(list.getAllByLabelText("pipeline")).toHaveLength(2);
    const first = within(list.getByRole("listitem", { name: "team t1" }));
    const second = within(list.getByRole("listitem", { name: "team t3" }));
    const pipeline = within(first.getByRole("list", { name: "pipeline" }));
    const roles = pipeline.getAllByRole("listitem").map((row) => row.textContent);
    expect(roles).toEqual([
      expect.stringContaining("planner"),
      expect.stringContaining("coder"),
      expect.stringContaining("tester"),
      expect.stringContaining("reviewer"),
    ]);
    expect(roles[3]).toContain("running");
    expect(roles[3]).toContain("done");
    expect(second.getByText("second goal")).toBeTruthy();
    expect(list.queryByLabelText("stages")).toBeNull();
    expect(list.queryByLabelText("reviewer agent")).toBeNull();
    await act(async () => fireEvent.click(first.getByRole("button", { name: "Stop team" })));
    expect(a.stop).toHaveBeenCalledWith("t1");
    expect(first.getByText("stopped")).toBeTruthy();
    expect(first.queryByRole("button", { name: "Stop team" })).toBeNull();
    expect(second.getByRole("button", { name: "Stop team" })).toBeTruthy();
  });

  it("opens only the focused team at detail, joined to its live card", async () => {
    const open = vi.fn();
    const live = team({
      stages: [
        {
          role: "coder",
          agent: "claude",
          model: null,
          sessionId: "s9",
          state: "running",
          round: 0,
        },
      ],
    });
    const other = team({ id: "t3", goal: "second goal" });
    const cards = new Map([
      [
        "s9",
        card("s9", {
          step: "editing math.rs",
          pendingApprovals: 2,
          tokens: { input: 12_300, output: 400, cacheRead: 0, cacheWrite: 0, reasoning: 0 },
        }),
      ],
    ]);
    render(
      <TeamsPanel
        cwd="/repo"
        api={api([live, other])}
        launcher={launcher}
        every={60_000}
        zoom={1}
        cards={cards}
        onOpenSession={open}
      />,
    );
    expect((await screen.findAllByText("editing math.rs")).length).toBeGreaterThan(0);
    expect(screen.getAllByText("12.3k in · 400 out").length).toBeGreaterThan(0);
    expect(screen.getByText("2 approvals")).toBeTruthy();
    expect(screen.getAllByLabelText("stages")).toHaveLength(1);
    fireEvent.click(screen.getByRole("button", { name: "Open coder session" }));
    expect(open).toHaveBeenCalledWith("s9");
    fireEvent.click(screen.getByRole("button", { name: "focus team t3" }));
    expect(screen.queryByRole("button", { name: "Open coder session" })).toBeNull();
    expect(screen.getAllByLabelText("stages")).toHaveLength(1);
  });

  it("keeps parallel reviewer details and session links attached to their own stages", async () => {
    const open = vi.fn();
    const reviewers = team({
      stages: [
        {
          role: "reviewer",
          agent: "claude",
          model: "claude-opus-5-5",
          sessionId: "r1",
          state: "running",
          round: 0,
        },
        { role: "reviewer", agent: "codex", model: null, sessionId: "r2", state: "done", round: 0 },
      ],
    });
    // Reverse the board order so joining by position would attach the wrong details.
    const cards = new Map([
      ["r2", card("r2", { step: "review complete" })],
      ["r1", card("r1", { step: "reading diff", pendingApprovals: 1 })],
    ]);
    render(
      <TeamsPanel
        cwd="/repo"
        api={api([reviewers])}
        launcher={launcher}
        every={60_000}
        zoom={1}
        cards={cards}
        onOpenSession={open}
      />,
    );
    const stages = within(await screen.findByLabelText("stages"));
    const reviewerRows = stages
      .getAllByRole("listitem")
      .filter((row) => within(row).queryByRole("button", { name: "Open reviewer session" }));
    expect(reviewerRows).toHaveLength(2);
    const [firstRow, secondRow] = reviewerRows;
    assert(firstRow && secondRow);
    const first = within(firstRow);
    const second = within(secondRow);
    expect(first.getByText("claude · claude-opus-5-5")).toBeTruthy();
    expect(first.getByText("(routed)")).toBeTruthy();
    expect(first.getByText("stage running")).toBeTruthy();
    expect(first.getByText("reading diff")).toBeTruthy();
    expect(first.getByText(/1 approvals?/)).toBeTruthy();
    expect(second.getByText("codex")).toBeTruthy();
    expect(second.getByText("stage done")).toBeTruthy();
    expect(second.getByText("review complete")).toBeTruthy();
    expect(second.queryByText(/approvals/)).toBeNull();

    fireEvent.click(first.getByRole("button", { name: "Open reviewer session" }));
    fireEvent.click(second.getByRole("button", { name: "Open reviewer session" }));
    expect(open.mock.calls).toEqual([["r1"], ["r2"]]);
  });

  it("asks to zoom and disables the buttons at the ends", async () => {
    const zoom = vi.fn();
    const { rerender } = render(
      <TeamsPanel cwd="/repo" api={api([])} launcher={launcher} every={60_000} onZoom={zoom} />,
    );
    expect(screen.getByRole("button", { name: "zoom out" }).hasAttribute("disabled")).toBe(true);
    fireEvent.click(screen.getByRole("button", { name: "zoom in" }));
    expect(zoom).toHaveBeenCalledWith(1);
    rerender(<TeamsPanel cwd="/repo" api={api([])} launcher={launcher} every={60_000} zoom={5} />);
    expect(screen.getByRole("button", { name: "zoom in" }).hasAttribute("disabled")).toBe(true);
  });
});
