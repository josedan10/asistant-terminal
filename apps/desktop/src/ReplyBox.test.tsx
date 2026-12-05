import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { REPLY_MAX, ReplyBox } from "./ReplyBox.tsx";

const box = () => screen.getByLabelText("Waiting for your reply") as HTMLTextAreaElement;
const type = (text: string) => fireEvent.change(box(), { target: { value: text } });
const send = () => screen.getByRole("button", { name: "Send" }) as HTMLButtonElement;

afterEach(cleanup);

describe("ReplyBox", () => {
  it("sends the trimmed message and clears the box", async () => {
    const onSend = vi.fn(async () => undefined);
    render(<ReplyBox onSend={onSend} />);
    type("  now add tests  ");
    await act(async () => {
      fireEvent.click(send());
    });
    expect(onSend).toHaveBeenCalledWith("now add tests");
    expect(box().value).toBe("");
  });

  it("sends on Enter and keeps Shift+Enter for a new line", async () => {
    const onSend = vi.fn(async () => undefined);
    render(<ReplyBox onSend={onSend} />);
    type("one");
    fireEvent.keyDown(box(), { key: "Enter", shiftKey: true });
    expect(onSend).not.toHaveBeenCalled();
    await act(async () => {
      fireEvent.keyDown(box(), { key: "Enter" });
    });
    expect(onSend).toHaveBeenCalledWith("one");
  });

  it("will not send nothing", async () => {
    const onSend = vi.fn(async () => undefined);
    render(<ReplyBox onSend={onSend} />);
    expect(send().disabled).toBe(true);
    type("   \n ");
    expect(send().disabled).toBe(true);
    await act(async () => {
      fireEvent.keyDown(box(), { key: "Enter" });
    });
    expect(onSend).not.toHaveBeenCalled();
  });

  it("keeps what you wrote when the daemon refuses, and says why", async () => {
    const onSend = vi.fn(async () => {
      throw new Error("session s1 is not waiting for a reply");
    });
    render(<ReplyBox onSend={onSend} />);
    type("try again");
    await act(async () => {
      fireEvent.click(send());
    });
    expect(box().value).toBe("try again");
    expect(screen.getByRole("alert").textContent).toContain("not waiting for a reply");
    expect(send().disabled).toBe(false);
  });

  it("refuses what the daemon would refuse, before sending it", async () => {
    const onSend = vi.fn(async () => undefined);
    render(<ReplyBox onSend={onSend} />);
    type("--dangerously-skip-permissions");
    expect(screen.getByRole("alert").textContent).toContain("must not start with '-'");
    expect(send().disabled).toBe(true);
    type("x".repeat(REPLY_MAX + 1));
    expect(screen.getByRole("alert").textContent).toContain("at most");
    expect(send().disabled).toBe(true);
    await act(async () => {
      fireEvent.keyDown(box(), { key: "Enter" });
    });
    expect(onSend).not.toHaveBeenCalled();
  });

  it("does not send twice while a send is in flight", async () => {
    let finish: () => void = () => {};
    const onSend = vi.fn(() => new Promise<void>((r) => (finish = r)));
    render(<ReplyBox onSend={onSend} />);
    type("hello");
    await act(async () => {
      fireEvent.keyDown(box(), { key: "Enter" });
    });
    await act(async () => {
      fireEvent.keyDown(box(), { key: "Enter" });
    });
    expect(onSend).toHaveBeenCalledTimes(1);
    await act(async () => finish());
  });
});
