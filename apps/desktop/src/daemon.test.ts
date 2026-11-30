import { describe, expect, it, vi } from "vitest";
import { fetchOverview, parseOverview } from "./daemon.ts";

describe("parseOverview", () => {
  it("drops malformed rows and ignores junk", () => {
    const o = parseOverview({
      online: "yes",
      status: [],
      sessions: [{ agent: "x" }, null, { id: "a", updatedAt: "soon" }],
      live: [{ id: 3 }, { id: "a", isolated: "true", usage: null }],
    });
    expect(o.online).toBe(false);
    expect(o.version).toBeNull();
    expect(o.sessions).toEqual([
      { id: "a", agent: "unknown", state: "unknown", task: null, updatedAt: 0 },
    ]);
    expect(o.live.get("a")).toEqual({ id: "a", isolated: false, rssBytes: 0 });
  });

  it("handles a non-object", () => {
    expect(parseOverview(undefined).sessions).toEqual([]);
  });
});

describe("fetchOverview", () => {
  it("turns an IPC failure into an offline overview with the error", async () => {
    const call = vi.fn(async () => {
      throw new Error("ipc down");
    });
    const o = await fetchOverview(call as never);
    expect(o.online).toBe(false);
    expect(o.error).toContain("ipc down");
    expect(call).toHaveBeenCalledWith("daemon_overview");
  });
});
