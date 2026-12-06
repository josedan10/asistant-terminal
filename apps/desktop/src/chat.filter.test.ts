import { describe, expect, it } from "vitest";
import { filterSpeakers, toItems } from "./chat.ts";

const ev = (seq: number, kind: unknown) =>
  ({ seq, event: { ts: seq, agent: "claude", sessionId: "s", kind } }) as never;

describe("filterSpeakers", () => {
  it("keeps only the chosen speakers", () => {
    const items = toItems([
      ev(1, { type: "message", role: "user", text: "hi" }),
      ev(2, { type: "message", role: "assistant", text: "hello" }),
      ev(3, { type: "tool_call", id: "a", name: "Read", summary: "x" }),
      ev(4, { type: "state", state: "running" }),
    ]);
    expect(filterSpeakers(items, ["you", "agent"]).map((i) => i.text)).toEqual(["hi", "hello"]);
    expect(filterSpeakers(items, ["action", "system"]).map((i) => i.speaker)).toEqual([
      "action",
      "system",
    ]);
  });
});
