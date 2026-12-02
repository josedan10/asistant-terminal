import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { NotificationSettings } from "./NotificationSettings.tsx";
import { NO_PREFS, type Notifier } from "./notifications.ts";

const notifier = (granted: boolean, allow: boolean): Notifier => ({
  granted: vi.fn(async () => granted),
  request: vi.fn(async () => allow),
  send: vi.fn(),
});

describe("NotificationSettings", () => {
  afterEach(cleanup);

  it("turns a kind on without asking again when permission is already granted", async () => {
    const n = notifier(true, true);
    const onChange = vi.fn();
    render(<NotificationSettings prefs={NO_PREFS} onChange={onChange} notifier={n} />);
    fireEvent.click(screen.getByLabelText("A session finished"));
    await act(async () => {});
    expect(n.request).not.toHaveBeenCalled();
    expect(onChange).toHaveBeenCalledWith({ ...NO_PREFS, finished: true });
  });

  it("asks the system once and enables the kind when allowed", async () => {
    const n = notifier(false, true);
    const onChange = vi.fn();
    render(<NotificationSettings prefs={NO_PREFS} onChange={onChange} notifier={n} />);
    fireEvent.click(screen.getByLabelText("An agent needs approval"));
    await act(async () => {});
    expect(n.request).toHaveBeenCalledOnce();
    expect(onChange).toHaveBeenCalledWith({ ...NO_PREFS, approval: true });
  });

  it("keeps the kind off and explains when the system refuses", async () => {
    const n = notifier(false, false);
    const onChange = vi.fn();
    render(<NotificationSettings prefs={NO_PREFS} onChange={onChange} notifier={n} />);
    fireEvent.click(screen.getByLabelText("A session failed"));
    await act(async () => {});
    expect(onChange).not.toHaveBeenCalled();
    expect(screen.getByRole("alert").textContent).toContain("blocked");
  });

  it("turning a kind off never asks for permission", async () => {
    const n = notifier(false, false);
    const onChange = vi.fn();
    render(
      <NotificationSettings
        prefs={{ ...NO_PREFS, finished: true }}
        onChange={onChange}
        notifier={n}
      />,
    );
    fireEvent.click(screen.getByLabelText("A session finished"));
    await act(async () => {});
    expect(n.granted).not.toHaveBeenCalled();
    expect(onChange).toHaveBeenCalledWith(NO_PREFS);
  });
});
