import { act, cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { TerminalView } from "./TerminalView.tsx";
import { decode, type TermHandle, type TerminalApi, type TermMsg } from "./terminal.ts";

function fakeTerm() {
  const written: string[] = [];
  let typed: ((d: string) => void) | null = null;
  const t: TermHandle & { written: string[]; type(d: string): void } = {
    written,
    open: vi.fn(),
    write: (d) => written.push(typeof d === "string" ? d : new TextDecoder().decode(d)),
    onData: (cb) => {
      typed = cb;
      return { dispose: () => (typed = null) };
    },
    fit: vi.fn(),
    enableWebgl: vi.fn(),
    disableWebgl: vi.fn(),
    dispose: vi.fn(),
    type: (d) => typed?.(d),
  };
  return t;
}

function fakeApi() {
  let send: ((m: TermMsg) => void) | null = null;
  const api: TerminalApi & { send(m: TermMsg): void } = {
    attach: vi.fn(async (_id, onMsg) => {
      send = onMsg;
    }),
    input: vi.fn(async () => undefined),
    detach: vi.fn(async () => undefined),
    send: (m) => send?.(m),
  };
  return api;
}

describe("decode", () => {
  it("turns base64 into bytes and ignores garbage", () => {
    expect(new TextDecoder().decode(decode("aGVsbG8="))).toBe("hello");
    expect(decode("%%%")).toEqual(new Uint8Array());
  });
});

describe("TerminalView", () => {
  afterEach(cleanup);

  async function mount() {
    const term = fakeTerm();
    const api = fakeApi();
    const view = render(<TerminalView sessionId="s1" api={api} create={async () => term} />);
    await act(async () => {});
    return { term, api, view };
  }

  it("replays and streams output, sends keystrokes for PTY sessions, and notes the exit", async () => {
    const { term, api } = await mount();
    expect(api.attach).toHaveBeenCalledWith("s1", expect.any(Function));
    expect(term.open).toHaveBeenCalled();
    act(() => {
      api.send({ type: "attached", state: "running", input: true });
      api.send({ type: "output", data: ["aGVs", "bG8="] });
    });
    expect(term.written.join("")).toBe("hello");
    term.type("ls\r");
    expect(api.input).toHaveBeenCalledWith("s1", "ls\r");
    act(() => {
      api.send({ type: "lagged", dropped: 3 });
      api.send({ type: "exit", state: "done" });
    });
    expect(term.written.join("")).toContain("some output was skipped");
    expect(term.written.join("")).toContain("[session done]");
    expect(screen.getByRole("note").textContent).toBe("Session done.");
  });

  it("an assisted session's terminal is the person's own shell, and takes keystrokes", async () => {
    const term = fakeTerm();
    const api = fakeApi();
    render(<TerminalView sessionId="s1" api={api} create={async () => term} assisted />);
    await act(async () => {});
    act(() => api.send({ type: "attached", state: "waiting_input", input: true }));
    expect(screen.getByRole("note").textContent).toContain("Your own shell");
    term.type("ls\r");
    expect(api.input).toHaveBeenCalledWith("s1", "ls\r");
    act(() => api.send({ type: "exit", state: "done" }));
    expect(screen.getByRole("note").textContent).toContain("Turn Assisted off and on again");
  });

  it("structured sessions are read-only", async () => {
    const { term, api } = await mount();
    act(() => api.send({ type: "attached", state: "running", input: false }));
    term.type("x");
    expect(api.input).not.toHaveBeenCalled();
    expect(screen.getByRole("note").textContent).toContain("Read-only");
  });

  it("uses WebGL only while focused and detaches and frees xterm on unmount", async () => {
    const { term, api, view } = await mount();
    const box = screen.getByRole("region", { name: "terminal" });
    act(() => {
      box.focus();
      box.dispatchEvent(new FocusEvent("focusin", { bubbles: true }));
    });
    expect(term.enableWebgl).toHaveBeenCalled();
    act(() => box.dispatchEvent(new FocusEvent("focusout", { bubbles: true })));
    expect(term.disableWebgl).toHaveBeenCalled();
    view.unmount();
    expect(api.detach).toHaveBeenCalledWith("s1");
    expect(term.dispose).toHaveBeenCalled();
  });

  it("shows attach errors", async () => {
    const { api } = await mount();
    act(() => api.send({ type: "error", message: "rpc error -32012: unknown session" }));
    expect(screen.getByRole("alert").textContent).toContain("unknown session");
  });

  it("says where an unexpected failure happened, not only what it was", async () => {
    const api: TerminalApi = {
      attach: vi.fn(async () => undefined),
      input: vi.fn(async () => undefined),
      detach: vi.fn(async () => undefined),
    };
    const failure = new TypeError("Attempted to assign to readonly property.");
    failure.stack = "open@/src/xterm.ts:30:12\nloadXterm@/src/terminal.ts:60:3";
    render(
      <TerminalView
        sessionId="s1"
        api={api}
        create={async () => {
          throw failure;
        }}
      />,
    );
    await act(async () => {});
    const text = screen.getByRole("alert").textContent ?? "";
    expect(text).toContain("Attempted to assign to readonly property.");
    expect(text).toContain("open@/src/xterm.ts:30:12");
    expect(text).toContain("loadXterm@/src/terminal.ts:60:3");
  });
});
