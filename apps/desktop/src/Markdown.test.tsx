import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

const invoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...a: unknown[]) => invoke(...a) }));

import { LinkOpenerContext, openInBrowser } from "./links.ts";
import { Markdown } from "./Markdown.tsx";

afterEach(() => {
  cleanup();
  invoke.mockReset();
});

describe("links in a reply", () => {
  it("open in the browser through the shell, not in Rook's window", async () => {
    invoke.mockResolvedValue(undefined);
    render(<Markdown text="Read [the docs](https://docs.rs/serde) or https://a.dev." />);
    const docs = screen.getByRole("link", { name: "the docs" });
    let clicked = true;
    await act(async () => {
      clicked = fireEvent.click(docs);
    });
    expect(clicked).toBe(false); // the click was stopped: the window does not navigate
    expect(invoke).toHaveBeenCalledWith("link_open", { url: "https://docs.rs/serde" });
    await act(async () => {
      fireEvent.click(screen.getByRole("link", { name: "https://a.dev" }));
    });
    expect(invoke).toHaveBeenLastCalledWith("link_open", { url: "https://a.dev" });
  });

  it("say so when the browser could not be opened", async () => {
    const open = vi.fn(async () => {
      throw new Error("no browser");
    });
    render(
      <LinkOpenerContext.Provider value={open}>
        <Markdown text="[site](https://a.dev)" />
      </LinkOpenerContext.Provider>,
    );
    const link = screen.getByRole("link", { name: "site" });
    await act(async () => {
      fireEvent.click(link);
    });
    expect(open).toHaveBeenCalledWith("https://a.dev");
    expect(link.getAttribute("title")).toBe("Could not open https://a.dev");
  });

  it("the default opener asks the shell", async () => {
    invoke.mockResolvedValue(undefined);
    await openInBrowser("https://a.dev");
    expect(invoke).toHaveBeenCalledWith("link_open", { url: "https://a.dev" });
  });
});
