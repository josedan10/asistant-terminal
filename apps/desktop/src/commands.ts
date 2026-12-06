import type { SessionCard } from "@rook/protocol";
import { ended } from "./format.ts";

export interface Command {
  id: string;
  label: string;
  run: () => void;
}

export interface Actions {
  openSession(id: string): void;
  stopSession(id: string): void;
  newSession(): void;
  newTerminal(): void;
  reviewApprovals(): void;
  showBoard(): void;
  showShortcuts(): void;
}

/**
 * Fuzzy score of `query` against `text`: every query character must appear in order. Higher is
 * better (consecutive runs and word starts count more, earlier matches break ties). `null` when
 * it does not match. An empty query matches everything equally.
 */
export function score(query: string, text: string): number | null {
  const q = query.trim().toLowerCase();
  if (!q) return 0;
  const t = text.toLowerCase();
  let ti = 0;
  let total = 0;
  let run = 0;
  for (const ch of q) {
    const at = t.indexOf(ch, ti);
    if (at < 0) return null;
    run = at === ti && ti > 0 ? run + 1 : 0;
    const wordStart = at === 0 || /[\s:/_.-]/.test(t[at - 1] ?? "");
    total += 1 + run * 2 + (wordStart ? 3 : 0) - at * 0.01;
    ti = at + 1;
  }
  return total;
}

/** Commands matching `query`, best first (stable for equal scores). */
export function filter(commands: readonly Command[], query: string): Command[] {
  return commands
    .map((c, i) => ({ c, i, s: score(query, c.label) }))
    .filter((x): x is { c: Command; i: number; s: number } => x.s !== null)
    .sort((a, b) => b.s - a.s || a.i - b.i)
    .map((x) => x.c);
}

/** What the bar offers right now: app actions plus open/stop for each root session. */
export function buildCommands(
  cards: ReadonlyMap<string, SessionCard>,
  actions: Actions,
): Command[] {
  const out: Command[] = [
    { id: "new", label: "New session", run: actions.newSession },
    { id: "terminal", label: "New terminal", run: actions.newTerminal },
  ];
  const roots = [...cards.values()].filter((c) => !c.parentId);
  if (roots.some((c) => c.pendingApprovals > 0)) {
    out.push({ id: "approvals", label: "Review next approval", run: actions.reviewApprovals });
  }
  out.push({ id: "board", label: "Show board and plans", run: actions.showBoard });
  out.push({ id: "keys", label: "Show keyboard shortcuts", run: actions.showShortcuts });
  roots.sort((a, b) => b.updatedAt - a.updatedAt);
  for (const c of roots) {
    const what = `${c.agent}: ${c.task ?? c.id}`;
    out.push({ id: `open:${c.id}`, label: `Open ${what}`, run: () => actions.openSession(c.id) });
    if (!ended(c.state)) {
      out.push({ id: `stop:${c.id}`, label: `Stop ${what}`, run: () => actions.stopSession(c.id) });
    }
  }
  return out;
}
