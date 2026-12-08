import type { SessionCard } from "@rook/protocol";
import { useEffect, useMemo, useRef, useState } from "react";
import { StateBadge } from "./AgentCard.tsx";
import { isAddToChatKey, pickSelection, pickTarget } from "./addToChat.ts";
import { type BoardStore, useBoard } from "./board.ts";
import { ChangesView } from "./ChangesView.tsx";
import { ConversationControls } from "./ConversationControls.tsx";
import type { ChangesApi } from "./changes.ts";
import { useNow } from "./clock.ts";
import { type Controls, tauriControls } from "./controls.ts";
import {
  type DirectoryLoader,
  describeDirectory,
  useDirectoryStatuses,
} from "./directoryStatus.ts";
import { FileExplorer } from "./FileExplorer.tsx";
import type { FilesApi } from "./files.ts";
import { cost, duration, ended, mb, tokens } from "./format.ts";
import { ReplyBox } from "./ReplyBox.tsx";
import { SessionControls } from "./SessionControls.tsx";
import { type SharingApi, tauriSharing } from "./sharing.ts";
import { type ShareTarget, TerminalView } from "./TerminalView.tsx";
import { Timeline } from "./Timeline.tsx";
import type { TermHandle, TerminalApi } from "./terminal.ts";
import type { FetchPage } from "./timeline.ts";

export type Tab = "timeline" | "terminal" | "changes" | "files";

/**
 * One session up close: its timeline, its raw terminal, or what it changed in its folder. Only the open tab is mounted, so a
 * terminal (and its daemon connection) exists only while it is on screen.
 */
