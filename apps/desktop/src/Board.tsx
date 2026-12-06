import type { SessionCard } from "@rook/protocol";
import { useVirtualizer } from "@tanstack/react-virtual";
import { useEffect, useMemo, useRef } from "react";
import { AgentCard, type Select } from "./AgentCard.tsx";
import { type BoardStore, rootOf, rootsByCwd, useBoard } from "./board.ts";
import {
  type DirectoryLoader,
  type DirectoryPhase,
  type DirectoryStatus,
  describeDirectory,
  useDirectoryStatuses,
} from "./directoryStatus.ts";
import { ended } from "./format.ts";

type Row = { kind: "group"; cwd: string; count: number } | { kind: "card"; id: string };

const GROUP_PX = 56;
const CARD_PX = 150;

function groupWork(cards: ReadonlyMap<string, SessionCard>, cwd: string) {
  const tasks: string[] = [];
  const workers: string[] = [];
  for (const card of cards.values()) {
    if (card.cwd !== cwd) continue;
    if (card.parentId && cards.has(card.parentId)) continue;
    if (card.task) tasks.push(card.task);
    if (!ended(card.state)) workers.push(card.agent);
  }
  return { tasks, workers };
}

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
export function Board({
  store,
  onSelect,
  loadDirectories,
  cursorId,
}: {
  store: BoardStore;
  onSelect?: Select;
  /** When set, each project group shows branch, changes, pull request, task and user. */
  loadDirectories?: DirectoryLoader;
  /** The session (root or subagent) keyboard motions are on. */
  cursorId?: string | null;
}) {
  const cards = useBoard(store, (s) => s.cards);
  const rows = useMemo<Row[]>(
    () =>
      rootsByCwd(cards).flatMap(([cwd, ids]) => [
        { kind: "group", cwd, count: ids.length } as Row,
        ...ids.map((id) => ({ kind: "card", id }) as Row),
      ]),
    [cards],
  );
  const cwds = useMemo(
    () => rows.flatMap((row) => (row.kind === "group" && row.cwd ? [row.cwd] : [])),
    [rows],
  );
  const directories = useDirectoryStatuses(cwds, loadDirectories);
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
  // The cursor may sit on a subagent; the row to keep in view is the root card it is under.
  const cursorRoot = cursorId ? rootOf(cards, cursorId) : null;
  const cursorIndex = cursorRoot
    ? rows.findIndex((row) => row.kind === "card" && row.id === cursorRoot)
    : -1;
  const scrollerApi = useRef(virtual);
  scrollerApi.current = virtual;
  useEffect(() => {
    if (cursorIndex >= 0) scrollerApi.current.scrollToIndex(cursorIndex, { align: "auto" });
  }, [cursorIndex]);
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
                <div className="pt-2">
                  <h2 className="font-mono text-xs text-neutral-500">
                    {row.cwd || "(no directory)"} · {row.count}
                  </h2>
                  {loadDirectories && row.cwd && (
                    <DirectoryLine
                      cwd={row.cwd}
                      cards={cards}
                      status={directories.byPath.get(row.cwd)}
                      phase={directories.phase}
                    />
                  )}
                </div>
              ) : (
                <AgentCard
                  store={store}
                  id={row.id}
                  onSelect={onSelect}
                  cursor={row.id === cursorRoot ? (cursorId ?? null) : null}
                />
              )}
            </div>
          );
        })}
      </div>
    </section>
  );
}

function DirectoryLine({
  cwd,
  cards,
  status,
  phase,
}: {
  cwd: string;
  cards: ReadonlyMap<string, SessionCard>;
  status?: DirectoryStatus;
  phase: DirectoryPhase;
}) {
  const work = groupWork(cards, cwd);
  const facts = describeDirectory({
    cwd,
    status,
    phase,
    tasks: work.tasks,
    workers: work.workers,
  });
  return (
    <p title={facts.pullRequestUrl} className="font-hud text-xs text-wrap text-hud-dim">
      {facts.text}
    </p>
  );
}
