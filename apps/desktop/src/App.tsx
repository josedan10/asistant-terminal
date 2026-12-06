import {
  type ReactNode,
  type PointerEvent as ReactPointerEvent,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { ApprovalsPanel } from "./ApprovalsPanel.tsx";
import { configFromEnv, tauriAccount } from "./account.ts";
import type { Fetcher } from "./approvals.ts";
import { Board } from "./Board.tsx";
import { type BoardStore, rootsByCwd, BoardStore as Store, useBoard, watchBoard } from "./board.ts";
import { CommandBar } from "./CommandBar.tsx";
import { CurrentDirectory } from "./CurrentDirectory.tsx";
import { buildCommands } from "./commands.ts";
import { type Controls, tauriControls } from "./controls.ts";
import { tauriDirectories, useDirectoryStatuses } from "./directoryStatus.ts";
import { ended } from "./format.ts";
import { InteractionSettings } from "./InteractionSettings.tsx";
import {
  clampPane,
  loadInteraction,
  loadPane,
  PANE_DEFAULT,
  PANE_MAX,
  PANE_MIN,
  saveInteraction,
  savePane,
} from "./interaction.ts";
import { type Action, EMPTY_KEYS, isTypingTarget, reduceKey } from "./keys.ts";
import { Launcher } from "./Launcher.tsx";
import { type LauncherApi, loadDir, tauriLauncher } from "./launcher.ts";
import { NotificationSettings } from "./NotificationSettings.tsx";
import {
  loadPrefs,
  type Notifier,
  type Prefs,
  savePrefs,
  useNotifications,
} from "./notifications.ts";
import { PlansPanel } from "./PlansPanel.tsx";
import type { Plans } from "./plans.ts";
import { SessionDetail, type Tab } from "./SessionDetail.tsx";
import { ShortcutHelp } from "./ShortcutHelp.tsx";
import { SyncSettings } from "./SyncSettings.tsx";
import type { SyncApi } from "./sync.ts";
import { TeamsPanel } from "./TeamsPanel.tsx";
import type { FetchPage } from "./timeline.ts";

function StatusLine({ store }: { store: BoardStore }) {
  const connection = useBoard(store, (s) => s.connection);
  const version = useBoard(store, (s) => s.version);
  const running = useBoard(store, (s) => {
    let n = 0;
    for (const c of s.cards.values()) if (!c.parentId && !ended(c.state)) n++;
    return n;
  });
  const text =
    connection === "online"
      ? `Daemon online · v${version ?? "?"} · ${running} running`
      : connection === "offline"
        ? "Daemon offline. Start it with rookd run."
        : "Connecting to rookd…";
  return (
    <p
      role="status"
      className={connection === "online" ? "text-sm text-emerald-400" : "text-sm text-neutral-400"}
    >
      {text}
    </p>
  );
}

function ErrorLine({ store }: { store: BoardStore }) {
  const error = useBoard(store, (s) => s.error);
  if (!error) return null;
  return (
    <p role="alert" className="px-6 text-sm text-red-400">
      {error}
    </p>
  );
}

/** Mission Control: the live board of agents next to the plan windows. */
export function App({
  start = watchBoard,
  plansFetcher,
  timelineFetcher,
  autoOpen = false,
  approvalsFetcher,
  controls,
  launcher,
  notifier,
  sync,
  loadDirectories = tauriDirectories,
}: {
  start?: (store: BoardStore) => Promise<void>;
  plansFetcher?: () => Promise<Plans>;
  timelineFetcher?: FetchPage;
  /** Open the first running session's detail as soon as one exists (load benchmark). */
  autoOpen?: boolean;
  approvalsFetcher?: Fetcher;
  controls?: Controls;
  launcher?: LauncherApi;
  notifier?: Notifier;
  sync?: SyncApi;
  loadDirectories?: typeof tauriDirectories;
}) {
  const [store] = useState(() => new Store());
  const [selected, setSelected] = useState<string | null>(null);
  const [launching, setLaunching] = useState(false);
  /** The tab a freshly started session opens on (a terminal opens on its terminal). */
  const [openTab, setOpenTab] = useState<{ id: string; tab: Tab } | null>(null);
  const [barOpen, setBarOpen] = useState(false);
  const [actionError, setActionError] = useState<string | null>(null);
  const [prefs, setPrefs] = useState<Prefs>(() => loadPrefs());
  const [mouse, setMouse] = useState(() => loadInteraction().mouse);
  const [pane, setPane] = useState(() => loadPane());
  const [help, setHelp] = useState(false);
  const [cursor, setCursor] = useState<string | null>(null);
  const keys = useRef(EMPTY_KEYS);
  useNotifications(store, prefs, notifier);
  const first = useBoard(store, (s) => {
    for (const c of s.cards.values()) if (!c.parentId && !ended(c.state)) return c.id;
    return null;
  });
  useEffect(() => {
    if (autoOpen && first) setSelected((cur) => cur ?? first);
  }, [autoOpen, first]);
  const cards = useBoard(store, (s) => s.cards);
  const roots = useMemo(() => rootsByCwd(cards).flatMap(([, ids]) => ids), [cards]);
  const cursorId = cursor && roots.includes(cursor) ? cursor : (roots[0] ?? null);
  const cwd = (cursorId && cards.get(cursorId)?.cwd) || "";
  const directory = useDirectoryStatuses(cwd ? [cwd] : [], loadDirectories);
  /** A login shell in the current project (or the last folder a session was started in). */
  const startTerminal = useCallback(() => {
    const dir = cwd || loadDir();
    if (!dir) {
      setActionError("Start a session in a project first, so the terminal knows where to open.");
      return;
    }
    setActionError(null);
    (launcher ?? tauriLauncher)
      .terminal(dir)
      .then((id) => {
        setOpenTab({ id, tab: "terminal" });
        setCursor(id);
        setSelected(id);
      })
      .catch((e) => setActionError(String(e)));
  }, [cwd, launcher]);
  const commands = useMemo(
    () =>
      buildCommands(cards, {
        openSession: setSelected,
        stopSession: (id) => {
          setActionError(null);
          (controls ?? tauriControls).stop(id, false).catch((e) => setActionError(String(e)));
        },
        newSession: () => setLaunching(true),
        newTerminal: () => startTerminal(),
        reviewApprovals: () => document.getElementById("approvals")?.focus(),
        showBoard: () => setSelected(null),
        showShortcuts: () => setHelp(true),
      }),
    [cards, controls, startTerminal],
  );
  const runKey = (action: Action) => {
    if (action.type === "move") {
      setCursor((cur) => {
        if (roots.length === 0) return null;
        const current = cur && roots.includes(cur) ? cur : (roots[0] as string);
        const index = roots.indexOf(current);
        return roots[Math.min(roots.length - 1, Math.max(0, index + action.by))] ?? null;
      });
    } else if (action.type === "goto") {
      if (roots.length === 0) return;
      if (action.where === "first") setCursor(roots[0] ?? null);
      else if (action.where === "last") setCursor(roots[roots.length - 1] ?? null);
      else setCursor(roots[Math.min(roots.length, Math.max(1, action.where)) - 1] ?? null);
    } else if (action.type === "open") {
      if (cursorId) setSelected(cursorId);
    } else if (action.type === "cycle-pane") {
      setSelected((open) => (open ? null : cursorId));
    } else if (action.type === "close") {
      setHelp(false);
      setSelected(null);
      setLaunching(false);
      setBarOpen(false);
    } else if (action.type === "resize") {
      setPane((width) => {
        // A positive step gives width to the chat, so the session list gets narrower.
        const next = clampPane(width - action.by);
        savePane(next);
        return next;
      });
    } else if (action.type === "resize-reset") {
      setPane(PANE_DEFAULT);
      savePane(PANE_DEFAULT);
    } else if (action.type === "help") setHelp((open) => !open);
  };
  const runKeyRef = useRef(runKey);
  runKeyRef.current = runKey;
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "k" && !e.altKey) {
        e.preventDefault();
        keys.current = EMPTY_KEYS;
        setBarOpen((open) => !open);
        return;
      }
      if (help) {
        if (e.key === "Escape" || e.key === "?") {
          e.preventDefault();
          setHelp(false);
          keys.current = EMPTY_KEYS;
        }
        return;
      }
      if (e.key === "Escape" && (launching || barOpen)) {
        e.preventDefault();
        setLaunching(false);
        setBarOpen(false);
        keys.current = EMPTY_KEYS;
        return;
      }
      if (launching || barOpen || isTypingTarget(e.target)) return;
      const result = reduceKey(
        keys.current,
        { key: e.key, ctrl: e.ctrlKey, meta: e.metaKey, alt: e.altKey },
        Date.now(),
      );
      keys.current = result.state;
      if (result.prevent) e.preventDefault();
      runKeyRef.current(result.action);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [barOpen, help, launching]);
  useEffect(() => {
    void start(store);
    return () => store.dispose();
  }, [store, start]);
  return (
    <main className="hud-grid flex h-screen flex-col text-hud-ice">
      <header className="flex items-baseline justify-between px-6 pt-5 pb-3">
        <h1 className="font-hud text-xl font-semibold uppercase tracking-[0.25em] text-hud-cyan">
          Rook Mission Control
        </h1>
        <div className="flex items-center gap-4">
          <StatusLine store={store} />
          <InteractionSettings
            mouse={mouse}
            onChange={(on) => {
              setMouse(on);
              saveInteraction({ mouse: on });
            }}
          />
          <NotificationSettings
            prefs={prefs}
            notifier={notifier}
            onChange={(next) => {
              setPrefs(next);
              savePrefs(next);
            }}
          />
          <SyncSettings
            api={sync}
            account={tauriAccount}
            accountConfig={configFromEnv(import.meta.env)}
          />
          <button
            type="button"
            onClick={() => setHelp((open) => !open)}
            aria-label="show keyboard shortcuts"
            title="Keyboard shortcuts (?)"
            className="border border-hud-line px-2 py-0.5 font-hud text-xs text-hud-dim hover:text-hud-ice"
          >
            Keys ?
          </button>
          <button
            type="button"
            onClick={() => setLaunching(true)}
            className="rounded bg-emerald-600 px-3 py-1 text-sm text-white hover:bg-emerald-500"
          >
            New session
          </button>
          <button
            type="button"
            onClick={startTerminal}
            title={cwd ? `Open a shell in ${cwd}` : "Open a shell"}
            className="rounded border border-hud-line px-3 py-1 text-sm text-hud-ice hover:bg-neutral-800"
          >
            Terminal
          </button>
        </div>
      </header>
      <CurrentDirectory cwd={cwd} status={directory.byPath.get(cwd)} phase={directory.phase} />
      {help && <ShortcutHelp onClose={() => setHelp(false)} />}
      {launching && (
        <Launcher
          api={launcher}
          onClose={() => setLaunching(false)}
          onLaunched={(id) => {
            setLaunching(false);
            setSelected(id);
          }}
        />
      )}
      <ErrorLine store={store} />
      {actionError && (
        <p role="alert" className="px-6 text-sm text-red-400">
          {actionError}
        </p>
      )}
      {barOpen && <CommandBar commands={commands} onClose={() => setBarOpen(false)} />}
      <ApprovalsPanel store={store} fetcher={approvalsFetcher} />
      <PaneSplit
        mouse={mouse}
        width={pane}
        onWidth={(width) => {
          const next = clampPane(width);
          setPane(next);
          savePane(next);
        }}
        sessions={
          <Board
            store={store}
            onSelect={
              mouse
                ? (id) => {
                    setCursor(id);
                    setSelected(id);
                  }
                : undefined
            }
            loadDirectories={loadDirectories}
            cursorId={cursorId}
          />
        }
        chat={
          selected ? (
            <SessionDetail
              key={selected}
              initialTab={openTab?.id === selected ? openTab.tab : "timeline"}
              store={store}
              id={selected}
              onClose={() => setSelected(null)}
              onOpen={(id) => {
                setCursor(id);
                setSelected(id);
              }}
              controls={controls}
              fetcher={timelineFetcher}
              loadDirectories={loadDirectories}
            />
          ) : (
            <div className="overflow-auto">
              <PlansPanel fetcher={plansFetcher} />
              <TeamsPanel
                cwd={cwd}
                store={store}
                timelineFetcher={timelineFetcher}
                controls={controls}
              />
            </div>
          )
        }
      />
    </main>
  );
}

