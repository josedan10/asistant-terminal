import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { FileExplorer } from "./FileExplorer.tsx";
import type { FilesApi, Listing } from "./files.ts";
import { MainFocusContext, type MainKeyHandler } from "./mainFocus.ts";

afterEach(cleanup);

const tree: Record<string, Listing> = {
  "/p/api": {
    path: "/p/api",
    parent: null,
    truncated: false,
    entries: [
      { name: "src", kind: "dir" },
      { name: "a.txt", kind: "file" },
    ],
  },
  "/p/api/src": {
    path: "/p/api/src",
    parent: "/p/api",
    truncated: true,
    entries: [],
  },
};

function setup() {
  const list = vi.fn(async (path: string) => {
    const l = tree[path];
    if (!l) throw new Error("that folder is not inside a project");
    return l;
  });
  const api: FilesApi = { list };
  const bus: { current: MainKeyHandler | null } = { current: null };
  render(
    <MainFocusContext.Provider value={{ active: true, bus }}>
      <FileExplorer root="/p/api" api={api} />
    </MainFocusContext.Provider>,
  );
  const press = (action: Parameters<MainKeyHandler>[0]) =>
    act(async () => {
      bus.current?.(action);
    });
  return { list, press };
}

describe("FileExplorer", () => {
  it("moves with j and k, goes in with l and back up with h", async () => {
    const { list, press } = setup();
    await screen.findByText("src/");
    expect(screen.getByText("src/").closest("button")?.getAttribute("aria-current")).toBe("true");
    await press({ type: "move", by: 1 });
    expect(screen.getByText("a.txt").closest("button")?.getAttribute("aria-current")).toBe("true");
    // A file does not open.
    await press({ type: "open" });
    expect(list).toHaveBeenCalledTimes(1);
    await press({ type: "move", by: -1 });
    await press({ type: "open" });
    await screen.findByText("Empty folder.");
    expect(list).toHaveBeenLastCalledWith("/p/api/src");
    expect(screen.getByRole("note").textContent).toMatch(/more entries/);
    await press({ type: "close" });
    // Going up puts the cursor back on the folder just left.
    await screen.findByText("a.txt");
    expect(screen.getByText("src/").closest("button")?.getAttribute("aria-current")).toBe("true");
    // At the project root h has nowhere to go.
    await press({ type: "close" });
    expect(list).toHaveBeenCalledTimes(3);
  });

  it("shows the daemon's refusal", async () => {
    const api: FilesApi = {
      list: async () => Promise.reject(new Error("that folder is not inside a project")),
    };
    render(<FileExplorer root="/elsewhere" api={api} />);
    await waitFor(() =>
      expect(screen.getByRole("alert").textContent).toMatch(/not inside a project/),
    );
    fireEvent.click(document.body);
  });
});
