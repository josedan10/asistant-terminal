import type { SessionCard } from "@rook/protocol";
import { memo, useState } from "react";
import { type BoardStore, useBoard } from "./board.ts";
import { ended, STATE_STYLE, stateLabel } from "./format.ts";

export function StateBadge({ card }: { card: SessionCard }) {
  return (
    <span className={`rounded px-1.5 py-0.5 text-xs ${STATE_STYLE[card.state] ?? ""}`}>
      {stateLabel(card.state)}
    </span>
  );
}

/** The session and everything under it, each once (cycles are cut). */
function treeOf(cards: ReadonlyMap<string, SessionCard>, id: string): SessionCard[] {
  const out: SessionCard[] = [];
  const seen = new Set<string>();
  const stack = [id];
  while (stack.length > 0) {
    const next = stack.pop() as string;
    if (seen.has(next)) continue;
    seen.add(next);
    const c = cards.get(next);
    if (!c) continue;
    out.push(c);
    stack.push(...c.children);
  }
  return out;
}

/** Approvals waiting anywhere in a session's subagent tree. */
function pendingInTree(cards: ReadonlyMap<string, SessionCard>, id: string): number {
  return treeOf(cards, id).reduce((total, c) => total + c.pendingApprovals, 0);
}

/**
 * "3 subagents · 1 working · 1 waiting · 1 finished" for the subagents under `id` (empty when
 * there are none). Working is running; waiting is anything not running that has not ended.
 */
export function subagentSummary(cards: ReadonlyMap<string, SessionCard>, id: string): string {
  const subs = treeOf(cards, id).filter((c) => c.id !== id);
  if (subs.length === 0) return "";
  const working = subs.filter((c) => c.state === "running").length;
  const finished = subs.filter((c) => ended(c.state)).length;
  const waiting = subs.length - working - finished;
  const parts = [`${subs.length} subagent${subs.length === 1 ? "" : "s"}`];
  if (working > 0) parts.push(`${working} working`);
  if (waiting > 0) parts.push(`${waiting} waiting`);
  if (finished > 0) parts.push(`${finished} finished`);
  return parts.join(" · ");
}

/** Opens a session's detail; a stable function (a state setter) so memoized views stay put. */
export type Select = (id: string) => void;

const TreeNode = memo(function TreeNode({
  store,
  id,
  path,
  onSelect,
  cursor,
}: {
  store: BoardStore;
  id: string;
  path: readonly string[];
  onSelect?: Select;
  cursor: string | null;
}) {
  const card = useBoard(store, (s) => s.cards.get(id));
  if (!card) return null;
  const children = card.children.filter((c) => !path.includes(c));
  const current = cursor === id;
  return (
    <li
      aria-current={current ? "true" : undefined}
      className={`mt-1 ${current ? "border-l-2 border-hud-cyan bg-hud-cyan/10 pl-1" : ""}`}
    >
      <div className="flex items-center gap-2 text-xs">
        <StateBadge card={card} />
        {current && (
          <span className="rounded bg-hud-cyan px-1 text-[10px] font-semibold text-black">
            Current
          </span>
        )}
        {onSelect ? (
          <button
            type="button"
            title={card.task ?? card.id}
            onClick={() => onSelect(id)}
            className="break-words text-left text-neutral-300 hover:underline"
          >
            {card.task ?? card.id}
          </button>
        ) : (
          <span title={card.task ?? card.id} className="break-words text-neutral-300">
            {card.task ?? card.id}
          </span>
        )}
        {card.step && <span className="truncate text-neutral-500">{card.step}</span>}
        {card.pendingApprovals > 0 && (
          <span className="text-amber-300">{card.pendingApprovals} approval</span>
        )}
      </div>
      {children.length > 0 && (
        <ul className="ml-3 border-l border-neutral-800 pl-2">
          {children.map((c) => (
            <TreeNode
              key={c}
              store={store}
              id={c}
              path={[...path, id]}
              onSelect={onSelect}
              cursor={cursor}
            />
          ))}
        </ul>
      )}
    </li>
  );
});

/**
 * The subagents under a root card: one summary line that opens the tree. Collapsed by default so
 * the list stays about the work; open it to see each subagent's state, task and step.
 */
export function SubagentTree({
  store,
  root,
  onSelect,
  cursor = null,
}: {
  store: BoardStore;
  root: SessionCard;
  onSelect?: Select;
  /** The subagent the keyboard is on, if it is under this root. */
  cursor?: string | null;
}) {
  const summary = useBoard(store, (s) => subagentSummary(s.cards, root.id));
  const [open, setOpen] = useState(false);
  const onChild = cursor !== null && cursor !== root.id;
  const expanded = open || onChild;
  if (root.children.length === 0) return null;
  return (
    <div className="mt-1">
      <button
        type="button"
        aria-expanded={expanded}
        onClick={() => setOpen((o) => !o)}
        disabled={onChild}
        className="text-left text-[11px] text-neutral-400 hover:text-neutral-200"
      >
        {expanded ? "▾" : "▸"} {summary}
      </button>
      {expanded && (
        <ul aria-label="subagents">
          {root.children.map((c) => (
            <TreeNode
              key={c}
              store={store}
              id={c}
              path={[root.id]}
              onSelect={onSelect}
              cursor={cursor}
            />
          ))}
        </ul>
      )}
    </div>
  );
}

/** One root session, kept to what you scan for: agent, state, task, current step, approvals, errors. */
export const AgentCard = memo(function AgentCard({
  store,
  id,
  onSelect,
  cursor = null,
}: {
  store: BoardStore;
  id: string;
  onSelect?: Select;
  /** The session the keys are on when it is this card or one of its subagents (else null). */
  cursor?: string | null;
}) {
  const current = cursor === id;
  const card = useBoard(store, (s) => s.cards.get(id));
  const pending = useBoard(store, (s) => pendingInTree(s.cards, id));
  if (!card) return null;
  const task = card.task ?? "(no task)";
  return (
    <article
      aria-label={`${card.agent} session ${card.id}`}
      aria-current={current ? "true" : undefined}
      className={`border bg-hud-panel/80 px-3 py-2 ${current ? "border-hud-cyan ring-1 ring-hud-cyan" : "border-hud-line"}`}
    >
      <header className="flex items-center gap-2">
        <span className="font-medium">{card.agent}</span>
        <StateBadge card={card} />
        {card.assisted === true && (
          <span
            title="You work in a terminal of your own; the agent only reads, explains and suggests"
            className="rounded border border-hud-cyan/60 px-1.5 text-xs text-hud-cyan"
          >
            Assisted
          </span>
        )}
        {pending > 0 && (
          <span className="rounded bg-amber-500 px-1.5 text-xs font-semibold text-black">
            {pending} pending
          </span>
        )}
      </header>
      {onSelect ? (
        <button
          type="button"
          aria-label={`open session ${card.id}`}
          title={task}
          onClick={() => onSelect(card.id)}
          className="mt-1 block w-full truncate text-left text-sm hover:underline"
        >
          {task}
        </button>
      ) : (
        <p title={task} className="mt-1 truncate text-sm">
          {task}
        </p>
      )}
      {card.step && <p className="truncate text-xs text-sky-300">{card.step}</p>}
      {card.lastError && <p className="truncate text-xs text-red-400">{card.lastError}</p>}
      <SubagentTree store={store} root={card} onSelect={onSelect} cursor={cursor} />
    </article>
  );
});
