import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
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

  describe("images", () => {
    const png = () => new File(["x"], "shot.png", { type: "image/png" });
    const paste = (files: File[]) =>
      fireEvent.paste(box(), { clipboardData: { files, types: ["Files"] } });
    const attached = async () => waitFor(() => screen.getByAltText("shot.png"));

    it("takes a pasted screenshot, saves it in the session folder and names it in the reply", async () => {
      const onSend = vi.fn(async () => undefined);
      const save = vi.fn(async () => ["/w/.rook/attachments/a.png"]);
      render(<ReplyBox onSend={onSend} cwd="/w" save={save} />);
      paste([png()]);
      await attached();
      type("what is wrong here?");
      await act(async () => {
        fireEvent.click(send());
      });
      expect(save).toHaveBeenCalledWith("/w", expect.arrayContaining([expect.anything()]));
      expect(onSend).toHaveBeenCalledWith(
        "what is wrong here?\n\nRead these image files:\n- /w/.rook/attachments/a.png",
      );
      expect(screen.queryByAltText("shot.png")).toBeNull();
    });

    it("sends images alone with a fixed sentence", async () => {
      const onSend = vi.fn(async () => undefined);
      render(
        <ReplyBox onSend={onSend} cwd="/w" save={async () => ["/w/.rook/attachments/a.png"]} />,
      );
      paste([png()]);
      await attached();
      expect(send().disabled).toBe(false);
      await act(async () => {
        fireEvent.click(send());
      });
      expect(onSend).toHaveBeenCalledWith(
        expect.stringMatching(/^Look at the attached images\.\n\nRead these image files:/),
      );
    });

    it("lets a chip be removed before sending", async () => {
      render(<ReplyBox onSend={vi.fn()} cwd="/w" save={vi.fn()} />);
      paste([png()]);
      await attached();
      fireEvent.click(screen.getByRole("button", { name: "Remove shot.png" }));
      expect(screen.queryByAltText("shot.png")).toBeNull();
      expect(send().disabled).toBe(true);
    });

    it("refuses an unsupported image type with a reason", async () => {
      render(<ReplyBox onSend={vi.fn()} cwd="/w" save={vi.fn()} />);
      paste([new File(["x"], "v.svg", { type: "image/svg+xml" })]);
      await waitFor(() => expect(screen.getByRole("alert").textContent).toContain("only PNG"));
    });

    it("keeps images and text when saving fails", async () => {
      const onSend = vi.fn();
      render(<ReplyBox onSend={onSend} cwd="/w" save={async () => Promise.reject("disk full")} />);
      paste([png()]);
      await attached();
      await act(async () => {
        fireEvent.click(send());
      });
      expect(onSend).not.toHaveBeenCalled();
      expect(screen.getByRole("alert").textContent).toContain("disk full");
      expect(screen.getByAltText("shot.png")).toBeTruthy();
    });

    it("has no image controls without a session folder", () => {
      render(<ReplyBox onSend={vi.fn()} />);
      expect(screen.queryByText("Attach image")).toBeNull();
    });
  });
});
