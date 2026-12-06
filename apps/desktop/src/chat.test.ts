import type { AgentEvent } from "@rook/protocol";
import { expect, describe as group, it } from "vitest";
import { toItems } from "./chat.ts";
import type { StoredEvent } from "./timeline.ts";

const ev = (seq: number, kind: AgentEvent["kind"]): StoredEvent => ({
  seq,
  event: { sessionId: "s1", agent: "claude", ts: 1_795_824_000_000 + seq * 1000, kind },
});

group("toItems", () => {
  it("tells your messages from the agent's words and from what the agent did", () => {
    const items = toItems([
      ev(1, { type: "message", role: "user", text: "fix it" }),
      ev(2, { type: "message", role: "assistant", text: "on it" }),
      ev(3, { type: "tool_call", id: "c1", name: "Bash", summary: "cargo test" }),
      ev(4, { type: "tool_result", id: "c1", ok: true }),
      ev(5, { type: "state", state: "waiting_input" }),
    ]);
    expect(items.map((i) => [i.speaker, i.label])).toEqual([
      ["you", "YOU"],
      ["agent", "CLAUDE"],
      ["action", "Bash"],
      ["system", "STATE"],
    ]);
  });

  it("labels a subagent's prompt as the task it was given, not as yours", () => {
    const child: StoredEvent = {
      seq: 1,
      event: {
        sessionId: "s1:a1",
        parentId: "s1",
        agent: "claude",
        ts: 1_795_824_000_000,
        kind: { type: "message", role: "user", text: "find the add function" },
      },
    };
    expect(toItems([child]).map((i) => [i.speaker, i.label, i.text])).toEqual([
      ["action", "TASK", "find the add function"],
    ]);
  });

  it("puts a tool's outcome on its own line instead of a second one", () => {
    const calls = (result?: boolean) =>
      toItems([
        ev(1, { type: "tool_call", id: "c", name: "Edit", summary: "a.md" }),
        ...(result === undefined ? [] : [ev(2, { type: "tool_result", id: "c", ok: result })]),
      ]);
    expect(calls()[0]).toMatchObject({ status: "pending", tone: "neutral" });
    expect(calls(true)).toHaveLength(1);
    expect(calls(true)[0]).toMatchObject({ status: "ok", tone: "neutral" });
    expect(calls(false)[0]).toMatchObject({ status: "failed", tone: "fail" });
  });

  it("still shows a result whose call is on an older page", () => {
    const [r] = toItems([ev(9, { type: "tool_result", id: "old", ok: false })]);
    expect(r).toMatchObject({ speaker: "action", label: "RESULT", tone: "fail" });
  });

  it("marks approvals and denials as actions that need your eye", () => {
    const items = toItems([
      ev(1, { type: "approval_request", id: "a", action: "Edit: docs/x.md", risk: "low" }),
      ev(2, { type: "approval_resolved", id: "a", allowed: true, by: "user" }),
      ev(3, { type: "approval_resolved", id: "b", allowed: false, by: "session_ended" }),
      ev(4, { type: "permission_denied", id: "p", tool: "Edit", message: "read-only" }),
      ev(5, { type: "subagent_spawned", childId: "s1:a", task: "explore" }),
    ]);
    expect(items.map((i) => [i.speaker, i.label, i.tone, i.text])).toEqual([
      ["action", "APPROVAL", "warn", "Edit: docs/x.md (low risk)"],
      ["action", "ALLOWED", "ok", "by user"],
      ["action", "DENIED", "warn", "by session ended"],
      ["action", "DENIED · Edit", "warn", "read-only"],
      ["action", "SUBAGENT", "neutral", "explore"],
    ]);
  });

  it("keeps Rook's own lines as system lines and hides plan readings", () => {
    const items = toItems([
      ev(1, { type: "started", cwd: "/w", model: "m" }),
      ev(2, { type: "usage", model: "m", inputTokens: 1200, outputTokens: 30, costUsd: 0.5 }),
      ev(3, { type: "error", message: "boom" }),
      ev(4, { type: "finished", summary: "done it" }),
      ev(5, { type: "progress" }),
      ev(6, { type: "progress", step: "reading" }),
    ]);
    expect(items.map((i) => [i.speaker, i.text, i.tone])).toEqual([
      ["system", "started in /w (m)", "neutral"],
      ["system", "m: 1.2k in · 30 out · $0.50", "neutral"],
      ["system", "boom", "fail"],
      ["system", "done it", "ok"],
      ["system", "reading", "neutral"],
    ]);
  });

  it("keys each line by its event, so older pages do not shift anything", () => {
    expect(toItems([ev(7, { type: "message", role: "user", text: "x" })])[0]?.key).toBe(7);
  });
});
