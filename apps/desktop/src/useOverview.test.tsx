import { act, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { OFFLINE, type Overview } from "./daemon.ts";
import { useOverview } from "./useOverview.ts";

function Probe({ fetcher }: { fetcher: () => Promise<Overview> }) {
  const o = useOverview(fetcher, 1000);
  return <p>{o.online ? `online ${o.running}` : "offline"}</p>;
}

describe("useOverview", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  it("polls one request at a time and stops on unmount", async () => {
    let n = 0;
    const fetcher = vi.fn(async () => ({ ...OFFLINE, online: true, running: ++n }));
    const view = render(<Probe fetcher={fetcher} />);
    await act(async () => {});
    expect(screen.getByText("online 1")).toBeTruthy();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(1000);
    });
    expect(screen.getByText("online 2")).toBeTruthy();
    view.unmount();
    await vi.advanceTimersByTimeAsync(5000);
    expect(fetcher).toHaveBeenCalledTimes(2);
  });
});
