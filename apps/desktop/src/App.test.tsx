import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { App } from "./App.tsx";
import type { BoardStore } from "./board.ts";
import { tauriTeams } from "./teams.ts";
import { card, stubLayout } from "./testing.ts";
import type { FetchPage } from "./timeline.ts";

stubLayout();

const noPlans = async () => ({ plans: [], error: null });

const directory = async (paths: string[]) =>
  paths.map((path) => ({
    path,
    git: true,
    branch: path === "/repo" ? "feature" : "main",
    detached: false,
    changedFiles: path === "/repo" ? 1 : 3,
    changedFilesCapped: false,
    pullRequest: null,
    pullRequestChecked: true,
    user: "jd",
  }));

describe("App", () => {
  beforeEach(() => {
    localStorage.removeItem("rook.interaction");
    localStorage.removeItem("rook.paneWidth");
    localStorage.removeItem("rook.sessionsWidth");
    localStorage.removeItem("rook.teamsZoom");
  });
  afterEach(cleanup);

  it("starts the board watcher and shows the daemon state as it changes", async () => {
    let store: BoardStore | undefined;
    const start = vi.fn(async (s: BoardStore) => {
      store = s;
    });
    render(
      <App
        start={start}
        plansFetcher={noPlans}
        timelineFetcher={async () => ({ events: [], nextBefore: null })}
      />,
    );
    expect(screen.getByRole("heading", { name: "Rook Mission Control" })).toBeTruthy();
    expect(screen.getByRole("region", { name: "current directory" }).textContent).toContain(
      "No directory yet",
    );
    expect(screen.getByRole("status").textContent).toBe("Connecting to rookd…");
    expect(start).toHaveBeenCalledOnce();
    const s = store as BoardStore;

    act(() => {
      s.push({
        type: "snapshot",
        cards: [
          card("s1"),
          card("s1:a", { parentId: "s1", rootId: "s1" }),
          card("s2", { state: "done" }),
        ],
        seq: 3,
        version: "0.0.9",
      });
      s.flush();
    });
    expect(screen.getByRole("status").textContent).toBe("Daemon online · v0.0.9 · 1 running");
    expect(screen.getAllByRole("article")).toHaveLength(2);

    act(() => {
      s.push({ type: "offline", error: "rpc error -32003: protocol" });
      s.flush();
    });
    expect(screen.getByRole("status").textContent).toBe("Daemon offline. Start it with rookd run.");
    expect(screen.getByRole("alert").textContent).toContain("-32003");
    await act(async () => {});
    expect(screen.getByRole("region", { name: "plans" })).toBeTruthy();

    // Opening a session swaps the plans for its detail; closing brings them back.
    fireEvent.click(screen.getByRole("button", { name: "open session s1" }));
    await act(async () => {});
    expect(screen.getByRole("region", { name: "session s1" })).toBeTruthy();
    expect(screen.queryByRole("region", { name: "plans" })).toBeNull();
    expect(screen.getByRole("region", { name: "teams" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "close session" }));
    await act(async () => {});
    expect(screen.getByRole("region", { name: "plans" })).toBeTruthy();
  });

  it("opens a subagent from the tree", async () => {
    let store: BoardStore | undefined;
    render(
      <App
        start={async (s) => {
          store = s;
        }}
        plansFetcher={noPlans}
        timelineFetcher={async () => ({ events: [], nextBefore: null })}
      />,
    );
    act(() => {
      store?.push({
        type: "snapshot",
        cards: [
          card("s1", { children: ["s1:a"] }),
          card("s1:a", { parentId: "s1", rootId: "s1", task: "explore" }),
        ],
        seq: 1,
        version: null,
      });
      store?.flush();
    });
    fireEvent.click(screen.getByRole("button", { name: /1 subagent/ }));
    fireEvent.click(screen.getByRole("button", { name: "explore" }));
    await act(async () => {});
    expect(screen.getByRole("region", { name: "session s1:a" })).toBeTruthy();
  });

  describe("autoOpen (load benchmark)", () => {
    async function mount(autoOpen: boolean) {
      let store: BoardStore | undefined;
      render(
        <App
          autoOpen={autoOpen}
          start={async (s) => {
            store = s;
          }}
          plansFetcher={noPlans}
          timelineFetcher={async () => ({ events: [], nextBefore: null })}
        />,
      );
      act(() => {
        store?.push({
          type: "snapshot",
          cards: [card("old", { state: "done" }), card("live")],
          seq: 1,
          version: null,
        });
        store?.flush();
      });
      await act(async () => {});
    }

    it("opens the first running session once it appears", async () => {
      await mount(true);
      expect(screen.getByRole("region", { name: "session live" })).toBeTruthy();
    });

    it("does nothing by default", async () => {
      await mount(false);
      expect(screen.queryByRole("region", { name: "session live" })).toBeNull();
    });

    it("lets the user close it without reopening", async () => {
      await mount(true);
      fireEvent.click(screen.getByRole("button", { name: "close session" }));
      await act(async () => {});
      expect(screen.queryByRole("region", { name: "session live" })).toBeNull();
    });
  });

  it("shows the approvals inbox when a session is waiting on the user", async () => {
    let store: BoardStore | undefined;
    const approvalsFetcher = async () => [
      {
        id: "a1",
        sessionId: "s1",
        rootId: "s1",
        agent: "grok",
        tool: "fake_tool",
        action: "fake_tool: touch x",
        risk: "low" as const,
        canAllow: true,
        createdAt: 0,
        expiresAt: Date.now() + 60_000,
      },
    ];
    render(
      <App
        start={async (s) => {
          store = s;
        }}
        plansFetcher={noPlans}
        approvalsFetcher={approvalsFetcher}
        timelineFetcher={async () => ({ events: [], nextBefore: null })}
      />,
    );
    expect(screen.queryByRole("region", { name: "approvals" })).toBeNull();
    act(() => {
      store?.push({
        type: "snapshot",
        cards: [card("s1", { state: "needs_approval", pendingApprovals: 1 })],
        seq: 1,
        version: null,
      });
      store?.flush();
    });
    await act(async () => {});
    expect(screen.getByRole("region", { name: "approvals" })).toBeTruthy();
    expect(screen.getByText("fake_tool: touch x")).toBeTruthy();
  });

  it("launches a new session from the header and opens it", async () => {
    let store: BoardStore | undefined;
    const launcher = {
      models: vi.fn(async () => ({ claude: [], codex: [], grok: [], antigravity: [] })),
      launch: vi.fn(async () => ({ sessionId: "s9" })),
      terminal: vi.fn(async () => "t1"),
      worktrees: vi.fn(async () => []),
      remove: vi.fn(async () => undefined),
    };
    render(
      <App
        start={async (s) => {
          store = s;
        }}
        plansFetcher={noPlans}
        launcher={launcher}
        timelineFetcher={async () => ({ events: [], nextBefore: null })}
      />,
    );
    act(() => {
      store?.push({ type: "snapshot", cards: [card("s9")], seq: 1, version: null });
      store?.flush();
    });
    fireEvent.click(screen.getByRole("button", { name: "New session" }));
    fireEvent.change(screen.getByLabelText("Project directory"), { target: { value: "/repo" } });
    fireEvent.change(screen.getByLabelText("Prompt"), { target: { value: "go" } });
    fireEvent.click(screen.getByRole("button", { name: "Start" }));
    await act(async () => {});
    expect(screen.queryByRole("dialog", { name: "new session" })).toBeNull();
    expect(screen.getByRole("region", { name: "session s9" })).toBeTruthy();
  });

  it("starts a terminal in the current project from the header and opens its terminal tab", async () => {
    let store: BoardStore | undefined;
    const launcher = {
      models: vi.fn(async () => ({ claude: [], codex: [], grok: [], antigravity: [] })),
      launch: vi.fn(async () => ({ sessionId: "x" })),
      terminal: vi.fn(async () => "t1"),
      worktrees: vi.fn(async () => []),
      remove: vi.fn(async () => undefined),
    };
    render(
      <App
        start={async (s) => {
          store = s;
        }}
        plansFetcher={noPlans}
        launcher={launcher}
        timelineFetcher={async () => ({ events: [], nextBefore: null })}
      />,
    );
    act(() => {
      store?.push({
        type: "snapshot",
        cards: [card("s1", { cwd: "/repo" })],
        seq: 1,
        version: null,
      });
      store?.flush();
    });
    fireEvent.click(screen.getByRole("button", { name: "Terminal" }));
    await act(async () => {});
    expect(launcher.terminal).toHaveBeenCalledWith("/repo");
    const panel = screen.getByRole("region", { name: "session t1" });
    expect(
      within(panel).getByRole("button", { name: "Terminal" }).getAttribute("aria-pressed"),
    ).toBe("true");
  });

  it("says where a terminal needs a project when there is none, and when the daemon refuses", async () => {
    localStorage.clear();
    let store: BoardStore | undefined;
    const launcher = {
      models: vi.fn(async () => ({ claude: [], codex: [], grok: [], antigravity: [] })),
      launch: vi.fn(async () => ({ sessionId: "x" })),
      terminal: vi.fn(async () => {
        throw new Error("no daemon");
      }),
      worktrees: vi.fn(async () => []),
      remove: vi.fn(async () => undefined),
    };
    render(
      <App
        start={async (s) => {
          store = s;
        }}
        plansFetcher={noPlans}
        launcher={launcher}
        timelineFetcher={async () => ({ events: [], nextBefore: null })}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Terminal" }));
    expect(screen.getByRole("alert").textContent).toContain("Start a session in a project first");
    expect(launcher.terminal).not.toHaveBeenCalled();
    act(() => {
      store?.push({
        type: "snapshot",
        cards: [card("s1", { cwd: "/repo" })],
        seq: 1,
        version: null,
      });
      store?.flush();
    });
    fireEvent.click(screen.getByRole("button", { name: "Terminal" }));
    await act(async () => {});
    expect(screen.getByRole("alert").textContent).toContain("no daemon");
  });

  it("saves a notification choice and keeps it", async () => {
    localStorage.clear();
    const notifier = {
      granted: vi.fn(async () => true),
      request: vi.fn(async () => true),
      send: vi.fn(),
    };
    render(
      <App
        start={async () => undefined}
        plansFetcher={noPlans}
        notifier={notifier}
        timelineFetcher={async () => ({ events: [], nextBefore: null })}
      />,
    );
    fireEvent.click(screen.getByLabelText("A session finished"));
    await act(async () => {});
    expect(JSON.parse(localStorage.getItem("rook.notifications") ?? "{}")).toMatchObject({
      finished: true,
      approval: false,
    });
  });

  it("opens the command bar with Ctrl+K and runs a command", async () => {
    let store: BoardStore | undefined;
    const controls = {
      stop: vi.fn(async () => undefined),
      restart: vi.fn(async () => "s2"),
      reply: vi.fn(async () => undefined),
    };
    render(
      <App
        start={async (s) => {
          store = s;
        }}
        plansFetcher={noPlans}
        controls={controls}
        timelineFetcher={async () => ({ events: [], nextBefore: null })}
      />,
    );
    act(() => {
      store?.push({
        type: "snapshot",
        cards: [card("s1", { task: "fix login" })],
        seq: 1,
        version: null,
      });
      store?.flush();
    });
    fireEvent.keyDown(window, { key: "k", ctrlKey: true });
    const input = screen.getByLabelText("command");
    fireEvent.change(input, { target: { value: "stop" } });
    fireEvent.keyDown(input, { key: "Enter" });
    await act(async () => {});
    expect(controls.stop).toHaveBeenCalledWith("s1", false);
    expect(screen.queryByRole("dialog", { name: "command bar" })).toBeNull();
    fireEvent.keyDown(window, { key: "k", metaKey: true });
    expect(screen.getByRole("dialog", { name: "command bar" })).toBeTruthy();
    fireEvent.keyDown(window, { key: "k", metaKey: true });
    expect(screen.queryByRole("dialog", { name: "command bar" })).toBeNull();
  });

  it("opens a session from the command bar", async () => {
    let store: BoardStore | undefined;
    render(
      <App
        start={async (s) => {
          store = s;
        }}
        plansFetcher={noPlans}
        timelineFetcher={async () => ({ events: [], nextBefore: null })}
      />,
    );
    act(() => {
      store?.push({
        type: "snapshot",
        cards: [card("s1", { task: "fix login" })],
        seq: 1,
        version: null,
      });
      store?.flush();
    });
    fireEvent.keyDown(window, { key: "k", ctrlKey: true });
    const input = screen.getByLabelText("command");
    fireEvent.change(input, { target: { value: "open fix" } });
    fireEvent.keyDown(input, { key: "Enter" });
    await act(async () => {});
    expect(screen.getByRole("region", { name: "session s1" })).toBeTruthy();
  });

  it("shows the current directory and branch, and moves with vim keys", async () => {
    let store: BoardStore | undefined;
    render(
      <App
        start={async (s) => {
          store = s;
        }}
        plansFetcher={noPlans}
        timelineFetcher={async () => ({ events: [], nextBefore: null })}
        loadDirectories={directory}
      />,
    );
    act(() => {
      store?.push({
        type: "snapshot",
        cards: [
          card("s1", { cwd: "/repo", updatedAt: 1 }),
          card("s2", { cwd: "/other", updatedAt: 2 }),
        ],
        seq: 1,
        version: null,
      });
      store?.flush();
    });
    await act(async () => {});
    const bar = () => screen.getByRole("region", { name: "current directory" });
    expect(bar().textContent).toContain("/other");
    expect(bar().textContent).toContain("main");
    expect(bar().textContent).toContain("3 files");
    const marked = screen
      .getAllByRole("article")
      .filter((el) => el.getAttribute("aria-current") === "true");
    expect(marked.map((el) => el.getAttribute("aria-label"))).toEqual(["claude session s2"]);

    fireEvent.keyDown(window, { key: "j" });
    expect(bar().textContent).toContain("/repo");
    await act(async () => {});
    expect(bar().textContent).toContain("feature");
    expect(bar().textContent).toContain("1 file");

    fireEvent.keyDown(window, { key: "l" });
    await act(async () => {});
    expect(screen.getByRole("region", { name: "session s1" })).toBeTruthy();
    fireEvent.keyDown(window, { key: "h" });
    await act(async () => {});
    expect(screen.queryByRole("region", { name: "session s1" })).toBeNull();

    fireEvent.keyDown(window, { key: "?" });
    const help = screen.getByRole("dialog", { name: "keyboard shortcuts" });
    expect(within(help).getByRole("row", { name: /zoom the teams canvas/i })).toBeTruthy();
    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByRole("dialog", { name: "keyboard shortcuts" })).toBeNull();

    // The keys are also one click away, and list ⌘L under Chat.
    fireEvent.click(screen.getByRole("button", { name: "show keyboard shortcuts" }));
    const keysDialog = screen.getByRole("dialog", { name: "keyboard shortcuts" });
    expect(keysDialog.querySelector('[aria-label="Chat"]')?.textContent).toContain("⌘L");
    fireEvent.click(screen.getByRole("button", { name: "close keys" }));
    expect(screen.queryByRole("dialog", { name: "keyboard shortcuts" })).toBeNull();
  });

  it("keeps the session list narrow so the chat can use the rest of the window", async () => {
    let store: BoardStore | undefined;
    render(
      <App
        start={async (s) => {
          store = s;
        }}
        plansFetcher={noPlans}
        timelineFetcher={async () => ({ events: [], nextBefore: null })}
        loadDirectories={directory}
      />,
    );
    act(() => {
      store?.push({
        type: "snapshot",
        cards: [card("s2", { cwd: "/other", updatedAt: 2 })],
        seq: 1,
        version: null,
      });
      store?.flush();
    });
    await act(async () => {});
    const sep = () => screen.getByRole("separator", { name: "Resize panes" });
    expect(sep().getAttribute("aria-valuenow")).toBe("300");
    const split = () => sep().parentElement as HTMLElement;
    expect(split().firstElementChild).toContain(screen.getByRole("region", { name: "sessions" }));
    expect((split().lastElementChild as HTMLElement).className).toContain("flex-1");

    fireEvent.pointerDown(sep(), { button: 0, clientX: 100 });
    fireEvent.pointerMove(window, { clientX: 400 });
    fireEvent.pointerUp(window);
    expect(sep().getAttribute("aria-valuenow")).toBe("400");

    fireEvent.keyDown(window, { key: "l" });
    await act(async () => {});
    const chat = screen.getByRole("region", { name: "session s2" });
    expect(split().lastElementChild).toContain(chat);
    fireEvent.keyDown(sep(), { key: "ArrowLeft" });
    expect(screen.getByRole("region", { name: "session s2" })).toBeTruthy();
    expect(sep().getAttribute("aria-valuenow")).toBe("376");

    // Zoom keys never resize the panes.
    fireEvent.keyDown(window, { key: "w", ctrlKey: true });
    fireEvent.keyDown(window, { key: ">" });
    fireEvent.keyDown(window, { key: "w", ctrlKey: true });
    fireEvent.keyDown(window, { key: "=" });
    expect(sep().getAttribute("aria-valuenow")).toBe("376");
    fireEvent.keyDown(window, { key: "l" });
    await act(async () => {});

    fireEvent.keyDown(window, { key: "h" });
    await act(async () => {});
    fireEvent.click(
      screen.getByRole("checkbox", { name: "Mouse opens sessions and drags pane edges" }),
    );
    expect(screen.queryByRole("button", { name: "open session s2" })).toBeNull();
    expect(sep().getAttribute("aria-disabled")).toBe("true");
    fireEvent.pointerDown(sep(), { button: 0, clientX: 200 });
    fireEvent.pointerMove(window, { clientX: 40 });
    fireEvent.pointerUp(window);
    expect(sep().getAttribute("aria-valuenow")).toBe("376");
    fireEvent.keyDown(window, { key: "Enter" });
    await act(async () => {});
    expect(screen.getByRole("region", { name: "session s2" })).toBeTruthy();
  });

  it("lets the open session take the height from the teams, or all of it", async () => {
    localStorage.removeItem("rook.teamsSplit");
    let store: BoardStore | undefined;
    render(
      <App
        start={async (s) => {
          store = s;
        }}
        plansFetcher={noPlans}
        timelineFetcher={async () => ({ events: [], nextBefore: null })}
        loadDirectories={directory}
      />,
    );
    act(() => {
      store?.push({
        type: "snapshot",
        cards: [card("s2", { cwd: "/other", updatedAt: 2 })],
        seq: 1,
        version: null,
      });
      store?.flush();
    });
    await act(async () => {});
    const teams = () => screen.getByTestId("teams-region");
    // No session open: the teams take the whole region, and there is no edge to drag.
    expect(screen.queryByRole("separator", { name: "Resize teams and session" })).toBeNull();
    expect(teams().style.height).toBe("");

    fireEvent.keyDown(window, { key: "Enter" });
    await act(async () => {});
    expect(screen.getByRole("region", { name: "session s2" })).toBeTruthy();
    const edge = screen.getByRole("separator", { name: "Resize teams and session" });
    expect(edge.getAttribute("aria-valuenow")).toBe("35");
    expect(teams().style.height).toBe("35%");

    // The arrow keys move the edge, and the size is kept for next time.
    fireEvent.keyDown(edge, { key: "ArrowUp" });
    fireEvent.keyDown(edge, { key: "ArrowUp" });
    expect(edge.getAttribute("aria-valuenow")).toBe("25");
    expect(localStorage.getItem("rook.teamsSplit")).toBe("0.25");

    // Hide the teams: the session gets the whole height. Show brings back the same size.
    fireEvent.click(screen.getByRole("button", { name: "Hide teams" }));
    expect(teams().hidden).toBe(true);
    expect(screen.getByRole("region", { name: "session s2" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Show teams" }));
    expect(teams().hidden).toBe(false);
    expect(teams().style.height).toBe("25%");
    localStorage.removeItem("rook.teamsSplit");
  });

  it("keeps the directory on screen when git status cannot be read", async () => {
    let store: BoardStore | undefined;
    render(
      <App
        start={async (s) => {
          store = s;
        }}
        plansFetcher={noPlans}
        timelineFetcher={async () => ({ events: [], nextBefore: null })}
        loadDirectories={async () => {
          throw new Error("offline");
        }}
      />,
    );
    act(() => {
      store?.push({
        type: "snapshot",
        cards: [card("s1", { cwd: "/repo" })],
        seq: 1,
        version: null,
      });
      store?.flush();
    });
    await act(async () => {});
    const bar = screen.getByRole("region", { name: "current directory" });
    expect(bar.textContent).toContain("/repo");
    expect(bar.textContent).toContain("Unavailable");
  });

  describe("focus and zoom", () => {
    async function mount(
      timelineFetcher: FetchPage = async () => ({ events: [], nextBefore: null }),
    ) {
      let store: BoardStore | undefined;
      render(
        <App
          start={async (s) => {
            store = s;
          }}
          plansFetcher={noPlans}
          timelineFetcher={timelineFetcher}
        />,
      );
      act(() => {
        store?.push({
          type: "snapshot",
          cards: [
            card("s1", { children: ["s1:a"], updatedAt: 2 }),
            card("s1:a", { parentId: "s1", rootId: "s1", task: "explore", children: ["s1:b"] }),
            card("s1:b", { parentId: "s1:a", rootId: "s1", task: "dig" }),
            card("s2", { updatedAt: 1 }),
          ],
          seq: 1,
          version: null,
        });
        store?.flush();
      });
      await act(async () => {});
    }
    const key = (k: string, ctrlKey = false) => fireEvent.keyDown(window, { key: k, ctrlKey });
    const chord = (k: string) => {
      key("w", true);
      key(k, k === "w");
    };
    const current = () =>
      document
        .querySelector("[aria-current='true'], [aria-current='step']")
        ?.getAttribute("aria-label") ??
      document.querySelector("li[aria-current='true']")?.textContent;
    const mark = (region: string) =>
      document.querySelector(`[data-region='${region}']`)?.getAttribute("data-focused");

    it("walks into the subagents with j and zooms in and out with Mouse off", async () => {
      await mount();
      fireEvent.click(
        screen.getByRole("checkbox", { name: "Mouse opens sessions and drags pane edges" }),
      );
      expect(screen.queryByRole("button", { name: "explore" })).toBeNull();
      expect(current()).toBe("claude session s1");
      key("j");
      expect(current()).toContain("explore");
      key("j");
      expect(current()).toContain("dig");
      key("j");
      expect(current()).toBe("claude session s2");
      key("g");
      key("g");
      expect(current()).toBe("claude session s1");
      key("G");
      expect(current()).toBe("claude session s2");
      key("k");
      key("Enter");
      await act(async () => {});
      expect(screen.getByRole("region", { name: "session s1:b" })).toBeTruthy();
      expect(screen.getByText(/Subagent of claude/)).toBeTruthy();

      chord("<");
      await act(async () => {});
      expect(screen.getByRole("region", { name: "session s1:a" })).toBeTruthy();
      chord("<");
      await act(async () => {});
      expect(screen.getByRole("region", { name: "session s1" })).toBeTruthy();
      chord("<");
      await act(async () => {});
      expect(screen.queryByRole("region", { name: /^session / })).toBeNull();
      expect(screen.getByRole("region", { name: "sessions" })).toBeTruthy();
      // Back on the board, the mark followed the zoom.
      expect(current()).toBe("claude session s1");

      chord(">");
      await act(async () => {});
      expect(screen.getByRole("region", { name: "session s1" })).toBeTruthy();
      // From the main region, zooming in goes to the first subagent.
      chord("w");
      chord(">");
      await act(async () => {});
      expect(screen.getByRole("region", { name: "session s1:a" })).toBeTruthy();
      chord("=");
      await act(async () => {});
      expect(screen.queryByRole("region", { name: /^session / })).toBeNull();
    });

    it("changes the region the keys drive with Ctrl-w w, and marks it", async () => {
      await mount();
      expect(mark("sessions")).toBe("true");
      expect(mark("main")).toBeNull();
      key("l");
      await act(async () => {});
      chord("w");
      expect(mark("main")).toBe("true");
      expect(mark("sessions")).toBeNull();
      expect(screen.getByText("main")).toBeTruthy();
      // j no longer moves the session cursor; it belongs to the main region now.
      key("j");
      expect(current()).toBe("claude session s1");
      chord("w");
      expect(mark("sessions")).toBe("true");
      key("j");
      expect(current()).toContain("explore");
    });

    it("uses counted session navigation and drives the selected subagent's steps from main", async () => {
      const fetcher: FetchPage = async (id) => ({
        events: [1, 2, 3].map((seq) => ({
          seq,
          event: {
            sessionId: id,
            agent: "claude",
            ts: seq,
            kind: { type: "message", role: "assistant", text: `${id} step ${seq}` },
          },
        })),
        nextBefore: null,
      });
      await mount(fetcher);
      fireEvent.click(
        screen.getByRole("checkbox", { name: "Mouse opens sessions and drags pane edges" }),
      );
      key("2");
      key("j");
      expect(current()).toContain("dig");
      key("l");
      await act(async () => {});
      expect(screen.getByText("s1:b step 1")).toBeTruthy();
      expect(screen.queryByText("s1 step 1")).toBeNull();

      chord("w");
      key("g");
      key("g");
      const step = () => document.querySelector("[aria-current='step']")?.textContent;
      expect(step()).toContain("s1:b step 1");
      key("2");
      key("j");
      expect(step()).toContain("s1:b step 3");
      expect(document.querySelector("li[aria-current='true']")?.textContent).toContain("dig");
    });

    it("switches to main when Ctrl is released before the second w", async () => {
      await mount();
      key("w", true);
      key("w");
      expect(mark("main")).toBe("true");
    });

    it("lets Enter activate a focused detail tab with Mouse off", async () => {
      await mount();
      fireEvent.click(
        screen.getByRole("checkbox", { name: "Mouse opens sessions and drags pane edges" }),
      );
      key("l");
      await act(async () => {});
      chord("w");
      const changes = screen.getByRole("button", { name: "Changes" });
      changes.focus();
      // Native button activation needs the Enter keydown's default action.
      expect(fireEvent.keyDown(changes, { key: "Enter" })).toBe(true);
    });

    it("scrolls the plans view from the keyboard when no session is open", async () => {
      await mount();
      chord("w");
      const scroller = document.querySelector("[data-region='main'] .overflow-auto") as HTMLElement;
      key("j");
      expect(scroller.scrollTop).toBe(32);
      key("k");
      key("k");
      expect(scroller.scrollTop).toBe(0);
    });
  });

  it("opens a stage from the canvas and preserves the focused team and goal draft", async () => {
    const team = {
      id: "t1",
      goal: "first goal",
      profile: "balanced",
      reason: "default",
      status: "running" as const,
      detail: null,
      worktree: "/worktree",
      roles: [],
      stages: [],
      steps: [],
      plannedBy: "pending" as const,
      planNote: null,
      dropped: [],
      followUps: [],
      queued: [],
      createdAt: 0,
    };
    const list = vi.spyOn(tauriTeams, "list").mockResolvedValue([
      team,
      {
        ...team,
        id: "t2",
        goal: "second goal",
        stages: [
          {
            role: "reviewer",
            agent: "codex",
            model: null,
            sessionId: "r1",
            detail: null,
            state: "running",
            round: 0,
          },
        ],
      },
    ]);
    try {
      localStorage.setItem("rook.teamsZoom", "1");
      const timelineFetcher = vi.fn(async () => ({ events: [], nextBefore: null }));
      render(
        <App
          start={async (store) => {
            store.push({
              type: "snapshot",
              cards: [card("r1", { step: "checking changes" })],
              seq: 1,
              version: null,
            });
            store.flush();
          }}
          plansFetcher={noPlans}
          timelineFetcher={timelineFetcher}
        />,
      );
      const canvas = screen.getByRole("region", { name: "teams" });
      const teams = within(canvas);
      const focus = await teams.findByRole("button", { name: "focus team t2" });
      expect(teams.getByText("detail")).toBeTruthy();
      fireEvent.click(focus);
      expect(teams.getAllByText("checking changes").length).toBeGreaterThan(0);
      const draft = teams.getByRole<HTMLTextAreaElement>("textbox", { name: "team goal" });
      fireEvent.change(draft, { target: { value: "draft goal" } });
      // Focusing a team opens its conversation, which reads its sessions, but no stage's details.
      await waitFor(() => expect(timelineFetcher).toHaveBeenCalledWith("r1", null));
      expect(screen.queryByRole("region", { name: "reviewer details" })).toBeNull();

      fireEvent.click(teams.getByRole("button", { name: "Open reviewer session" }));
      expect(await screen.findByRole("region", { name: "session r1" })).toBeTruthy();
      expect(screen.getByRole("region", { name: "teams" })).toBe(canvas);
      expect(focus.getAttribute("aria-pressed")).toBe("true");
      expect(draft.value).toBe("draft goal");

      fireEvent.click(teams.getByRole("button", { name: "zoom out" }));
      expect(teams.getByText("overview")).toBeTruthy();
      expect(screen.getByRole("region", { name: "session r1" })).toBeTruthy();
      fireEvent.click(teams.getByRole("button", { name: "zoom in" }));
      expect(focus.getAttribute("aria-pressed")).toBe("true");
      expect(teams.getAllByText("checking changes").length).toBeGreaterThan(0);

      fireEvent.click(screen.getByRole("button", { name: "close session" }));
      expect(screen.queryByRole("region", { name: "session r1" })).toBeNull();
      expect(screen.getByRole("region", { name: "teams" })).toBe(canvas);
      expect(draft.value).toBe("draft goal");
    } finally {
      list.mockRestore();
    }
  });

  it("zooms the teams canvas from the keyboard and remembers it", async () => {
    render(<App start={async () => {}} plansFetcher={noPlans} />);
    expect(screen.getByText("overview")).toBeTruthy();
    fireEvent.keyDown(window, { key: "+" });
    expect(screen.getByText("detail")).toBeTruthy();
    expect(localStorage.getItem("rook.teamsZoom")).toBe("1");
    fireEvent.keyDown(window, { key: "-" });
    expect(screen.getByText("overview")).toBeTruthy();
    expect(localStorage.getItem("rook.teamsZoom")).toBe("0");
  });

  it("walks the team graph with the keys and opens the highlighted agent with Enter", async () => {
    const team = {
      id: "t1",
      goal: "add subtract",
      profile: "balanced",
      reason: "default",
      status: "running" as const,
      detail: null,
      worktree: "/worktree",
      roles: [],
      stages: [
        {
          role: "orchestrator" as const,
          agent: "claude",
          model: null,
          sessionId: "o1",
          state: "done" as const,
          detail: null,
          round: 0,
        },
        {
          role: "coder" as const,
          agent: "claude",
          model: null,
          sessionId: "c1",
          state: "running" as const,
          detail: null,
          round: 0,
        },
      ],
      steps: [
        { role: "coder" as const, task: "add subtract" },
        { role: "tester" as const, task: "test it" },
      ],
      plannedBy: "orchestrator" as const,
      planNote: null,
      dropped: [],
      followUps: [],
      queued: [],
      createdAt: 0,
    };
    const list = vi.spyOn(tauriTeams, "list").mockResolvedValue([team]);
    try {
      const timelineFetcher = vi.fn(async () => ({ events: [], nextBefore: null }));
      render(
        <App
          start={async (store) => {
            store.push({
              type: "snapshot",
              cards: [card("o1"), card("c1", { step: "editing math.rs" })],
              seq: 1,
              version: null,
            });
            store.flush();
          }}
          plansFetcher={noPlans}
          timelineFetcher={timelineFetcher}
        />,
      );
      expect(await screen.findByRole("region", { name: "team graph" })).toBeTruthy();
      // Ctrl-w w: the main region takes the keys, where the graph starts on the running coder.
      fireEvent.keyDown(window, { key: "w", ctrlKey: true });
      fireEvent.keyDown(window, { key: "w" });
      const current = () =>
        screen.getAllByRole("button").find((b) => b.getAttribute("aria-current") === "step");
      expect(current()?.getAttribute("aria-label")).toBe("coder running");
      fireEvent.keyDown(window, { key: "j" });
      expect(current()?.getAttribute("aria-label")).toBe("tester waiting");
      fireEvent.keyDown(window, { key: "k" });
      expect(current()?.getAttribute("aria-label")).toBe("coder running");
      // Enter selects the highlighted stage: its details open under the flow, the graph and the
      // team's conversation stay.
      (document.activeElement as HTMLElement | null)?.blur();
      fireEvent.keyDown(window, { key: "Enter" });
      expect(await screen.findByRole("region", { name: "coder details" })).toBeTruthy();
      expect(screen.getByRole("complementary", { name: "team conversation" })).toBeTruthy();
      expect(screen.getByRole("region", { name: "team graph" })).toBeTruthy();
    } finally {
      list.mockRestore();
    }
  });
});
