import type { PlanUsageSnapshot, UsageSource } from "@rook/protocol";
import { useNow } from "./clock.ts";
import { duration } from "./format.ts";
import { type Plans, usePlans } from "./plans.ts";

const WINDOW_LABEL: Record<string, string> = {
  "5h": "5-hour",
  daily: "daily",
  weekly: "weekly",
  monthly: "monthly",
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
  const label = `${plan.provider} ${WINDOW_LABEL[plan.window] ?? plan.window}`;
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

/** Subscription plan windows: how much is used, when it resets, and where the number came from. */
export function PlansPanel({ fetcher }: { fetcher?: () => Promise<Plans> }) {
  const { plans, error } = usePlans(fetcher);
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
    </section>
  );
}
