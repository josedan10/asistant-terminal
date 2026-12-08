import { act, cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import { Board, folderName } from "./Board.tsx";
import { BoardStore } from "./board.ts";
import type { DirectoryStatus } from "./directoryStatus.ts";
import { parseTeam, type Team } from "./teams.ts";
import { card, stubLayout } from "./testing.ts";

stubLayout();

function store() {
  return new BoardStore(() => () => undefined);
}

function team(extra: Record<string, unknown> = {}): Team {
  return parseTeam({
    id: "t1",
    goal: "add subtract",
    status: "running",
    worktree: "/wt",
    createdAt: 5,
    roles: [],
    stages: [
      { role: "orchestrator", agent: "claude", sessionId: "o", state: "done", round: 0 },
      { role: "coder", agent: "claude", sessionId: "c", state: "running", round: 0 },
    ],
    ...extra,
  }) as Team;
}

describe("Board", () => {
  afterEach(cleanup);

  it("shows a team once, not each of its sessions, and opens it from its row", () => {
    const s = store();
    s.push({
      type: "snapshot",
      cards: [
        card("o", { cwd: "/wt", updatedAt: 3, state: "done" }),
        card("c", { cwd: "/wt", updatedAt: 4 }),
        card("m", { cwd: "/wt", updatedAt: 1, task: "mine" }),
      ],
      seq: 1,
      version: null,
    });
    s.flush();
    const opened: string[] = [];
    render(<Board store={s} teams={[team()]} onSelectTeam={(id) => opened.push(id)} />);
    expect(screen.getAllByRole("article").map((a) => a.getAttribute("aria-label"))).toEqual([
      "team add subtract",
      "claude session m",
    ]);
    expect(screen.getByRole("heading").textContent).toBe("wt · 2");
    expect(screen.getByText("2 stages · coder running")).toBeTruthy();
    screen.getByRole("button", { name: "add subtract" }).click();
    expect(opened).toEqual(["t1"]);
  });

  it("lists a team whose sessions are gone from the board", () => {
    const s = store();
    s.push({ type: "snapshot", cards: [card("x", { cwd: "/y" })], seq: 1, version: null });
    s.flush();
    render(<Board store={s} teams={[team({ status: "done" })]} />);
    expect(screen.getAllByRole("heading").map((h) => h.textContent)).toEqual(["wt · 1", "y · 1"]);
    expect(screen.getByText("done")).toBeTruthy();
  });

  it("explains each empty state", () => {
    const s = store();
    render(<Board store={s} />);
    expect(screen.getByText("Connecting to rookd…")).toBeTruthy();
    act(() => {
      s.push({ type: "offline", error: null });
      s.flush();
    });
    expect(screen.getByText("Daemon offline. Start it with rookd run.")).toBeTruthy();
    act(() => {
      s.push({ type: "snapshot", cards: [], seq: 0, version: "0.0.1" });
      s.flush();
    });
    expect(screen.getByText("No sessions yet.")).toBeTruthy();
  });

  it("groups root sessions by project with subagents inside their parent's card", () => {
    const s = store();
    s.push({
      type: "snapshot",
      cards: [
        card("a", { cwd: "/x", updatedAt: 5, children: ["a:1"] }),
        card("a:1", { cwd: "/x", parentId: "a", rootId: "a", updatedAt: 9, task: "child" }),
        card("b", { cwd: "/y", updatedAt: 7, agent: "codex" }),
      ],
      seq: 1,
      version: null,
    });
    s.flush();
    render(<Board store={s} />);
    expect(screen.getAllByRole("heading").map((h) => h.textContent)).toEqual(["y · 1", "x · 1"]);
    expect(screen.getAllByRole("article").map((a) => a.getAttribute("aria-label"))).toEqual([
      "codex session b",
      "claude session a",
    ]);
    expect(screen.getByRole("button", { name: /1 subagent/ })).toBeTruthy();
    expect(screen.queryByText("child")).toBeNull();
  });

  it("shows only branch, changes and pull request for a project", async () => {
    const s = store();
    const row: DirectoryStatus = {
      path: "/repo",
      git: true,
      branch: "rook/w1",
      detached: false,
      changedFiles: 4,
      changedFilesCapped: false,
      pullRequest: { number: 8, url: "https://github.com/a/b/pull/8", title: "Work" },
      pullRequestChecked: true,
      user: "jd",
    };
    s.push({
      type: "snapshot",
      cards: [card("a", { cwd: "/repo", task: "fix the board", updatedAt: 3 })],
      seq: 1,
      version: null,
    });
    s.flush();
    render(<Board store={s} loadDirectories={async () => [row]} />);
    const line = await screen.findByText("branch rook/w1 · 4 files changed · PR #8");
    expect(line.getAttribute("title")).toBe("https://github.com/a/b/pull/8");
    expect(screen.getByRole("heading").textContent).toBe("repo · 1");
    expect(screen.getByRole("heading").getAttribute("title")).toBe("/repo");
  });

  it("names a folder by its last part", () => {
    expect(folderName("/Users/me/Code/app")).toBe("app");
    expect(folderName("/Users/me/Code/app/")).toBe("app");
    expect(folderName("C:\\work\\app")).toBe("app");
    expect(folderName("/")).toBe("/");
    expect(folderName("")).toBe("(no directory)");
  });

  it("mounts only the rows in view when there are many sessions", () => {
    const s = store();
    const many = Array.from({ length: 300 }, (_, i) => card(`s${i}`, { updatedAt: i }));
    s.push({ type: "snapshot", cards: many, seq: 1, version: null });
    s.flush();
    render(<Board store={s} />);
    const mounted = screen.getAllByRole("article").length;
    expect(mounted).toBeGreaterThan(0);
    expect(mounted).toBeLessThan(20);
  });

  it("marks a subagent the keyboard is on, without a button when Mouse is off", () => {
    const store = new BoardStore();
    store.push({
      type: "snapshot",
      cards: [
        card("s1", { children: ["s1:a"] }),
        card("s1:a", { parentId: "s1", rootId: "s1", task: "explore" }),
      ],
      seq: 1,
      version: null,
    });
    store.flush();
    render(<Board store={store} cursorId="s1:a" />);
    expect(screen.queryByRole("button", { name: "explore" })).toBeNull();
    const marked = [...document.querySelectorAll("[aria-current='true']")];
    expect(marked.map((el) => el.tagName)).toEqual(["LI"]);
    expect(marked[0]?.textContent).toContain("explore");
    expect(screen.getByRole("article").getAttribute("aria-current")).toBeNull();
  });
});
