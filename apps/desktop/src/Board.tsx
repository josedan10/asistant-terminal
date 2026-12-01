import { useVirtualizer } from "@tanstack/react-virtual";
import { useMemo, useRef } from "react";
import { AgentCard, type Select } from "./AgentCard.tsx";
import { type BoardStore, rootsByCwd, useBoard } from "./board.ts";

type Row = { kind: "group"; cwd: string; count: number } | { kind: "card"; id: string };

const GROUP_PX = 32;
const CARD_PX = 150;

/** What the board shows when there are no cards. */
function Empty({ store }: { store: BoardStore }) {
  const connection = useBoard(store, (s) => s.connection);
  const text =
    connection === "connecting"
      ? "Connecting to rookd…"
      : connection === "offline"
        ? "Daemon offline. Start it with rookd run."
        : "No sessions yet.";
  return <p className="p-4 text-sm text-neutral-400">{text}</p>;
}

/**
 * Mission Control: root sessions grouped by project, newest first. Only the rows in view are
 * mounted (virtualized), and each card re-renders only when its own card changes.
 */
export function Board({ store, onSelect }: { store: BoardStore; onSelect?: Select }) {
  const cards = useBoard(store, (s) => s.cards);
  const rows = useMemo<Row[]>(
    () =>
      rootsByCwd(cards).flatMap(([cwd, ids]) => [
        { kind: "group", cwd, count: ids.length } as Row,
        ...ids.map((id) => ({ kind: "card", id }) as Row),
      ]),
    [cards],
  );
  const scroller = useRef<HTMLElement>(null);
  const virtual = useVirtualizer({
    count: rows.length,
    getScrollElement: () => scroller.current,
    estimateSize: (i) => (rows[i]?.kind === "group" ? GROUP_PX : CARD_PX),
    getItemKey: (i) => {
      const r = rows[i];
      return r?.kind === "group" ? `g:${r.cwd}` : `c:${r?.id}`;
    },
    overscan: 4,
  });
  if (rows.length === 0) return <Empty store={store} />;
  return (
    <section ref={scroller} className="h-full overflow-auto" aria-label="sessions">
      <div className="relative w-full" style={{ height: virtual.getTotalSize() }}>
        {virtual.getVirtualItems().map((item) => {
          const row = rows[item.index];
          if (!row) return null;
          return (
            <div
              key={item.key}
              data-index={item.index}
              ref={virtual.measureElement}
              className="absolute left-0 w-full px-1 pb-2"
              style={{ transform: `translateY(${item.start}px)` }}
            >
              {row.kind === "group" ? (
                <h2 className="pt-2 font-mono text-xs text-neutral-500">
                  {row.cwd || "(no directory)"} · {row.count}
                </h2>
              ) : (
                <AgentCard store={store} id={row.id} onSelect={onSelect} />
              )}
            </div>
          );
        })}
      </div>
    </section>
  );
}
