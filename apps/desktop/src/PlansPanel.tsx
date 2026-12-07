import type { PlanUsageSnapshot, UsageSource } from "@rook/protocol";
import { useEffect, useState } from "react";
import { useNow } from "./clock.ts";
import { duration } from "./format.ts";
import {
  type Plans,
  type RefreshAgent,
  type Refresher,
  tauriRefresher,
  usePlans,
} from "./plans.ts";

const WINDOW_LABEL: Record<string, string> = {
  "5h": "5-hour",
  daily: "daily",
  weekly: "weekly",
  monthly: "monthly",
};

/** The agents' names for the providers whose plans are read. */
const PROVIDER_LABEL: Record<string, string> = {
  anthropic: "Claude",
  openai: "Codex",
  xai: "Grok",
};

/** Where a reading came from: an estimate must never look like a fact. */
const SOURCE_LABEL: Record<UsageSource, string> = {
  reported: "reported",
  parsed_log: "from log",
  provider_api: "provider API",
  estimated: "estimated",
};

function Countdown({ to }: { to: number }) {
  const left = to - useNow();
  return <>{left > 0 ? `resets in ${duration(left)}` : "reset due"}</>;
}

/** How old a reading is, for the line under the gauge. */
function Age({ at }: { at: number }) {
  const age = useNow() - at;
  return <>{age < 60_000 ? "reading just now" : `reading ${duration(age)} ago`}</>;
}

function Gauge({ plan }: { plan: PlanUsageSnapshot }) {
  const now = useNow();
  // A window that has reset starts from zero: the old percentage no longer describes anything,
  // so say so instead of showing it as current.
  const expired = plan.resetsAt !== undefined && plan.resetsAt <= now;
  const pct = expired ? undefined : plan.usedPct;
  const label = `${PROVIDER_LABEL[plan.provider] ?? plan.provider} ${WINDOW_LABEL[plan.window] ?? plan.window}`;
  const tone =
    pct === undefined
      ? "bg-neutral-600"
      : pct >= 90
        ? "bg-red-500"
        : pct >= 70
          ? "bg-amber-500"
          : "bg-emerald-500";
  return (
    <li className="text-xs">
      <div className="flex items-baseline gap-2">
        <span className="font-medium text-neutral-200">{label}</span>
        <span className="rounded bg-neutral-800 px-1 text-neutral-400">
          {SOURCE_LABEL[plan.source] ?? plan.source}
        </span>
        <span className="ml-auto text-neutral-300">
          {expired ? "reset" : pct === undefined ? "unknown" : `${Math.round(pct)}%`}
        </span>
      </div>
      <div
        role="progressbar"
        aria-label={label}
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={pct === undefined ? undefined : Math.round(pct)}
        className="mt-1 h-1.5 rounded bg-neutral-800"
      >
        <div
          className={`h-full rounded ${tone}`}
          style={{ width: `${Math.min(100, Math.max(0, pct ?? 0))}%` }}
        />
      </div>
      {expired ? (
        <p className="mt-0.5 text-amber-300">
          This window has reset. Rook updates it when an agent it runs reports usage again.
        </p>
      ) : (
        plan.resetsAt !== undefined && (
          <p className="mt-0.5 text-neutral-500">
            <Countdown to={plan.resetsAt} />
          </p>
        )
      )}
      <p className="text-neutral-600">
        <Age at={plan.observedAt} />
      </p>
    </li>
  );
}

/** After a refresh the answer arrives a little later: look again at these delays (ms). */
export const RELOAD_AFTER = [3000, 8000, 15000];

type Step =
  | { kind: "idle" }
  | { kind: "confirm" }
  | { kind: "running"; agent: RefreshAgent }
  | { kind: "done"; text: string }
  | { kind: "failed"; text: string };

/** Refresh buttons: Codex is free (its log is read now); Claude spends a few tokens, so it asks. */
function Refresh({ refresher, reload }: { refresher: Refresher; reload: () => void }) {
  const [step, setStep] = useState<Step>({ kind: "idle" });
  const [pending, setPending] = useState(0);
  // Look again shortly after a refresh, and stop if the panel goes away.
  useEffect(() => {
    if (pending === 0) return;
    const timers = RELOAD_AFTER.map((ms) => setTimeout(reload, ms));
    return () => {
      for (const t of timers) clearTimeout(t);
    };
  }, [pending, reload]);

  const run = async (agent: RefreshAgent) => {
    setStep({ kind: "running", agent });
    try {
      await refresher.run(agent);
      reload();
      setPending((n) => n + 1);
      setStep({
        kind: "done",
        text:
          agent === "claude"
            ? "Asked Claude. The new reading appears when it answers, usually within seconds."
            : "Checked Codex's log.",
      });
    } catch (e) {
      setStep({ kind: "failed", text: String(e) });
    }
  };
  const busy = step.kind === "running";
  const button =
    "rounded bg-neutral-800 px-2 py-0.5 text-neutral-200 hover:bg-neutral-700 disabled:opacity-50";
  return (
    <div className="flex flex-col gap-1 text-xs">
      <div className="flex gap-2">
        <button type="button" disabled={busy} className={button} onClick={() => void run("codex")}>
          Refresh Codex
        </button>
        <button
          type="button"
          disabled={busy}
          className={button}
          onClick={() => setStep({ kind: "confirm" })}
        >
          Refresh Claude…
        </button>
      </div>
      {step.kind === "confirm" && (
        <section
          aria-label="confirm claude refresh"
          className="rounded border border-neutral-700 p-2"
        >
          <p className="text-neutral-300">
            This runs one small Claude request (a few tokens of your plan) to read your current
            limits.
          </p>
          <div className="mt-1 flex gap-2">
            <button type="button" className={button} onClick={() => void run("claude")}>
              Run it
            </button>
            <button
              type="button"
              className="px-2 py-0.5 text-neutral-400 hover:text-neutral-200"
              onClick={() => setStep({ kind: "idle" })}
            >
              Cancel
            </button>
          </div>
        </section>
      )}
      {step.kind === "running" && <p className="text-neutral-400">Refreshing {step.agent}…</p>}
      {step.kind === "done" && <p className="text-neutral-400">{step.text}</p>}
      {step.kind === "failed" && (
        <p role="alert" className="text-red-400">
          {step.text}
        </p>
      )}
    </div>
  );
}

/** Subscription plan windows: how much is used, when it resets, and where the number came from. */
export function PlansPanel({
  fetcher,
  refresher = tauriRefresher,
}: {
  fetcher?: () => Promise<Plans>;
  refresher?: Refresher;
}) {
  const { plans, error, reload } = usePlans(fetcher);
  return (
    <section aria-label="plans" className="flex flex-col gap-3">
      <h2 className="text-sm font-semibold text-neutral-300">Plans</h2>
      {error && <p className="text-xs text-neutral-500">Plan usage unavailable.</p>}
      {!error && plans.length === 0 && (
        <p className="text-xs text-neutral-500">No plan readings yet.</p>
      )}
      <ul className="flex flex-col gap-3">
        {plans.map((p) => (
          <Gauge key={`${p.provider}/${p.account}/${p.window}`} plan={p} />
        ))}
      </ul>
      <Refresh refresher={refresher} reload={reload} />
    </section>
  );
}
