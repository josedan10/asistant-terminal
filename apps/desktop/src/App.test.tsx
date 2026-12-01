import { act, cleanup, render, screen } from "@testing-library/react";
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
    render(<App start={start} plansFetcher={noPlans} />);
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
  });
});
