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
import {
  type BoardStore,
  navOrder,
  rootsByCwd,
  BoardStore as Store,
  useBoard,
  watchBoard,
} from "./board.ts";
import { CoauthorSettings } from "./CoauthorSettings.tsx";
import { CommandBar } from "./CommandBar.tsx";
import { CurrentDirectory } from "./CurrentDirectory.tsx";
import { buildCommands } from "./commands.ts";
import { loadCoauthor, saveCoauthor } from "./commitAttribution.ts";
import { type Controls, tauriControls } from "./controls.ts";
import { tauriDirectories, useDirectoryStatuses } from "./directoryStatus.ts";
import { ended } from "./format.ts";
import { InteractionSettings } from "./InteractionSettings.tsx";
import {
  clampPane,
  clampSplit,
  clampZoom,
  loadInteraction,
  loadPane,
  loadSplit,
  loadZoom,
  PANE_MAX,
  PANE_MIN,
  SPLIT_DEFAULT,
  SPLIT_MAX,
  SPLIT_MIN,
  saveInteraction,
  savePane,
  saveSplit,
  saveZoom,
} from "./interaction.ts";
import { type Action, EMPTY_KEYS, isActivatable, isTypingTarget, reduceKey } from "./keys.ts";
import { Launcher } from "./Launcher.tsx";
import { type LauncherApi, loadDir, tauriLauncher } from "./launcher.ts";
import { MainFocusContext, type MainKeyHandler, scrollFor } from "./mainFocus.ts";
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
import { type Team, teamSessionIds } from "./teams.ts";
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
  const [coauthor, setCoauthor] = useState(() => loadCoauthor());
  const [pane, setPane] = useState(() => loadPane());
  const [zoom, setZoom] = useState(() => loadZoom());
  const [split, setSplit] = useState(() => loadSplit());
  const [help, setHelp] = useState(false);
  const [cursor, setCursor] = useState<string | null>(null);
  const [focus, setFocus] = useState<"sessions" | "main">("sessions");
  const [tab, setTab] = useState<string | null>(null);
  const keys = useRef(EMPTY_KEYS);
  const mainBus = useRef<MainKeyHandler | null>(null);
  const plansScroll = useRef<HTMLDivElement>(null);
  // The team graph takes the main region's keys while no session is open over it.
  const teamKeys = useRef<MainKeyHandler | null>(null);
  useNotifications(store, prefs, notifier);
  const first = useBoard(store, (s) => {
    for (const c of s.cards.values()) if (!c.parentId && !ended(c.state)) return c.id;
    return null;
  });
  useEffect(() => {
    if (autoOpen && first) setSelected((cur) => cur ?? first);
  }, [autoOpen, first]);
  const cards = useBoard(store, (s) => s.cards);
  // Each team is one row on the board; the sessions of its steps are opened from the team.
  const [teams, setTeams] = useState<Team[]>([]);
  const [showTeam, setShowTeam] = useState<{ id: string; n: number } | null>(null);
  const hidden = useMemo(() => teamSessionIds(teams), [teams]);
  const roots = useMemo(() => rootsByCwd(cards, hidden).flatMap(([, ids]) => ids), [cards, hidden]);
  // The keys walk the roots and the subagents under them, in the order the board draws them.
  const nav = useMemo(() => navOrder(cards, roots), [cards, roots]);
  const cursorId = cursor && nav.includes(cursor) ? cursor : (roots[0] ?? null);
  // The terminal takes every key itself, so it is its own region while it is on screen.
  const region = focus === "main" && selected && tab === "terminal" ? "terminal" : focus;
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
  const zoomTo = (id: string | null) => {
    if (id) setCursor(id);
    setSelected(id);
  };
  const zoomBy = (by: number) =>
    setZoom((cur) => {
      const next = clampZoom(cur + by);
      saveZoom(next);
      return next;
    });
  const runKey = (action: Action) => {
    if (focus === "main" && !selected && teamKeys.current?.(action)) return;
    if (action.type === "cycle-pane") {
      setFocus((cur) => (cur === "sessions" ? "main" : "sessions"));
    } else if (action.type === "zoom") {
      const open = selected ? cards.get(selected) : undefined;
      if (action.to === "board") setSelected(null);
      else if (action.to === "in") {
        // From the list: the highlighted agent or subagent. From the main region: its first subagent.
        if (focus === "sessions" || !open) zoomTo(cursorId);
        else zoomTo(open.children.find((c) => cards.has(c)) ?? selected);
      } else if (open?.parentId && cards.has(open.parentId)) zoomTo(open.parentId);
      else setSelected(null);
    } else if (action.type === "close") {
      setHelp(false);
      setSelected(null);
      setLaunching(false);
      setBarOpen(false);
    } else if (action.type === "help") setHelp((open) => !open);
    else if (action.type === "canvas-zoom") zoomBy(action.by);
    else if (focus === "main" && action.type !== "open") {
      // j, k, gg, G and paging drive whatever the main region shows.
      if (!mainBus.current?.(action)) scrollFor(plansScroll.current, action);
    } else if (action.type === "move" || action.type === "page") {
      setCursor((cur) => {
        if (nav.length === 0) return null;
        const current = cur && nav.includes(cur) ? cur : (cursorId ?? (nav[0] as string));
        const index = nav.indexOf(current);
        return nav[Math.min(nav.length - 1, Math.max(0, index + action.by))] ?? null;
      });
    } else if (action.type === "goto") {
      if (nav.length === 0) return;
      if (action.where === "first") setCursor(nav[0] ?? null);
      else if (action.where === "last") setCursor(nav[nav.length - 1] ?? null);
      else setCursor(nav[Math.min(nav.length, Math.max(1, action.where)) - 1] ?? null);
    } else if (action.type === "open") {
      if (cursorId) setSelected(cursorId);
    }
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
      if (launching || barOpen || isTypingTarget(e.target) || isActivatable(e.target, e.key)) {
        return;
      }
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
  const mainFocus = useMemo(() => ({ active: focus === "main", bus: mainBus }), [focus]);
  return (
    <main className="hud-grid flex h-screen flex-col text-hud-ice">
      <header className="flex items-baseline justify-between px-6 pt-5 pb-3">
        <h1 className="font-hud text-xl font-semibold uppercase tracking-[0.25em] text-hud-cyan">
          Rook Mission Control
        </h1>
        <div className="flex items-center gap-4">
          <StatusLine store={store} />
          <p className="font-hud text-xs uppercase tracking-[0.15em] text-hud-dim">
            Keys: <span className="text-hud-cyan">{region}</span>
          </p>
          <CoauthorSettings
            coauthor={coauthor}
            onChange={(on) => {
              setCoauthor(on);
              saveCoauthor(on);
            }}
          />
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
          coauthor={coauthor}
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
        focus={region}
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
            teams={teams}
            onSelectTeam={
              mouse
                ? (id) => {
                    setSelected(null);
                    setFocus("main");
                    setShowTeam((cur) => ({ id, n: (cur?.n ?? 0) + 1 }));
                  }
                : undefined
            }
          />
        }
        chat={
          <StackSplit
            open={selected !== null}
            mouse={mouse}
            fraction={split}
            onFraction={(f) => {
              const next = clampSplit(f);
              setSplit(next);
              saveSplit(next);
            }}
            topRef={plansScroll}
            top={
              <>
                <TeamsPanel
                  cwd={cwd}
                  cards={cards}
                  store={store}
                  timelineFetcher={timelineFetcher}
                  controls={controls}
                  zoom={zoom}
                  onZoom={zoomBy}
                  onOpenSession={(id) => {
                    setCursor(id);
                    setSelected(id);
                  }}
                  keys={teamKeys}
                  onTeams={setTeams}
                  show={showTeam}
                />
                {!selected && <PlansPanel fetcher={plansFetcher} />}
              </>
            }
            bottom={
              selected && (
                <MainFocusContext.Provider value={mainFocus}>
                  <SessionDetail
                    key={selected}
                    onTab={setTab}
                    initialTab={openTab?.id === selected ? openTab.tab : undefined}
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
                </MainFocusContext.Provider>
              )
            }
          />
        }
      />
    </main>
  );
}

