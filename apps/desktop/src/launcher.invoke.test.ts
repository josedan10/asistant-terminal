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
});

describe("what the app sends to the daemon", () => {
  beforeEach(() => {
    invoke.mockReset();
    invoke.mockResolvedValue({ sessionId: "s1" });
  });

  it("keeps a Claude Code or Codex session open between turns, and no other agent", async () => {
    await tauriLauncher.launch(input("claude"));
    await tauriLauncher.launch(input("codex"));
    await tauriLauncher.launch(input("grok"));
    const flags = invoke.mock.calls.map((c) => c[1].launch.conversation);
    expect(flags).toEqual([true, true, false]);
  });

  it("sends a reply to its own session", async () => {
    invoke.mockResolvedValue({ sessionId: "s1" });
    await tauriControls.reply("s1", "go on");
    expect(invoke).toHaveBeenCalledWith("session_reply", { sessionId: "s1", text: "go on" });
  });
});
