import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import { Dashboard } from "./Dashboard.tsx";
import { OFFLINE, parseOverview } from "./daemon.ts";

describe("Dashboard", () => {
  afterEach(cleanup);

  it("tells the user how to start an offline daemon", () => {
    render(<Dashboard overview={OFFLINE} />);
    expect(screen.getByRole("status").textContent).toBe("Daemon offline. Start it with rookd run.");
    expect(screen.queryByRole("table")).toBeNull();
  });

  it("lists sessions with live memory and isolation", () => {
    const overview = parseOverview({
      online: true,
      status: { version: "0.0.1", running: 1 },
      sessions: [
        { id: "old", agent: "codex", state: "done", task: null, updatedAt: 1 },
        { id: "s2", agent: "claude", state: "running", task: "fix tests", updatedAt: 5 },
      ],
      live: [{ id: "s2", isolated: true, usage: { rssBytes: 3 * 1024 * 1024 } }],
    });
    render(<Dashboard overview={overview} />);
    expect(screen.getByRole("status").textContent).toBe("Daemon online · v0.0.1 · 1 running");
    const rows = screen.getAllByRole("row").slice(1);
    expect(rows.map((r) => r.textContent)).toEqual([
      "s2clauderunningfix tests3.0 MBisolated",
      "oldcodexdone",
    ]);
  });

  it("shows backend errors", () => {
    render(<Dashboard overview={{ ...OFFLINE, error: "rpc error -32003: protocol" }} />);
    expect(screen.getByRole("alert").textContent).toContain("-32003");
  });
});
