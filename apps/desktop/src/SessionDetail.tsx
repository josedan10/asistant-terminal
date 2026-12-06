import type { SessionCard } from "@rook/protocol";
import { useMemo, useState } from "react";
import { StateBadge } from "./AgentCard.tsx";
import { type BoardStore, useBoard } from "./board.ts";
import { type Controls, tauriControls } from "./controls.ts";
import {
  type DirectoryLoader,
  describeDirectory,
  useDirectoryStatuses,
} from "./directoryStatus.ts";
import { ended } from "./format.ts";
import { ReplyBox } from "./ReplyBox.tsx";
import { SessionControls } from "./SessionControls.tsx";
import { TerminalView } from "./TerminalView.tsx";
import { Timeline } from "./Timeline.tsx";
import type { TermHandle, TerminalApi } from "./terminal.ts";
import type { FetchPage } from "./timeline.ts";

type Tab = "timeline" | "terminal";

/**
 * One session up close: its timeline, or its raw terminal. Only the open tab is mounted, so a
 * terminal (and its daemon connection) exists only while it is on screen.
 */
export function SessionDetail({
  store,
  id,
  onClose,
  onOpen,
  controls,
  fetcher,
  terminalApi,
  createTerminal,
  loadDirectories,
}: {
  store: BoardStore;
  id: string;
  onClose: () => void;
  /** Open another session (the new one after a restart). */
  onOpen: (id: string) => void;
  controls?: Controls;
  fetcher?: FetchPage;
  terminalApi?: TerminalApi;
  createTerminal?: () => Promise<TermHandle>;
  loadDirectories?: DirectoryLoader;
}) {
  const card = useBoard(store, (s) => s.cards.get(id));
  const [tab, setTab] = useState<Tab>("timeline");
  const live = card ? !ended(card.state) : false;
  // A conversation between turns (Claude Code, Codex or Grok): the next message goes here.
  const waiting =
    card?.state === "waiting_input" &&
    (card.agent === "claude" || card.agent === "codex" || card.agent === "grok") &&
    !card.parentId;
  const tabButton = (t: Tab, label: string) => (
    <button
      type="button"
      aria-pressed={tab === t}
      onClick={() => setTab(t)}
      className={`px-2 py-0.5 font-hud text-[10px] uppercase tracking-[0.2em] ${tab === t ? "border-b border-hud-cyan text-hud-cyan" : "text-hud-dim hover:text-hud-ice"}`}
    >
      {label}
    </button>
  );
  return (
    <section aria-label={`session ${id}`} className="flex h-full min-h-0 flex-col gap-2">
      <header className="flex items-center gap-2 border-b border-hud-line pb-2">
        <span className="font-hud text-sm uppercase tracking-[0.2em] text-hud-cyan">
          {card?.agent ?? "session"}
        </span>
        {card && <StateBadge card={card} />}
        <span className="truncate text-sm text-hud-ice">{card?.task ?? id}</span>
        {card && <SessionControls card={card} controls={controls} onOpen={onOpen} />}
        <button
          type="button"
          aria-label="close session"
          onClick={onClose}
          className="ml-auto px-2 text-hud-dim hover:text-hud-ice"
        >
          ×
        </button>
      </header>
      {loadDirectories && card && (
        <SessionDirectory cwd={card.cwd} card={card} load={loadDirectories} />
      )}
      <nav className="flex gap-1">
        {tabButton("timeline", "Timeline")}
        {tabButton("terminal", "Terminal")}
      </nav>
      <div className="min-h-0 flex-1">
        {tab === "timeline" ? (
          <Timeline sessionId={id} live={live} fetcher={fetcher} />
        ) : card?.parentId ? (
          <p className="text-xs text-hud-dim">
            Subagents run inside their parent's process; open the parent session for its terminal.
          </p>
        ) : (
          <TerminalView sessionId={id} api={terminalApi} create={createTerminal} />
        )}
      </div>
      {card && waiting && (
        <ReplyBox onSend={(text) => (controls ?? tauriControls).reply(id, text)} />
      )}
    </section>
  );
}

function SessionDirectory({
  cwd,
  card,
  load,
}: {
  cwd: string;
  card: SessionCard;
  load: DirectoryLoader;
}) {
  const paths = useMemo(() => [cwd], [cwd]);
  const { byPath, phase } = useDirectoryStatuses(paths, load);
  const facts = describeDirectory({
    cwd,
    includePath: true,
    status: byPath.get(cwd),
    phase,
    tasks: card.task ? [card.task] : [],
    workers: ended(card.state) ? [] : [card.agent],
  });
  return (
    <p title={facts.pullRequestUrl} className="font-hud text-xs text-wrap text-hud-dim">
      {facts.text}
    </p>
  );
}
