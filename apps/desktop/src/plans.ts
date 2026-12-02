import type { PlanUsageSnapshot } from "@rook/protocol";
import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useState } from "react";

/** Plan readings change slowly (the agents report them per turn): refresh every 30 s. */
export const PLANS_EVERY_MS = 30_000;

export interface Plans {
  plans: PlanUsageSnapshot[];
  error: string | null;
}

const isObj = (v: unknown): v is Record<string, unknown> =>
  typeof v === "object" && v !== null && !Array.isArray(v);

/** Readings from the wire; entries without a provider, window or source are dropped. */
export function parsePlans(raw: unknown): PlanUsageSnapshot[] {
  if (!Array.isArray(raw)) return [];
  return raw.flatMap((p) =>
    isObj(p) &&
    typeof p.provider === "string" &&
    typeof p.window === "string" &&
    typeof p.source === "string"
      ? [p as unknown as PlanUsageSnapshot]
      : [],
  );
}

export async function fetchPlans(call: typeof invoke = invoke): Promise<Plans> {
  try {
    return { plans: parsePlans(await call("usage_plans")), error: null };
  } catch (e) {
    return { plans: [], error: String(e) };
  }
}

/** Poll the plan readings; one request at a time, stopped on unmount. */
export function usePlans(fetcher: () => Promise<Plans> = fetchPlans, every = PLANS_EVERY_MS) {
  const [plans, setPlans] = useState<Plans>({ plans: [], error: null });
  const [nonce, setNonce] = useState(0);
  const reload = useCallback(() => setNonce((n) => n + 1), []);
  // biome-ignore lint/correctness/useExhaustiveDependencies: `nonce` restarts the loop on demand
  useEffect(() => {
    let alive = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const tick = async () => {
      const next = await fetcher();
      if (!alive) return;
      setPlans(next);
      timer = setTimeout(tick, every);
    };
    void tick();
    return () => {
      alive = false;
      if (timer) clearTimeout(timer);
    };
  }, [fetcher, every, nonce]);
  return { ...plans, reload };
}

/** Which agent's usage to refresh. */
export type RefreshAgent = "claude" | "codex";

export interface Refresher {
  run(agent: RefreshAgent): Promise<void>;
}

/** Ask the daemon (`usage.refresh`). Claude makes one tiny request; Codex reads its log. */
export const tauriRefresher: Refresher = {
  async run(agent) {
    await invoke("usage_refresh", { agent });
  },
};
