import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { LauncherApi, Models } from "./launcher.ts";
import { TeamsPanel } from "./TeamsPanel.tsx";
import type { Team, TeamsApi } from "./teams.ts";

const models: Models = {
  claude: [{ id: "claude-opus-5-5", label: "Opus 5.5", source: "builtin" }],
  codex: [],
  grok: [],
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
    render(<TeamsPanel cwd="/repo" api={a} launcher={launcher} every={60_000} />);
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
    render(<TeamsPanel cwd="/repo" api={a} launcher={launcher} every={60_000} />);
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
        { role: "planner", agent: "claude", model: null, sessionId: "s1", state: "running" },
      ],
    });
    const a = api([started]);
    render(<TeamsPanel cwd="/repo" api={a} launcher={launcher} every={60_000} />);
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
    render(<TeamsPanel cwd="/repo" api={a} launcher={launcher} every={60_000} />);
    expect(await screen.findByText("no reviewer candidate can take this now")).toBeTruthy();
    await act(async () =>
      fireEvent.change(screen.getByLabelText("reviewer agent"), { target: { value: "claude" } }),
    );
    expect((await screen.findByRole("alert")).textContent).toContain("already started");
  });
});