export function SessionDetail({
  store,
  id,
  onClose,
  onOpen,
  onTab,
  controls,
  fetcher,
  terminalApi,
  createTerminal,
  loadDirectories,
  sharing = tauriSharing,
  changesApi,
  filesApi,
  initialTab = "timeline",
}: {
  store: BoardStore;
  id: string;
  onClose: () => void;
  /** Open another session (the new one after a restart). */
  onOpen: (id: string) => void;
  /** Tells the window which tab is up (null once closed), so the keys know where they are. */
  onTab?: (tab: Tab | null) => void;
  controls?: Controls;
  fetcher?: FetchPage;
  terminalApi?: TerminalApi;
  createTerminal?: () => Promise<TermHandle>;
  loadDirectories?: DirectoryLoader;
  sharing?: SharingApi;
  changesApi?: ChangesApi;
  filesApi?: FilesApi;
  /** The tab it opens on (a new terminal opens on its terminal). */
  initialTab?: Tab;
}) {
  const card = useBoard(store, (s) => s.cards.get(id));
  const cards = useBoard(store, (s) => s.cards);
  const targets = useMemo(() => conversationTargets(cards), [cards]);
  // An assisted session is worked in its terminal, so that is where it opens.
  const [tab, setTab] = useState<Tab>(card?.assisted ? "terminal" : initialTab);
  useEffect(() => {
    onTab?.(tab);
    return () => onTab?.(null);
  }, [tab, onTab]);
  const parent = useBoard(store, (s) => (card?.parentId ? s.cards.get(card.parentId) : undefined));
  const live = card ? !ended(card.state) : false;
  // A conversation between turns (Claude Code, Codex or Grok): the next message goes here.
  const waiting =
    card?.state === "waiting_input" &&
    (card.agent === "claude" || card.agent === "codex" || card.agent === "grok") &&
    !card.parentId;
  const panel = useRef<HTMLElement>(null);
  const terminalSelection = useRef<(() => string) | null>(null);
  const [added, setAdded] = useState<{ text: string; error: boolean } | null>(null);
  const [sharedVersion, setSharedVersion] = useState(0);

  /** ⌘L: the highlighted text goes with a conversation's next message, as in Cursor. */
  const addToChat = () => {
    const page = window.getSelection();
    const inPanel = page?.anchorNode ? (panel.current?.contains(page.anchorNode) ?? false) : false;
    const picked = pickSelection(
      terminalSelection.current?.() ?? "",
      inPanel ? (page?.toString() ?? "") : "",
    );
    if (!picked) {
      setAdded({ text: "Highlight some text first, then press ⌘L.", error: false });
      return;
    }
    const to = pickTarget(id, waiting, targets);
    if (!to) {
      setAdded({ text: "No conversation is waiting for a message.", error: false });
      return;
    }
    sharing
      .share(to.id, `${picked.from} · ${card?.task ?? id}`, picked.text)
      .then(() => {
        setAdded({
          text: `Added ${picked.text.length.toLocaleString()} characters to the next message of ${to.label}.`,
          error: false,
        });
        setSharedVersion((v) => v + 1);
        if (to.id === id) document.getElementById("reply-text")?.focus();
      })
      .catch((e) => setAdded({ text: String(e), error: true }));
  };
  const addToChatRef = useRef(addToChat);
  addToChatRef.current = addToChat;
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (!isAddToChatKey(e)) return;
      e.preventDefault();
      addToChatRef.current();
    };
    // Capture, so the terminal's own key handling cannot swallow it first.
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, []);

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
    <section
      ref={panel}
      aria-label={`session ${id}`}
      className="flex h-full min-h-0 flex-col gap-2"
    >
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
      {parent && (
        <p className="font-hud text-xs text-hud-dim">
          Subagent of {parent.agent} · {parent.task ?? parent.id}. Ctrl-w &lt; goes back up.
        </p>
      )}
      {loadDirectories && card && (
        <SessionDirectory cwd={card.cwd} card={card} load={loadDirectories} />
      )}
      {card && <SessionStats card={card} />}
      <nav className="flex gap-1">
        {tabButton("timeline", "Timeline")}
        {tabButton("terminal", "Terminal")}
        {tabButton("changes", "Changes")}
        {tabButton("files", "Files")}
      </nav>
      <div className="min-h-0 flex-1">
        {tab === "timeline" ? (
          <Timeline sessionId={id} live={live} fetcher={fetcher} />
        ) : tab === "files" ? (
          <FileExplorer root={card?.cwd ?? ""} api={filesApi} />
        ) : tab === "changes" ? (
          // Read again when the session changes state (a turn ends, it finishes), not on every event.
          <ChangesView sessionId={id} version={card?.state ?? ""} api={changesApi} />
        ) : card?.parentId ? (
          <p className="text-xs text-hud-dim">
            Subagents run inside their parent's process; open the parent session for its terminal.
          </p>
        ) : (
          <TerminalView
            // Attaching decides whether keystrokes are sent, so a change of mode attaches again.
            key={card?.assisted ? "shell" : "agent"}
            sessionId={id}
            assisted={card?.assisted === true}
            api={terminalApi}
            create={createTerminal}
            shareTargets={targets}
            selectionRef={terminalSelection}
            onShare={(to, text) =>
              sharing.share(to, `terminal · ${card?.task ?? id}`, text).then(() => undefined)
            }
          />
        )}
      </div>
      {added &&
        (added.error ? (
          <p role="alert" aria-label="add to chat" className="text-xs text-hud-red">
            {added.text}
          </p>
        ) : (
          <p role="status" aria-label="add to chat" className="text-xs text-hud-dim">
            {added.text}
          </p>
        ))}
      {card && waiting && (
        <div className="flex flex-col gap-2">
          <ConversationControls
            id={id}
            agent={card.agent}
            version={`${card.updatedAt}:${sharedVersion}`}
            sharing={sharing}
            assisted={card.assisted === true}
          />
          <ReplyBox cwd={card.cwd} onSend={(text) => (controls ?? tauriControls).reply(id, text)} />
        </div>
      )}
    </section>
  );
}

/** Ticks once a second, and only for sessions still running. */
function LiveElapsed({ from }: { from: number }) {
  return <>{duration(useNow() - from)}</>;
}

/** What the session list leaves out: id, time, tokens, cost, memory and model. */
export function SessionStats({ card }: { card: SessionCard }) {
  const t = card.tokens;
  return (
    <dl aria-label="session stats" className="flex flex-wrap gap-x-4 text-xs text-neutral-400">
      <div>
        <dt className="inline">id </dt>
        <dd className="inline font-mono">{card.id}</dd>
      </div>
      <div>
        <dt className="inline">time </dt>
        <dd className="inline">
          {ended(card.state) ? (
            duration(card.updatedAt - card.createdAt)
          ) : (
            <LiveElapsed from={card.createdAt} />
          )}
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
  );
}

/** Conversations waiting for a message: where a selection from any terminal can go. */
export function conversationTargets(cards: ReadonlyMap<string, SessionCard>): ShareTarget[] {
  return [...cards.values()]
    .filter(
      (c) =>
        !c.parentId &&
        c.state === "waiting_input" &&
        (c.agent === "claude" || c.agent === "codex" || c.agent === "grok"),
    )
    .sort((a, b) => b.updatedAt - a.updatedAt)
    .map((c) => ({ id: c.id, label: `${c.agent} · ${c.task ?? c.id}` }));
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
