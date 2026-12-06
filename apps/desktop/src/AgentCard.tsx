import type { SessionCard } from "@rook/protocol";
import { memo } from "react";
import { type BoardStore, useBoard } from "./board.ts";
import { useNow } from "./clock.ts";
import { cost, duration, ended, mb, STATE_STYLE, stateLabel, tokens } from "./format.ts";

/** Ticks once a second, and only for sessions still running. */
function LiveElapsed({ from }: { from: number }) {
  return <>{duration(useNow() - from)}</>;
}

function Elapsed({ card }: { card: SessionCard }) {
  if (ended(card.state)) return <>{duration(card.updatedAt - card.createdAt)}</>;
  return <LiveElapsed from={card.createdAt} />;
}

export function StateBadge({ card }: { card: SessionCard }) {
  return (
    <span className={`rounded px-1.5 py-0.5 text-xs ${STATE_STYLE[card.state] ?? ""}`}>
      {stateLabel(card.state)}
    </span>
  );
}

/** Approvals waiting anywhere in a session's subagent tree. */
function pendingInTree(cards: ReadonlyMap<string, SessionCard>, id: string): number {
  let total = 0;
  const seen = new Set<string>();
  const stack = [id];
  while (stack.length > 0) {
    const next = stack.pop() as string;
    if (seen.has(next)) continue;
    seen.add(next);
    const c = cards.get(next);
    if (!c) continue;
    total += c.pendingApprovals;
    stack.push(...c.children);
  }
  return total;
}

/** Opens a session's detail; a stable function (a state setter) so memoized views stay put. */
export type Select = (id: string) => void;

const TreeNode = memo(function TreeNode({
  store,
  id,
  path,
  onSelect,
}: {
  store: BoardStore;
  id: string;
  path: readonly string[];
  onSelect?: Select;
}) {
  const card = useBoard(store, (s) => s.cards.get(id));
  if (!card) return null;
  const children = card.children.filter((c) => !path.includes(c));
  return (
    <li className="mt-1">
      <div className="flex items-center gap-2 text-xs">
        <StateBadge card={card} />
        {onSelect ? (
          <button
            type="button"
            onClick={() => onSelect(id)}
            className="truncate text-left text-neutral-300 hover:underline"
          >
            {card.task ?? card.id}
          </button>
        ) : (
          <span className="truncate text-neutral-300">{card.task ?? card.id}</span>
        )}
        {card.step && <span className="truncate text-neutral-500">{card.step}</span>}
        {card.pendingApprovals > 0 && (
          <span className="text-amber-300">{card.pendingApprovals} approval</span>
        )}
      </div>
      {children.length > 0 && (
        <ul className="ml-3 border-l border-neutral-800 pl-2">
          {children.map((c) => (
            <TreeNode key={c} store={store} id={c} path={[...path, id]} onSelect={onSelect} />
          ))}
        </ul>
      )}
    </li>
  );
});

/** The agent → subagent tree under a root card (cycles are cut, never followed). */
export function SubagentTree({
  store,
  root,
  onSelect,
}: {
  store: BoardStore;
  root: SessionCard;
  onSelect?: Select;
}) {
  if (root.children.length === 0) return null;
  return (
    <ul aria-label="subagents" className="mt-2">
      {root.children.map((c) => (
        <TreeNode key={c} store={store} id={c} path={[root.id]} onSelect={onSelect} />
      ))}
    </ul>
  );
}

/** One root session: agent, task, state, current step, time, tokens, cost, memory, approvals. */
export const AgentCard = memo(function AgentCard({
  store,
  id,
  onSelect,
  current = false,
}: {
  store: BoardStore;
  id: string;
  onSelect?: Select;
  /** The session j and k are on. */
  current?: boolean;
}) {
  const card = useBoard(store, (s) => s.cards.get(id));
  const pending = useBoard(store, (s) => pendingInTree(s.cards, id));
  if (!card) return null;
  const t = card.tokens;
  return (
    <article
      aria-label={`${card.agent} session ${card.id}`}
      aria-current={current ? "true" : undefined}
      className={`border bg-hud-panel/80 p-3 ${current ? "border-hud-cyan ring-1 ring-hud-cyan" : "border-hud-line"}`}
    >
      <header className="flex items-center gap-2">
        <span className="font-medium">{card.agent}</span>
        <StateBadge card={card} />
        {current && (
          <span className="rounded bg-hud-cyan px-1.5 text-xs font-semibold text-black">
            Current
          </span>
        )}
        {pending > 0 && (
          <span className="rounded bg-amber-500 px-1.5 text-xs font-semibold text-black">
            {pending} pending
          </span>
        )}
        <span className="ml-auto font-mono text-xs text-neutral-500">{card.id}</span>
        {onSelect && (
          <button
            type="button"
            aria-label={`open session ${card.id}`}
            onClick={() => onSelect(card.id)}
            className="rounded bg-neutral-800 px-2 text-xs text-neutral-200 hover:bg-neutral-700"
          >
            Open
          </button>
        )}
      </header>
      <p className="mt-1 truncate text-sm">{card.task ?? "(no task)"}</p>
      {card.step && <p className="truncate text-xs text-sky-300">{card.step}</p>}
      {card.lastError && <p className="truncate text-xs text-red-400">{card.lastError}</p>}
      <dl className="mt-2 flex flex-wrap gap-x-4 text-xs text-neutral-400">
        <div>
          <dt className="inline">time </dt>
          <dd className="inline">
            <Elapsed card={card} />
          </dd>
        </div>
        <div>
          <dt className="inline">tokens </dt>
          <dd className="inline">
            {tokens(t.input)} in · {tokens(t.output)} out
            {t.cacheRead > 0 ? ` · ${tokens(t.cacheRead)} cached` : ""}
          </dd>
        </div>
        <div>
          <dt className="inline">cost </dt>
          <dd className="inline">{cost(card)}</dd>
        </div>
        {card.rssBytes !== undefined && (
          <div>
            <dt className="inline">memory </dt>
            <dd className="inline">{mb(card.rssBytes)}</dd>
          </div>
        )}
        {card.model && (
          <div>
            <dt className="inline">model </dt>
            <dd className="inline">{card.model}</dd>
          </div>
        )}
      </dl>
      <SubagentTree store={store} root={card} onSelect={onSelect} />
    </article>
  );
});