/** The chat keeps at least this many pixels when the session list grows or the window shrinks. */
const CHAT_MIN = 400;

function paneCap(frame: HTMLElement | null): number {
  const total = frame?.clientWidth ?? 0;
  if (total <= 0) return PANE_MAX;
  return Math.min(PANE_MAX, Math.max(PANE_MIN, total - CHAT_MIN));
}

function PaneSplit({
  mouse,
  width,
  onWidth,
  sessions,
  chat,
}: {
  mouse: boolean;
  /** Width of the session list. */
  width: number;
  onWidth: (width: number) => void;
  sessions: ReactNode;
  chat: ReactNode;
}) {
  const frame = useRef<HTMLDivElement>(null);
  const endDrag = useRef<(() => void) | null>(null);
  const resize = (next: number) => onWidth(Math.min(clampPane(next), paneCap(frame.current)));
  useEffect(() => {
    const shrink = () => {
      const cap = paneCap(frame.current);
      if (width > cap) onWidth(cap);
    };
    shrink();
    window.addEventListener("resize", shrink);
    return () => window.removeEventListener("resize", shrink);
  }, [width, onWidth]);
  useEffect(() => () => endDrag.current?.(), []);
  const drag = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (!mouse || event.button !== 0) return;
    event.preventDefault();
    const startX = event.clientX;
    const startW = width;
    const move = (ev: PointerEvent) => resize(startW + (ev.clientX - startX));
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      endDrag.current = null;
    };
    endDrag.current = up;
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  };
  return (
    <div ref={frame} className="flex min-h-0 flex-1 px-6 pb-6">
      <div className="flex h-full min-h-0 shrink-0 flex-col overflow-hidden" style={{ width }}>
        {sessions}
      </div>
      <hr
        aria-orientation="vertical"
        aria-label="Resize panes"
        aria-valuemin={PANE_MIN}
        aria-valuemax={PANE_MAX}
        aria-valuenow={width}
        aria-disabled={mouse ? undefined : true}
        tabIndex={0}
        onPointerDown={drag}
        onKeyDown={(event) => {
          if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
          event.preventDefault();
          event.stopPropagation();
          resize(width + (event.key === "ArrowRight" ? 24 : -24));
        }}
        className={`mx-2 w-1.5 shrink-0 self-stretch border-0 ${mouse ? "cursor-col-resize bg-hud-line hover:bg-hud-cyan" : "bg-hud-panel"}`}
      />
      <div className="flex min-h-0 min-w-0 flex-1 flex-col">{chat}</div>
    </div>
  );
}
