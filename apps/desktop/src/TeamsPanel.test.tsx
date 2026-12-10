import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, assert, describe, expect, it, vi } from "vitest";
import { BoardStore } from "./board.ts";
import type { LauncherApi, Models } from "./launcher.ts";
import { TeamsPanel } from "./TeamsPanel.tsx";
import type { Team, TeamsApi } from "./teams.ts";
import { card, stubLayout } from "./testing.ts";
import type { Page } from "./timeline.ts";

stubLayout(800, 600, 22);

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
    dropped: [],
    followUps: [],
    queued: [],
    createdAt: 0,
    ...extra,
  };
}

function api(
  teams: Team[] = [team()],
): TeamsApi & Record<keyof TeamsApi, ReturnType<typeof vi.fn>> {
  return {
    list: vi.fn(async () => teams),
    plan: vi.fn(async () => ({ coder: { agent: "claude", model: "claude-sonnet-5-5" } })),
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
    followUp: vi.fn(async (id: string, goal: string) => {
      const t = teams.find((x) => x.id === id) ?? team({ id });
      return t.status === "running"
        ? { ...t, queued: [...t.queued, goal] }
        : { ...t, status: "running", followUps: [...t.followUps, goal] };
    }),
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
  afterEach(() => {
    cleanup();
    localStorage.clear();
  });

  it("draws every role as a node, and several reviewers side by side", async () => {
    const t = team({
      roles: [
        ...team().roles,
        { role: "reviewer", agent: "claude", model: null, source: "routed", reason: null },
      ],
    });
    const a = api([t]);
    render(<TeamsPanel cwd="/repo" api={a} launcher={launcher} every={60_000} zoom={1} />);
    expect(await screen.findByRole("button", { name: "planner stage" })).toBeTruthy();
    expect(screen.getAllByRole("button", { name: "reviewer stage" })).toHaveLength(2);
    expect(screen.getAllByText("not started").length).toBe(5);
  });

  it("keeps the team's one conversation in the side panel and a stage's actions in the main view", async () => {
    const started = team({
      stages: [
        {
          role: "orchestrator",
          agent: "claude",
          model: null,
          sessionId: "s0",
          detail: null,
          state: "done",
          round: 0,
        },
        {
          role: "planner",
          agent: "claude",
          model: null,
          sessionId: "s1",
          detail: "ran long",
          state: "done",
          round: 0,
        },
      ],
    });
    const fetcher = vi.fn(async (id: string) =>
      id === "s0"
        ? {
            nextBefore: null,
            events: [
              ev(1, {
                type: "message",
                role: "assistant",
                text: '{"steps":[{"role":"planner","task":"plan subtract"}]}',
              }),
            ] as never,
          }
        : page,
    );
    const a = api([started]);
    render(
      <TeamsPanel
        cwd="/repo"
        api={a}
        launcher={launcher}
        every={60_000}
        timelineFetcher={fetcher}
        zoom={1}
      />,
    );
    // The conversation is there before any stage is picked: every agent's replies, in order.
    const side = await screen.findByRole("complementary", { name: "team conversation" });
    await waitFor(() => expect(side.textContent).toContain("here is the plan"));
    expect(side.textContent).toContain("add subtract");
    expect(side.textContent).toContain("ORCHESTRATOR · CLAUDE");
    expect(side.textContent).toContain("plan subtract");
    expect(side.textContent).toContain("PLANNER · CLAUDE");
    expect(side.textContent).not.toContain("please plan");
    expect(side.textContent).not.toContain("src/lib.rs");
    // Actions join it on request.
    fireEvent.click(within(side).getByLabelText("show actions"));
    expect(side.textContent).toContain("src/lib.rs");

    const node = await screen.findByRole("button", { name: "planner stage" });
    await act(async () => fireEvent.click(node));
    const main = screen.getByLabelText("planner details");
    await waitFor(() => expect(main.textContent).toContain("src/lib.rs"));
    expect(main.textContent).not.toContain("here is the plan");
    expect(main.textContent).toContain("ran long");
  });

  it("says a stage that has not started has not started", async () => {
    const a = api();
    render(<TeamsPanel cwd="/repo" api={a} launcher={launcher} every={60_000} zoom={1} />);
    const node = await screen.findByRole("button", { name: "tester stage" });
    await act(async () => fireEvent.click(node));
    expect(screen.getByText("This stage has not started.")).toBeTruthy();
  });

  it("keeps stage details and the conversation scoped to the expanded team", async () => {
    const teams = api([team(), team({ id: "t2", goal: "another goal" })]);
    const panel = (zoom: number) => (
      <TeamsPanel cwd="/repo" api={teams} launcher={launcher} every={60_000} zoom={zoom} />
    );
    const { rerender } = render(panel(1));
    fireEvent.click(await screen.findByRole("button", { name: "planner stage" }));
    expect(screen.getByLabelText("planner details")).toBeTruthy();
    expect(screen.getByLabelText("conversation with team t1")).toBeTruthy();
    rerender(panel(0));
    expect(screen.queryByLabelText("planner details")).toBeNull();
    rerender(panel(1));
    expect(screen.getByLabelText("planner details")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "focus team t2" }));
    expect(screen.queryByLabelText("planner details")).toBeNull();
    expect(screen.queryByLabelText("conversation with team t1")).toBeNull();
    expect(screen.getByLabelText("conversation with team t2").textContent).toContain(
      "another goal",
    );
  });

  it("tells the board its teams, and focuses the one the board chose", async () => {
    const teams = api([team(), team({ id: "t2", goal: "another goal" })]);
    const seen: Team[][] = [];
    const panel = (show: { id: string; n: number } | null) => (
      <TeamsPanel
        cwd="/repo"
        api={teams}
        launcher={launcher}
        every={60_000}
        zoom={1}
        onTeams={(list) => seen.push(list)}
        show={show}
      />
    );
    const { rerender } = render(panel(null));
    await screen.findByLabelText("conversation with team t1");
    expect(seen.at(-1)?.map((t) => t.id)).toEqual(["t1", "t2"]);
    rerender(panel({ id: "t2", n: 1 }));
    expect(screen.getByLabelText("conversation with team t2")).toBeTruthy();
  });

  it("offers a reply to a stage that waits for one, under the conversation", async () => {
    const working = team({
      stages: [
        {
          role: "coder",
          agent: "claude",
          model: null,
          sessionId: "c1",
          detail: null,
          state: "running",
          round: 0,
        },
      ],
    });
    const store = new BoardStore(() => () => undefined);
    store.push({
      type: "snapshot",
      cards: [card("c1", { state: "waiting_input", agent: "claude" })],
      seq: 1,
      version: null,
    });
    store.flush();
    const fetcher = vi.fn(async () => ({ events: [], nextBefore: null }));
    render(
      <TeamsPanel
        cwd="/repo"
        api={api([working])}
        launcher={launcher}
        every={60_000}
        store={store}
        timelineFetcher={fetcher}
      />,
    );
    const side = await screen.findByRole("complementary", { name: "team conversation" });
    expect(within(side).getByLabelText("reply to the coder")).toBeTruthy();
    expect(within(side).getByText("The coder is waiting for your reply.")).toBeTruthy();
  });

  it("starts a team on a goal in the current project", async () => {
    const a = api([]);
    render(<TeamsPanel cwd="/repo" api={a} launcher={launcher} every={60_000} zoom={1} />);
    fireEvent.change(screen.getByLabelText("team goal"), { target: { value: "  add subtract " } });
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Start team" })));
    expect(a.start).toHaveBeenCalledWith("add subtract", "/repo", []);
    expect(await screen.findByLabelText("team t2")).toBeTruthy();
  });

  it("sends a message to a working team, which waits for the orchestrator", async () => {
    const a = api();
    render(<TeamsPanel cwd="/repo" api={a} launcher={launcher} every={60_000} />);
    const box = await screen.findByLabelText("message to team");
    expect(screen.getByText(/adds this to the plan before the next step/)).toBeTruthy();
    expect(screen.getByRole("complementary", { name: "team conversation" }).contains(box)).toBe(
      true,
    );
    const send = screen.getByRole("button", { name: "Send to team" });
    expect(send.hasAttribute("disabled")).toBe(true);
    fireEvent.change(box, { target: { value: "  use a bigint " } });
    await act(async () => fireEvent.click(send));
    expect(a.followUp).toHaveBeenCalledWith("t1", "use a bigint");
    const queued = await screen.findByLabelText("queued messages");
    expect(queued.textContent).toContain("use a bigint");
    expect((box as HTMLTextAreaElement).value).toBe("");

    // A second message, sent with the keyboard, joins the first.
    fireEvent.change(box, { target: { value: "and add tests" } });
    await act(async () => fireEvent.keyDown(box, { key: "Enter", metaKey: true }));
    expect(a.followUp).toHaveBeenLastCalledWith("t1", "and add tests");
  });

  it("gives a team that has ended another goal", async () => {
    const a = api([team({ status: "done" })]);
    render(<TeamsPanel cwd="/repo" api={a} launcher={launcher} every={60_000} />);
    const box = await screen.findByLabelText("message to team");
    expect(screen.getByText("Starts a new round in the same worktree.")).toBeTruthy();
    fireEvent.change(box, { target: { value: "open the pull request" } });
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Send to team" })));
    expect(a.followUp).toHaveBeenCalledWith("t1", "open the pull request");
    await waitFor(() =>
      expect(screen.getByText(/adds this to the plan before the next step/)).toBeTruthy(),
    );
    expect(screen.queryByLabelText("queued messages")).toBeNull();
  });

  it("keeps a refused message and shows why", async () => {
    const a = api();
    a.followUp = vi.fn(async () => {
      throw new Error("the team already has 20 messages waiting for its orchestrator");
    }) as never;
    render(<TeamsPanel cwd="/repo" api={a} launcher={launcher} every={60_000} />);
    const box = await screen.findByLabelText("message to team");
    fireEvent.change(box, { target: { value: "one more" } });
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Send to team" })));
    expect((await screen.findByRole("alert")).textContent).toContain("messages waiting");
    expect((box as HTMLTextAreaElement).value).toBe("one more");
  });

  const png = () => new File(["x"], "shot.png", { type: "image/png" });
  const paste = (target: HTMLElement) =>
    fireEvent.paste(target, { clipboardData: { files: [png()], types: ["Files"] } });

  it("starts a team on a pasted screenshot, saved in the project and named in the goal", async () => {
    const a = api([]);
    const save = vi.fn(async () => ["/repo/.rook/attachments/a.png"]);
    render(
      <TeamsPanel cwd="/repo" api={a} launcher={launcher} every={60_000} save={save as never} />,
    );
    const goal = screen.getByLabelText("team goal");
    paste(goal);
    await waitFor(() => screen.getByAltText("shot.png"));
    // An image alone is enough to start.
    const start = screen.getByRole("button", { name: "Start team" });
    expect(start.hasAttribute("disabled")).toBe(false);
    fireEvent.change(goal, { target: { value: "match this design" } });
    await act(async () => fireEvent.click(start));
    expect(save).toHaveBeenCalledWith("/repo", expect.arrayContaining([expect.anything()]));
    expect(a.start).toHaveBeenCalledWith(
      "match this design\n\nRead these image files:\n- /repo/.rook/attachments/a.png",
      "/repo",
      [],
    );
    expect(screen.queryByAltText("shot.png")).toBeNull();
  });

  it("sends an image to a team, saved in the team's worktree", async () => {
    const a = api();
    const save = vi.fn(async () => ["/wt/.rook/attachments/b.png"]);
    render(
      <TeamsPanel cwd="/repo" api={a} launcher={launcher} every={60_000} save={save as never} />,
    );
    const box = await screen.findByLabelText("message to team");
    paste(box);
    await waitFor(() => screen.getByAltText("shot.png"));
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Send to team" })));
    expect(save).toHaveBeenCalledWith("/wt", expect.arrayContaining([expect.anything()]));
    expect(a.followUp).toHaveBeenCalledWith(
      "t1",
      "Look at the attached images.\n\nRead these image files:\n- /wt/.rook/attachments/b.png",
    );
  });

  it("keeps the message and its images when they cannot be saved", async () => {
    const a = api();
    render(
      <TeamsPanel
        cwd="/repo"
        api={a}
        launcher={launcher}
        every={60_000}
        save={(async () => Promise.reject("disk full")) as never}
      />,
    );
    const box = await screen.findByLabelText("message to team");
    paste(box);
    await waitFor(() => screen.getByAltText("shot.png"));
    fireEvent.change(box, { target: { value: "see this" } });
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Send to team" })));
    expect((await screen.findByRole("alert")).textContent).toContain("disk full");
    expect(a.followUp).not.toHaveBeenCalled();
    expect((box as HTMLTextAreaElement).value).toBe("see this");
    expect(screen.getByAltText("shot.png")).toBeTruthy();
  });

  it("will not start without a project directory", () => {
    render(<TeamsPanel cwd="" api={api([])} launcher={launcher} every={60_000} />);
    expect(screen.getByRole("button", { name: "Start team" }).hasAttribute("disabled")).toBe(true);
    expect(screen.getByText("Choose a project directory first.")).toBeTruthy();
  });

  it("starts in the folder picked, which need not be the current project", async () => {
    const a = api([]);
    const pickFolder = vi.fn(async () => "/other");
    render(
      <TeamsPanel cwd="/repo" api={a} launcher={{ ...launcher, pickFolder }} every={60_000} />,
    );
    const folder = screen.getByLabelText<HTMLInputElement>("Folder");
    expect(folder.value).toBe("/repo");
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Browse…" })));
    expect(pickFolder).toHaveBeenCalledWith("/repo");
    expect(folder.value).toBe("/other");
    expect(screen.getByText("Works in /other on its own branch.")).toBeTruthy();
    fireEvent.change(screen.getByLabelText("team goal"), { target: { value: "go" } });
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Start team" })));
    expect(a.start).toHaveBeenCalledWith("go", "/other", []);
  });

  it("takes a typed folder when there is no current project", async () => {
    const a = api([]);
    render(<TeamsPanel cwd="" api={a} launcher={launcher} every={60_000} />);
    fireEvent.change(screen.getByLabelText("Folder"), { target: { value: " /typed " } });
    fireEvent.change(screen.getByLabelText("team goal"), { target: { value: "go" } });
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Start team" })));
    expect(a.start).toHaveBeenCalledWith("go", "/typed", []);
  });

  it("starts with the agents and models chosen, and remembers them", async () => {
    const a = api([]);
    const view = render(<TeamsPanel cwd="/repo" api={a} launcher={launcher} every={60_000} />);
    await act(async () =>
      fireEvent.click(screen.getByRole("button", { name: "Agents and models" })),
    );
    expect(
      screen.getByRole("option", { name: "Default: claude · claude-sonnet-5-5" }),
    ).toBeTruthy();
    await act(async () => {
      fireEvent.change(screen.getByLabelText("coder agent"), { target: { value: "claude" } });
    });
    fireEvent.change(screen.getByLabelText("coder model"), {
      target: { value: "claude-opus-5-5" },
    });
    // Grok picks its own model, so none is offered.
    fireEvent.change(screen.getByLabelText("tester agent"), { target: { value: "grok" } });
    expect(screen.queryByLabelText("tester model")).toBeNull();
    fireEvent.change(screen.getByLabelText("team goal"), { target: { value: "go" } });
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Start team" })));
    const chosen = [
      { role: "coder", agent: "claude", model: "claude-opus-5-5" },
      { role: "tester", agent: "grok", model: null },
    ];
    expect(a.start).toHaveBeenCalledWith("go", "/repo", chosen);

    view.unmount();
    render(<TeamsPanel cwd="/repo" api={a} launcher={launcher} every={60_000} />);
    fireEvent.click(screen.getByRole("button", { name: "Agents and models (2 chosen)" }));
    expect(screen.getByLabelText<HTMLSelectElement>("coder agent").value).toBe("claude");
    fireEvent.click(screen.getByRole("button", { name: "Use the defaults" }));
    expect(screen.getByLabelText<HTMLSelectElement>("coder agent").value).toBe("");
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
          detail: null,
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
    await waitFor(() => expect(screen.getAllByText("stopped").length).toBeGreaterThan(0));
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
          detail: null,
          state: "running",
          round: 0,
        },
        {
          role: "reviewer",
          agent: "codex",
          model: null,
          sessionId: "r2",
          detail: null,
          state: "done",
          round: 0,
        },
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
          detail: null,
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
          detail: null,
          state: "running",
          round: 0,
        },
        {
          role: "reviewer",
          agent: "codex",
          model: null,
          sessionId: "r2",
          detail: null,
          state: "done",
          round: 0,
        },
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
      .getAllByRole("group", { name: "reviewer node" })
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
