import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Launcher } from "./Launcher.tsx";
import {
  ADAPTERS,
  type LauncherApi,
  loadDir,
  type Models,
  parseModels,
  parseWorktrees,
  problem,
  saveDir,
} from "./launcher.ts";

const MODELS: Models = {
  claude: [
    { id: "claude-opus-5-5", label: "Opus 5.5", source: "builtin" },
    { id: "claude-sonnet-5-5", label: "Sonnet 5.5", source: "builtin" },
  ],
  codex: [{ id: "gpt-5.5", label: "gpt-5.5", source: "recent" }],
  grok: [],
  antigravity: [],
};

function api(over: Partial<LauncherApi> = {}): LauncherApi {
  return {
    models: vi.fn(async () => MODELS),
    launch: vi.fn(async () => ({ sessionId: "s1", worktreeId: "w1" })),
    terminal: vi.fn(async () => "t1"),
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
    assisted: false,
  } as const;
  it("flags what the daemon would refuse", () => {
    expect(problem(ok)).toBeNull();
    expect(problem({ ...ok, dir: "relative" })).toMatch(/absolute/);
    expect(problem({ ...ok, prompt: "  " })).toMatch(/prompt/i);
    expect(problem({ ...ok, prompt: "-rf" })).toMatch(/'-'/);
  });
});

