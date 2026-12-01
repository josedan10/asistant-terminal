import type { SessionCard, SessionState } from "@rook/protocol";

/** 950 → "950", 12_300 → "12.3k", 1_200_000 → "1.2M". */
export function tokens(n: number): string {
  if (n < 1000) return String(n);
  if (n < 1_000_000) return `${(n / 1000).toFixed(1)}k`;
  return `${(n / 1_000_000).toFixed(1)}M`;
}

const usd = (n: number) => `$${n < 0.01 && n > 0 ? n.toFixed(4) : n.toFixed(2)}`;

/** Reported and estimated cost, never added together (an estimate is not a fact). */
export function cost(c: Pick<SessionCard, "costUsd" | "costEstimatedUsd" | "unpricedTurns">) {
  const parts: string[] = [];
  if (c.costUsd > 0) parts.push(usd(c.costUsd));
  if (c.costEstimatedUsd > 0) parts.push(`~${usd(c.costEstimatedUsd)} est.`);
  if (parts.length === 0) return c.unpricedTurns > 0 ? "unpriced" : "$0.00";
  return parts.join(" + ");
}

export const mb = (bytes: number) => `${(bytes / (1024 * 1024)).toFixed(0)} MB`;

/** 45_000 → "45s", 185_000 → "3m 05s", 3_720_000 → "1h 02m". */
export function duration(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  const pad = (n: number) => String(n).padStart(2, "0");
  if (s < 60) return `${s}s`;
  if (s < 3600) return `${Math.floor(s / 60)}m ${pad(s % 60)}s`;
  return `${Math.floor(s / 3600)}h ${pad(Math.floor((s % 3600) / 60))}m`;
}

export function ended(state: SessionState): boolean {
  return state === "done" || state === "failed" || state === "stopped";
}

/** Badge colours per state (Tailwind classes). */
export const STATE_STYLE: Record<SessionState, string> = {
  queued: "bg-neutral-700 text-neutral-200",
  running: "bg-sky-900 text-sky-200",
  waiting_input: "bg-violet-900 text-violet-200",
  needs_approval: "bg-amber-900 text-amber-200",
  paused: "bg-neutral-700 text-neutral-200",
  done: "bg-emerald-900 text-emerald-200",
  failed: "bg-red-900 text-red-200",
  stopped: "bg-neutral-800 text-neutral-400",
};

export const stateLabel = (s: SessionState) => s.replace("_", " ");
