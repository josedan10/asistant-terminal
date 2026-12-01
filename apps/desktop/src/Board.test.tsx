import { act, cleanup, render, screen } from "@testing-library/react";
import { afterAll, afterEach, beforeAll, describe, expect, it } from "vitest";
import { Board } from "./Board.tsx";
import { BoardStore } from "./board.ts";
import { card } from "./testing.ts";

// jsdom has no layout: give the viewport a size and every row a height, as a browser would.
const sizes = ["clientWidth", "clientHeight", "offsetHeight"] as const;
const original = sizes.map((k) => Object.getOwnPropertyDescriptor(HTMLElement.prototype, k));
beforeAll(() => {
  for (const [k, v] of [
    ["clientWidth", 800],
    ["clientHeight", 600],
    ["offsetHeight", 150],
  ] as const) {
    Object.defineProperty(HTMLElement.prototype, k, { configurable: true, get: () => v });
  }
});
afterAll(() => {
  sizes.forEach((k, i) => {
    const d = original[i];
    if (d) Object.defineProperty(HTMLElement.prototype, k, d);
  });
});

function store() {
  return new BoardStore(() => () => undefined);
}

describe("Board", () => {
  afterEach(cleanup);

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
    expect(screen.getAllByRole("heading").map((h) => h.textContent)).toEqual(["/y · 1", "/x · 1"]);
    expect(screen.getAllByRole("article").map((a) => a.getAttribute("aria-label"))).toEqual([
      "codex session b",
      "claude session a",
    ]);
    expect(screen.getByRole("list", { name: "subagents" }).textContent).toContain("child");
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
});
