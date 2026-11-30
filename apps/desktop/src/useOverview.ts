import { useEffect, useState } from "react";
import { fetchOverview, OFFLINE, type Overview } from "./daemon.ts";

export const POLL_MS = 2000;

/** Poll the daemon overview; one request in flight at a time, stopped on unmount. */
export function useOverview(fetcher: () => Promise<Overview> = fetchOverview, every = POLL_MS) {
  const [overview, setOverview] = useState<Overview>(OFFLINE);
  useEffect(() => {
    let alive = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const tick = async () => {
      const next = await fetcher();
      if (!alive) return;
      setOverview(next);
      timer = setTimeout(tick, every);
    };
    void tick();
    return () => {
      alive = false;
      if (timer) clearTimeout(timer);
    };
  }, [fetcher, every]);
  return overview;
}
