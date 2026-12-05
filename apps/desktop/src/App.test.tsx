import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { App } from "./App.tsx";
import type { BoardStore } from "./board.ts";
import { card, stubLayout } from "./testing.ts";

stubLayout();

const noPlans = async () => ({ plans: [], error: null });

describe("App", () => {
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
      models: vi.fn(async () => ({ claude: [], codex: [], grok: [] })),
      launch: vi.fn(async () => ({ sessionId: "s9" })),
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
});
