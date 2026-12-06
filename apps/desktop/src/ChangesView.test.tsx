import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { BoardStore } from "./board.ts";
import { ChangesView } from "./ChangesView.tsx";
import type { Changes, ChangesApi } from "./changes.ts";
import { MainFocusContext, type MainKeyHandler } from "./mainFocus.ts";
import { SessionDetail } from "./SessionDetail.tsx";
import { card, stubLayout } from "./testing.ts";

stubLayout(800, 600, 22);

const PATCH = `diff --git a/src/a.rs b/src/a.rs
--- a/src/a.rs
+++ b/src/a.rs
@@ -1,2 +1,2 @@
 fn main() {
-    old();
+    new();
diff --git a/notes.md b/notes.md
new file mode 100644
--- /dev/null
+++ b/notes.md
@@ -0,0 +1 @@
+hello
`;

const ok = (extra: Partial<Changes> = {}): Changes => ({
  git: true,
  against: "start",
  base: "abc123def456",
  patch: PATCH,
  truncated: false,
  untrackedSkipped: 0,
  ...extra,
});

const apiOf = (
  ...answers: (Changes | Error)[]
): ChangesApi & { load: ReturnType<typeof vi.fn> } => {
  const load = vi.fn(async () => {
    const next = answers.length > 1 ? answers.shift() : answers[0];
    if (next instanceof Error) throw next;
    return next as Changes;
  });
  return { load };
};

describe("ChangesView", () => {
  afterEach(cleanup);

  it("lists the changed files and shows the first file's diff with line numbers", async () => {
    const api = apiOf(ok());
    render(<ChangesView sessionId="s1" version="running" api={api} />);
    await act(async () => {});
    expect(api.load).toHaveBeenCalledWith("s1");

    const view = screen.getByRole("region", { name: "changes" });
    expect(view.textContent).toContain("Since this worktree started (abc123def456)");
    expect(view.textContent).toContain("2 files");
    const list = screen.getByRole("navigation", { name: "changed files" });
    expect(
      within(list)
        .getAllByRole("button")
        .map((b) => b.textContent),
    ).toEqual(["Msrc/a.rs+1-1", "Anotes.md+1-0"]);

    const diff = screen.getByRole("region", { name: "diff of src/a.rs" });
    const rows = [...diff.querySelectorAll("tr[data-kind]")].map((r) => [
      r.getAttribute("data-kind"),
      r.textContent,
    ]);
    expect(rows).toEqual([
      ["ctx", "11 fn main() {"],
      ["del", "2-    old();"],
      ["add", "2+    new();"],
    ]);

    fireEvent.click(within(list).getByText("notes.md"));
    expect(screen.getByRole("region", { name: "diff of notes.md" }).textContent).toContain(
      "+hello",
    );
  });

  it("reads again on Refresh and when the session's state changes", async () => {
    const api = apiOf(ok({ patch: "" }), ok());
    const { rerender } = render(<ChangesView sessionId="s1" version="running" api={api} />);
    await act(async () => {});
    expect(screen.getByText("No changes.")).toBeTruthy();

    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Refresh" })));
    expect(api.load).toHaveBeenCalledTimes(2);
    expect(screen.getByRole("region", { name: "diff of src/a.rs" })).toBeTruthy();

    rerender(<ChangesView sessionId="s1" version="running" api={api} />);
    await act(async () => {});
    expect(api.load).toHaveBeenCalledTimes(2);
    rerender(<ChangesView sessionId="s1" version="done" api={api} />);
    await act(async () => {});
    expect(api.load).toHaveBeenCalledTimes(3);
  });

  it("explains a folder outside git, a cut diff, skipped files and errors", async () => {
    render(<ChangesView sessionId="s1" version="x" api={apiOf(ok({ git: false, patch: "" }))} />);
    await act(async () => {});
    expect(screen.getByText("This session's folder is not a git repository.")).toBeTruthy();
    cleanup();

    render(
      <ChangesView
        sessionId="s1"
        version="x"
        api={apiOf(ok({ truncated: true, untrackedSkipped: 2, against: "head" }))}
      />,
    );
    await act(async () => {});
    const notes = screen.getAllByRole("note").map((n) => n.textContent);
    expect(notes[0]).toContain("too large to show in full");
    expect(notes[1]).toContain("2 new files are not shown");
    expect(screen.getByRole("region", { name: "changes" }).textContent).toContain(
      "Uncommitted changes against abc123def456",
    );
    cleanup();

    render(<ChangesView sessionId="s1" version="x" api={apiOf(new Error("unknown session s1"))} />);
    await act(async () => {});
    expect(screen.getByRole("alert").textContent).toContain("unknown session s1");
  });

  it("is a tab of the session detail", async () => {
    const store = new BoardStore();
    act(() => {
      store.push({ type: "snapshot", cards: [card("s1")], seq: 1, version: null });
      store.flush();
    });
    const api = apiOf(ok());
    render(
      <SessionDetail
        store={store}
        id="s1"
        onClose={vi.fn()}
        onOpen={vi.fn()}
        fetcher={async () => ({ events: [], nextBefore: null })}
        changesApi={api}
      />,
    );
    await act(async () => {});
    expect(api.load).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Changes" }));
    await act(async () => {});
    expect(api.load).toHaveBeenCalledWith("s1");
    expect(screen.getByRole("region", { name: "diff of src/a.rs" })).toBeTruthy();
  });

  it("picks files and scrolls the diff from the keyboard", async () => {
    const bus: { current: MainKeyHandler | null } = { current: null };
    render(
      <MainFocusContext.Provider value={{ active: true, bus }}>
        <ChangesView sessionId="s1" version="done" api={apiOf(ok())} />
      </MainFocusContext.Provider>,
    );
    await act(async () => {});
    const picked = () =>
      screen.getByRole("navigation", { name: "changed files" }).querySelector("[aria-current]")
        ?.textContent;
    const send = (action: Parameters<MainKeyHandler>[0]) =>
      act(() => {
        bus.current?.(action);
      });
    expect(picked()).toContain("src/a.rs");
    send({ type: "move", by: 1 });
    expect(picked()).toContain("notes.md");
    expect(screen.getByRole("region", { name: "diff of notes.md" })).toBeTruthy();
    send({ type: "move", by: 5 });
    expect(picked()).toContain("notes.md");
    send({ type: "goto", where: "first" });
    expect(picked()).toContain("src/a.rs");
    const diff = screen.getByRole("region", { name: "diff of src/a.rs" });
    send({ type: "page", by: 8 });
    expect(diff.scrollTop).toBe(256);
    send({ type: "move", by: 1 });
    expect(screen.getByRole("region", { name: "diff of notes.md" }).scrollTop).toBe(0);
  });
});
