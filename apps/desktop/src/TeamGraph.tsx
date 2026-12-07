import type { SessionCard } from "@rook/protocol";
import { type MutableRefObject, useEffect, useMemo, useRef, useState } from "react";
import { tokens } from "./format.ts";
import type { MainKeyHandler } from "./mainFocus.ts";
import { type GraphNode, graphNodes, type Team } from "./teams.ts";

const LABEL: Record<GraphNode["state"], string> = {
  waiting: "waiting",
  running: "running",
  done: "done",
  failed: "failed",
  stopped: "stopped",
};

const STATE_CLASS: Record<GraphNode["state"], string> = {
  waiting: "border-hud-line text-hud-dim",
  running: "border-hud-cyan text-hud-cyan",
  done: "border-emerald-500/70 text-emerald-300",
  failed: "border-hud-red text-hud-red",
  stopped: "border-hud-line text-hud-gold",
};

/**
 * One team as a graph: each round is a row, the orchestrator first, then the stages it planned.
 * The keys come from the main region: j/k, the arrows and gg/G move between boxes, and Enter (or a
 * click) opens the highlighted box's session, where its process shows as it runs.
 */
export function TeamGraph({
  team,
  cards,
  onOpen,
  keys,
}: {
  team: Team;
  cards: ReadonlyMap<string, SessionCard>;
  /** Open a box: its stage is selected in the flow, or its session opened. */
  onOpen: (node: GraphNode) => void;
  /** Where the main region's keys go while this graph is on screen. */
  keys: MutableRefObject<MainKeyHandler | null>;
}) {
  const nodes = useMemo(() => graphNodes(team), [team]);
  const [index, setIndex] = useState(() => {
    const running = nodes.findIndex((n) => n.state === "running");
    return running >= 0 ? running : Math.max(0, nodes.length - 1);
  });
  const boxes = useRef<(HTMLButtonElement | null)[]>([]);
  const latest = useRef({ nodes, index: Math.min(index, Math.max(0, nodes.length - 1)) });
  latest.current = { nodes, index: Math.min(index, Math.max(0, nodes.length - 1)) };

  useEffect(() => {
    const go = (to: number): boolean => {
      const count = latest.current.nodes.length;
      if (count === 0) return false;
      const next = Math.min(count - 1, Math.max(0, to));
      setIndex(next);
      boxes.current[next]?.focus();
      return true;
    };
    const handler: MainKeyHandler = (action) => {
      const { nodes: list, index: at } = latest.current;
      if (list.length === 0) return false;
      if (action.type === "move" || action.type === "page") return go(at + action.by);
      if (action.type === "goto") {
        if (action.where === "first") return go(0);
        if (action.where === "last") return go(list.length - 1);
        return false;
      }
      if (action.type === "open") {
        const node = list[at];
        if (!node?.sessionId) return false;
        onOpen(node);
        return true;
      }
      return false;
    };
    keys.current = handler;
    return () => {
      if (keys.current === handler) keys.current = null;
    };
  }, [keys, onOpen]);

  const rounds = [...new Set(nodes.map((n) => n.round))];
  const active = latest.current.index;
  return (
    <section aria-label="team graph" className="flex flex-col gap-2 border border-hud-line p-2">
      <p className="text-[11px] text-hud-dim">
        Tab to the main view. j/k or arrows move, Enter opens the highlighted agent. Esc goes back
        to the board.
      </p>
      {rounds.map((round) => (
        <ol
          key={round}
          aria-label={round === 0 ? "goal" : `follow-up ${round}`}
          className="flex flex-wrap items-stretch gap-1"
        >
          <li className="self-center font-hud text-[10px] tracking-[0.15em] text-hud-gold uppercase">
            {round === 0 ? "goal" : `follow-up ${round}`}
          </li>
          {nodes
            .filter((n) => n.round === round)
            .map((node, i) => {
              const position = nodes.indexOf(node);
              const card = node.sessionId ? cards.get(node.sessionId) : undefined;
              return (
                <li key={node.key} className="flex items-center gap-1">
                  {i > 0 && (
                    <span aria-hidden="true" className="text-hud-dim">
                      →
                    </span>
                  )}
                  <button
                    ref={(el) => {
                      boxes.current[position] = el;
                    }}
                    type="button"
                    aria-label={`${node.role} ${LABEL[node.state]}`}
                    aria-current={position === active ? "step" : undefined}
                    data-state={node.state}
                    onFocus={() => setIndex(position)}
                    onClick={() => node.sessionId && onOpen(node)}
                    className={`flex min-w-36 max-w-64 flex-col items-start gap-0.5 border bg-hud-panel px-2 py-1 text-left text-xs focus:outline-none focus-visible:ring-2 focus-visible:ring-hud-cyan ${STATE_CLASS[node.state]} ${position === active ? "ring-2 ring-hud-cyan" : ""}`}
                  >
                    <span className="font-hud text-[10px] tracking-[0.15em] uppercase">
                      {node.role}
                    </span>
                    <span className="text-hud-ice">
                      {node.agent ?? "no agent"}
                      {node.model ? ` · ${node.model}` : ""}
                    </span>
                    <span>{LABEL[node.state]}</span>
                    {card?.step && (
                      <span className="w-full truncate text-sky-300">{card.step}</span>
                    )}
                    {!card?.step && node.task && (
                      <span className="w-full truncate text-hud-dim">{node.task}</span>
                    )}
                    {card && (
                      <span className="text-hud-dim">
                        {tokens(card.tokens.input)} in · {tokens(card.tokens.output)} out
                      </span>
                    )}
                  </button>
                </li>
              );
            })}
        </ol>
      ))}
    </section>
  );
}
