import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { LauncherApi, Models } from "./launcher.ts";
import { TeamsPanel } from "./TeamsPanel.tsx";
import type { Team, TeamsApi } from "./teams.ts";
import { stubLayout } from "./testing.ts";
import type { Page } from "./timeline.ts";

stubLayout(800, 600, 22);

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

const ev = (seq: number, kind: unknown) => ({
  seq,
  event: { ts: seq, agent: "claude", sessionId: "s1", kind },
});
const page: Page = {
  nextBefore: null,
  events: [
    ev(1, { type: "message", role: "user", text: "please plan" }),
    ev(2, { type: "message", role: "assistant", text: "here is the plan" }),
    ev(3, { type: "tool_call", id: "c1", name: "Read", summary: "src/lib.rs" }),
  ] as never,
};

describe("TeamsPanel", () => {
  afterEach(cleanup);

  it("draws every role as a node, and several reviewers side by side", async () => {
    const t = team({
      roles: [
        ...team().roles,
        { role: "reviewer", agent: "claude", model: null, source: "routed", reason: null },
      ],
    });
    const a = api([t]);
    render(<TeamsPanel cwd="/repo" api={a} launcher={launcher} every={60_000} />);
    expect(await screen.findByRole("button", { name: "planner stage" })).toBeTruthy();
    expect(screen.getAllByRole("button", { name: "reviewer stage" })).toHaveLength(2);
    expect(screen.getAllByText("not started").length).toBe(5);
  });

  it("keeps the conversation in the side panel and the actions in the main view", async () => {
    const started = team({
      stages: [
        {
          role: "planner",
          agent: "claude",
          model: null,
          sessionId: "s1",
          detail: "ran long",
          state: "done",
        },
      ],
    });
    const fetcher = vi.fn(async () => page);
    const a = api([started]);
    render(
      <TeamsPanel
        cwd="/repo"
        api={a}
        launcher={launcher}
        every={60_000}
        timelineFetcher={fetcher}
      />,
    );
    const node = await screen.findByRole("button", { name: "planner stage" });
    await act(async () => fireEvent.click(node));
    const side = await screen.findByLabelText("planner conversation");
    const main = screen.getByLabelText("planner details");
    await waitFor(() => expect(side.textContent).toContain("here is the plan"));
    expect(side.textContent).toContain("please plan");
    expect(side.textContent).not.toContain("src/lib.rs");
    await waitFor(() => expect(main.textContent).toContain("src/lib.rs"));
    expect(main.textContent).not.toContain("here is the plan");
    expect(main.textContent).toContain("ran long");
  });

  it("says a stage that has not started has no conversation", async () => {
    const a = api();
    render(<TeamsPanel cwd="/repo" api={a} launcher={launcher} every={60_000} />);
    const node = await screen.findByRole("button", { name: "tester stage" });
    await act(async () => fireEvent.click(node));
    expect(screen.getByText("This stage has not started.")).toBeTruthy();
    expect(screen.getByText("No conversation yet.")).toBeTruthy();
  });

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
        {
          role: "planner",
          agent: "claude",
          model: null,
          sessionId: "s1",
          detail: null,
          state: "running",
        },
      ],
    });
    const a = api([started]);
    render(<TeamsPanel cwd="/repo" api={a} launcher={launcher} every={60_000} />);
    expect(await screen.findByText("stage running")).toBeTruthy();
    expect(screen.queryByLabelText("planner agent")).toBeNull();
    expect(screen.getByLabelText("reviewer agent")).toBeTruthy();
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Stop team" })));
    expect(a.stop).toHaveBeenCalledWith("t1");
    await waitFor(() => expect(screen.getAllByText("stopped").length).toBeGreaterThan(0));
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
