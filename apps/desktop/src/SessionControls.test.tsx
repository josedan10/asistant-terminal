import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Controls } from "./controls.ts";
import { SessionControls } from "./SessionControls.tsx";
import { card } from "./testing.ts";

function fake(over: Partial<Controls> = {}): Controls {
  return {
    stop: vi.fn(async () => undefined),
    restart: vi.fn(async () => "s2"),
    reply: vi.fn(async () => undefined),
    ...over,
  };
}

describe("SessionControls", () => {
  afterEach(cleanup);

  it("stops a running session gracefully", async () => {
    const controls = fake();
    render(<SessionControls card={card("s1")} controls={controls} onOpen={vi.fn()} />);
    fireEvent.click(screen.getByRole("button", { name: "Stop" }));
    await act(async () => {});
    expect(controls.stop).toHaveBeenCalledWith("s1", false);
  });

  it("kills only after a second click", async () => {
    const controls = fake();
    render(<SessionControls card={card("s1")} controls={controls} onOpen={vi.fn()} />);
    fireEvent.click(screen.getByRole("button", { name: "Kill" }));
    expect(controls.stop).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Confirm kill" }));
    await act(async () => {});
    expect(controls.stop).toHaveBeenCalledWith("s1", true);
    expect(screen.queryByRole("button", { name: "Confirm kill" })).toBeNull();
  });

  it("restarts an ended session and opens the new one", async () => {
    const controls = fake();
    const onOpen = vi.fn();
    render(
      <SessionControls
        card={card("s1", { state: "stopped" })}
        controls={controls}
        onOpen={onOpen}
      />,
    );
    expect(screen.queryByRole("button", { name: "Stop" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Restart" }));
    await act(async () => {});
    expect(controls.restart).toHaveBeenCalledWith("s1");
    expect(onOpen).toHaveBeenCalledWith("s2");
  });

  it("shows the daemon's reason when a restart fails", async () => {
    const controls = fake({
      restart: vi.fn(async () => {
        throw new Error("unknown session s1");
      }),
    });
    const onOpen = vi.fn();
    render(
      <SessionControls card={card("s1", { state: "done" })} controls={controls} onOpen={onOpen} />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Restart" }));
    await act(async () => {});
    expect(screen.getByRole("alert").textContent).toContain("unknown session");
    expect(onOpen).not.toHaveBeenCalled();
  });

  it("offers nothing on a subagent", () => {
    render(
      <SessionControls
        card={card("s1:a", { parentId: "s1", rootId: "s1" })}
        controls={fake()}
        onOpen={vi.fn()}
      />,
    );
    expect(screen.queryByRole("button")).toBeNull();
  });
});