/**
 * The teams above the open session, with an edge between them that can be dragged (or moved
 * with the arrow keys) and a button that hides the teams so the session gets the whole height.
 * With no session open the teams take all of it.
 */
function StackSplit({
  open,
  mouse,
  fraction,
  onFraction,
  topRef,
  top,
  bottom,
}: {
  /** Whether a session is open below the teams. */
  open: boolean;
  mouse: boolean;
  /** The teams' share of the height while a session is open; 0 hides them. */
  fraction: number;
  onFraction: (fraction: number) => void;
  topRef: React.RefObject<HTMLDivElement | null>;
  top: ReactNode;
  bottom: ReactNode;
}) {
  const frame = useRef<HTMLDivElement>(null);
  const endDrag = useRef<(() => void) | null>(null);
  // What to go back to when the hidden teams are shown again.
  const shown = useRef(fraction > 0 ? fraction : SPLIT_DEFAULT);
  if (fraction > 0) shown.current = fraction;
  useEffect(() => () => endDrag.current?.(), []);
  const drag = (event: ReactPointerEvent<HTMLHRElement>) => {
    if (!mouse || event.button !== 0) return;
    event.preventDefault();
    const height = frame.current?.clientHeight ?? 0;
    if (height <= 0) return;
    const startY = event.clientY;
    const startF = fraction;
    const move = (ev: PointerEvent) => onFraction(startF + (ev.clientY - startY) / height);
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      endDrag.current = null;
    };
    endDrag.current = up;
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  };
  const hidden = open && fraction <= SPLIT_MIN;
  return (
    <div ref={frame} className="flex min-h-0 flex-1 flex-col">
      <div
        ref={topRef}
        data-testid="teams-region"
        hidden={hidden}
        className={open ? "shrink-0 overflow-auto" : "min-h-0 flex-1 overflow-auto"}
        style={open ? { height: `${fraction * 100}%` } : undefined}
      >
        {top}
      </div>
      {open && (
        <div className="flex shrink-0 items-center gap-2 py-1">
          <hr
            aria-orientation="horizontal"
            aria-label="Resize teams and session"
            aria-valuemin={SPLIT_MIN * 100}
            aria-valuemax={SPLIT_MAX * 100}
            aria-valuenow={Math.round(fraction * 100)}
            aria-disabled={mouse ? undefined : true}
            tabIndex={0}
            onPointerDown={drag}
            onKeyDown={(event) => {
              if (event.key !== "ArrowUp" && event.key !== "ArrowDown") return;
              event.preventDefault();
              event.stopPropagation();
              onFraction(fraction + (event.key === "ArrowDown" ? 0.05 : -0.05));
            }}
            className={`h-1.5 flex-1 border-0 ${mouse ? "cursor-row-resize bg-hud-line hover:bg-hud-cyan" : "bg-hud-panel"}`}
          />
          <button
            type="button"
            onClick={() => onFraction(hidden ? shown.current : SPLIT_MIN)}
            className="border border-hud-line px-1.5 font-hud text-[10px] tracking-[0.15em] text-hud-dim uppercase hover:text-hud-ice"
          >
            {hidden ? "Show teams" : "Hide teams"}
          </button>
        </div>
      )}
      {open && <div className="flex min-h-0 flex-1 flex-col">{bottom}</div>}
    </div>
  );
}

