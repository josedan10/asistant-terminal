import { beforeEach, describe, expect, it, vi } from "vitest";

const invoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...a: unknown[]) => invoke(...a) }));

import { tauriControls } from "./controls.ts";
import { tauriLauncher } from "./launcher.ts";

const input = (adapter: "claude" | "codex" | "grok") => ({
  adapter,
  prompt: "hi",
  dir: "/w",
  model: "",
  worktree: false,
  base: "",
  assisted: false,
});

describe("what the app sends to the daemon", () => {
  beforeEach(() => {
    invoke.mockReset();
    invoke.mockResolvedValue({ sessionId: "s1" });
  });

  it("keeps every launched session open between turns so it can be replied to", async () => {
    await tauriLauncher.launch(input("claude"));
    await tauriLauncher.launch(input("codex"));
    await tauriLauncher.launch(input("grok"));
    const flags = invoke.mock.calls.map((c) => c[1].launch.conversation);
    expect(flags).toEqual([true, true, true]);
  });

  it("starts a terminal in the given folder and returns its session id", async () => {
    invoke.mockResolvedValue({ sessionId: "t1" });
    await expect(tauriLauncher.terminal("/w")).resolves.toBe("t1");
    expect(invoke).toHaveBeenCalledWith("terminal_start", { cwd: "/w" });
    invoke.mockResolvedValue({});
    await expect(tauriLauncher.terminal("/w")).rejects.toThrow("session id");
  });

  it("opens the folder picker where the typed folder is, and returns the choice", async () => {
    invoke.mockResolvedValue("/Users/me/code/app");
    await expect(tauriLauncher.pickFolder?.(" /Users/me/code ")).resolves.toBe(
      "/Users/me/code/app",
    );
    expect(invoke).toHaveBeenCalledWith("folder_pick", { start: "/Users/me/code" });
    invoke.mockResolvedValue(null);
    await expect(tauriLauncher.pickFolder?.("")).resolves.toBeNull();
    expect(invoke).toHaveBeenLastCalledWith("folder_pick", { start: null });
  });

  it("asks for assisted mode only when the launch says so", async () => {
    await tauriLauncher.launch(input("claude"));
    await tauriLauncher.launch({ ...input("codex"), assisted: true });
    const sent = invoke.mock.calls.map((c) => c[1].launch);
    expect(sent.map((l) => l.assisted)).toEqual([false, true]);
    expect(sent.every((l) => l.conversation === true)).toBe(true);
  });

  it("sends pasted images to the launch as base64 only", async () => {
    await tauriLauncher.launch({
      ...input("claude"),
      images: [
        { id: "1", name: "a", type: "image/png", size: 1, dataUrl: "data:image/png;base64,QUJD" },
      ],
    });
    await tauriLauncher.launch(input("claude"));
    expect(invoke.mock.calls.map((c) => c[1].launch.images)).toEqual([["QUJD"], []]);
  });

  it("names the co-author trailer only to switch it off", async () => {
    await tauriLauncher.launch({ ...input("claude"), coauthor: false });
    await tauriLauncher.launch(input("claude"));
    const flags = invoke.mock.calls.map((c) => c[1].launch.coauthor);
    // A daemon built before the setting refuses the field, so the default is not sent.
    expect(flags).toEqual([false, null]);
  });

  it("sends a reply to its own session", async () => {
    invoke.mockResolvedValue({ sessionId: "s1" });
    await tauriControls.reply("s1", "go on");
    expect(invoke).toHaveBeenCalledWith("session_reply", { sessionId: "s1", text: "go on" });
  });
});
