import { render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(async () => ({ online: false, status: null, sessions: [], live: [], error: null })),
}));

const { App } = await import("./App.tsx");

describe("App", () => {
  it("renders Mission Control and reports the daemon state", async () => {
    render(<App />);
    expect(screen.getByRole("heading", { name: "Rook Mission Control" })).toBeTruthy();
    expect((await screen.findByRole("status")).textContent).toContain("Daemon offline");
  });
});