describe("problem with images", () => {
  const base = {
    adapter: "claude",
    prompt: "",
    dir: "/x",
    model: "",
    worktree: true,
    base: "",
    assisted: false,
  } as const;
  const image = {
    id: "1",
    name: "a",
    type: "image/png",
    size: 1,
    dataUrl: "data:image/png;base64,QQ==",
  };
  it("lets an image stand in for the prompt", () => {
    expect(problem(base)).toMatch(/prompt/i);
    expect(problem({ ...base, images: [image] })).toBeNull();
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

describe("parseModels", () => {
  it("keeps well-formed choices, labels by id when missing, and drops the rest", () => {
    const got = parseModels({
      claude: [
        { id: "claude-opus-5-5", label: "Opus 5.5", source: "builtin" },
        { id: "no-label", source: "custom" },
        { id: "--flag", label: "x", source: "custom" },
        { id: "x", label: "x", source: "mystery" },
        null,
      ],
      codex: "nope",
    });
    expect(got.claude.map((m) => [m.id, m.label])).toEqual([
      ["claude-opus-5-5", "Opus 5.5"],
      ["no-label", "no-label"],
    ]);
    expect(got.codex).toEqual([]);
    expect(parseModels(null)).toEqual({ claude: [], codex: [], grok: [], antigravity: [] });
  });

  it("offers Antigravity's Gemini and Claude models, and the adapter for it", () => {
    const got = parseModels({
      antigravity: [{ id: "gemini-4-neon-high", label: "Gemini 4 Neon (High)", source: "builtin" }],
    });
    expect(got.antigravity.map((m) => m.id)).toEqual(["gemini-4-neon-high"]);
    expect(ADAPTERS.map((a) => a.id)).toContain("antigravity");
    expect(ADAPTERS.find((a) => a.id === "antigravity")?.takesModel).toBe(true);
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

  it("browses the computer for the project folder, starting from what is typed", async () => {
    const pickFolder = vi.fn(async () => "/Users/me/code/app");
    render(<Launcher api={api({ pickFolder })} onLaunched={vi.fn()} onClose={vi.fn()} />);
    fill("/Users/me/code", "p");
    fireEvent.click(screen.getByRole("button", { name: "Browse…" }));
    await act(async () => {});
    expect(pickFolder).toHaveBeenCalledWith("/Users/me/code");
    const dir = screen.getByLabelText("Project directory") as HTMLInputElement;
    expect(dir.value).toBe("/Users/me/code/app");
  });

  it("keeps the typed folder when the picker is cancelled, and says when it fails", async () => {
    const pickFolder = vi.fn(async (): Promise<string | null> => null);
    render(<Launcher api={api({ pickFolder })} onLaunched={vi.fn()} onClose={vi.fn()} />);
    fill("/repo", "p");
    fireEvent.click(screen.getByRole("button", { name: "Browse…" }));
    await act(async () => {});
    expect((screen.getByLabelText("Project directory") as HTMLInputElement).value).toBe("/repo");
    pickFolder.mockRejectedValueOnce(new Error("no window"));
    fireEvent.click(screen.getByRole("button", { name: "Browse…" }));
    await act(async () => {});
    expect(screen.getByRole("alert").textContent).toContain("Could not open the folder picker");
    expect((screen.getByLabelText("Project directory") as HTMLInputElement).value).toBe("/repo");
  });

  it("has no Browse button when folders cannot be picked", () => {
    render(<Launcher api={api()} onLaunched={vi.fn()} onClose={vi.fn()} />);
    expect(screen.queryByRole("button", { name: "Browse…" })).toBeNull();
  });

  it("launches an image-only prompt with the pasted image", async () => {
    const a = api();
    render(<Launcher api={a} onLaunched={vi.fn()} onClose={vi.fn()} />);
    fill("/repo", "");
    const start = screen.getByRole("button", { name: "Start" }) as HTMLButtonElement;
    expect(start.disabled).toBe(true);
    const png = new File(["x"], "shot.png", { type: "image/png" });
    fireEvent.paste(screen.getByLabelText("Prompt"), {
      clipboardData: { files: [png], types: ["Files"] },
    });
    await screen.findByAltText("shot.png");
    expect(start.disabled).toBe(false);
    fireEvent.click(start);
    await act(async () => {});
    const sent = (a.launch as ReturnType<typeof vi.fn>).mock.calls[0]?.[0];
    expect(sent.prompt).toBe("");
    expect(sent.images).toHaveLength(1);
  });

  it("hides the model for grok and drops it from the launch", async () => {
    const a = api();
    render(<Launcher api={a} onLaunched={vi.fn()} onClose={vi.fn()} />);
    await act(async () => {});
    fireEvent.change(screen.getByLabelText("Model"), { target: { value: "claude-opus-5-5" } });
    fireEvent.change(screen.getByLabelText("Agent"), { target: { value: "grok" } });
    expect(screen.queryByLabelText("Model")).toBeNull();
    fill("/repo", "go");
    fireEvent.click(screen.getByRole("button", { name: "Start" }));
    await act(async () => {});
    expect(a.launch).toHaveBeenCalledWith(expect.objectContaining({ adapter: "grok", model: "" }));
  });

  it("offers the agent's models in a dropdown and launches with the one picked", async () => {
    const a = api();
    render(<Launcher api={a} onLaunched={vi.fn()} onClose={vi.fn()} />);
    await act(async () => {});
    const names = within(screen.getByLabelText("Model"))
      .getAllByRole("option")
      .map((o) => o.textContent);
    expect(names).toEqual([
      "Default (the agent's choice)",
      "Opus 5.5 (claude-opus-5-5)",
      "Sonnet 5.5 (claude-sonnet-5-5)",
      "Other…",
    ]);
    fireEvent.change(screen.getByLabelText("Model"), { target: { value: "claude-sonnet-5-5" } });
    fill("/repo", "go");
    fireEvent.click(screen.getByRole("button", { name: "Start" }));
    await act(async () => {});
    expect(a.launch).toHaveBeenCalledWith(
      expect.objectContaining({ adapter: "claude", model: "claude-sonnet-5-5" }),
    );
  });

  it("starts on the agent's default and switching agents resets and relists", async () => {
    const a = api();
    render(<Launcher api={a} onLaunched={vi.fn()} onClose={vi.fn()} />);
    await act(async () => {});
    expect((screen.getByLabelText("Model") as HTMLSelectElement).value).toBe("");
    fireEvent.change(screen.getByLabelText("Model"), { target: { value: "claude-opus-5-5" } });
    fireEvent.change(screen.getByLabelText("Agent"), { target: { value: "codex" } });
    const select = screen.getByLabelText("Model") as HTMLSelectElement;
    expect(select.value).toBe("");
    const names = within(select)
      .getAllByRole("option")
      .map((o) => o.textContent);
    expect(names).toEqual(["Default (the agent's choice)", "gpt-5.5 · used before", "Other…"]);
  });

  it("lets the user type any other model id, and refuses one the daemon would refuse", async () => {
    const a = api();
    render(<Launcher api={a} onLaunched={vi.fn()} onClose={vi.fn()} />);
    await act(async () => {});
    fireEvent.change(screen.getByLabelText("Model"), { target: { value: "\u0000other" } });
    fill("/repo", "go");
    fireEvent.change(screen.getByLabelText("Model id"), { target: { value: "--bad" } });
    const start = screen.getByRole("button", { name: "Start" }) as HTMLButtonElement;
    expect(start.disabled).toBe(true);
    fireEvent.change(screen.getByLabelText("Model id"), {
      target: { value: "claude-brand-new-9" },
    });
    expect(start.disabled).toBe(false);
    fireEvent.click(start);
    await act(async () => {});
    expect(a.launch).toHaveBeenCalledWith(expect.objectContaining({ model: "claude-brand-new-9" }));
  });

  it("still works, with Default and Other, when the model list cannot be loaded", async () => {
    const a = api({
      models: vi.fn(async () => {
        throw new Error("daemon offline");
      }),
    });
    render(<Launcher api={a} onLaunched={vi.fn()} onClose={vi.fn()} />);
    await act(async () => {});
    const names = within(screen.getByLabelText("Model"))
      .getAllByRole("option")
      .map((o) => o.textContent);
    expect(names).toEqual(["Default (the agent's choice)", "Other…"]);
  });

  it("launches assisted only when asked, for any of the three agents", async () => {
    const a = api();
    render(<Launcher api={a} onLaunched={vi.fn()} onClose={vi.fn()} />);
    const box = screen.getByLabelText("Assisted") as HTMLInputElement;
    expect(box.checked).toBe(false);
    expect(screen.queryByText(/only reads, explains/)).toBeNull();
    fill("/repo", "explain the build");
    fireEvent.click(screen.getByRole("button", { name: "Start" }));
    await act(async () => {});
    expect(a.launch).toHaveBeenLastCalledWith(expect.objectContaining({ assisted: false }));

    fireEvent.click(box);
    expect(screen.getByText(/only reads, explains/)).toBeTruthy();
    for (const agent of ["claude", "codex", "grok"]) {
      fireEvent.change(screen.getByLabelText("Agent"), { target: { value: agent } });
      expect((screen.getByLabelText("Assisted") as HTMLInputElement).checked).toBe(true);
      fireEvent.click(screen.getByRole("button", { name: "Start" }));
      await act(async () => {});
      expect(a.launch).toHaveBeenLastCalledWith(
        expect.objectContaining({ adapter: agent, assisted: true }),
      );
    }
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