/** The mark on the region the keys drive: a cyan edge, so it reads without color alone too. */
const MARK = (on: boolean) =>
  on ? "border-l-2 border-hud-cyan pl-1" : "border-l-2 border-transparent pl-1";

/** The chat keeps at least this many pixels when the session list grows or the window shrinks. */
const CHAT_MIN = 400;

function paneCap(frame: HTMLElement | null): number {
  const total = frame?.clientWidth ?? 0;
  if (total <= 0) return PANE_MAX;
  return Math.min(PANE_MAX, Math.max(PANE_MIN, total - CHAT_MIN));
}

function PaneSplit({
  mouse,
  focus,
  width,
  onWidth,
  sessions,
  chat,
}: {
  mouse: boolean;
  /** The region the keys drive; it gets a visible mark. */
  focus: "sessions" | "main" | "terminal";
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
      <div
        data-region="sessions"
        data-focused={focus === "sessions" ? "true" : undefined}
        className={`flex h-full min-h-0 shrink-0 flex-col overflow-hidden ${MARK(focus === "sessions")}`}
        style={{ width }}
      >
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
      <div
        data-region="main"
        data-focused={focus !== "sessions" ? "true" : undefined}
        className={`flex min-h-0 min-w-0 flex-1 flex-col ${MARK(focus !== "sessions")}`}
      >
        {chat}
      </div>
    </div>
  );
}
