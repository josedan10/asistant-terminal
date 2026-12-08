import { useVirtualizer } from "@tanstack/react-virtual";
import { useEffect, useMemo, useRef } from "react";
import { AgentCard, type Select } from "./AgentCard.tsx";
import { type BoardStore, boardGroups, rootOf, useBoard } from "./board.ts";
import {
  type DirectoryLoader,
  type DirectoryPhase,
  type DirectoryStatus,
  describeDirectory,
  useDirectoryStatuses,
} from "./directoryStatus.ts";
import { type Team, teamSessionIds, teamSummary } from "./teams.ts";

type Row =
  | { kind: "group"; cwd: string; count: number }
  | { kind: "card"; id: string }
  | { kind: "team"; id: string };

const NO_TEAMS: readonly Team[] = [];

const GROUP_PX = 48;
const CARD_PX = 76;

/** The last folder of a path (the full path is the heading's tooltip). */
export function folderName(cwd: string): string {
  if (!cwd) return "(no directory)";
  const parts = cwd.split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] ?? cwd;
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
  teams = NO_TEAMS,
  onSelectTeam,
}: {
  store: BoardStore;
  onSelect?: Select;
  /** The teams, each shown once here; their stage sessions are opened from the team. */
  teams?: readonly Team[];
  onSelectTeam?: (id: string) => void;
  /** When set, each project group shows its branch, changes and pull request. */
  loadDirectories?: DirectoryLoader;
  /** The session (root or subagent) keyboard motions are on. */
  cursorId?: string | null;
}) {
  const cards = useBoard(store, (s) => s.cards);
  const hidden = useMemo(() => teamSessionIds(teams), [teams]);
  const rows = useMemo<Row[]>(
    () =>
      boardGroups(cards, teams, hidden).flatMap((g) => [
        { kind: "group", cwd: g.cwd, count: g.teams.length + g.ids.length } as Row,
        ...g.teams.map((id) => ({ kind: "team", id }) as Row),
        ...g.ids.map((id) => ({ kind: "card", id }) as Row),
      ]),
    [cards, teams, hidden],
  );
  const teamById = useMemo(() => new Map(teams.map((t) => [t.id, t])), [teams]);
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
      if (r?.kind === "group") return `g:${r.cwd}`;
      return r?.kind === "team" ? `t:${r.id}` : `c:${r?.id}`;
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
                  <h2 title={row.cwd} className="truncate font-mono text-xs text-neutral-500">
                    {folderName(row.cwd)} · {row.count}
                  </h2>
                  {loadDirectories && row.cwd && (
                    <DirectoryLine
                      cwd={row.cwd}
                      status={directories.byPath.get(row.cwd)}
                      phase={directories.phase}
                    />
                  )}
                </div>
              ) : row.kind === "team" ? (
                <TeamRow team={teamById.get(row.id)} onSelect={onSelectTeam} />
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
  status,
  phase,
}: {
  cwd: string;
  status?: DirectoryStatus;
  phase: DirectoryPhase;
}) {
  const facts = describeDirectory({ cwd, compact: true, status, phase, tasks: [], workers: [] });
  return (
    <p title={facts.pullRequestUrl} className="truncate font-hud text-xs text-hud-dim">
      {facts.text}
    </p>
  );
}

/** One team on the board: its goal and state. Its steps are in the team's own view. */
function TeamRow({ team, onSelect }: { team?: Team; onSelect?: (id: string) => void }) {
  if (!team) return null;
  const label = `team ${team.goal}`;
  return (
    <article
      aria-label={label}
      className="border border-hud-line bg-hud-panel/80 px-3 py-2"
      data-testid="team-row"
    >
      <header className="flex items-center gap-2">
        <span className="font-medium">team</span>
        <span className="rounded bg-neutral-800 px-1.5 py-0.5 text-xs">{team.status}</span>
      </header>
      {onSelect ? (
        <button
          type="button"
          title={team.goal}
          onClick={() => onSelect(team.id)}
          className="mt-1 line-clamp-2 break-words text-left text-sm text-neutral-200 hover:underline"
        >
          {team.goal}
        </button>
      ) : (
        <p title={team.goal} className="mt-1 line-clamp-2 break-words text-sm text-neutral-200">
          {team.goal}
        </p>
      )}
      <p className="mt-1 text-xs text-neutral-500">{teamSummary(team)}</p>
    </article>
  );
}
