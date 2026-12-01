import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Launcher } from "./Launcher.tsx";
import { type LauncherApi, loadDir, parseWorktrees, problem, saveDir } from "./launcher.ts";

function api(over: Partial<LauncherApi> = {}): LauncherApi {
  return {
    launch: vi.fn(async () => ({ sessionId: "s1", worktreeId: "w1" })),
    worktrees: vi.fn(async () => []),
    remove: vi.fn(async () => undefined),
    ...over,
  };
}

function fill(dir: string, prompt: string) {
  fireEvent.change(screen.getByLabelText("Project directory"), { target: { value: dir } });
  fireEvent.change(screen.getByLabelText("Prompt"), { target: { value: prompt } });
}

describe("problem", () => {
  const ok = {
    adapter: "claude",
    prompt: "p",
    dir: "/x",
    model: "",
    worktree: true,
    base: "",
  } as const;
  it("flags what the daemon would refuse", () => {
    expect(problem(ok)).toBeNull();
    expect(problem({ ...ok, dir: "relative" })).toMatch(/absolute/);
    expect(problem({ ...ok, prompt: "  " })).toMatch(/prompt/i);
    expect(problem({ ...ok, prompt: "-rf" })).toMatch(/'-'/);
  });
});

describe("remembered directory", () => {
  it("round-trips and tolerates broken storage", () => {
    const mem = new Map<string, string>();
    const storage = {
      getItem: (k: string) => mem.get(k) ?? null,
      setItem: (k: string, v: string) => void mem.set(k, v),
    };
    saveDir("/work", storage);
    expect(loadDir(storage)).toBe("/work");
    const broken = {
      getItem: () => {
        throw new Error("blocked");
      },
      setItem: () => {
        throw new Error("blocked");
      },
    };
    expect(loadDir(broken)).toBe("");
    expect(() => saveDir("/x", broken)).not.toThrow();
  });
});

describe("parseWorktrees", () => {
  it("keeps valid entries only", () => {
    const got = parseWorktrees({
      worktrees: [{ id: "w1", path: "/p", branch: "rook/w1", dirty: true }, { id: 3 }],
    });
    expect(got).toEqual([
      { id: "w1", repo: "", path: "/p", branch: "rook/w1", exists: true, dirty: true },
    ]);
    expect(parseWorktrees(null)).toEqual([]);
  });
});

describe("Launcher", () => {
  beforeEach(() => localStorage.clear());
  afterEach(cleanup);

  it("starts disabled until the form is valid, then launches in a worktree by default", async () => {
    const a = api();
    const onLaunched = vi.fn();
    render(<Launcher api={a} onLaunched={onLaunched} onClose={vi.fn()} />);
    const start = screen.getByRole("button", { name: "Start" }) as HTMLButtonElement;
    expect(start.disabled).toBe(true);
    fill("/repo", "fix the bug");
    expect(start.disabled).toBe(false);
    fireEvent.click(start);
    await act(async () => {});
    expect(a.launch).toHaveBeenCalledWith(
      expect.objectContaining({
        adapter: "claude",
        dir: "/repo",
        prompt: "fix the bug",
        worktree: true,
      }),
    );
    expect(onLaunched).toHaveBeenCalledWith("s1");
    expect(localStorage.getItem("rook.launcher.dir")).toBe("/repo");
  });

  it("hides the model for grok and drops it from the launch", async () => {
    const a = api();
    render(<Launcher api={a} onLaunched={vi.fn()} onClose={vi.fn()} />);
    fireEvent.change(screen.getByLabelText("Model (optional)"), {
      target: { value: "claude-sonnet-5-5" },
    });
    fireEvent.change(screen.getByLabelText("Agent"), { target: { value: "grok" } });
    expect(screen.queryByLabelText("Model (optional)")).toBeNull();
    fill("/repo", "go");
    fireEvent.click(screen.getByRole("button", { name: "Start" }));
    await act(async () => {});
    expect(a.launch).toHaveBeenCalledWith(expect.objectContaining({ adapter: "grok", model: "" }));
  });

  it("can run without a worktree", async () => {
    const a = api();
    render(<Launcher api={a} onLaunched={vi.fn()} onClose={vi.fn()} />);
    fireEvent.click(screen.getByLabelText("Work in its own git worktree"));
    expect(screen.queryByLabelText(/Start from/)).toBeNull();
    fill("/repo", "go");
    fireEvent.click(screen.getByRole("button", { name: "Start" }));
    await act(async () => {});
    expect(a.launch).toHaveBeenCalledWith(expect.objectContaining({ worktree: false }));
  });

  it("keeps the dialog open and shows the daemon's reason when the launch fails", async () => {
    const a = api({
      launch: vi.fn(async () => {
        throw new Error("/repo is not inside a git repository");
      }),
    });
    const onLaunched = vi.fn();
    render(<Launcher api={a} onLaunched={onLaunched} onClose={vi.fn()} />);
    fill("/repo", "go");
    fireEvent.click(screen.getByRole("button", { name: "Start" }));
    await act(async () => {});
    expect(screen.getByRole("alert").textContent).toContain("not inside a git repository");
    expect(onLaunched).not.toHaveBeenCalled();
  });

  it("lists worktrees; a dirty one needs a second click to discard", async () => {
    const wts = [
      { id: "w1", repo: "/r", path: "/h/w1", branch: "rook/w1", exists: true, dirty: false },
      { id: "w2", repo: "/r", path: "/h/w2", branch: "rook/w2", exists: true, dirty: true },
    ];
    const a = api({ worktrees: vi.fn(async () => wts) });
    render(<Launcher api={a} onLaunched={vi.fn()} onClose={vi.fn()} />);
    await act(async () => {});
    fireEvent.click(screen.getByRole("button", { name: "Remove rook/w1" }));
    await act(async () => {});
    expect(a.remove).toHaveBeenCalledWith("w1", false);
    fireEvent.click(screen.getByRole("button", { name: "Remove rook/w2" }));
    expect(a.remove).toHaveBeenCalledTimes(1);
    fireEvent.click(screen.getByRole("button", { name: "Discard changes and remove" }));
    await act(async () => {});
    expect(a.remove).toHaveBeenLastCalledWith("w2", true);
  });
});
