import { useEffect, useMemo, useRef, useState } from "react";
import { Row } from "./Timeline.tsx";
import { teamLines, useTeamEvents } from "./teamChat.ts";
import type { Team } from "./teams.ts";
import type { FetchPage } from "./timeline.ts";

/**
 * A team as one conversation: what you asked, what the orchestrator planned, and every agent's
 * replies, round by round, in the order the team ran them. It follows new lines while you are at
 * the bottom. Actions (tools, approvals) are hidden unless asked for; a stage's own pane has them.
 */
export function TeamChat({
  team,
  fetcher,
  every,
}: {
  team: Team;
  fetcher?: FetchPage;
  every?: number;
}) {
  const [actions, setActions] = useState(false);
  const { events, error } = useTeamEvents(team, fetcher, every);
  const lines = useMemo(() => teamLines(team, events, actions), [team, events, actions]);
  const scroller = useRef<HTMLDivElement>(null);
  const stick = useRef(true);
  const lastKey = lines.at(-1)?.key;
  // biome-ignore lint/correctness/useExhaustiveDependencies: follow when the last line or the count changes
  useEffect(() => {
    const el = scroller.current;
    if (el && stick.current) el.scrollTop = el.scrollHeight;
  }, [lastKey, lines.length]);
  return (
    <div className="flex min-h-0 flex-1 flex-col gap-1">
      <label className="flex items-center gap-1 self-end text-[10px] text-hud-dim">
        <input type="checkbox" checked={actions} onChange={(e) => setActions(e.target.checked)} />
        show actions
      </label>
      {error && (
        <p role="alert" className="text-xs text-hud-red">
          {error}
        </p>
      )}
      <div
        ref={scroller}
        onScroll={() => {
          const el = scroller.current;
          if (el) stick.current = el.scrollHeight - el.scrollTop - el.clientHeight < 40;
        }}
        className="min-h-0 flex-1 overflow-auto pr-1"
      >
        <ul aria-label={`conversation with team ${team.id}`}>
          {lines.map((l) => (
            <li key={l.key}>
              <Row i={l} />
            </li>
          ))}
        </ul>
      </div>
    </div>
  );
}
